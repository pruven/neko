use std::{
    collections::HashSet,
    env, fs,
    io::{BufRead, BufReader, Read},
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use async_channel::{Receiver, Sender};
use rand::{Rng, distr::Alphanumeric};

const CROC_VERSION: (u32, u32, u32) = (11, 6, 7);
const DEFAULT_PORT: u16 = 9009;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Network {
    #[default]
    Local,
    AcrossNetworks,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Unknown,
    Direct,
    Derp,
    CrocRelay,
}

impl Route {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "Route unconfirmed",
            Self::Direct => "Direct",
            Self::Derp => "Relayed via DERP",
            Self::CrocRelay => "Relayed via croc",
        }
    }
}

pub enum Request {
    Send(Vec<PathBuf>),
    Receive {
        destination: PathBuf,
        address: Option<SocketAddr>,
    },
}

pub enum Event {
    ReadyToShare,
    Connected,
    RouteChanged(Route),
    Progress(u8),
    Finished(Result<Outcome>),
}

pub enum Outcome {
    Sent,
    Received(PathBuf),
    Cancelled,
}

pub struct Job {
    cancelled: Arc<AtomicBool>,
}

impl Job {
    pub fn start(
        request: Request,
        network: Network,
        code: String,
    ) -> Result<(Self, Receiver<Event>)> {
        let (events, receiver) = async_channel::unbounded();
        let cancelled = Arc::new(AtomicBool::new(false));
        thread::Builder::new()
            .name("neko-transfer".into())
            .spawn({
                let cancelled = cancelled.clone();
                move || {
                    let result = run(request, network, &code, &cancelled, &events);
                    let _ = events.send_blocking(Event::Finished(result));
                }
            })
            .context("Could not start the transfer worker")?;

        Ok((Self { cancelled }, receiver))
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub fn new_code() -> String {
    // croc's custom-code format uses the first four characters as its room selector.
    let mut code: String = rand::rng()
        .sample_iter(Alphanumeric)
        .take(28)
        .map(char::from)
        .collect();
    code.insert(4, '-');
    code
}

pub fn parse_code(value: &str) -> Result<String> {
    let code = value.trim();
    ensure!(
        (6..=128).contains(&code.len())
            && code.as_bytes()[0].is_ascii_alphanumeric()
            && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "Enter a croc code with 6–128 letters, numbers or hyphens."
    );
    Ok(code.to_owned())
}

pub fn parse_address(value: &str) -> Result<Option<SocketAddr>> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if let Ok(ip) = value.parse::<IpAddr>() {
        return Ok(Some(SocketAddr::new(ip, DEFAULT_PORT)));
    }
    let address: SocketAddr = value
        .parse()
        .context("Enter an IP address, optionally with a port, such as 192.168.1.10:9009.")?;
    ensure!(address.port() != 0, "Enter a port between 1 and 65535.");
    Ok(Some(address))
}

fn croc_executable() -> PathBuf {
    let name = if cfg!(windows) { "croc.exe" } else { "croc" };
    env::current_exe()
        .ok()
        .map(|app| app.with_file_name(name))
        .filter(|bundled| bundled.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

fn croc_command(executable: &std::path::Path) -> Command {
    let mut command = Command::new(executable);
    command.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Keep the GUI free of console windows while croc handles transfers.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

pub fn check_backend() -> Result<()> {
    check_croc(&croc_executable())
}

fn check_croc(executable: &std::path::Path) -> Result<()> {
    let output = croc_command(executable).arg("--version").output().context(
        "Could not start croc. Install croc 11.6.7 or later and make it available on PATH.",
    )?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let version = stdout.trim().strip_prefix("croc version ").unwrap_or("");
    let mut parts = version.split('.');
    let supported = (|| {
        let major: u32 = parts.next()?.parse().ok()?;
        let minor: u32 = parts.next()?.parse().ok()?;
        let patch: u32 = parts.next()?.parse().ok()?;
        Some((major, minor, patch) >= CROC_VERSION && major == CROC_VERSION.0)
    })();
    ensure!(
        output.status.success() && supported == Some(true),
        "Neko requires croc 11.6.7 or a later 11.x release."
    );
    Ok(())
}

fn run(
    request: Request,
    network: Network,
    code: &str,
    cancelled: &AtomicBool,
    events: &Sender<Event>,
) -> Result<Outcome> {
    if cancelled.load(Ordering::Relaxed) {
        return Ok(Outcome::Cancelled);
    }
    let executable = croc_executable();
    check_croc(&executable)?;

    let config = tempfile::tempdir().context("Could not create a private croc configuration")?;
    let mut command = croc_command(&executable);
    // A user's croc preferences, stored tokens and proxies must not change the transfer route.
    for (name, _) in env::vars_os() {
        let key = name.to_string_lossy().to_ascii_uppercase();
        if key.starts_with("CROC_") || key.ends_with("_PROXY") {
            command.env_remove(name);
        }
    }
    command
        .args(["--ignore-stdin", "--disable-clipboard", "--no-update-check"])
        .env("CROC_CONFIG_DIR", config.path())
        .env("CROC_SECRET", code)
        .env("NO_COLOR", "1")
        .env(
            "LOGGER",
            if network == Network::Local {
                "info"
            } else {
                "debug"
            },
        );
    if network == Network::Local {
        command.arg("--local");
    }

    let output_folder = match request {
        Request::Send(paths) => {
            ensure!(!paths.is_empty(), "Add a file or folder to send.");
            command.args(["send", "--"]);
            let mut names = HashSet::new();
            for path in paths {
                let path = std::path::absolute(&path)
                    .with_context(|| format!("Could not open {}", path.display()))?;
                let metadata = fs::symlink_metadata(&path)
                    .with_context(|| format!("Could not open {}", path.display()))?;
                ensure!(
                    metadata.is_file() || metadata.is_dir(),
                    "{} is not a regular file or folder.",
                    path.display()
                );
                let name = path.file_name().context("Choose a named file or folder.")?;
                ensure!(
                    names.insert(name.to_owned()),
                    "Choose items with distinct names."
                );
                command.arg(path);
            }
            None
        }
        Request::Receive {
            destination,
            address,
        } => {
            let folder = tempfile::Builder::new()
                .prefix("Neko transfer ")
                .tempdir_in(&destination)
                .with_context(|| {
                    format!(
                        "Could not create a transfer folder in {}",
                        destination.display()
                    )
                })?;
            command.args(["--yes", "--out"]).arg(folder.path());
            if let Some(address) = address.filter(|_| network == Network::Local) {
                command.arg("--ip").arg(address.to_string());
            }
            Some(folder)
        }
    };

    if cancelled.load(Ordering::Relaxed) {
        return Ok(Outcome::Cancelled);
    }
    // croc writes route diagnostics to stdout and progress to stderr. Keep them ordered.
    let (output, status_writer) = std::io::pipe().context("Could not create a croc status pipe")?;
    command
        .stdout(status_writer.try_clone()?)
        .stderr(status_writer);
    let child = command
        .spawn()
        .context("Could not start the croc transfer")?;
    drop(command);
    let mut croc = RunningChild(child);
    let log = thread::spawn({
        let events = events.clone();
        let code = code.to_owned();
        move || watch_output(output, &code, network, &events)
    });

    let status = loop {
        if let Some(status) = croc.0.try_wait().context("Could not check croc status")? {
            break status;
        }
        if cancelled.load(Ordering::Relaxed) {
            croc.0.kill().context("Could not cancel croc")?;
            croc.0.wait().context("Could not stop croc")?;
            let _ = log.join();
            return Ok(Outcome::Cancelled);
        }
        thread::sleep(Duration::from_millis(60));
    };
    let detail = log.join().unwrap_or_default();
    if !status.success() {
        if network == Network::Local && detail.contains("found no relay addresses") {
            bail!(
                "No sender found. Start sending on the other PC, then retry or enter its IP address."
            );
        }
        if detail.is_empty() {
            bail!(
                "croc exited with {status}. Check the code, sender address and network connection, then try again."
            );
        }
        bail!("{detail}");
    }

    match output_folder {
        Some(folder) => {
            ensure!(
                fs::read_dir(folder.path())?.next().transpose()?.is_some(),
                "croc did not save any files."
            );
            Ok(Outcome::Received(folder.keep()))
        }
        None => Ok(Outcome::Sent),
    }
}

struct RunningChild(Child);

impl Drop for RunningChild {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(Some(_))) {
            return;
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Default)]
struct RouteTracker {
    direct_banner: Option<bool>,
    selected_tailcat: Option<bool>,
    tailcat_path: Option<Route>,
    croc_path: Option<Route>,
}

impl RouteTracker {
    fn observe(&mut self, text: &str) {
        if let Some(direction) = transfer_direction(text) {
            self.direct_banner = Some(
                direction
                    .split_once(if direction.contains("->") { "->" } else { "<-" })
                    .is_some_and(|(local, _)| local.parse::<IpAddr>().is_ok()),
            );
        }
        if let Some(message) = croc_debug_message(text) {
            match message {
                "Tailcat transport: path=direct" => self.tailcat_path = Some(Route::Direct),
                "Tailcat transport: path=derp" => self.tailcat_path = Some(Route::Derp),
                "Tailcat transport: path=connecting" => self.tailcat_path = None,
                "selected Tailcat data transport" | "selected staged Tailcat data transport" => {
                    self.selected_tailcat = Some(true);
                }
                "selected croc relay data transport"
                | "selected staged croc relay data transport"
                | "selected croc relay data transport after Tailcat fallback" => {
                    self.selected_tailcat = Some(false);
                }
                message if message.starts_with("connected to ") => {
                    if let Some((host, port)) = message["connected to ".len()..].rsplit_once(':')
                        && port.parse::<u16>().is_ok()
                    {
                        self.croc_path = match host.trim_matches(['[', ']']).parse::<IpAddr>() {
                            Ok(ip) if ip.is_loopback() => Some(Route::Direct),
                            Ok(_) => None,
                            Err(_) => Some(Route::CrocRelay),
                        };
                    }
                }
                message
                    if message.starts_with("resetting transfer state for reconnect attempt ") =>
                {
                    *self = Self::default();
                }
                _ => {}
            }
        }
    }

    fn route(&self, network: Network) -> Route {
        match (self.direct_banner, self.selected_tailcat) {
            (None, _) => Route::Unknown,
            (Some(_), _) if network == Network::Local => Route::Direct,
            (Some(direct), Some(true)) => self.tailcat_path.unwrap_or(if direct {
                Route::Direct
            } else {
                Route::Unknown
            }),
            (Some(true), _) => Route::Direct,
            (Some(false), Some(false)) => self.croc_path.unwrap_or(Route::Unknown),
            _ => Route::Unknown,
        }
    }
}

fn transfer_direction(text: &str) -> Option<&str> {
    let direction = text
        .strip_prefix("Sending (")
        .or_else(|| text.strip_prefix("Receiving ("))?
        .strip_suffix(')')?;
    (direction.contains("->") || direction.contains("<-")).then_some(direction)
}

fn croc_debug_message(text: &str) -> Option<&str> {
    // A progress line can precede the log prefix when croc writes both streams.
    let (_, debug) = text.split_once("[debug]\t")?;
    let (_, location) = debug.split_once(".go:")?;
    let (line, message) = location.split_once(':')?;
    line.parse::<u32>().ok()?;
    Some(message.trim())
}

fn watch_output(output: impl Read, code: &str, network: Network, events: &Sender<Event>) -> String {
    let mut output = BufReader::new(output);
    let mut line = Vec::new();
    let mut last_error = String::new();
    let mut connected = false;
    let mut last_percent = None;
    let mut route = RouteTracker::default();
    let mut current_route = Route::Unknown;

    while let Ok(buffer) = output.fill_buf() {
        if buffer.is_empty() {
            break;
        }
        let separator = buffer.iter().position(|&b| matches!(b, b'\r' | b'\n'));
        let len = separator.unwrap_or(buffer.len());
        line.extend_from_slice(&buffer[..len.min(4096_usize.saturating_sub(line.len()))]);
        output.consume(len + usize::from(separator.is_some()));
        if separator.is_none() {
            continue;
        }

        let text = String::from_utf8_lossy(&line);
        let text = text.trim();
        if text == "On the other computer, run:" {
            let _ = events.try_send(Event::ReadyToShare);
        }
        if !connected && transfer_direction(text).is_some() {
            connected = true;
            let _ = events.try_send(Event::Connected);
        } else if connected
            && let Some(percent) = progress_percent(text)
            && last_percent != Some(percent)
        {
            last_percent = Some(percent);
            let _ = events.try_send(Event::Progress(percent));
        }
        route.observe(text);
        let reported_route = route.route(network);
        if current_route != reported_route {
            current_route = reported_route;
            let _ = events.try_send(Event::RouteChanged(current_route));
        }
        if croc_debug_message(text).is_none()
            && (text.starts_with("croc:")
                || text.contains("could not")
                || text.contains("failed")
                || text.contains("error:"))
        {
            last_error = text
                .replace(code, "[code]")
                .chars()
                .filter(|c| !c.is_control())
                .take(280)
                .collect();
        }
        line.clear();
    }
    last_error
}

fn progress_percent(text: &str) -> Option<u8> {
    // The bar follows the overall percentage. Filenames themselves can contain '%'.
    let (before_bar, _) = text.rsplit_once(" |")?;
    let percent: u8 = before_bar
        .split_whitespace()
        .last()?
        .strip_suffix('%')?
        .parse()
        .ok()?;
    (percent <= 100).then_some(percent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn next_event(receiver: &Receiver<Event>) -> Event {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            match receiver.try_recv() {
                Ok(event) => return event,
                Err(async_channel::TryRecvError::Empty) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(20));
                }
                Err(error) => panic!("Transfer worker did not deliver an event: {error}"),
            }
        }
    }

    fn finish(receiver: &Receiver<Event>) -> Result<Outcome> {
        loop {
            if let Event::Finished(result) = next_event(receiver) {
                return result;
            }
        }
    }

    #[test]
    fn accepts_plain_codes_and_ip_addresses_only() {
        assert!(parse_code(&new_code()).is_ok());
        assert_eq!(
            parse_code(" 1234-invite-code ").unwrap(),
            "1234-invite-code"
        );
        assert!(parse_code("croc-store-v1.a.b").is_err());
        assert!(parse_code("https://getcroc.com/?code=anything").is_err());
        assert_eq!(parse_address("192.168.1.2").unwrap().unwrap().port(), 9009);
        assert_eq!(parse_address("[::1]:9010").unwrap().unwrap().port(), 9010);
        assert!(parse_address("127.0.0.1:0").is_err());
        assert!(parse_address("example.org").is_err());
    }

    #[test]
    fn reports_the_overall_percent() {
        assert_eq!(progress_percent("2/3  55% photo  71% |████|"), Some(71));
        assert_eq!(progress_percent("photo 300% |"), None);
        assert_eq!(progress_percent("waiting for sender..."), None);
    }

    #[test]
    fn reports_the_selected_route_and_follows_tailcat_path_changes() {
        let output = concat!(
            "[debug]\t09:00:00 tailcat_negotiation.go:339: Tailcat transport: path=derp\n",
            "[debug]\t09:00:00 staged_transport.go:289: selected staged Tailcat data transport\n",
            "Sending (->203.0.113.2)\n",
            "[debug]\t09:00:01 tailcat_negotiation.go:339: Tailcat transport: path=direct\n",
            "[debug]\t09:00:02 tailcat_negotiation.go:339: Tailcat transport: path=derp\n",
            "[debug]\t09:00:03 croc.go:769: resetting transfer state for reconnect attempt 1\n",
            "[debug]\t09:00:04 tailcat_negotiation.go:339: Tailcat transport: path=direct\n",
            "[debug]\t09:00:04 croc.go:3036: connected to 1.getcroc.com:9010\n",
            "Sending (->203.0.113.2)\n",
            "opening transfer channels...[debug]\t09:00:04 staged_transport.go:311: selected staged croc relay data transport\n",
        );
        let (events, receiver) = async_channel::unbounded();
        watch_output(
            output.as_bytes(),
            "test-code",
            Network::AcrossNetworks,
            &events,
        );
        let routes: Vec<_> = std::iter::from_fn(|| receiver.try_recv().ok())
            .filter_map(|event| match event {
                Event::RouteChanged(route) => Some(route),
                _ => None,
            })
            .collect();
        assert_eq!(
            routes,
            [
                Route::Derp,
                Route::Direct,
                Route::Derp,
                Route::Unknown,
                Route::CrocRelay
            ]
        );

        let mut tracker = RouteTracker::default();
        tracker.observe("Receiving (192.0.2.1<-203.0.113.2)");
        assert_eq!(tracker.route(Network::AcrossNetworks), Route::Direct);

        let mut tracker = RouteTracker::default();
        tracker.observe("[debug]\t09:00:00 croc.go:3036: connected to 127.0.0.1:9010");
        tracker.observe(
            "[debug]\t09:00:00 tailcat_negotiation.go:208: selected croc relay data transport",
        );
        tracker.observe("Sending (->192.168.1.2)");
        assert_eq!(tracker.route(Network::AcrossNetworks), Route::Direct);
    }

    #[test]
    #[ignore = "requires croc 11.6.7+ on PATH and loopback TCP ports 9009–9013"]
    fn sends_files_and_directories_and_can_cancel() {
        let workspace = tempfile::tempdir().unwrap();
        let source = workspace.path().join("source");
        let folder = source.join("a folder");
        let destination = workspace.path().join("destination");
        fs::create_dir_all(folder.join("nested")).unwrap();
        fs::create_dir_all(folder.join("empty")).unwrap();
        fs::create_dir(&destination).unwrap();
        fs::write(folder.join("nested/photo.bin"), [0, 255, 6, 1]).unwrap();
        fs::write(source.join("notes.txt"), "hello").unwrap();
        fs::write(destination.join("notes.txt"), "existing").unwrap();
        let paths = vec![folder, source.join("notes.txt")];

        let code = new_code();
        let (_sending, sent) =
            Job::start(Request::Send(paths.clone()), Network::Local, code.clone()).unwrap();
        match next_event(&sent) {
            Event::ReadyToShare => {}
            Event::Finished(result) => panic!("Sender failed to start: {:?}", result.err()),
            _ => panic!("Expected sender readiness"),
        }
        // croc prints the invitation just before opening its listener.
        thread::sleep(Duration::from_millis(800));
        let (_receiving, received) = Job::start(
            Request::Receive {
                destination: destination.clone(),
                address: Some("127.0.0.1:9009".parse().unwrap()),
            },
            Network::Local,
            code,
        )
        .unwrap();
        let mut route = None;
        let saved = loop {
            match next_event(&received) {
                Event::RouteChanged(next) => route = Some(next),
                Event::Finished(result) => {
                    let Outcome::Received(saved) = result.unwrap() else {
                        panic!("Expected files to be received");
                    };
                    break saved;
                }
                _ => {}
            }
        };
        assert_eq!(route, Some(Route::Direct));
        assert!(matches!(finish(&sent).unwrap(), Outcome::Sent));
        assert_eq!(fs::read(saved.join("notes.txt")).unwrap(), b"hello");
        assert_eq!(
            fs::read(saved.join("a folder/nested/photo.bin")).unwrap(),
            [0, 255, 6, 1]
        );
        assert!(saved.join("a folder/empty").is_dir());
        assert_eq!(
            fs::read(destination.join("notes.txt")).unwrap(),
            b"existing"
        );

        let (sender, events) =
            Job::start(Request::Send(paths), Network::Local, new_code()).unwrap();
        assert!(matches!(next_event(&events), Event::ReadyToShare));
        sender.cancel();
        assert!(matches!(finish(&events).unwrap(), Outcome::Cancelled));
    }
}

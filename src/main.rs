#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod theme;
mod transfer;
mod widgets;

use std::path::PathBuf;

use gpui::{
    App, Bounds, ClipboardItem, Context, Entity, ExternalPaths, FocusHandle, FontWeight,
    IntoElement, MouseButton, PathPromptOptions, SharedString, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, relative, rgb, size,
};
use theme::Palette;
use transfer::{Event, Job, Network, Outcome, Request, Route};
use widgets::{Button, InputState};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Send,
    Receive,
}

#[derive(Clone, Copy)]
enum Picker {
    Files,
    Folders,
    Destination,
}

enum Status {
    Idle,
    Preparing,
    Connecting,
    Transferring(Option<u8>),
    Cancelling,
    Sent,
    Received(PathBuf),
    Cancelled,
    Error(String),
}

struct Neko {
    focus: FocusHandle,
    mode: Mode,
    network: Network,
    route: Route,
    paths: Vec<PathBuf>,
    destination: Option<PathBuf>,
    code_input: Entity<InputState>,
    address_input: Entity<InputState>,
    send_code: Option<String>,
    show_address: bool,
    copied: bool,
    picking: bool,
    job: Option<Job>,
    status: Status,
    palette: Palette,
}

impl Neko {
    fn new(window: &mut Window, palette: Palette, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        let code_input = cx.new(|cx| InputState::new("Paste or type the sender’s code", cx));
        let address_input = cx.new(|cx| InputState::new("192.168.1.10 or 192.168.1.10:9009", cx));
        cx.observe(&code_input, |_, _, cx| cx.notify()).detach();
        cx.observe(&address_input, |_, _, cx| cx.notify()).detach();

        Self {
            focus,
            mode: Mode::Send,
            network: Network::Local,
            route: Route::Unknown,
            paths: Vec::new(),
            destination: dirs::download_dir().filter(|path| path.is_dir()),
            code_input,
            address_input,
            send_code: None,
            show_address: false,
            copied: false,
            picking: false,
            job: None,
            status: Status::Idle,
            palette,
        }
    }

    fn switch(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if self.job.is_none() && !self.picking && self.mode != mode {
            self.mode = mode;
            self.status = Status::Idle;
            self.send_code = None;
            cx.notify();
        }
    }

    fn add_paths(&mut self, paths: Vec<PathBuf>) {
        for path in paths {
            if !self.paths.contains(&path) {
                self.paths.push(path);
            }
        }
        self.status = Status::Idle;
    }

    fn choose(&mut self, picker: Picker, cx: &mut Context<Self>) {
        if self.job.is_some() || self.picking {
            return;
        }
        self.picking = true;
        let pending = cx.prompt_for_paths(PathPromptOptions {
            files: matches!(picker, Picker::Files),
            directories: !matches!(picker, Picker::Files),
            multiple: !matches!(picker, Picker::Destination),
            prompt: Some(
                match picker {
                    Picker::Files => "Add files",
                    Picker::Folders => "Add folders",
                    Picker::Destination => "Choose destination",
                }
                .into(),
            ),
        });

        cx.spawn(async move |view, cx| {
            let selection = pending.await;
            let _ = view.update(cx, |this, cx| {
                this.picking = false;
                match selection {
                    Ok(Ok(Some(paths))) if matches!(picker, Picker::Destination) => {
                        if let Some(path) = paths.into_iter().next() {
                            this.destination = Some(path);
                            this.status = Status::Idle;
                        }
                    }
                    Ok(Ok(Some(paths))) => this.add_paths(paths),
                    Ok(Err(error)) => {
                        this.status =
                            Status::Error(format!("Could not open the file picker. {error}"));
                    }
                    Ok(Ok(None)) | Err(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.job.is_some() || self.picking {
            return;
        }

        let prepared = match self.mode {
            Mode::Send if self.paths.is_empty() => return,
            Mode::Send => Ok((Request::Send(self.paths.clone()), transfer::new_code())),
            Mode::Receive => self.receive_request(cx),
        };

        match prepared.and_then(|(request, code)| {
            let (job, events) = Job::start(request, self.network, code.clone())?;
            Ok((job, events, code))
        }) {
            Ok((job, events, code)) => {
                self.job = Some(job);
                self.route = Route::Unknown;
                self.send_code = (self.mode == Mode::Send).then_some(code);
                self.copied = false;
                self.status = if self.mode == Mode::Send {
                    Status::Preparing
                } else {
                    Status::Connecting
                };

                cx.spawn(async move |view, cx| {
                    while let Ok(event) = events.recv().await {
                        if view
                            .update(cx, |this, cx| this.on_event(event, cx))
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .detach();
            }
            Err(error) => self.status = Status::Error(error.to_string()),
        }
        cx.notify();
    }

    fn receive_request(&self, cx: &App) -> anyhow::Result<(Request, String)> {
        let code = transfer::parse_code(self.code_input.read(cx).value())?;
        let destination = self
            .destination
            .clone()
            .ok_or_else(|| anyhow::anyhow!("Choose a destination folder."))?;
        let address = if self.network == Network::Local && self.show_address {
            transfer::parse_address(self.address_input.read(cx).value())?
        } else {
            None
        };
        Ok((
            Request::Receive {
                destination,
                address,
            },
            code,
        ))
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::ReadyToShare if matches!(self.status, Status::Preparing) => {
                self.status = Status::Connecting;
            }
            Event::Connected if !matches!(self.status, Status::Cancelling) => {
                self.status = Status::Transferring(None);
            }
            Event::Progress(percent) if !matches!(self.status, Status::Cancelling) => {
                self.status = Status::Transferring(Some(percent));
            }
            Event::RouteChanged(route) => self.route = route,
            Event::Finished(result) => {
                self.job = None;
                self.send_code = None;
                self.status = match result {
                    Ok(Outcome::Sent) => Status::Sent,
                    Ok(Outcome::Received(path)) => Status::Received(path),
                    Ok(Outcome::Cancelled) => Status::Cancelled,
                    Err(error) => Status::Error(format!("{error:#}")),
                };
            }
            _ => {}
        }
        cx.notify();
    }

    fn send_form(&self, cx: &Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let busy = self.job.is_some();
        let count = match self.paths.len() {
            1 => "1 item".to_string(),
            n => format!("{n} items"),
        };
        let add_files = Button::new("add-files")
            .label("Add files")
            .disabled(busy || self.picking)
            .on_click(cx.listener(|this, _, _, cx| this.choose(Picker::Files, cx)));
        let add_folders = Button::new("add-folders")
            .label("Add folders")
            .disabled(busy || self.picking)
            .on_click(cx.listener(|this, _, _, cx| this.choose(Picker::Folders, cx)));

        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Files to send"),
                    )
                    .child(div().text_sm().text_color(palette.muted).child(count)),
            )
            .child(
                div()
                    .id("drop-zone")
                    .flex()
                    .flex_col()
                    .min_h(px(74.))
                    .border_1()
                    .border_color(palette.border)
                    .rounded(palette.radius)
                    .bg(palette.inset)
                    .overflow_hidden()
                    .when(!busy, |zone| {
                        zone.drag_over::<ExternalPaths>(move |zone, _, _, _| {
                            zone.border_color(palette.accent)
                                .bg(palette.accent.opacity(0.10))
                        })
                        .on_drop(cx.listener(
                            |this, paths: &ExternalPaths, _, cx| {
                                if this.job.is_none() && !this.picking {
                                    this.add_paths(paths.paths().to_vec());
                                    cx.notify();
                                }
                            },
                        ))
                    })
                    .when(self.paths.is_empty(), |zone| {
                        zone.flex_1()
                            .items_center()
                            .justify_center()
                            .gap_2()
                            .p_2()
                            .child(
                                div()
                                    .size(px(23.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(palette.accent.opacity(0.14))
                                    .rounded(palette.radius)
                                    .text_xl()
                                    .text_color(palette.accent)
                                    .child("+"),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("Drop files or folders"),
                            )
                    })
                    .when(!self.paths.is_empty(), |zone| {
                        zone.child(
                            div()
                                .id("selected-files")
                                .max_h(px(126.))
                                .overflow_y_scroll()
                                .children(self.paths.iter().enumerate().map(|(index, path)| {
                                    let name = path
                                        .file_name()
                                        .unwrap_or(path.as_os_str())
                                        .to_string_lossy()
                                        .into_owned();
                                    let path_text = path.display().to_string();
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .px_4()
                                        .py_2()
                                        .when(index > 0, |row| {
                                            row.border_t_1().border_color(palette.border)
                                        })
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_1()
                                                .flex_1()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_sm()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(name),
                                                )
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_xs()
                                                        .text_color(palette.muted)
                                                        .child(path_text),
                                                ),
                                        )
                                        .child(
                                            Button::new(("remove", index))
                                                .ghost()
                                                .small()
                                                .label("Remove")
                                                .disabled(busy || self.picking)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if this.job.is_none()
                                                        && index < this.paths.len()
                                                    {
                                                        this.paths.remove(index);
                                                        this.status = Status::Idle;
                                                        cx.notify();
                                                    }
                                                })),
                                        )
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .flex_wrap()
                    .child(add_files)
                    .child(add_folders),
            )
    }

    fn receive_form(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let busy = self.job.is_some();
        let destination = self.destination.as_ref().map_or_else(
            || "Choose where received files will go".to_owned(),
            |path| path.display().to_string(),
        );

        div().flex().flex_col().gap_2()
            .child(div().flex().flex_col().gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Transfer code"))
                .child(InputState::element(&self.code_input, busy, window, cx)))
            .child(div().flex().flex_col().gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Save to"))
                .child(div().flex().items_center().gap_3().p_2().pl_3()
                    .border_1().border_color(palette.border).rounded(palette.radius).bg(palette.inset)
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(destination))
                    .child(Button::new("destination").small().label("Choose folder")
                        .disabled(busy || self.picking)
                        .on_click(cx.listener(|this, _, _, cx| this.choose(Picker::Destination, cx))))))
            .when(self.network == Network::Local, |form| form.child(div().flex().flex_col().gap_2()
                .child(if self.show_address {
                    div().flex().items_center().justify_between()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("Sender address"))
                        .child(Button::new("hide-address").ghost().small().label("Use discovery")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_address = false;
                                cx.notify();
                            })))
                } else {
                    div().flex().child(Button::new("show-address").ghost().small().label("Use a sender IP address")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_address = true;
                            this.address_input.update(cx, |input, cx| input.focus(window, cx));
                            cx.notify();
                        })))
                })
                .when(self.show_address, |field| field
                    .child(InputState::element(&self.address_input, busy, window, cx))
                    .child(div().text_sm().text_color(palette.muted)
                        .child("Use a reachable IP address if discovery fails. The default port is 9009.")))))
    }

    fn transfer_status(&self, cx: &Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let (title, detail, color) = match &self.status {
            Status::Idle => ("", None, palette.muted),
            Status::Preparing => ("Preparing files", None, palette.accent),
            Status::Connecting if self.mode == Mode::Send => (
                "Waiting for receiver",
                Some(
                    if self.network == Network::AcrossNetworks {
                        "Share this code privately. Ask the receiver to select Across networks."
                    } else {
                        "Share this code privately. Ask the receiver to select Local only."
                    }
                    .to_string(),
                ),
                palette.accent,
            ),
            Status::Connecting => ("Looking for sender", None, palette.accent),
            Status::Transferring(_) => ("Transferring files", None, palette.accent),
            Status::Cancelling => ("Cancelling transfer", None, palette.muted),
            Status::Sent => ("Files sent", None, palette.success),
            Status::Received(folder) => (
                "Files received",
                Some(folder.display().to_string()),
                palette.success,
            ),
            Status::Cancelled => ("Transfer cancelled", None, palette.muted),
            Status::Error(error) => (
                "Transfer couldn’t start or finish",
                Some(error.clone()),
                palette.danger,
            ),
        };

        div()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded(palette.radius)
            .border_1()
            .border_color(palette.border)
            .bg(palette.inset)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().size(px(6.)).rounded_full().bg(color))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color)
                            .child(title),
                    )
                    .when(matches!(self.status, Status::Transferring(_)), |row| {
                        row.child(
                            div()
                                .ml_auto()
                                .text_xs()
                                .text_color(palette.muted)
                                .child(self.route.label()),
                        )
                    })
                    .when(
                        matches!(self.status, Status::Sent | Status::Received(_))
                            && self.route != Route::Unknown,
                        |row| {
                            row.child(
                                div()
                                    .ml_auto()
                                    .text_xs()
                                    .text_color(palette.muted)
                                    .child(format!("Last route: {}", self.route.label())),
                            )
                        },
                    ),
            )
            .when_some(detail, |row, detail| {
                row.child(div().text_sm().text_color(palette.muted).child(detail))
            })
            .when_some(
                self.send_code
                    .as_ref()
                    .filter(|_| !matches!(self.status, Status::Preparing)),
                |row, code| {
                    row.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .p_2()
                            .pl_3()
                            .border_1()
                            .border_color(palette.border)
                            .rounded(palette.radius)
                            .bg(palette.background)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family("DejaVu Sans Mono")
                                    .text_sm()
                                    .child(SharedString::from(code.clone())),
                            )
                            .child(
                                Button::new("copy-code")
                                    .small()
                                    .label(if self.copied { "Copied" } else { "Copy code" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(code) = &this.send_code {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                code.clone(),
                                            ));
                                            this.copied = true;
                                            cx.notify();
                                        }
                                    })),
                            ),
                    )
                },
            )
            .when(matches!(self.status, Status::Received(_)), |row| {
                row.child(
                    div().child(
                        Button::new("open-folder")
                            .small()
                            .label("Open folder")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Status::Received(folder) = &this.status {
                                    cx.open_with_system(folder);
                                }
                            })),
                    ),
                )
            })
            .when_some(
                match self.status {
                    Status::Transferring(percent) => percent,
                    _ => None,
                },
                |row, percent| {
                    row.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .h(px(5.))
                                    .bg(palette.border)
                                    .rounded_full()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(f32::from(percent) / 100.))
                                            .bg(palette.accent)
                                            .rounded_full(),
                                    ),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(palette.muted)
                                    .child(format!("{percent}%")),
                            ),
                    )
                },
            )
    }
}

impl Render for Neko {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let busy = self.job.is_some();
        let send = self.mode == Mode::Send;
        let modes = [
            ("send-tab", "Send", Mode::Send),
            ("receive-tab", "Receive", Mode::Receive),
        ];
        let networks = [
            ("local-network", "Local only", Network::Local),
            (
                "across-networks",
                "Across networks",
                Network::AcrossNetworks,
            ),
        ];
        let body = div()
            .w_full()
            .max_w(px(440.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(23.))
                            .line_height(px(30.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("File transfer"),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .text_color(palette.muted)
                            .child(match self.network {
                                Network::Local => "Transfer without a public relay.",
                                Network::AcrossNetworks => {
                                    "Tries a direct connection. May use a public relay."
                                }
                            }),
                    ),
            )
            .when(!busy, |body| {
                body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .child(div().text_color(palette.muted).mr_1().child("Network"))
                        .children(networks.map(|(id, label, network)| {
                            Button::new(id)
                                .small()
                                .label(label)
                                .when(network == self.network, |button| button.primary())
                                .disabled(self.picking)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.network != network
                                        && this.job.is_none()
                                        && !this.picking
                                    {
                                        this.network = network;
                                        this.status = Status::Idle;
                                        cx.notify();
                                    }
                                }))
                        })),
                )
            })
            .child(
                div()
                    .flex()
                    .gap(px(5.))
                    .children(modes.map(|(id, title, mode)| {
                        let selected = mode == self.mode;
                        div().flex_1().min_w_0().child(
                            Button::new(id)
                                .w_full()
                                .label(title)
                                .when(selected, |button| button.primary())
                                .disabled((busy || self.picking) && !selected)
                                .on_click(cx.listener(move |this, _, _, cx| this.switch(mode, cx))),
                        )
                    })),
            )
            .when(!matches!(self.status, Status::Idle), |body| {
                body.child(self.transfer_status(cx))
            })
            .when(!busy && send, |body| body.child(self.send_form(cx)))
            .when(!busy && !send, |body| {
                body.child(self.receive_form(window, cx))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .flex_wrap()
                    .child(if busy {
                        Button::new("cancel-transfer")
                            .label("Cancel transfer")
                            .disabled(matches!(self.status, Status::Cancelling))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(job) = &this.job {
                                    job.cancel();
                                    this.status = Status::Cancelling;
                                    this.send_code = None;
                                    cx.notify();
                                }
                            }))
                    } else {
                        Button::new("start-transfer")
                            .primary()
                            .label(if send {
                                "Start sending"
                            } else {
                                "Receive files"
                            })
                            .disabled(self.picking || (send && self.paths.is_empty()))
                            .on_click(cx.listener(|this, _, _, cx| this.start(cx)))
                    }),
            );

        div()
            .id("neko")
            .track_focus(&self.focus)
            .on_key_down(|event, window, cx| {
                if event.keystroke.key == "tab" {
                    if event.keystroke.modifiers.shift {
                        window.focus_prev(cx);
                    } else {
                        window.focus_next(cx);
                    }
                    cx.stop_propagation();
                }
            })
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.background)
            .text_color(palette.text)
            .text_size(px(13.))
            .when(cfg!(target_os = "linux"), |view| {
                view.child(self.titlebar(cx))
            })
            .child(
                div()
                    .id("transfer-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(17.))
                    .pb(px(17.))
                    .when(!cfg!(target_os = "linux"), |body| body.pt(px(17.)))
                    .child(body),
            )
    }
}

impl Neko {
    fn titlebar(&self, cx: &Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .px(px(17.))
            .py(px(12.))
            .gap(px(5.))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
                    .text_size(px(12.))
                    .text_color(palette.muted)
                    .child(
                        div()
                            .size(px(20.))
                            .rounded(px(7.))
                            .bg(rgb(0x424651))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(rgb(0xd8dcf0))
                            .font_weight(FontWeight::BOLD)
                            .child("↔"),
                    )
                    .child("Neko"),
            )
            .child(
                self.chrome_button("minimize", "−")
                    .on_click(|_, window, _| window.minimize_window()),
            )
            .child(
                self.chrome_button("close", "×")
                    .on_click(cx.listener(|this, _, window, cx| {
                        if close_allowed(this.job.is_some(), window, cx) {
                            window.remove_window();
                        }
                    })),
            )
    }

    fn chrome_button(&self, id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
        let palette = self.palette;
        div()
            .id(id)
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .size(px(23.))
            .rounded(px(7.))
            .text_color(palette.muted)
            .hover(move |button| button.bg(palette.hover))
            .child(label)
    }
}

fn close_allowed(busy: bool, window: &mut Window, cx: &mut App) -> bool {
    if busy {
        drop(window.prompt(
            gpui::PromptLevel::Info,
            "A transfer is running",
            Some("Cancel the transfer or let it finish before closing Neko."),
            &["OK"],
            cx,
        ));
    }
    !busy
}

fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--check-backend")) {
        if let Err(error) = transfer::check_backend() {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
        return;
    }

    let palette = Palette::default();
    gpui_platform::application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(
            None,
            size(
                px(440.),
                px(if cfg!(target_os = "linux") {
                    412.
                } else {
                    452.
                }),
            ),
            cx,
        );
        let result = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                #[cfg(target_os = "linux")]
                is_resizable: false,
                #[cfg(not(target_os = "linux"))]
                window_min_size: Some(size(px(360.), px(400.))),
                app_id: Some("neko".into()),
                titlebar: Some(TitlebarOptions {
                    title: Some("Neko".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                window.set_window_title("Neko");
                let view = cx.new(|cx| Neko::new(window, palette, cx));
                let weak = view.downgrade();
                window.on_window_should_close(cx, move |window, cx| {
                    let active = weak
                        .read_with(cx, |view, _| view.job.is_some())
                        .unwrap_or(false);
                    close_allowed(active, window, cx)
                });
                view
            },
        );
        if let Err(error) = result {
            eprintln!("Could not open Neko: {error:#}");
            cx.quit();
        } else {
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
        }
    });
}

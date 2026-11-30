# Neko

Neko is a Rust and GPUI desktop app for sending files and folders between computers using encrypted croc transfers. Both peers can use Neko or the native croc CLI. A Tailscale account or client is unnecessary.

![Neko's Send screen](docs/neko.png)

The compact Linux window uses [Saiki](https://github.com/pruven/saiki) as its reference. It includes a draggable title bar and publishes fixed 440 × 412 size hints so Hyprland can open it as a floating window.

## Run on Linux

Install [croc](https://github.com/schollz/croc/releases) 11.6.7 or a newer 11.x release and put its executable on your `PATH`. Install a recent stable Rust toolchain and the system libraries for GPUI. On Arch or Omarchy, the app uses Vulkan, Wayland or X11, Fontconfig, libxkbcommon, and a desktop file chooser portal.

```sh
cargo run --locked
```

To add Neko to your Linux launcher, build the binary and install the desktop entry and icon. These commands use the standard per-user directories.

```sh
cargo build --locked --release
install -Dm755 target/release/neko ~/.local/bin/neko
install -Dm644 packaging/neko.desktop ~/.local/share/applications/neko.desktop
install -Dm644 packaging/neko.svg ~/.local/share/icons/hicolor/scalable/apps/neko.svg
```

The launcher session needs `~/.local/bin` on its `PATH`.

## Send and receive

1. Open Neko on both PCs. Select the same network mode on each PC.
2. In **Send**, drop files or folders into Neko, or choose them with **Add files** and **Add folders**.
3. Select **Start sending** and copy the code. Share it privately with the recipient and keep Neko open.
4. On the receiving PC, open **Receive**, paste the code, choose the destination, and select **Receive files**.
5. Open the new transfer folder from the success message. Each transfer gets its own folder so existing files in the destination stay in place.

**Local only** is the default and works without a public relay. If discovery is blocked, select **Use a sender IP address** on the receiving PC and enter the sender's reachable IP. The receiver defaults to TCP port 9009, and croc normally uses TCP ports 9009–9013. If those ports are occupied, croc may choose later ports.

**Across networks** uses croc's [automatic internet transport](https://github.com/schollz/croc/blob/v11.6.7/README.md#data-transport-selection). A public relay helps the peers connect. Compatible clients attempt a direct Tailcat connection for large transfers, with DERP or croc relaying available as a fallback. During a transfer, Neko shows **Direct**, **Relayed via DERP**, **Relayed via croc**, or **Route unconfirmed** based on the file data path reported by croc. The success message shows the last confirmed route available at completion.

Neko streams files through croc and adds no file-size limit. For a 50 GB transfer, the recipient needs enough free disk space and both PCs need to stay online. A public relay can limit throughput. If croc exhausts its automatic reconnect attempts, Neko cleans up the incomplete receive folder and the next attempt starts fresh.

A recipient using the native croc CLI on Linux or macOS can receive an **Across networks** transfer with the following command. For a **Local only** transfer, add `--local`.

```sh
CROC_SECRET='paste-the-code-here' croc --no-update-check
```

## Verification

```sh
cargo test --locked
cargo test --locked sends_files_and_directories_and_can_cancel -- --ignored
```

The integration test starts two actual croc processes on loopback. It checks file contents, nested and empty directories, preservation of an existing destination file, and cancellation.

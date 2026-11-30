This is the Linux backend from the crates.io release of
`gpui-linux-gpui-unofficial` 1.29.3 under the included Apache 2.0 license.

Neko uses [Saiki's patch](https://github.com/pruven/saiki) to
`src/linux/wayland/window.rs`. Non-resizable Wayland toplevels publish matching
minimum and maximum dimensions before mapping, which lets tiling compositors
such as Hyprland open the controls as a floating window. The patch is covered
by the included Saiki MIT license. Remove it when the pinned GPUI release
supports these size hints.

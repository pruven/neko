use gpui::{Hsla, Pixels, px, rgb, rgba};

#[derive(Clone, Copy)]
pub struct Palette {
    pub background: Hsla,
    pub inset: Hsla,
    pub button: Hsla,
    pub hover: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
    pub danger: Hsla,
    pub success: Hsla,
    pub radius: Pixels,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            background: rgb(0x262626).into(),
            inset: rgb(0x2e2e2f).into(),
            button: rgb(0x353536).into(),
            hover: rgb(0x404041).into(),
            border: rgba(0xffffff17).into(),
            text: rgb(0xf7f7f7).into(),
            muted: rgb(0xb1b1b5).into(),
            accent: rgb(0xe2e2e5).into(),
            on_accent: rgb(0x222224).into(),
            danger: rgb(0xffa4a7).into(),
            success: rgb(0xaadd9d).into(),
            radius: px(9.),
        }
    }
}

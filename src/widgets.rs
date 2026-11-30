use std::ops::Range;

use gpui::{
    App, ClickEvent, ClipboardItem, Context, CursorStyle, Div, ElementId, Entity, FocusHandle,
    FontWeight, IntoElement, KeyDownEvent, RenderOnce, SharedString, Stateful, Window, div,
    prelude::*, px, rgb,
};

use crate::theme::Palette;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    kind: ButtonKind,
    disabled: bool,
    small: bool,
    wide: bool,
    click: Option<ClickHandler>,
}

#[derive(Clone, Copy)]
enum ButtonKind {
    Primary,
    Secondary,
    Quiet,
}

impl Button {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            label: "".into(),
            kind: ButtonKind::Secondary,
            disabled: false,
            small: false,
            wide: false,
            click: None,
        }
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = label.into();
        self
    }

    pub fn primary(mut self) -> Self {
        self.kind = ButtonKind::Primary;
        self
    }

    pub fn ghost(mut self) -> Self {
        self.kind = ButtonKind::Quiet;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }

    pub fn w_full(mut self) -> Self {
        self.wide = true;
        self
    }

    pub fn on_click(
        mut self,
        click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.click = Some(Box::new(click));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let p = Palette::default();
        let (background, foreground, border, hover) = match self.kind {
            ButtonKind::Primary => (p.accent, p.on_accent, p.border, rgb(0xf5f5f5).into()),
            ButtonKind::Secondary => (p.button, p.text, p.border, p.hover),
            ButtonKind::Quiet => (
                gpui::transparent_black(),
                p.muted,
                gpui::transparent_black(),
                p.hover,
            ),
        };
        div()
            .id(self.id)
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .h(px(if self.small { 26. } else { 32. }))
            .px(px(if self.small { 9. } else { 12. }))
            .when(self.wide, |button| button.w_full())
            .rounded(p.radius)
            .border_1()
            .border_color(border)
            .bg(if self.disabled { p.inset } else { background })
            .text_color(if self.disabled {
                p.muted.opacity(0.58)
            } else {
                foreground
            })
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .when_some(self.click.filter(|_| !self.disabled), |button, click| {
                button
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .hover(move |style| style.bg(hover))
                    .focus_visible(move |style| style.border_color(p.muted))
                    .on_click(move |event, window, cx| click(event, window, cx))
            })
            .child(self.label)
    }
}

pub struct InputState {
    focus: FocusHandle,
    placeholder: &'static str,
    value: String,
    caret: usize,
    anchor: usize,
}

impl InputState {
    pub fn new(placeholder: &'static str, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            placeholder,
            value: String::new(),
            caret: 0,
            anchor: 0,
        }
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    fn selection(&self) -> Range<usize> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }

    fn replace(&mut self, range: Range<usize>, text: &str) {
        // These fields accept ASCII codes and IP addresses, keeping byte and caret offsets equal.
        let available = 128 - (self.value.len() - range.len());
        let text: String = text
            .bytes()
            .filter(|byte| byte.is_ascii_graphic())
            .take(available)
            .map(char::from)
            .collect();
        self.caret = range.start + text.len();
        self.value.replace_range(range, &text);
        self.anchor = self.caret;
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let selection = self.selection();
        if key.modifiers.secondary(cx) {
            match key.key.as_str() {
                "a" => {
                    self.anchor = 0;
                    self.caret = self.value.len();
                }
                "c" | "x" if !selection.is_empty() => {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        self.value[selection.clone()].to_owned(),
                    ));
                    if key.key == "x" {
                        self.replace(selection, "");
                    }
                }
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.replace(selection, text.trim());
                    }
                }
                _ => return,
            }
        } else {
            let next = match key.key.as_str() {
                "left" => Some(if key.modifiers.shift || selection.is_empty() {
                    self.caret.saturating_sub(1)
                } else {
                    selection.start
                }),
                "right" => Some(if key.modifiers.shift || selection.is_empty() {
                    (self.caret + 1).min(self.value.len())
                } else {
                    selection.end
                }),
                "home" => Some(0),
                "end" => Some(self.value.len()),
                _ => None,
            };
            if let Some(next) = next {
                self.caret = next;
                if !key.modifiers.shift {
                    self.anchor = next;
                }
            } else {
                match key.key.as_str() {
                    "backspace" if selection.is_empty() => {
                        self.replace(self.caret.saturating_sub(1)..self.caret, "")
                    }
                    "delete" if selection.is_empty() => {
                        self.replace(self.caret..(self.caret + 1).min(self.value.len()), "")
                    }
                    "backspace" | "delete" => self.replace(selection, ""),
                    _ => {
                        let Some(text) = key
                            .key_char
                            .as_deref()
                            .filter(|s| s.bytes().all(|byte| byte.is_ascii_graphic()))
                        else {
                            return;
                        };
                        self.replace(selection, text);
                    }
                }
            }
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    pub fn element(
        entity: &Entity<Self>,
        disabled: bool,
        window: &Window,
        cx: &App,
    ) -> Stateful<Div> {
        let input = entity.read(cx);
        let focus = input.focus.clone();
        let focused = !disabled && focus.is_focused(window);
        let p = Palette::default();
        let selection = input.selection();
        let text = &input.value;
        let start = input.caret.saturating_sub(40);
        let end = text.len().min(start + 44);
        let marked_start = selection.start.clamp(start, end);
        let marked_end = selection.end.clamp(start, end);
        let field = div()
            .id(input.placeholder)
            .h(px(32.))
            .px(px(10.))
            .flex()
            .items_center()
            .overflow_hidden()
            .rounded(p.radius)
            .border_1()
            .border_color(p.border)
            .bg(p.inset)
            .when(!disabled, |field| {
                let entity = entity.downgrade();
                let on_click = entity.clone();
                field
                    .track_focus(&focus)
                    .cursor(CursorStyle::IBeam)
                    .focus(move |style| style.border_color(p.muted))
                    .on_click(move |_, window, cx| {
                        let _ = on_click.update(cx, |input, cx| {
                            input.caret = input.value.len();
                            input.anchor = input.caret;
                            input.focus(window, cx);
                            cx.notify();
                        });
                    })
                    .on_key_down(move |event, window, cx| {
                        if focus.is_focused(window) {
                            let _ =
                                entity.update(cx, |input, cx| input.key_down(event, window, cx));
                        }
                    })
            });

        let caret = || div().w(px(1.)).h(px(14.)).bg(p.muted);
        if text.is_empty() {
            return field
                .text_color(p.muted)
                .when(focused, |field| field.child(caret()))
                .child(input.placeholder);
        }
        field
            .font_family("monospace")
            .child(text[start..marked_start].to_owned())
            .when(selection.is_empty() && focused, |field| {
                field.child(caret())
            })
            .child(
                div()
                    .when(focused, |segment| segment.bg(p.hover))
                    .child(text[marked_start..marked_end].to_owned()),
            )
            .child(text[marked_end..end].to_owned())
    }
}

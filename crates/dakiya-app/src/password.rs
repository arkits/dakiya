//! A password field. gpuikit's text input has no masked mode.

use gpui::prelude::*;
use gpui::{Context, EventEmitter, FocusHandle, Focusable, KeyDownEvent, SharedString, Window, div, px};
use gpuikit::input::bindings::Paste;

use crate::theme::PaletteExt;
use crate::ui::input_box;

pub struct PasswordField {
    value: String,
    placeholder: SharedString,
    focus: FocusHandle,
}

/// Enter was pressed.
pub struct Submitted;

impl EventEmitter<Submitted> for PasswordField {}

impl PasswordField {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self { value: String::new(), placeholder: "Password".into(), focus: cx.focus_handle().tab_stop(true) }
    }

    pub fn set_placeholder(&mut self, s: impl Into<SharedString>) {
        self.placeholder = s.into();
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn clear(&mut self) {
        self.value.clear();
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
            self.value.push_str(text.trim_end_matches(['\r', '\n']));
            cx.notify();
        }
    }

    fn key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let m = k.modifiers;
        match k.key.as_str() {
            "backspace" if m.platform || m.alt => self.value.clear(),
            "backspace" => {
                self.value.pop();
            }
            "enter" => cx.emit(Submitted),
            _ if m.platform || m.control => return,
            _ => match &k.key_char {
                Some(c) if !c.chars().any(char::is_control) => self.value.push_str(c),
                _ => return,
            },
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Focusable for PasswordField {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PasswordField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette();
        let focused = self.focus.is_focused(window);
        let empty = self.value.is_empty();
        // A fixed number of dots per character; the length is no secret here.
        let shown: SharedString = if empty { self.placeholder.clone() } else { "•".repeat(self.value.chars().count().min(48)).into() };
        let caret = || div().w(px(1.5)).h(px(16.)).flex_none().bg(p.accent);
        input_box(focused, p)
            .id("password")
            .track_focus(&self.focus)
            .key_context("Input")
            .on_action(cx.listener(Self::paste))
            .on_key_down(cx.listener(Self::key))
            .on_click(cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)))
            .text_color(if empty { p.dim } else { p.text })
            .cursor_text()
            .when(focused && empty, |d| d.child(caret()))
            .child(shown)
            .when(focused && !empty, |d| d.child(caret()))
    }
}

//! Small helpers shared by the views.

use chrono::{Datelike, Local, TimeZone};
use gpui::prelude::*;
use gpui::{App, Div, Entity, FocusHandle, Focusable, FontWeight, SharedString, Window, div, px};
use gpuikit::elements::input::input;
use gpuikit::input::InputState;

use crate::theme::{Palette, PaletteExt, alpha};

pub fn size(n: u64) -> String {
    match n {
        0..1_000 => format!("{n} B"),
        1_000..1_000_000 => format!("{:.0} KB", n as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", n as f64 / 1e6),
        _ => format!("{:.2} GB", n as f64 / 1e9),
    }
}

/// As short as is still clear: the time today, then the weekday, then the day.
pub fn short_date(ts: i64) -> String {
    let (Some(d), now) = (Local.timestamp_opt(ts, 0).single(), Local::now()) else { return String::new() };
    let days = (now.date_naive() - d.date_naive()).num_days();
    let format = match days {
        0 => "%H:%M",
        1..=6 => "%a",
        _ if d.year() == now.year() => "%-d %b",
        _ => "%-d %b %Y",
    };
    d.format(format).to_string()
}

pub fn long_date(ts: i64) -> String {
    Local.timestamp_opt(ts, 0).single().map(|d| d.format("%a %-d %b %Y, %H:%M").to_string()).unwrap_or_default()
}

/// Move the focus to the next or previous of `fields`.
pub fn cycle(fields: &[FocusHandle], back: bool, window: &mut Window, cx: &mut App) {
    let n = fields.len();
    if n == 0 {
        return;
    }
    let next = match fields.iter().position(|f| f.is_focused(window)) {
        Some(i) if back => (i + n - 1) % n,
        Some(i) => (i + 1) % n,
        None => 0,
    };
    window.focus(&fields[next], cx);
}

pub fn labelled(label: &'static str, control: impl IntoElement, p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(p.muted).child(label))
        .child(control)
}

/// The frame around a text input.
pub fn input_box(focused: bool, p: Palette) -> Div {
    div()
        .h(px(30.))
        .w_full()
        .px(px(8.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .border_1()
        .border_color(if focused { alpha(p.accent, 0.7) } else { p.line })
        .bg(p.raised)
        .overflow_hidden()
}

pub fn field(label: &'static str, state: &Entity<InputState>, hint: impl Into<SharedString>, window: &Window, cx: &App) -> Div {
    let p = cx.palette();
    let focused = state.focus_handle(cx).is_focused(window);
    labelled(label, input_box(focused, p).child(div().flex_1().min_w_0().child(input(state, cx).placeholder(hint))), p)
}

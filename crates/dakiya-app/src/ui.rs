//! Small helpers shared by the views.

use std::rc::Rc;
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, TimeZone};
use gpui::prelude::*;
use gpui::{
    Animation, AnimationElement, AnimationExt, App, Div, ElementId, Entity, FocusHandle, Focusable, FontWeight, Hsla, SharedString,
    Stateful, Window, div, px, relative,
};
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

/// A choice between a few options, all visible. `pick` gets the index.
pub fn segmented(
    id: &'static str,
    options: impl IntoIterator<Item = (impl Into<SharedString>, bool)>,
    p: Palette,
    pick: impl Fn(&usize, &mut Window, &mut App) + 'static,
) -> Div {
    let pick = Rc::new(pick);
    div().flex().p(px(2.)).gap(px(2.)).rounded(px(7.)).bg(p.hover).children(options.into_iter().enumerate().map(|(i, (label, on))| {
        let pick = pick.clone();
        div()
            .id((id, i))
            .flex_1()
            .h(px(24.))
            .px(px(10.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.))
            .text_size(px(12.5))
            .whitespace_nowrap()
            .cursor_pointer()
            .when(on, |d| d.bg(p.selected).font_weight(FontWeight::MEDIUM))
            .when(!on, |d| d.text_color(p.muted))
            .child(label.into())
            .on_click(move |_, window, cx| pick(&i, window, cx))
    }))
}

pub fn switch(id: impl Into<ElementId>, on: bool, p: Palette) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .w(px(38.))
        .h(px(22.))
        .p(px(2.))
        .flex()
        .when(on, |d| d.justify_end().bg(p.accent))
        .when(!on, |d| d.bg(alpha(p.text, 0.18)))
        .rounded_full()
        .cursor_pointer()
        .child(div().w(px(20.)).h(px(18.)).rounded_full().bg(gpui::white()).shadow_sm())
}

pub fn dot(color: Hsla) -> Div {
    div().size(px(8.)).flex_none().rounded_full().bg(color)
}

/// A few words on a tint of their own color.
pub fn tag(label: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .flex_none()
        .max_w(px(110.))
        .h(px(16.))
        .px(px(6.))
        .rounded(px(4.))
        .bg(alpha(color, 0.14))
        .text_size(px(10.5))
        .line_height(px(16.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .child(div().truncate().child(label.into()))
}

/// Color of a line in [`waiting`], by its position.
pub type Shade = dyn Fn(usize) -> Hsla;

/// Gray lines in place of what is still being fetched, with light running over
/// them. Shows nothing at first: most waits are too short to be worth a flash.
pub fn waiting(
    id: impl Into<ElementId>,
    since: Instant,
    p: Palette,
    cx: &App,
    build: impl Fn(Div, &Shade, Duration) -> Div + 'static,
) -> AnimationElement<Div> {
    let still = cx.reduce_motion();
    div().with_animation(id, Animation::new(Duration::from_millis(1600)).repeat(), move |d, delta| {
        let waited = since.elapsed();
        let shown = if still { 1. } else { ((waited.as_secs_f32() - 0.2) / 0.25).clamp(0., 1.) };
        let shade = move |line: usize| {
            let wave = (1. + ((delta - line as f32 * 0.07) * std::f32::consts::TAU).cos()) / 2.;
            alpha(p.text, shown * (0.05 + 0.06 * wave))
        };
        build(d, &shade, waited)
    })
}

/// One of those lines. `width` is a part of the whole.
pub fn line(width: f32, height: f32, color: Hsla) -> Div {
    div().w(relative(width)).h(px(height)).flex_none().rounded(px(height / 2.)).bg(color)
}

/// Settings that belong together, in a box.
pub fn group(rows: impl IntoIterator<Item = Div>, p: Palette) -> Div {
    div().flex().flex_col().rounded(px(10.)).bg(alpha(p.text, 0.035)).border_1().border_color(p.line).children(
        rows.into_iter().enumerate().map(|(i, row)| row.mx(px(12.)).py(px(9.)).when(i > 0, |d| d.border_t_1().border_color(p.line))),
    )
}

/// One setting: what it is on the left, the control on the right.
pub fn setting(label: impl Into<SharedString>, note: Option<&'static str>, control: impl IntoElement, p: Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(16.))
        .min_h(px(26.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(label.into())
                .children(note.map(|n| div().text_size(px(11.5)).line_height(px(16.)).text_color(p.muted).child(n))),
        )
        .child(control)
}

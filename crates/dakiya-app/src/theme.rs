//! Colors and shared pieces.
//!
//! The palette is neutral with one accent, the red of a post box (a *dakiya*
//! is a mail carrier). It marks what is new and the one main action.

use std::sync::Arc;

use dakiya_core::AccountColor;
use gpui::prelude::*;
use gpui::{App, Div, ElementId, FontWeight, Global, Hsla, SharedString, Stateful, Svg, WindowAppearance, div, px, rgb, rgba};
use gpuikit::elements::tooltip::tooltip;

#[derive(Clone, Copy)]
pub struct Palette {
    pub list: Hsla,
    pub page: Hsla,
    pub raised: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub line: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub dim: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub on_accent: Hsla,
    pub star: Hsla,
}

impl Global for Palette {}

fn light() -> Palette {
    Palette {
        list: rgb(0xfafaf9).into(),
        page: rgb(0xffffff).into(),
        raised: rgb(0xffffff).into(),
        hover: rgba(0x0000000a).into(),
        selected: rgba(0x00000014).into(),
        line: rgba(0x00000017).into(),
        text: rgb(0x1c1b1a).into(),
        muted: rgb(0x62605c).into(),
        dim: rgb(0x85827d).into(),
        accent: rgb(0xc4281c).into(),
        accent_hover: rgb(0xa92016).into(),
        on_accent: rgb(0xffffff).into(),
        star: rgb(0xc98a04).into(),
    }
}

fn dark() -> Palette {
    Palette {
        list: rgb(0x1a1a1b).into(),
        page: rgb(0x1f1f20).into(),
        raised: rgb(0x2a2a2c).into(),
        hover: rgba(0xffffff0b).into(),
        selected: rgba(0xffffff1a).into(),
        line: rgba(0xffffff17).into(),
        text: rgb(0xecebe9).into(),
        muted: rgb(0xaaa8a4).into(),
        dim: rgb(0x85837f).into(),
        accent: rgb(0xe5493c).into(),
        accent_hover: rgb(0xf05c4f).into(),
        on_accent: rgb(0xffffff).into(),
        star: rgb(0xe6ae34).into(),
    }
}

impl Palette {
    /// For text and dots; as a background it should be faint.
    pub fn account(&self, color: AccountColor) -> Hsla {
        let (light, dark) = match color {
            AccountColor::Blue => (0x1f62c4, 0x82b6ff),
            AccountColor::Green => (0x23783c, 0x78d190),
            AccountColor::Purple => (0x7a42c2, 0xc6a0ff),
            AccountColor::Orange => (0xa5560b, 0xffb469),
            AccountColor::Teal => (0x0c727c, 0x62d0d8),
            AccountColor::Pink => (0xb2307a, 0xff97c9),
            AccountColor::Gray => (0x62605c, 0xb4b2ae),
        };
        rgb(if self.page.l < 0.5 { dark } else { light }).into()
    }
}

pub fn alpha(mut c: Hsla, a: f32) -> Hsla {
    c.a = a;
    c
}

/// Match the system appearance, for our views and gpuikit's controls alike.
pub fn apply(appearance: WindowAppearance, cx: &mut App) {
    let dark_mode = matches!(appearance, WindowAppearance::Dark | WindowAppearance::VibrantDark);
    let p = if dark_mode { dark() } else { light() };
    let mut t = if dark_mode { gpuikit::theme::Theme::default() } else { gpuikit::theme::Theme::gruvbox_light() };
    t.name = "dakiya".into();
    t.fg_color = p.text;
    t.bg_color = p.page;
    t.surface_color = p.raised;
    t.border_color = p.line;
    t.accent_color = p.accent;
    t.fg_muted_color = Some(p.muted);
    t.fg_disabled_color = Some(p.dim);
    t.surface_secondary_color = Some(p.list);
    t.surface_tertiary_color = Some(p.selected);
    t.border_subtle_color = Some(p.line);
    t.border_secondary_color = Some(p.line);
    t.input_bg_color = Some(p.raised);
    t.input_border_color = Some(p.line);
    t.input_border_hover_color = Some(alpha(p.text, 0.2));
    t.input_border_focused_color = Some(alpha(p.accent, 0.7));
    t.input_text_color = Some(p.text);
    t.input_placeholder_color = Some(p.dim);
    t.input_cursor_color = Some(p.accent);
    t.input_selection_color = Some(alpha(p.accent, 0.22));
    t.selection_color = Some(alpha(p.accent, 0.22));
    cx.set_global(gpuikit::theme::GlobalTheme(Arc::new(t)));
    cx.set_global(p);
    cx.refresh_windows();
}

pub trait PaletteExt {
    fn palette(&self) -> Palette;
}

impl PaletteExt for App {
    fn palette(&self) -> Palette {
        *self.global::<Palette>()
    }
}

pub fn icon(svg: Svg, size: f32, color: Hsla) -> Svg {
    svg.size(px(size)).flex_none().text_color(color)
}

/// A square toolbar button. The tooltip is also its accessible name.
pub fn tool(id: impl Into<ElementId>, svg: Svg, label: impl Into<SharedString>, color: Hsla, p: Palette) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .size(px(28.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(move |s| s.bg(p.hover))
        .active(move |s| s.bg(p.selected))
        .tooltip(tooltip(label))
        .child(icon(svg, 15., color))
}

pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>, primary: bool, p: Palette) -> Stateful<Div> {
    let b = div()
        .id(id)
        .h(px(28.))
        .px(px(12.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .child(label.into());
    if primary {
        b.bg(p.accent).text_color(p.on_accent).hover(move |s| s.bg(p.accent_hover))
    } else {
        b.bg(p.raised).border_1().border_color(p.line).text_color(p.text).hover(move |s| s.bg(p.list))
    }
}

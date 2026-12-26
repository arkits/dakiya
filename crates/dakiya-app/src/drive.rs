//! Scripted, offscreen runs of the real app, for trying out the interface.
//!
//!     DAKIYA_DRIVE="j wait:500 click:100,200 text:hello_there shot:/tmp/a.png" \\
//!         cargo run -p dakiya-app --features drive
//!
//! Keys and clicks take the same path as real ones, in the newest window.
//! `web:FILE` takes a picture of the web view, which `shot` leaves out.
//! `native:KEY` clicks into the web view and presses a key there, by way of AppKit.
//! `do:Name` runs an action, as the menu bar would. `pane:N` opens a pane of the settings.
//! `behind` puts the window on screen behind all others and logs its number, for
//! pictures that include what macOS draws.
//! `size:WxH` resizes the window.
//! `scroll:N` scrolls the message list. `dark` and `light` switch the theme. The app quits after the last step.

use std::time::Duration;

use gpui::{App, Bounds, Keystroke, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Size, Window};
use gpui::{ScrollDelta, ScrollWheelEvent};
use gpui::{WindowAppearance, WindowBounds, WindowKind, WindowOptions, point, px};

/// Out of sight, and never in front of what someone is working on.
pub fn offscreen(options: WindowOptions, size: Size<Pixels>) -> WindowOptions {
    let origin = point(px(-10_000.), px(-10_000.));
    WindowOptions { window_bounds: Some(WindowBounds::Windowed(Bounds { origin, size })), focus: false, kind: WindowKind::PopUp, ..options }
}

pub fn start(cx: &mut App) {
    let script = std::env::var("DAKIYA_DRIVE").unwrap_or_default();
    cx.spawn(async move |cx| {
        for step in script.split_whitespace() {
            let pause = step.strip_prefix("wait:").and_then(|ms| ms.parse().ok()).unwrap_or(60);
            cx.background_executor().timer(Duration::from_millis(pause)).await;
            if step.starts_with("wait:") {
                continue;
            }
            cx.update(|cx| {
                let window = cx.windows().into_iter().max_by_key(|w| w.window_id());
                if let Some(window) = window {
                    window
                        .update(cx, |_, window, cx| {
                            // Offscreen windows aren't redrawn by the system.
                            window.refresh();
                            window.draw(cx).clear(cx);
                            run(step, window, cx);
                        })
                        .ok();
                }
            });
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

fn run(step: &str, window: &mut Window, cx: &mut App) {
    if let Some(path) = step.strip_prefix("shot:") {
        match window.render_to_image().and_then(|i| Ok(i.save(path)?)) {
            Ok(()) => {}
            Err(e) => tracing::error!("{path}: {e:#}"),
        }
    } else if let Some(path) = step.strip_prefix("web:") {
        // Drawn by WebKit, so it is missing from `shot`.
        crate::web::snapshot(window, path);
    } else if let Some(key) = step.strip_prefix("native:") {
        crate::web::press(window, key);
    } else if let Some((w, h)) = step.strip_prefix("size:").and_then(|p| p.split_once('x')) {
        window.resize(Size { width: px(w.parse().unwrap_or(1180.)), height: px(h.parse().unwrap_or(760.)) });
    } else if step == "dark" || step == "light" {
        crate::native::set_appearance(step == "dark");
        crate::theme::apply(if step == "dark" { WindowAppearance::Dark } else { WindowAppearance::Light }, cx);
    } else if step == "behind" {
        crate::native::put_behind(window);
    } else if let Some(name) = step.strip_prefix("do:") {
        match cx.build_action(&format!("dakiya::{name}"), None) {
            Ok(action) => window.dispatch_action(action, cx),
            Err(e) => tracing::error!("{name}: {e}"),
        }
    } else if let Some(i) = step.strip_prefix("pane:") {
        let settings = window.root::<crate::settings::SettingsWindow>().flatten();
        if let Some(s) = settings {
            s.update(cx, |s, cx| s.show_nth(i.parse().unwrap_or(0), window, cx));
        }
    } else if let Some(text) = step.strip_prefix("text:") {
        for c in text.chars() {
            let key = if c == '_' { "space".into() } else { c.to_string() };
            press(&key, window, cx);
        }
    } else if let Some(rows) = step.strip_prefix("scroll:") {
        // Over the message list.
        let delta = ScrollDelta::Lines(point(0., -rows.parse::<f32>().unwrap_or(0.)));
        window.dispatch_event(
            PlatformInput::ScrollWheel(ScrollWheelEvent { position: point(px(400.), px(400.)), delta, ..Default::default() }),
            cx,
        );
    } else if let Some((x, y)) = step.strip_prefix("click:").and_then(|p| p.split_once(',')) {
        let position = point(px(x.parse().unwrap_or(0.)), px(y.parse().unwrap_or(0.)));
        let (button, modifiers, click_count) = (MouseButton::Left, Default::default(), 1);
        window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position, ..Default::default() }), cx);
        window
            .dispatch_event(PlatformInput::MouseDown(MouseDownEvent { button, position, modifiers, click_count, first_mouse: false }), cx);
        window.dispatch_event(PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count }), cx);
    } else {
        press(step, window, cx);
    }
}

fn press(key: &str, window: &mut Window, cx: &mut App) {
    match Keystroke::parse(key) {
        Ok(k) => {
            window.dispatch_keystroke(k, cx);
        }
        Err(e) => tracing::warn!("DAKIYA_DRIVE: {e}"),
    }
}

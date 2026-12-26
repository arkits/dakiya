//! dakiya for macOS.

mod account_form;
mod compose;
#[cfg(feature = "drive")]
mod drive;
mod icons;
mod mailbox;
mod menu;
mod native;
mod password;
mod rt;
mod settings;
mod theme;
mod ui;
mod web;

use dakiya_core::Mail;
use gpui::{
    App, AppContext, Application, Bounds, Pixels, Size, TitlebarOptions, WindowBackgroundAppearance, WindowBounds, WindowOptions, point,
    px, size,
};

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_env("DAKIYA_LOG").unwrap_or_else(|_| "warn,dakiya=info".into()))
        .init();

    let mail = Mail::open().and_then(|m| {
        // Safe here: nothing is on screen yet.
        m.prune()?;
        Ok(m)
    });

    let app = Application::with_platform(gpui_platform::current_platform(false)).with_assets(gpuikit::assets());
    app.run(move |cx: &mut App| {
        gpuikit::init(cx);
        theme::apply(cx.window_appearance(), cx);
        cx.set_reduce_motion(native::reduce_motion());
        menu::install(cx);
        // One main window: closing it quits, unless a message is being written.
        cx.on_window_closed(|cx, _| {
            if cx.windows().iter().all(|w| w.downcast::<settings::SettingsWindow>().is_some()) {
                cx.quit();
            }
        })
        .detach();
        if let Ok(mail) = &mail {
            icons::apply(mail.settings().icon.as_deref());
            cx.set_global(settings::AppMail(mail.clone()));
        }
        // Transparent only where the sidebar is. See [`native::Sidebar`].
        let mut options = window_options("Dakiya", size(px(1180.), px(760.)), size(px(820.), px(480.)), cx);
        options.window_background = WindowBackgroundAppearance::Transparent;
        cx.open_window(options, move |window, cx| cx.new(|cx| mailbox::Root::new(mail, window, cx))).expect("opening the main window");
        #[cfg(feature = "drive")]
        return drive::start(cx);
        #[cfg(not(feature = "drive"))]
        cx.activate(true);
    });
}

/// Options for a window of ours, centered at `size`.
pub fn window_options(title: &'static str, size: Size<Pixels>, min: Size<Pixels>, cx: &App) -> WindowOptions {
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(16.), px(18.))),
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size, cx))),
        window_min_size: Some(min),
        app_id: Some("dev.dakiya.Dakiya".into()),
        ..Default::default()
    };
    #[cfg(feature = "drive")]
    let options = drive::offscreen(options, size);
    options
}

/// A settings window is as large as its contents, with a normal title bar.
pub fn settings_window_options(size: Size<Pixels>, cx: &App) -> WindowOptions {
    WindowOptions {
        titlebar: Some(TitlebarOptions { title: Some("Settings".into()), appears_transparent: false, traffic_light_position: None }),
        window_min_size: None,
        // It shows itself once it is complete.
        show: false,
        is_resizable: false,
        is_minimizable: false,
        ..window_options("Settings", size, size, cx)
    }
}

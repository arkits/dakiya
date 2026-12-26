//! The Settings window. Changes apply at once, as is usual on the Mac.

use std::sync::atomic::{AtomicUsize, Ordering};

use dakiya_core::{Account, Event, Mail, Settings, StorageStats};
use gpui::prelude::*;
use gpui::{
    App, Context, Div, Entity, FocusHandle, Focusable, FontWeight, Global, PathPromptOptions, SharedString, Subscription, Window, div, img,
    px, size,
};
use gpuikit::DefaultIcons as Icons;
use tokio::sync::broadcast::error::RecvError;

use crate::account_form::{AccountForm, FormEvent};
use crate::menu::CloseWindow;
use crate::native::{self, Tab, TabBar};
use crate::theme::{PaletteExt, alpha, button, icon};
use crate::ui::{self, group, segmented, setting, switch};
use crate::{icons, rt, theme};

const WIDTH: f32 = 640.;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pane {
    General,
    Reading,
    Accounts,
    Storage,
}

impl Pane {
    const ALL: [Pane; 4] = [Pane::General, Pane::Reading, Pane::Accounts, Pane::Storage];

    /// The window is as tall as its current pane needs.
    fn height(self) -> f32 {
        match self {
            Pane::General => 404.,
            Pane::Reading => 208.,
            Pane::Accounts => 520.,
            Pane::Storage => 274.,
        }
    }
}

/// In the order of [`Pane::ALL`].
const TABS: [Tab; 4] = [
    Tab { label: "General", symbol: "gearshape" },
    Tab { label: "Reading", symbol: "envelope.open" },
    Tab { label: "Accounts", symbol: "at" },
    Tab { label: "Storage", symbol: "internaldrive" },
];

/// The pane that was open last, to come back to.
static LAST: AtomicUsize = AtomicUsize::new(0);

const TEXT_SIZES: [(&str, u16); 4] = [("Small", 90), ("Normal", 100), ("Large", 115), ("Larger", 130)];
const BODY_LIMITS: [(&str, u64); 4] = [("100 MB", 100), ("200 MB", 200), ("500 MB", 500), ("1 GB", 1000)];
const HEADER_LIMITS: [(&str, u32); 3] = [("1,000", 1_000), ("5,000", 5_000), ("20,000", 20_000)];

/// The mail engine, for windows that are opened from the menu bar.
pub struct AppMail(pub Mail);

impl Global for AppMail {}

/// What to show first.
pub enum Target {
    LastPane,
    Account(String),
    NewAccount,
}

pub struct SettingsWindow {
    mail: Mail,
    settings: Settings,
    accounts: Vec<Account>,
    stats: StorageStats,
    pane: Pane,
    /// The account in the form; none while adding one.
    account: Option<String>,
    form: Option<(Entity<AccountForm>, Subscription)>,
    tabs: Option<TabBar>,
    error: Option<SharedString>,
    focus: FocusHandle,
    _appearance: Subscription,
}

pub fn open(target: Target, cx: &mut App) {
    let Some(AppMail(mail)) = cx.try_global::<AppMail>() else { return };
    let mail = mail.clone();
    let existing = cx.windows().into_iter().find_map(|w| w.downcast::<SettingsWindow>());
    let window = match existing {
        Some(w) => w,
        None => {
            let options = crate::settings_window_options(size(px(WIDTH), px(Pane::General.height())), cx);
            match cx.open_window(options, |window, cx| cx.new(|cx| SettingsWindow::new(mail, window, cx))) {
                Ok(w) => w,
                Err(e) => return tracing::error!("opening the settings: {e:#}"),
            }
        }
    };
    window
        .update(cx, |this, window, cx| {
            match target {
                Target::LastPane => {}
                Target::Account(id) => {
                    this.show(Pane::Accounts, window, cx);
                    this.open_account(Some(id), window, cx);
                }
                Target::NewAccount => {
                    this.show(Pane::Accounts, window, cx);
                    this.open_account(None, window, cx);
                }
            }
            // A new window shows itself once it is complete.
            if this.tabs.is_some() {
                window.activate_window();
            }
        })
        .ok();
}

impl SettingsWindow {
    fn new(mail: Mail, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut events = mail.subscribe();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                match events.recv().await {
                    Ok(Event::Settings | Event::Account { .. }) | Err(RecvError::Lagged(_)) => {}
                    Ok(_) => continue,
                    Err(RecvError::Closed) => return,
                }
                if this.update_in(cx, |this, window, cx| this.refresh(window, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();

        let ns_window = native::ns_window(window);
        cx.spawn_in(window, async move |this, cx| {
            let (weak, cx_picked) = (this.clone(), cx.clone());
            let picked = move |i: usize| {
                weak.update_in(&mut cx_picked.clone(), |this, window, cx| this.show(Pane::ALL[i], window, cx)).ok();
            };
            // Not inside an update. See `TabBar::new`.
            let tabs = ns_window.and_then(|w| TabBar::new(&TABS, &w, picked));
            this.update_in(cx, |this, window, cx| {
                this.tabs = tabs;
                this.show(this.pane, window, cx);
                window.activate_window();
            })
            .ok();
        })
        .detach();
        let mut this = Self {
            settings: mail.settings(),
            accounts: mail.accounts(),
            stats: StorageStats::default(),
            pane: Pane::General,
            account: None,
            form: None,
            tabs: None,
            error: None,
            focus: cx.focus_handle(),
            _appearance: cx.observe_window_appearance(window, |_, window, cx| theme::apply(window.appearance(), cx)),
            mail,
        };
        this.show(Pane::ALL[LAST.load(Ordering::Relaxed)], window, cx);
        this
    }

    fn show(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
        let index = Pane::ALL.iter().position(|p| *p == pane).unwrap_or(0);
        LAST.store(index, Ordering::Relaxed);
        self.pane = pane;
        self.error = None;
        if let Some(tabs) = &self.tabs {
            tabs.select(index);
        }
        window.set_window_title(TABS[index].label);
        window.resize(size(px(WIDTH), px(pane.height())));
        window.focus(&self.focus, cx);
        match pane {
            Pane::Accounts if self.form.is_none() => self.open_account(self.accounts.first().map(|a| a.id.clone()), window, cx),
            Pane::Accounts if self.account.is_none() => {
                // Its options can be chosen with the arrow keys.
                if let Some((form, _)) = &self.form {
                    window.focus(&form.focus_handle(cx), cx);
                }
            }
            Pane::Storage => self.measure(cx),
            _ => {}
        }
        cx.notify();
    }

    #[cfg(feature = "drive")]
    pub fn press_tab(&self, i: usize) {
        if let Some(tabs) = &self.tabs {
            tabs.press(i);
        }
    }

    /// Something changed, here or elsewhere.
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = self.mail.settings();
        self.accounts = self.mail.accounts();
        if self.account.as_ref().is_some_and(|id| !self.accounts.iter().any(|a| a.id == *id)) {
            self.open_account(self.accounts.first().map(|a| a.id.clone()), window, cx);
        }
        if self.pane == Pane::Storage {
            self.measure(cx);
        }
        cx.notify();
    }

    fn measure(&mut self, cx: &mut Context<Self>) {
        let mail = self.mail.clone();
        cx.spawn(async move |this, cx| {
            let stats = rt::blocking(move || mail.storage()).await;
            this.update(cx, |this, cx| {
                match stats {
                    Ok(stats) => this.stats = stats,
                    Err(e) => this.error = Some(format!("{e:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Show an account, or the form for a new one.
    fn open_account(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let account = id.as_ref().and_then(|id| self.mail.account(id).ok());
        self.account = account.as_ref().map(|a| a.id.clone());
        let mail = self.mail.clone();
        let form = cx.new(|cx| AccountForm::new(mail, account, false, window, cx));
        let subscription = cx.subscribe_in(&form, window, |this, _, e: &FormEvent, window, cx| {
            this.accounts = this.mail.accounts();
            match e {
                // Signing in to an existing account leaves its form open.
                FormEvent::SignedIn(id) if this.account.as_ref() == Some(id) => {}
                FormEvent::SignedIn(id) => this.open_account(Some(id.clone()), window, cx),
                FormEvent::Removed | FormEvent::Cancelled => this.open_account(this.accounts.first().map(|a| a.id.clone()), window, cx),
            }
        });
        self.form = Some((form, subscription));
        cx.notify();
    }

    fn change(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        self.error = self.mail.change_settings(change).err().map(|e| format!("{e:#}").into());
        self.settings = self.mail.settings();
        cx.notify();
    }

    /// Deleting may take a moment, so this happens in the background.
    fn change_storage(&mut self, work: impl FnOnce(&Mail) -> anyhow::Result<()> + Send + 'static, cx: &mut Context<Self>) {
        let mail = self.mail.clone();
        cx.spawn(async move |this, cx| {
            let result = rt::blocking(move || work(&mail)).await;
            this.update(cx, |this, cx| {
                this.error = result.err().map(|e| format!("{e:#}").into());
                this.measure(cx);
            })
            .ok();
        })
        .detach();
    }

    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let picked =
            cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Choose".into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                this.update(cx, |this, cx| this.change(|s| s.attachments = paths.into_iter().next(), cx)).ok();
            }
        })
        .detach();
    }

    fn general(&self, cx: &mut Context<Self>) -> Div {
        let p = cx.palette();
        let folder = self.settings.attachments_dir().ok();
        let name = folder.as_ref().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let badge = switch("badge", self.settings.dock_badge, p)
            .on_click(cx.listener(|this, _, _, cx| this.change(|s| s.dock_badge = !s.dock_badge, cx)));
        let folder = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(div().max_w(px(220.)).truncate().text_color(p.muted).child(name))
            .child(button("folder", "Change…", false, p).on_click(cx.listener(|this, _, _, cx| this.choose_folder(cx))));
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(group(
                [setting("Show unread messages on the Dock icon", None, badge, p), setting("Save attachments to", None, folder, p)],
                p,
            ))
            .child(group([self.icons(cx)], p))
    }

    fn icons(&self, cx: &mut Context<Self>) -> Div {
        let p = cx.palette();
        let current = icons::index(self.settings.icon.as_deref());
        let choices = icons::ALL.iter().enumerate().map(|(i, icon)| {
            let on = i == current;
            div()
                .id(("icon", i))
                .py(px(6.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(2.))
                .rounded(px(10.))
                .cursor_pointer()
                .when(on, |d| d.bg(p.selected).font_weight(FontWeight::MEDIUM))
                .when(!on, |d| d.text_color(p.muted).hover(move |s| s.bg(p.hover)))
                .child(img(icon.small.clone()).size(px(72.)))
                .child(div().text_size(px(11.5)).child(icon.label))
                // The first is the usual one, which needs no setting.
                .on_click(cx.listener(move |this, _, _, cx| this.change(|s| s.icon = (i > 0).then(|| icon.name.into()), cx)))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child("App icon")
            .child(div().grid().grid_cols(5).gap(px(4.)).children(choices.collect::<Vec<_>>()))
    }

    fn reading(&self, cx: &mut Context<Self>) -> Div {
        let p = cx.palette();
        let s = &self.settings;
        let images =
            switch("images", s.load_images, p).on_click(cx.listener(|this, _, _, cx| this.change(|s| s.load_images = !s.load_images, cx)));
        let read = switch("read", s.mark_read, p).on_click(cx.listener(|this, _, _, cx| this.change(|s| s.mark_read = !s.mark_read, cx)));
        let sizes = segmented(
            "text-size",
            TEXT_SIZES.map(|(label, n)| (label, n == s.text_size)),
            p,
            cx.listener(|this, i: &usize, _, cx| this.change(|s| s.text_size = TEXT_SIZES[*i].1, cx)),
        );
        group(
            [
                setting(
                    "Load images",
                    Some(
                        "Known trackers are always blocked. Senders may still notice when other images load. In Junk, images wait until you ask.",
                    ),
                    images,
                    p,
                ),
                setting("Mark messages as read when opened", None, read, p),
                setting("Text size of messages", None, sizes, p),
            ],
            p,
        )
    }

    fn storage(&self, cx: &mut Context<Self>) -> Div {
        let p = cx.palette();
        let (stats, limits) = (&self.stats, self.mail.config().storage);
        let amount = |text: String| div().flex_none().text_color(p.muted).child(text);
        let bodies = segmented(
            "bodies",
            BODY_LIMITS.map(|(label, n)| (label, n == limits.body_cache_mb)),
            p,
            cx.listener(|this, i: &usize, _, cx| {
                let limit = BODY_LIMITS[*i].1;
                this.change_storage(move |m| m.change_storage(|s| s.body_cache_mb = limit), cx);
            }),
        );
        let headers = segmented(
            "headers",
            HEADER_LIMITS.map(|(label, n)| (label, n == limits.headers_per_folder)),
            p,
            cx.listener(|this, i: &usize, _, cx| {
                let limit = HEADER_LIMITS[*i].1;
                this.change_storage(move |m| m.change_storage(|s| s.headers_per_folder = limit), cx);
            }),
        );
        let clear =
            div().flex().items_center().gap(px(10.)).child(amount(ui::size(stats.body_bytes))).child(
                button("clear", "Clear", false, p).on_click(cx.listener(|this, _, _, cx| this.change_storage(Mail::clear_cache, cx))),
            );
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(group(
                [
                    setting(
                        "Used on this Mac",
                        Some("Your mail stays on the server. This is a copy of recent parts of it."),
                        amount(ui::size(stats.disk_bytes)).text_color(p.text).font_weight(FontWeight::MEDIUM),
                        p,
                    ),
                    setting("Text of opened messages", None, clear, p),
                ],
                p,
            ))
            .child(group(
                [
                    setting("Keep opened messages up to", Some("The least recently read go first."), bodies, p),
                    setting("Messages listed per folder", Some("Older ones load as you scroll. Search covers all of them."), headers, p),
                ],
                p,
            ))
    }

    fn accounts(&self, cx: &mut Context<Self>) -> Div {
        let p = cx.palette();
        let row = |id: usize, on: bool| {
            div()
                .id(("account", id))
                .h(px(30.))
                .flex_none()
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(7.))
                .rounded(px(6.))
                .cursor_pointer()
                .when(on, |d| d.bg(p.selected))
                .when(!on, |d| d.hover(move |s| s.bg(p.hover)))
        };
        let rows = self.accounts.iter().enumerate().map(|(i, a)| {
            let (on, id) = (self.account.as_ref() == Some(&a.id), a.id.clone());
            row(i, on)
                .child(ui::dot(p.account(a.color())))
                .child(div().min_w_0().truncate().child(SharedString::from(a.email.clone())))
                .on_click(cx.listener(move |this, _, window, cx| this.open_account(Some(id.clone()), window, cx)))
        });
        let list = div()
            .id("accounts")
            .w(px(212.))
            .flex_none()
            .h_full()
            .p(px(10.))
            .flex()
            .flex_col()
            .gap(px(1.))
            .overflow_y_scroll()
            .border_r_1()
            .border_color(p.line)
            .children(rows.collect::<Vec<_>>())
            .child(
                row(usize::MAX, self.account.is_none())
                    .text_color(p.muted)
                    .child(icon(Icons::plus(), 13., p.muted))
                    .child("Add account")
                    .on_click(cx.listener(|this, _, window, cx| this.open_account(None, window, cx))),
            );
        div()
            .size_full()
            .flex()
            .child(list)
            .child(div().flex_1().min_w_0().h_full().children(self.form.as_ref().map(|(form, _)| form.clone())))
    }
}

impl Focusable for SettingsWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette();
        let padded = |content: Div| div().p(px(20.)).child(content);
        let content = match self.pane {
            Pane::General => padded(self.general(cx)),
            Pane::Reading => padded(self.reading(cx)),
            Pane::Accounts => self.accounts(cx),
            Pane::Storage => padded(self.storage(cx)),
        };
        div()
            .id("settings")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &CloseWindow, window, _| window.remove_window()))
            .relative()
            .size_full()
            .bg(p.page)
            .text_color(p.text)
            .text_size(px(13.))
            .child(content)
            .children(self.error.clone().map(|e| {
                let box_ = div().absolute().bottom(px(10.)).left(px(20.)).right(px(20.));
                box_.px(px(10.)).py(px(8.)).rounded(px(6.)).bg(p.raised).border_1().border_color(alpha(p.accent, 0.5)).child(e)
            }))
    }
}

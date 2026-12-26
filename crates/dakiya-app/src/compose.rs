//! Writing a message, in a window of its own.

use std::path::PathBuf;

use dakiya_core::{Account, Draft, Mail};
use gpui::prelude::*;
use gpui::{
    App, Context, Entity, ExternalPaths, FocusHandle, Focusable, FontWeight, PathPromptOptions, PromptLevel, SharedString, Subscription,
    Task, Window, div, px, size,
};
use gpuikit::DefaultIcons as Icons;
use gpuikit::elements::input::{input, text_area};
use gpuikit::input::{InputState, InputStateEvent};

use crate::menu::{self, AttachFiles, CloseWindow, Minimize, NextField, PreviousField, SendMessage, Zoom};
use crate::rt;
use crate::theme::{Palette, PaletteExt, alpha, button, icon, tool};
use crate::ui::{self, cycle};

pub struct Compose {
    mail: Mail,
    accounts: Vec<Account>,
    /// What the window opened with, including the reply headers.
    original: Draft,
    account: String,
    to: Entity<InputState>,
    cc: Entity<InputState>,
    bcc: Entity<InputState>,
    subject: Entity<InputState>,
    body: Entity<InputState>,
    attachments: Vec<(PathBuf, u64)>,
    show_cc: bool,
    choosing_account: bool,
    sending: Option<Task<()>>,
    error: Option<SharedString>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

/// Open a window for `draft`.
pub fn open(mail: Mail, draft: Draft, cx: &mut App) {
    let options = crate::window_options("New message", size(px(660.), px(600.)), size(px(460.), px(340.)), cx);
    let opened = cx.open_window(options, |window, cx| cx.new(|cx| Compose::new(mail, draft, window, cx)));
    if let Err(e) = opened {
        tracing::error!("opening a compose window: {e:#}");
    }
}

/// Quit, unless that would lose a message and the user minds.
pub fn quit(cx: &mut App) {
    let unsent: Vec<_> = cx
        .windows()
        .into_iter()
        .filter_map(|w| w.downcast::<Compose>())
        .filter(|w| w.read(cx).is_ok_and(|c| c.sending.is_some() || c.changed(cx)))
        .collect();
    let Some(first) = unsent.first() else { return cx.quit() };
    let message = match unsent.len() {
        1 => "Quit without sending your message?".to_owned(),
        n => format!("Quit without sending {n} messages?"),
    };
    first
        .update(cx, |_, window, cx| {
            window.activate_window();
            let answer = window.prompt(PromptLevel::Warning, &message, Some("Drafts are not saved yet."), &["Keep Writing", "Quit"], cx);
            cx.spawn(async move |_, cx| {
                if answer.await == Ok(1) {
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        })
        .ok();
}

impl Compose {
    fn new(mail: Mail, draft: Draft, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        let mut line = |text: &str, cx: &mut Context<Self>| {
            let state = cx.new(InputState::new_singleline);
            state.update(cx, |s, cx| s.set_content_silent(text, cx));
            subscriptions.push(cx.subscribe(&state, |this: &mut Self, _, e: &InputStateEvent, cx| {
                if matches!(e, InputStateEvent::TextChanged) {
                    this.error = None;
                    cx.notify();
                }
            }));
            state
        };
        let (to, cc, bcc) = (line(&draft.to, cx), line(&draft.cc, cx), line(&draft.bcc, cx));
        let subject = line(&draft.subject, cx);
        let body = cx.new(InputState::new_multiline);
        body.update(cx, |s, cx| {
            s.set_content_silent(draft.text.as_str(), cx);
            // Above the quoted text.
            s.set_selected_range(0..0);
        });
        subscriptions.push(cx.observe_window_appearance(window, |_, window, cx| crate::theme::apply(window.appearance(), cx)));

        let first = if draft.to.is_empty() { &to } else { &body };
        window.focus(&first.focus_handle(cx), cx);
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| this.update(cx, |this, cx| this.may_close(window, cx)).unwrap_or(true));

        Self {
            accounts: mail.accounts(),
            mail,
            account: draft.account.clone(),
            show_cc: !draft.cc.is_empty() || !draft.bcc.is_empty(),
            attachments: draft.attachments.iter().map(|p| with_size(p.clone())).collect(),
            original: draft,
            to,
            cc,
            bcc,
            subject,
            body,
            choosing_account: false,
            sending: None,
            error: None,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    fn draft(&self, cx: &App) -> Draft {
        let text = |s: &Entity<InputState>| s.read(cx).content().to_owned();
        Draft {
            account: self.account.clone(),
            to: text(&self.to),
            cc: text(&self.cc),
            bcc: text(&self.bcc),
            subject: text(&self.subject),
            text: text(&self.body),
            attachments: self.attachments.iter().map(|(p, _)| p.clone()).collect(),
            ..self.original.clone()
        }
    }

    fn changed(&self, cx: &App) -> bool {
        let (a, b) = (self.draft(cx), &self.original);
        a.to != b.to || a.cc != b.cc || a.bcc != b.bcc || a.subject != b.subject || a.text != b.text || a.attachments != b.attachments
    }

    /// Whether to close right away. Asks first if there is something to lose.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.sending.is_some() {
            return false;
        }
        if !self.changed(cx) {
            return true;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            "Discard this message?",
            Some("Drafts are not saved yet."),
            &["Keep Writing", "Discard"],
            cx,
        );
        cx.spawn_in(window, async move |_, cx| {
            if answer.await == Ok(1) {
                cx.update(|window, _| window.remove_window()).ok();
            }
        })
        .detach();
        false
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_close(window, cx) {
            window.remove_window();
        }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending.is_some() {
            return;
        }
        self.error = None;
        let (mail, draft) = (self.mail.clone(), self.draft(cx));
        self.sending = Some(cx.spawn_in(window, async move |this, cx| {
            let result = rt::io(async move { mail.send(&draft).await }).await;
            let warnings = match result {
                Ok(w) => w,
                Err(e) => {
                    this.update(cx, |this, cx| {
                        this.sending = None;
                        this.error = Some(format!("Not sent: {e:#}").into());
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            if !warnings.is_empty() {
                let text = warnings.join("\n");
                let read = cx.update(|window, cx| window.prompt(PromptLevel::Info, "Message sent", Some(&text), &["OK"], cx));
                if let Ok(read) = read {
                    read.await.ok();
                }
            }
            cx.update(|window, _| window.remove_window()).ok();
        }));
        cx.notify();
    }

    fn attach(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        for path in paths {
            if path.is_file() && !self.attachments.iter().any(|(p, _)| *p == path) {
                self.attachments.push(with_size(path));
            }
        }
        cx.notify();
    }

    fn pick_files(&mut self, cx: &mut Context<Self>) {
        let picked =
            cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Attach".into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                this.update(cx, |this, cx| this.attach(paths, cx)).ok();
            }
        })
        .detach();
    }

    fn fields(&self, cx: &App) -> Vec<FocusHandle> {
        let mut v = vec![self.to.focus_handle(cx)];
        if self.show_cc {
            v.extend([self.cc.focus_handle(cx), self.bcc.focus_handle(cx)]);
        }
        v.extend([self.subject.focus_handle(cx), self.body.focus_handle(cx)]);
        v
    }

    /// Change the sender, and the signature with it unless it was edited.
    fn write_from(&mut self, id: String, cx: &mut Context<Self>) {
        let signature = |id: &str| self.accounts.iter().find(|a| a.id == id).map(dakiya_core::send::signature).unwrap_or_default();
        let (old, new) = (signature(&self.account), signature(&id));
        let swap = |text: &str| match text.find(&old) {
            Some(at) if !old.is_empty() => format!("{}{new}{}", &text[..at], &text[at + old.len()..]),
            // Below what is written, above what is quoted.
            _ => match text.find("\n\nOn ").or_else(|| text.find("\n\n-----")) {
                Some(at) => format!("{}{new}{}", &text[..at], &text[at..]),
                None => format!("{text}{new}"),
            },
        };
        let text = swap(self.body.read(cx).content());
        self.original.text = swap(&self.original.text);
        self.body.update(cx, |s, cx| s.set_content_silent(text, cx));
        self.account = id;
    }

    fn sender(&self) -> SharedString {
        self.accounts.iter().find(|a| a.id == self.account).map(|a| a.email.clone()).unwrap_or_default().into()
    }

    fn row(&self, label: &'static str, p: Palette) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .min_h(px(36.))
            .mx(px(20.))
            .border_b_1()
            .border_color(p.line)
            .child(div().w(px(64.)).flex_none().text_color(p.dim).child(label))
    }
}

fn with_size(path: PathBuf) -> (PathBuf, u64) {
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    (path, size)
}

impl Focusable for Compose {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Compose {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette();
        let sending = self.sending.is_some();
        let subject = self.subject.read(cx).content().trim().to_owned();
        let title: SharedString = if subject.is_empty() { "New message".into() } else { subject.into() };
        window.set_window_title(&title);

        let toolbar = div()
            .h(px(52.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(88.))
            .pr(px(14.))
            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(
                tool("attach", Icons::file_plus(), "Attach files", p.muted, p).on_click(cx.listener(|this, _, _, cx| this.pick_files(cx))),
            )
            .child(
                button("send", if sending { "Sending…" } else { "Send" }, true, p)
                    .when(sending, |d| d.opacity(0.6))
                    .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
            );

        let to = self.row("To", p).child(div().flex_1().min_w_0().child(input(&self.to, cx).placeholder("name@example.com, …"))).when(
            !self.show_cc,
            |d| {
                d.child(
                    div()
                        .id("show-cc")
                        .flex_none()
                        .pl(px(8.))
                        .text_color(p.dim)
                        .cursor_pointer()
                        .hover(move |s| s.text_color(p.text))
                        .child("Cc/Bcc")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_cc = true;
                            window.focus(&this.cc.focus_handle(cx), cx);
                            cx.notify();
                        })),
                )
            },
        );

        // Only worth a line when there is a choice.
        let from = (self.accounts.len() > 1).then(|| {
            self.row("From", p).relative().child(
                div()
                    .id("from")
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .cursor_pointer()
                    .children(self.accounts.iter().find(|a| a.id == self.account).map(|a| ui::dot(p.account(a.color())).mr(px(4.))))
                    .child(self.sender())
                    .child(icon(Icons::chevron_down(), 13., p.dim))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.choosing_account = !this.choosing_account;
                        cx.notify();
                    })),
            )
        });
        let choices = self.choosing_account.then(|| {
            div().mx(px(20.)).pl(px(64.)).py(px(4.)).border_b_1().border_color(p.line).children(self.accounts.iter().enumerate().map(
                |(i, a)| {
                    let (id, current) = (a.id.clone(), a.id == self.account);
                    div()
                        .id(("choice", i))
                        .py(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .cursor_pointer()
                        .text_color(if current { p.text } else { p.muted })
                        .hover(move |s| s.text_color(p.accent))
                        .child(ui::dot(p.account(a.color())))
                        .child(SharedString::from(a.email.clone()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.write_from(id.clone(), cx);
                            this.choosing_account = false;
                            cx.notify();
                        }))
                },
            ))
        });

        let attachments = (!self.attachments.is_empty()).then(|| {
            div().flex().flex_none().flex_wrap().gap(px(6.)).mx(px(20.)).py(px(10.)).border_t_1().border_color(p.line).children(
                self.attachments.iter().enumerate().map(|(i, (path, bytes))| {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .h(px(26.))
                        .max_w(px(280.))
                        .pl(px(8.))
                        .pr(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(p.line)
                        .text_size(px(12.))
                        .child(div().truncate().child(SharedString::from(name)))
                        .child(div().flex_none().text_color(p.dim).child(ui::size(*bytes)))
                        .child(div().id(("detach", i)).cursor_pointer().child(icon(Icons::minus_circled(), 13., p.dim)).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.attachments.remove(i);
                                cx.notify();
                            }),
                        ))
                }),
            )
        });

        div()
            .id("compose")
            .key_context(menu::COMPOSE)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &SendMessage, window, cx| this.send(window, cx)))
            .on_action(cx.listener(|this, _: &AttachFiles, _, cx| this.pick_files(cx)))
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| this.close(window, cx)))
            .on_action(|_: &Minimize, window, _| window.minimize_window())
            .on_action(|_: &Zoom, window, _| window.zoom_window())
            .on_action(cx.listener(|this, _: &NextField, window, cx| cycle(&this.fields(cx), false, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousField, window, cx| cycle(&this.fields(cx), true, window, cx)))
            .on_drop(cx.listener(|this, dropped: &ExternalPaths, _, cx| this.attach(dropped.paths().to_vec(), cx)))
            .size_full()
            .flex()
            .flex_col()
            .bg(p.page)
            .text_color(p.text)
            .text_size(px(13.))
            .child(toolbar)
            .children(self.error.clone().map(|e| {
                div().mx(px(20.)).mb(px(6.)).px(px(10.)).py(px(8.)).rounded(px(6.)).bg(alpha(p.accent, 0.12)).line_height(px(18.)).child(e)
            }))
            .child(
                div()
                    .key_context(menu::FIELDS)
                    .flex()
                    .flex_col()
                    .flex_none()
                    .children(from)
                    .children(choices)
                    .child(to)
                    .when(self.show_cc, |d| {
                        d.child(self.row("Cc", p).child(div().flex_1().min_w_0().child(input(&self.cc, cx))))
                            .child(self.row("Bcc", p).child(div().flex_1().min_w_0().child(input(&self.bcc, cx))))
                    })
                    .child(self.row("Subject", p).child(div().flex_1().min_w_0().child(input(&self.subject, cx)))),
            )
            .child(
                div().flex_1().min_h_0().px(px(20.)).py(px(14.)).child(text_area(&self.body, cx).text_size(px(14.)).line_height(px(21.))),
            )
            .children(attachments)
    }
}

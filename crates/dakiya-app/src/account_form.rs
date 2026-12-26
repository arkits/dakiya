//! Adding an account, and changing or removing an existing one.

use dakiya_core::config::OAuthClient;
use dakiya_core::{Account, Auth, CATEGORIES, Mail, Protocol, Provider, Server};
use gpui::prelude::*;
use gpui::{Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, SharedString, Subscription, Task, Window, div, px};
use gpuikit::elements::input::text_area;
use gpuikit::input::{InputState, InputStateEvent, SubmitOn};

use crate::menu::{self, Back, NextField, PreviousField};
use crate::password::{PasswordField, Submitted};
use crate::rt;
use crate::theme::{Palette, PaletteExt, alpha, button};
use crate::ui::{cycle, field, input_box, labelled, segmented, setting, switch};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Gmail,
    Outlook,
    /// Migadu, or any other host. Only the servers differ.
    Other,
}

/// Filled in to begin with.
const MIGADU_IMAP: &str = "imap.migadu.com:993";
const MIGADU_POP: &str = "pop.migadu.com:995";
const MIGADU_SMTP: &str = "smtp.migadu.com:465";

impl Kind {
    const ALL: [Kind; 3] = [Kind::Gmail, Kind::Outlook, Kind::Other];

    fn label(self) -> &'static str {
        match self {
            Kind::Gmail => "Gmail",
            Kind::Outlook => "Outlook",
            Kind::Other => "Migadu / other",
        }
    }

    fn provider(self) -> Provider {
        match self {
            Kind::Gmail => Provider::Gmail,
            Kind::Outlook => Provider::Outlook,
            Kind::Other => Provider::Custom,
        }
    }
}

pub enum FormEvent {
    /// The account with this id can be used now.
    SignedIn(String),
    Removed,
    Cancelled,
}

pub struct AccountForm {
    mail: Mail,
    /// The account being changed; none when adding one.
    existing: Option<Account>,
    /// The first thing people see, in the main window. Otherwise this is part
    /// of the settings.
    welcome: bool,
    kind: Kind,
    app_password: bool,
    pop: bool,
    /// Show the OAuth client fields although there is a client already.
    change_client: bool,
    confirm_remove: bool,
    email: Entity<InputState>,
    name: Entity<InputState>,
    signature: Entity<InputState>,
    username: Entity<InputState>,
    incoming: Entity<InputState>,
    smtp: Entity<InputState>,
    client_id: Entity<InputState>,
    client_secret: Entity<InputState>,
    password: Entity<PasswordField>,
    focus: FocusHandle,
    running: Option<Task<()>>,
    error: Option<SharedString>,
    /// Signing in again worked.
    signed_in: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FormEvent> for AccountForm {}

impl Focusable for AccountForm {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl AccountForm {
    pub fn new(mail: Mail, existing: Option<Account>, welcome: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        let mut input = |cx: &mut Context<Self>| {
            let state = cx.new(|cx| InputState::new_singleline(cx).submit_on(SubmitOn::Enter));
            subscriptions.push(cx.subscribe_in(&state, window, |this: &mut Self, _, e: &InputStateEvent, window, cx| match e {
                InputStateEvent::Submit => this.submit(window, cx),
                InputStateEvent::TextChanged => this.edited(cx),
                _ => {}
            }));
            state
        };
        let (email, name, username) = (input(cx), input(cx), input(cx));
        let (incoming, smtp) = (input(cx), input(cx));
        incoming.update(cx, |s, cx| s.set_content_silent(MIGADU_IMAP, cx));
        smtp.update(cx, |s, cx| s.set_content_silent(MIGADU_SMTP, cx));
        let (client_id, client_secret) = (input(cx), input(cx));
        let signature = cx.new(InputState::new_multiline);
        subscriptions.push(cx.subscribe(&signature, |this: &mut Self, _, e: &InputStateEvent, cx| {
            if matches!(e, InputStateEvent::TextChanged) {
                this.edited(cx);
            }
        }));
        if let Some(a) = &existing {
            name.update(cx, |s, cx| s.set_content_silent(a.name.as_str(), cx));
            signature.update(cx, |s, cx| s.set_content_silent(a.signature.as_str(), cx));
        }
        let password = cx.new(PasswordField::new);
        subscriptions.push(cx.subscribe_in(&password, window, |this, _, _: &Submitted, window, cx| this.submit(window, cx)));

        let kind = match existing.as_ref().map(|a| a.provider) {
            None | Some(Provider::Gmail) => Kind::Gmail,
            Some(Provider::Outlook) => Kind::Outlook,
            Some(Provider::Custom) => Kind::Other,
        };
        let this = Self {
            welcome,
            app_password: existing.as_ref().is_some_and(|a| a.auth == Auth::Password),
            mail,
            existing,
            kind,
            pop: false,
            change_client: false,
            confirm_remove: false,
            email,
            name,
            signature,
            username,
            incoming,
            smtp,
            client_id,
            client_secret,
            password,
            focus: cx.focus_handle(),
            running: None,
            error: None,
            signed_in: false,
            _subscriptions: subscriptions,
        };
        let first = this.fields(cx).into_iter().next().filter(|_| this.existing.is_none()).unwrap_or_else(|| this.focus.clone());
        window.focus(&first, cx);
        this
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        // Settings apply as they are typed.
        if let Some(account) = &mut self.existing {
            let (name, signature) = (Self::text(&self.name, cx), self.signature.read(cx).content().trim_end().to_owned());
            if name != account.name || signature != account.signature {
                (account.name, account.signature) = (name, signature);
                if let Err(e) = self.mail.set_identity(&account.id, &account.name, &account.signature) {
                    self.error = Some(format!("{e:#}").into());
                    return cx.notify();
                }
            }
        }
        if self.error.take().is_some() {
            cx.notify();
        }
    }

    fn oauth(&self) -> bool {
        match self.kind {
            Kind::Gmail => !self.app_password,
            Kind::Outlook => true,
            _ => false,
        }
    }

    fn needs_client(&self) -> bool {
        self.oauth() && (self.change_client || !self.mail.has_oauth_client(self.kind.provider()))
    }

    /// Visible fields, in order.
    fn fields(&self, cx: &gpui::App) -> Vec<FocusHandle> {
        let mut v = Vec::new();
        if self.existing.is_none() {
            v.extend([self.email.focus_handle(cx), self.name.focus_handle(cx)]);
        } else {
            v.extend([self.name.focus_handle(cx), self.signature.focus_handle(cx)]);
        }
        if self.needs_client() {
            v.push(self.client_id.focus_handle(cx));
            if self.kind == Kind::Gmail {
                v.push(self.client_secret.focus_handle(cx));
            }
        }
        if !self.oauth() {
            v.push(self.password.focus_handle(cx));
        }
        if self.existing.is_none() && self.kind == Kind::Other {
            v.extend([self.incoming.focus_handle(cx), self.smtp.focus_handle(cx), self.username.focus_handle(cx)]);
        }
        v
    }

    fn text(state: &Entity<InputState>, cx: &gpui::App) -> String {
        state.read(cx).content().trim().to_owned()
    }

    fn account(&self, cx: &gpui::App) -> anyhow::Result<Account> {
        if let Some(a) = &self.existing {
            return Ok(a.clone());
        }
        let taken: Vec<String> = self.mail.accounts().into_iter().map(|a| a.id).collect();
        let (email, name) = (Self::text(&self.email, cx), Self::text(&self.name, cx));
        let base = match self.kind {
            Kind::Gmail => "gmail".to_owned(),
            Kind::Outlook => "outlook".to_owned(),
            Kind::Other => Account::id_for(&email),
        };
        let id = std::iter::once(base.clone())
            .chain((2..).map(|n| format!("{base}-{n}")))
            .find(|id| !taken.contains(id))
            .expect("endless candidates");
        let protocol = if self.pop { Protocol::Pop } else { Protocol::Imap };
        let account = match self.kind {
            Kind::Gmail => Account::gmail(&id, &email, &name, if self.app_password { Auth::Password } else { Auth::OAuth }),
            Kind::Outlook => Account::outlook(&id, &email, &name),
            Kind::Other => {
                let mut a = Account::migadu(&id, &email, &name, protocol);
                a.incoming = Server::parse(&Self::text(&self.incoming, cx), if self.pop { 995 } else { 993 })?;
                a.smtp = Some(Server::parse(&Self::text(&self.smtp, cx), 465)?);
                a.username = Some(Self::text(&self.username, cx)).filter(|u| !u.is_empty());
                a
            }
        };
        account.validate()?;
        Ok(account)
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        if let Err(e) = self.start(window, cx) {
            self.error = Some(format!("{e:#}").into());
        }
        cx.notify();
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let account = self.account(cx)?;
        if self.needs_client() {
            let client_id = Self::text(&self.client_id, cx);
            anyhow::ensure!(!client_id.is_empty(), "enter the client ID");
            let client_secret = Some(Self::text(&self.client_secret, cx)).filter(|s| self.kind == Kind::Gmail && !s.is_empty());
            anyhow::ensure!(self.kind != Kind::Gmail || client_secret.is_some(), "enter the client secret");
            self.mail.set_oauth_client(self.kind.provider(), OAuthClient { client_id, client_secret })?;
            self.change_client = false;
        }
        let password = (!self.oauth()).then(|| {
            let typed = self.password.read(cx).value();
            // Google displays app passwords in groups of four.
            if account.is_gmail() { typed.split_whitespace().collect() } else { typed.to_owned() }
        });
        self.error = None;
        self.signed_in = false;
        let (mail, existing, id) = (self.mail.clone(), self.existing.is_some(), account.id.clone());
        self.running = Some(cx.spawn_in(window, async move |this, cx| {
            let result = rt::io(async move {
                let open = |url: &str| {
                    std::process::Command::new("open").arg(url).spawn().ok();
                };
                if existing {
                    mail.login(&account.id, password.as_deref(), open).await
                } else {
                    mail.add_account(account, password.as_deref(), open).await
                }
            })
            .await;
            this.update_in(cx, |this, window, cx| {
                this.running = None;
                match result {
                    Ok(()) => {
                        this.password.update(cx, |p, _| p.clear());
                        window.activate_window();
                        this.signed_in = existing;
                        cx.emit(FormEvent::SignedIn(id));
                    }
                    Err(e) => this.error = Some(format!("{e:#}").into()),
                }
                cx.notify();
            })
            .ok();
        }));
        Ok(())
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        // While signing in, the first press only stops that.
        if self.running.take().is_none() && !self.welcome {
            cx.emit(FormEvent::Cancelled);
        }
        cx.notify();
    }

    fn remove(&mut self, cx: &mut Context<Self>) {
        let Some(account) = &self.existing else { return };
        if !std::mem::replace(&mut self.confirm_remove, true) {
            return cx.notify();
        }
        match self.mail.remove_account(&account.id) {
            Ok(()) => cx.emit(FormEvent::Removed),
            Err(e) => self.error = Some(format!("{e:#}").into()),
        }
        cx.notify();
    }

    /// Which of Gmail's inbox tabs to have. Applies at once.
    fn tab_choice(&self, account: &Account, p: Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let chips = CATEGORIES[1..].iter().copied().map(|name| {
            let on = account.has_tab(name);
            div()
                .id(name)
                .h(px(24.))
                .px(px(9.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .border_1()
                .border_color(p.line)
                .text_size(px(12.5))
                .cursor_pointer()
                .when(on, |d| d.bg(p.selected).font_weight(FontWeight::MEDIUM))
                .when(!on, |d| d.text_color(p.muted).hover(move |s| s.bg(p.hover)))
                .child(name)
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_tab(name, cx)))
        });
        let chips: Vec<_> = chips.collect();
        labelled("Inbox tabs", div().flex().gap(px(6.)).children(chips), p).child(
            div()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(p.muted)
                .child("Choose the ones that are on in Gmail. Mail of the others is in Primary."),
        )
    }

    fn toggle_tab(&mut self, name: &'static str, cx: &mut Context<Self>) {
        let Some(account) = &self.existing else { return };
        let tabs: Vec<&str> = CATEGORIES[1..].iter().copied().filter(|t| account.has_tab(t) != (*t == name)).collect();
        let id = account.id.clone();
        match self.mail.set_tabs(&id, &tabs).and_then(|()| self.mail.account(&id)) {
            Ok(account) => self.existing = Some(account),
            Err(e) => self.error = Some(format!("{e:#}").into()),
        }
        cx.notify();
    }

    fn choose_protocol(&mut self, pop: bool, cx: &mut Context<Self>) {
        self.pop = pop;
        // Keep up with the choice, unless another host was typed in.
        let (from, to) = if pop { (MIGADU_IMAP, MIGADU_POP) } else { (MIGADU_POP, MIGADU_IMAP) };
        if Self::text(&self.incoming, cx) == from {
            self.incoming.update(cx, |s, cx| s.set_content_silent(to, cx));
        }
        cx.notify();
    }

    fn choose(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        self.kind = kind;
        self.error = None;
        self.change_client = false;
        let hint = if kind == Kind::Gmail { "16-letter app password" } else { "Password" };
        self.password.update(cx, |p, _| p.set_placeholder(hint));
        if let Some(f) = self.fields(cx).into_iter().next() {
            window.focus(&f, cx);
        }
        cx.notify();
    }

    fn segments(
        &self,
        id: &'static str,
        options: Vec<(&'static str, bool)>,
        p: Palette,
        cx: &mut Context<Self>,
        pick: impl Fn(&mut Self, usize, &mut Window, &mut Context<Self>) + Clone + 'static,
    ) -> gpui::Div {
        segmented(id, options, p, cx.listener(move |this, i: &usize, window, cx| pick(this, *i, window, cx)))
    }

    /// Who mail from this account is from. Applies at once.
    fn identity(&self, account: &Account, p: Palette, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let focused = self.signature.focus_handle(cx).is_focused(window);
        let several = self.mail.accounts();
        let usual = self.mail.settings().default_account;
        let first = several.first().map(|a| a.id.clone());
        let on = usual.or(first).as_deref() == Some(&account.id);
        let id = account.id.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(15.))
            .child(field("Your name", &self.name, "Shown to people you write to", window, cx))
            .child(labelled(
                "Signature",
                input_box(focused, p)
                    .h(px(74.))
                    .items_start()
                    .py(px(6.))
                    .child(div().size_full().child(text_area(&self.signature, cx).text_size(px(13.)).line_height(px(19.)))),
                p,
            ))
            .when(several.len() > 1, |d| {
                d.child(setting(
                    "Write new messages from this account",
                    None,
                    // One account always has this, so it is given to another, not taken away.
                    switch("usual", on, p).when(on, |d| d.opacity(0.6).cursor_default()).when(!on, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            if let Err(e) = this.mail.change_settings(|s| s.default_account = Some(id.clone())) {
                                this.error = Some(format!("{e:#}").into());
                            }
                            cx.notify();
                        }))
                    }),
                    p,
                ))
            })
    }

    fn link(&self, id: &'static str, label: &'static str, url: &'static str, p: Palette) -> impl IntoElement + use<> {
        div().id(id).text_color(p.accent).cursor_pointer().hover(|s| s.underline()).child(label).on_click(move |_, _, cx| cx.open_url(url))
    }

    /// Why a client ID is needed, and where to get one.
    fn client_fields(&self, p: Palette, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let google = self.kind == Kind::Gmail;
        let (text, link, url) = if google {
            (
                "Google only allows sign-in from registered apps. Create an OAuth client of type “Desktop app” once, publish the app under Audience, and paste the client here. The README has the steps.",
                "Open Google Cloud console",
                "https://console.cloud.google.com/auth/clients",
            )
        } else {
            (
                "Microsoft only allows sign-in from registered apps. Register one once, and paste its ID here. A personal account has to sign up for Azure first. The README has the steps.",
                "Open Microsoft Entra admin center",
                "https://entra.microsoft.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade",
            )
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(p.muted)
                    .child(text)
                    .child(div().flex().child(self.link("console", link, url, p))),
            )
            .child(field(
                "Client ID",
                &self.client_id,
                if google { "….apps.googleusercontent.com" } else { "Application (client) ID" },
                window,
                cx,
            ))
            .when(google, |d| d.child(field("Client secret", &self.client_secret, "GOCSPX-…", window, cx)))
    }
}

impl Render for AccountForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette();
        let adding = self.existing.is_none();
        let busy = self.running.is_some();
        let oauth = self.oauth();
        let title: SharedString = match &self.existing {
            Some(a) => a.email.clone().into(),
            None if self.welcome => "Set up your mail".into(),
            None => "Add account".into(),
        };
        let action = match (oauth, self.kind) {
            (true, Kind::Gmail) => "Sign in with Google",
            (true, _) => "Sign in with Microsoft",
            _ if adding => "Add account",
            _ => "Sign in",
        };
        // Nothing to call attention to when all is well.
        let prominent = adding || self.needs_client();

        let kinds = adding.then(|| {
            let options = Kind::ALL.iter().map(|k| (k.label(), *k == self.kind)).collect();
            self.segments("kind", options, p, cx, |this, i, window, cx| this.choose(Kind::ALL[i], window, cx))
        });
        let sign_in_with = (adding && self.kind == Kind::Gmail).then(|| {
            let options = vec![("Google sign-in", !self.app_password), ("App password", self.app_password)];
            let s = self.segments("auth", options, p, cx, |this, i, window, cx| {
                this.app_password = i == 1;
                this.choose(Kind::Gmail, window, cx);
            });
            labelled("Sign in with", s, p)
        });
        let protocol = (adding && self.kind == Kind::Other).then(|| {
            let options = vec![("IMAP", !self.pop), ("POP", self.pop)];
            let s = self.segments("protocol", options, p, cx, |this, i, _, cx| this.choose_protocol(i == 1, cx));
            labelled("Protocol", s, p).when(self.pop, |d| {
                d.child(div().text_size(px(12.)).line_height(px(17.)).text_color(p.muted).child(
                    "POP only reads the inbox: no other folders, and search covers only what is on this Mac. Mail stays on the server.",
                ))
            })
        });
        let client = self.needs_client().then(|| self.client_fields(p, window, cx));

        let tabs = self.existing.clone().filter(Account::is_gmail).map(|a| self.tab_choice(&a, p, cx));

        let identity = self.existing.clone().map(|a| self.identity(&a, p, window, cx));

        let content = div()
            .p(px(if self.welcome { 24. } else { 20. }))
            .flex()
            .flex_col()
            .gap(px(15.))
            .child(div().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).truncate().child(title))
            .children(kinds)
            .children(identity)
            .children(tabs)
            .when(adding, |d| {
                let hint = match self.kind {
                    Kind::Gmail => "you@gmail.com",
                    Kind::Outlook => "you@outlook.com",
                    _ => "you@example.com",
                };
                d.child(field("Email", &self.email, hint, window, cx)).child(field(
                    "Your name",
                    &self.name,
                    "Shown to people you write to",
                    window,
                    cx,
                ))
            })
            .children(sign_in_with)
            .children(client)
            .when(!oauth, |d| {
                d.child(labelled(if self.kind == Kind::Gmail { "App password" } else { "Password" }, self.password.clone(), p)).when(
                    self.kind == Kind::Gmail,
                    |d| {
                        d.child(div().flex().text_size(px(12.5)).child(self.link(
                            "app-passwords",
                            "Create an app password",
                            "https://myaccount.google.com/apppasswords",
                            p,
                        )))
                    },
                )
            })
            .children(protocol)
            .when(adding && self.kind == Kind::Other, |d| {
                let hint = if self.pop { "pop.example.com:995" } else { "imap.example.com:993" };
                d.child(
                    div()
                        .flex()
                        .gap(px(10.))
                        .child(field("Incoming server", &self.incoming, hint, window, cx).flex_1().min_w_0())
                        .child(field("SMTP server", &self.smtp, "smtp.example.com:465", window, cx).flex_1().min_w_0()),
                )
                .when(Self::text(&self.smtp, cx) == MIGADU_SMTP, |d| {
                    d.child(
                        div()
                            .mt(px(-7.))
                            .text_size(px(12.))
                            .text_color(p.muted)
                            .child("These are Migadu's servers. Change them for another host."),
                    )
                })
                .child(field("User name", &self.username, "Same as the email address", window, cx))
            })
            .children(self.error.clone().map(|e| {
                div().px(px(10.)).py(px(8.)).rounded(px(6.)).bg(alpha(p.accent, 0.1)).text_size(px(12.5)).line_height(px(18.)).child(e)
            }))
            .when(self.signed_in, |d| d.child(div().text_size(px(12.5)).text_color(p.muted).child("Signed in.")))
            .when(busy, |d| {
                d.child(div().text_size(px(12.5)).text_color(p.muted).child(if oauth {
                    "Finish signing in in your browser…"
                } else {
                    "Connecting…"
                }))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(!adding && !busy, |d| {
                        let label = if self.confirm_remove { "Really remove?" } else { "Remove account" };
                        d.child(button("remove", label, false, p).on_click(cx.listener(|this, _, _, cx| this.remove(cx))))
                    })
                    .when(oauth && !busy && !self.needs_client(), |d| {
                        d.child(
                            div()
                                .id("change-client")
                                .text_size(px(12.5))
                                .text_color(p.muted)
                                .cursor_pointer()
                                .hover(|s| s.underline())
                                .child("Change client ID")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.change_client = true;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(div().flex_1())
                    .when(busy || (adding && !self.welcome), |d| {
                        d.child(button("cancel", "Cancel", false, p).on_click(cx.listener(|this, _, _, cx| this.cancel(cx))))
                    })
                    .child(
                        button("submit", action, prominent, p)
                            .when(busy, |d| d.opacity(0.5))
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
            .when(!adding && self.confirm_remove, |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(p.muted)
                        .child("This removes the account and its cached mail from this Mac. Nothing on the server changes."),
                )
            });

        div()
            .id("account-form")
            .key_context(menu::DIALOG)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NextField, window, cx| cycle(&this.fields(cx), false, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousField, window, cx| cycle(&this.fields(cx), true, window, cx)))
            .on_action(cx.listener(|this, _: &Back, _, cx| this.cancel(cx)))
            .overflow_y_scroll()
            .when(!self.welcome, |d| d.size_full())
            .when(self.welcome, |d| d.w(px(420.)).max_h_full().rounded(px(12.)).bg(p.page).border_1().border_color(p.line))
            .child(content)
    }
}

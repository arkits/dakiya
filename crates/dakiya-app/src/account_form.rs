//! Adding an account, and changing or removing an existing one.

use dakiya_core::config::OAuthClient;
use dakiya_core::discover::{self, Servers};
use dakiya_core::{Account, AccountColor, Auth, CATEGORIES, Mail, Protocol, Provider, Server};
use gpui::prelude::*;
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent, SharedString, Subscription, Task, Window, div, px,
};
use gpuikit::DefaultIcons as Icons;
use gpuikit::elements::input::text_area;
use gpuikit::input::{InputState, InputStateEvent, SubmitOn};

use crate::menu::{self, Back, NextField, PreviousField};
use crate::password::{PasswordField, Submitted};
use crate::rt;
use crate::theme::{Palette, PaletteExt, alpha, button, icon};
use crate::ui::{cycle, dot, field, input_box, labelled, segmented, setting, switch};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Gmail,
    Outlook,
    Other,
}

/// Adding an account asks one thing at a time.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Kind,
    /// Google sign-in or an app password.
    Method,
    /// The OAuth client, if there is none yet.
    Client,
    /// Who you are.
    You,
    Servers,
}

impl Kind {
    const ALL: [Kind; 3] = [Kind::Gmail, Kind::Outlook, Kind::Other];

    fn label(self) -> &'static str {
        match self {
            Kind::Gmail => "Gmail",
            Kind::Outlook => "Outlook",
            Kind::Other => "Other",
        }
    }

    fn note(self) -> &'static str {
        match self {
            Kind::Gmail => "Gmail, or a Google Workspace address",
            Kind::Outlook => "Outlook.com, Hotmail or Live",
            Kind::Other => "Your own domain, or any other provider",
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
    step: Step,
    kind: Kind,
    app_password: bool,
    pop: bool,
    /// The servers that were filled in for the address.
    found: Servers,
    finding: Option<Task<()>>,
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
                InputStateEvent::Submit => this.proceed(window, cx),
                InputStateEvent::TextChanged => this.edited(cx),
                _ => {}
            }));
            state
        };
        let (email, name, username) = (input(cx), input(cx), input(cx));
        let (incoming, smtp) = (input(cx), input(cx));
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
        subscriptions.push(cx.subscribe_in(&password, window, |this, _, _: &Submitted, window, cx| this.proceed(window, cx)));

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
            step: Step::Kind,
            kind,
            pop: false,
            found: discover::usual(""),
            finding: None,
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
        window.focus(&this.focus, cx);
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
        let password = (!self.oauth()).then(|| self.password.focus_handle(cx));
        let client = || {
            let secret = (self.kind == Kind::Gmail).then(|| self.client_secret.focus_handle(cx));
            [self.client_id.focus_handle(cx)].into_iter().chain(secret)
        };
        if self.existing.is_some() {
            let mut v = vec![self.name.focus_handle(cx), self.signature.focus_handle(cx)];
            if self.needs_client() {
                v.extend(client());
            }
            v.extend(password);
            return v;
        }
        match self.step {
            Step::Kind | Step::Method => Vec::new(),
            Step::Client => client().collect(),
            Step::You => [self.email.focus_handle(cx), self.name.focus_handle(cx)].into_iter().chain(password).collect(),
            Step::Servers => vec![self.incoming.focus_handle(cx), self.smtp.focus_handle(cx), self.username.focus_handle(cx)],
        }
    }

    // Steps ------------------------------------------------------------------

    /// All steps for the choices made so far.
    fn steps(&self) -> Vec<Step> {
        let mut v = vec![Step::Kind];
        if self.kind == Kind::Gmail {
            v.push(Step::Method);
        }
        if self.needs_client() {
            v.push(Step::Client);
        }
        v.push(Step::You);
        if self.kind == Kind::Other {
            v.push(Step::Servers);
        }
        v
    }

    fn go(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        self.step = step;
        self.error = None;
        let first = self.fields(cx).into_iter().next().unwrap_or_else(|| self.focus.clone());
        window.focus(&first, cx);
        cx.notify();
    }

    /// On to the next step, or sign in after the last one.
    fn proceed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.existing.is_some() {
            return self.submit(window, cx);
        }
        if self.running.is_some() {
            return;
        }
        if let Err(e) = self.check_step(cx) {
            self.error = Some(format!("{e:#}").into());
            return cx.notify();
        }
        let steps = self.steps();
        let next = steps.iter().position(|s| *s == self.step).and_then(|i| steps.get(i + 1));
        match next {
            Some(Step::Servers) => {
                self.find_servers(cx);
                self.go(Step::Servers, window, cx);
            }
            Some(next) => self.go(*next, window, cx),
            None => self.submit(window, cx),
        }
    }

    /// Whether what this step asks for is there.
    fn check_step(&self, cx: &gpui::App) -> anyhow::Result<()> {
        match self.step {
            Step::Client => {
                anyhow::ensure!(!Self::text(&self.client_id, cx).is_empty(), "Enter the client ID.");
                let secret = self.kind != Kind::Gmail || !Self::text(&self.client_secret, cx).is_empty();
                anyhow::ensure!(secret, "Enter the client secret.");
            }
            Step::You => {
                let email = Self::text(&self.email, cx);
                let sane = email.split_once('@').is_some_and(|(name, domain)| !name.is_empty() && !domain.is_empty());
                anyhow::ensure!(sane, "Enter your email address.");
                anyhow::ensure!(self.oauth() || !self.password.read(cx).value().is_empty(), "Enter your password.");
            }
            _ => {}
        }
        Ok(())
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // While signing in, this only stops that.
        if self.existing.is_some() || self.running.is_some() {
            return self.cancel(cx);
        }
        let steps = self.steps();
        // Without changing the client after all.
        let changing = self.step == Step::Client && std::mem::take(&mut self.change_client);
        match steps.iter().position(|s| *s == self.step) {
            Some(_) if changing => self.go(Step::You, window, cx),
            Some(i) if i > 0 => self.go(steps[i - 1], window, cx),
            _ => self.cancel(cx),
        }
    }

    /// Choose the `i`-th option of the current step.
    fn pick(&mut self, i: usize, cx: &mut Context<Self>) {
        match self.step {
            Step::Kind => self.kind = Kind::ALL[i],
            _ => self.app_password = i == 1,
        }
        self.change_client = false;
        let hint = if self.kind == Kind::Gmail { "16 letters" } else { "Password" };
        self.password.update(cx, |p, _| p.set_placeholder(hint));
        cx.notify();
    }

    /// The options of the current step: how many, and which one is chosen.
    fn choice(&self) -> Option<(usize, usize)> {
        match self.step {
            _ if self.existing.is_some() => None,
            Step::Kind => Some((Kind::ALL.len(), Kind::ALL.iter().position(|k| *k == self.kind).unwrap_or(0))),
            Step::Method => Some((2, self.app_password as usize)),
            _ => None,
        }
    }

    fn key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((count, at)) = self.choice() else { return };
        match key {
            "down" => self.pick((at + 1) % count, cx),
            "up" => self.pick((at + count - 1) % count, cx),
            "enter" => self.proceed(window, cx),
            _ => {}
        }
    }

    /// Fill in the servers that belong to the address, unless others were typed in.
    fn find_servers(&mut self, cx: &mut Context<Self>) {
        let email = Self::text(&self.email, cx);
        self.fill_in(discover::usual(&email), cx);
        self.finding = Some(cx.spawn(async move |this, cx| {
            let found = rt::blocking(move || discover::find(&email)).await;
            this.update(cx, |this, cx| {
                this.finding = None;
                this.fill_in(found, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn fill_in(&mut self, found: Servers, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.found, found);
        let new = &self.found;
        let (from, to) = if self.pop { (old.pop, &new.pop) } else { (old.imap, &new.imap) };
        for (field, from, to) in [(&self.incoming, from, to), (&self.smtp, old.smtp, &new.smtp)] {
            let typed = Self::text(field, cx);
            if typed.is_empty() || typed == from {
                field.update(cx, |s, cx| s.set_content_silent(to.as_str(), cx));
            }
        }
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
        if self.running.take().is_none() && (!self.welcome || self.existing.is_some()) {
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
        let (from, to) = if pop { (&self.found.imap, &self.found.pop) } else { (&self.found.pop, &self.found.imap) };
        if Self::text(&self.incoming, cx) == *from {
            self.incoming.update(cx, |s, cx| s.set_content_silent(to.as_str(), cx));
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
                d.child(setting("Color", None, self.colors(account, p, cx), p)).child(setting(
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

    /// What marks this account's mail among that of others.
    fn colors(&self, account: &Account, p: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let swatches = AccountColor::ALL.into_iter().enumerate().map(|(i, color)| {
            let (on, shown) = (account.color() == color, p.account(color));
            div()
                .id(("color", i))
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_2()
                .border_color(if on { shown } else { gpui::transparent_black() })
                .cursor_pointer()
                .child(dot(shown).size(px(12.)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let Some(account) = &mut this.existing else { return };
                    match this.mail.set_color(&account.id, color) {
                        Ok(()) => account.color = Some(color),
                        Err(e) => this.error = Some(format!("{e:#}").into()),
                    }
                    cx.notify();
                }))
        });
        div().flex().gap(px(4.)).children(swatches.collect::<Vec<_>>())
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

impl AccountForm {
    /// One of the options of a step. Choosing it goes on to the next.
    fn option(
        &self,
        i: usize,
        mark: impl IntoElement,
        title: &'static str,
        note: &'static str,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let on = self.choice().is_some_and(|(_, at)| at == i);
        div()
            .id(("option", i))
            .p(px(12.))
            .flex()
            .items_center()
            .gap(px(12.))
            .rounded(px(9.))
            .border_1()
            .border_color(if on { alpha(p.accent, 0.7) } else { p.line })
            .bg(p.raised)
            .cursor_pointer()
            .hover(move |s| s.bg(p.hover))
            .child(div().size(px(32.)).flex_none().flex().items_center().justify_center().rounded(px(8.)).bg(p.hover).child(mark))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().font_weight(FontWeight::MEDIUM).child(title))
                    .child(div().text_size(px(12.)).line_height(px(17.)).text_color(p.muted).child(note)),
            )
            .child(icon(Icons::chevron_right(), 14., p.dim))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.pick(i, cx);
                this.proceed(window, cx);
            }))
    }

    fn password_field(&self, p: Palette) -> gpui::Div {
        let gmail = self.kind == Kind::Gmail;
        labelled(if gmail { "App password" } else { "Password" }, self.password.clone(), p).when(gmail, |d| {
            let link = self.link("app-passwords", "Create an app password", "https://myaccount.google.com/apppasswords", p);
            d.child(div().flex().text_size(px(12.5)).child(link))
        })
    }

    /// What went wrong, or what is going on.
    fn status(&self, p: Palette) -> Option<gpui::Div> {
        let quiet = |text: &'static str| div().text_size(px(12.5)).text_color(p.muted).child(text);
        if let Some(e) = self.error.clone() {
            let box_ = div().px(px(10.)).py(px(8.)).rounded(px(6.)).bg(alpha(p.accent, 0.1));
            return Some(box_.text_size(px(12.5)).line_height(px(18.)).child(e));
        }
        match (&self.running, self.oauth()) {
            (Some(_), true) => Some(quiet("Finish signing in in your browser…")),
            (Some(_), false) => Some(quiet("Connecting…")),
            _ if self.signed_in => Some(quiet("Signed in.")),
            _ => None,
        }
    }

    fn change_client_link(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .id("change-client")
            .text_size(px(12.5))
            .text_color(p.muted)
            .cursor_pointer()
            .hover(|s| s.underline())
            .child("Change client ID")
            .on_click(cx.listener(|this, _, window, cx| {
                this.change_client = true;
                if this.existing.is_none() {
                    this.go(Step::Client, window, cx);
                }
                cx.notify();
            }))
    }

    /// Adding an account, one step at a time.
    fn wizard(&self, p: Palette, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let busy = self.running.is_some();
        let (title, note): (&str, &str) = match self.step {
            Step::Kind if self.welcome => ("Welcome to dakiya", "Where is your mail?"),
            Step::Kind => ("Add an account", "Where is your mail?"),
            Step::Method => ("How do you want to sign in?", "Both give dakiya the same access to your mail."),
            Step::Client if self.kind == Kind::Gmail => ("Connect to Google", "You only do this once."),
            Step::Client => ("Connect to Microsoft", "You only do this once."),
            Step::You if self.oauth() => ("Your account", "You sign in on the next page, in your browser."),
            Step::You => ("Your account", "Your password is kept in the macOS Keychain."),
            Step::Servers => ("Mail servers", "These are the usual ones for your address. Check them with your provider."),
        };
        let content = match self.step {
            Step::Kind => {
                let letter = |l: &'static str| div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(l).into_any_element();
                let marks = [letter("G"), letter("O"), icon(Icons::globe(), 16., p.text).into_any_element()];
                let options = Kind::ALL.into_iter().zip(marks).enumerate();
                let options: Vec<_> = options.map(|(i, (k, mark))| self.option(i, mark, k.label(), k.note(), p, cx)).collect();
                div().flex().flex_col().gap(px(8.)).children(options)
            }
            Step::Method => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(self.option(
                    0,
                    icon(Icons::globe(), 16., p.text),
                    "Google sign-in",
                    "In your browser. Needs a free client ID from Google.",
                    p,
                    cx,
                ))
                .child(self.option(
                    1,
                    icon(Icons::lock_closed(), 16., p.text),
                    "App password",
                    "Quicker to set up. Needs 2-Step Verification.",
                    p,
                    cx,
                )),
            Step::Client => div().child(self.client_fields(p, window, cx)),
            Step::You => {
                let hint = match self.kind {
                    Kind::Gmail => "you@gmail.com",
                    Kind::Outlook => "you@outlook.com",
                    Kind::Other => "you@example.com",
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(15.))
                    .child(field("Email", &self.email, hint, window, cx))
                    .child(field("Your name", &self.name, "Shown to people you write to", window, cx))
                    .when(!self.oauth(), |d| d.child(self.password_field(p)))
            }
            Step::Servers => {
                let options = vec![("IMAP", !self.pop), ("POP", self.pop)];
                let protocol = self.segments("protocol", options, p, cx, |this, i, _, cx| this.choose_protocol(i == 1, cx));
                let pop =
                    "POP only reads the inbox: no other folders, and search covers only what is on this Mac. Mail stays on the server.";
                let incoming = if self.pop { "pop.example.com:995" } else { "imap.example.com:993" };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(15.))
                    .child(
                        labelled("Protocol", protocol, p)
                            .when(self.pop, |d| d.child(div().text_size(px(12.)).line_height(px(17.)).text_color(p.muted).child(pop))),
                    )
                    .child(field("Incoming server", &self.incoming, incoming, window, cx))
                    .child(field("Outgoing server", &self.smtp, "smtp.example.com:465", window, cx))
                    .child(field("User name", &self.username, "Same as the email address", window, cx))
            }
        };
        let action = match (self.steps().last() == Some(&self.step), self.kind) {
            (false, _) => "Continue",
            (_, Kind::Gmail) if self.oauth() => "Sign in with Google",
            (_, Kind::Outlook) => "Sign in with Microsoft",
            _ => "Add account",
        };
        let first = self.step == Step::Kind;
        // There is nothing to go back to before the first account.
        let nowhere = first && (self.welcome || self.mail.accounts().is_empty());
        let change = self.step == Step::You && self.oauth() && !busy && !self.needs_client();
        let buttons = div()
            .pt(px(3.))
            .flex()
            .items_center()
            .gap(px(12.))
            .when(!first || busy, |d| {
                let label = if busy { "Cancel" } else { "Back" };
                d.child(button("back", label, false, p).on_click(cx.listener(|this, _, window, cx| this.back(window, cx))))
            })
            .when(change, |d| d.child(self.change_client_link(p, cx)))
            .child(div().flex_1())
            .when(first && !nowhere, |d| {
                d.child(button("cancel", "Cancel", false, p).on_click(cx.listener(|this, _, _, cx| this.cancel(cx))))
            })
            // Choosing an option goes on by itself.
            .when(self.choice().is_none(), |d| {
                d.child(
                    button("submit", action, true, p)
                        .when(busy, |d| d.opacity(0.5))
                        .on_click(cx.listener(|this, _, window, cx| this.proceed(window, cx))),
                )
            });
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).child(title.to_owned()))
                    .child(div().text_size(px(12.5)).line_height(px(18.)).text_color(p.muted).child(note.to_owned())),
            )
            .child(content)
            .children(self.status(p))
            .when(!nowhere, |d| d.child(buttons))
    }

    /// Changing an account that is there already.
    fn editor(&self, account: &Account, p: Palette, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let busy = self.running.is_some();
        let oauth = self.oauth();
        let action = match self.kind {
            Kind::Gmail if oauth => "Sign in with Google",
            Kind::Outlook => "Sign in with Microsoft",
            _ => "Sign in",
        };
        div()
            .flex()
            .flex_col()
            .gap(px(15.))
            .child(div().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).truncate().child(SharedString::from(account.email.clone())))
            .child(self.identity(account, p, window, cx))
            .when(account.is_gmail(), |d| d.child(self.tab_choice(account, p, cx)))
            .when(self.needs_client(), |d| d.child(self.client_fields(p, window, cx)))
            .when(!oauth, |d| d.child(self.password_field(p)))
            .children(self.status(p))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(!busy, |d| {
                        let label = if self.confirm_remove { "Really remove?" } else { "Remove account" };
                        d.child(button("remove", label, false, p).on_click(cx.listener(|this, _, _, cx| this.remove(cx))))
                    })
                    .when(oauth && !busy && !self.needs_client(), |d| d.child(self.change_client_link(p, cx)))
                    .child(div().flex_1())
                    .when(busy, |d| d.child(button("cancel", "Cancel", false, p).on_click(cx.listener(|this, _, _, cx| this.cancel(cx)))))
                    .child(
                        // Nothing to call attention to when all is well.
                        button("submit", action, self.needs_client(), p)
                            .when(busy, |d| d.opacity(0.5))
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
            .when(self.confirm_remove, |d| {
                let note = "This removes the account and its cached mail from this Mac. Nothing on the server changes.";
                d.child(div().text_size(px(12.)).line_height(px(17.)).text_color(p.muted).child(note))
            })
    }
}

impl Render for AccountForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette();
        let content = match self.existing.clone() {
            Some(account) => self.editor(&account, p, window, cx),
            None => self.wizard(p, window, cx),
        };
        div()
            .id("account-form")
            .key_context(menu::DIALOG)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NextField, window, cx| cycle(&this.fields(cx), false, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousField, window, cx| cycle(&this.fields(cx), true, window, cx)))
            .on_action(cx.listener(|this, _: &Back, window, cx| this.back(window, cx)))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| this.key(&e.keystroke.key, window, cx)))
            .overflow_y_scroll()
            .when(!self.welcome, |d| d.size_full())
            .when(self.welcome, |d| d.w(px(420.)).max_h_full().rounded(px(12.)).bg(p.page).border_1().border_color(p.line))
            .child(content.p(px(if self.welcome { 24. } else { 20. })))
    }
}

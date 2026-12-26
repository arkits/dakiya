//! The main window: folders, a message list and a reader.
//!
//! All data comes from the local store. Network work changes the store, which
//! emits events, and those reload what is on screen.

mod view;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use dakiya_core::html::{WebPage, WebTheme, web_page};
use dakiya_core::{Account, AccountColor, Body, CATEGORIES, Envelope, Event, Folder, Mail, Role, Settings};
use gpui::prelude::*;
use gpui::{
    App, ClipboardItem, Context, Entity, FocusHandle, Focusable, ScrollHandle, ScrollStrategy, SharedString, Subscription, Task,
    UniformListScrollHandle, Window,
};
use gpuikit::input::{InputState, InputStateEvent, SubmitOn};
use gpuikit::markdown::Markdown;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::AbortHandle;

use crate::account_form::AccountForm;
use crate::native::Sidebar;
use crate::settings::Target;
use crate::theme::PaletteExt;
use crate::web::WebPane;
use crate::{compose, icons, native, rt, settings, theme};

/// More than the default header limit of a few accounts together. A row is a
/// few hundred bytes, and only visible ones are laid out.
const MAX_ROWS: u32 = 50_000;
const MAX_HITS: u32 = 200;

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    AllInboxes,
    Folder(i64),
}

/// Which part of the inboxes to show: one of Gmail's categories, or everything.
/// Other accounts have no categories, and their mail counts as primary.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Category(&'static str),
    All,
}

const PRIMARY: Tab = Tab::Category(CATEGORIES[0]);

/// The folders behind a view.
fn shown(folders: &[Folder], view: View, tab: Tab) -> Vec<i64> {
    let inboxes: Vec<&Folder> = match view {
        View::AllInboxes => folders.iter().filter(|f| f.role == Role::Inbox).collect(),
        View::Folder(id) => folders.iter().filter(|f| f.id == id).collect(),
    };
    inboxes.into_iter().filter_map(|f| narrowed(folders, f, tab)).map(|f| f.id).collect()
}

/// The part of `inbox` that belongs in `tab`. Folders other than an inbox stay whole.
fn narrowed<'a>(folders: &'a [Folder], inbox: &'a Folder, tab: Tab) -> Option<&'a Folder> {
    let mut categories = folders.iter().filter(|f| f.role == Role::Category && f.account == inbox.account).peekable();
    let name = match tab {
        Tab::Category(name) if inbox.role == Role::Inbox => name,
        _ => return Some(inbox),
    };
    if categories.peek().is_none() {
        return (tab == PRIMARY).then_some(inbox);
    }
    // The whole inbox until the categories have been synced for the first time.
    categories.find(|f| f.name == name).map(|f| if tab == PRIMARY && f.uid_validity == 0 { inbox } else { f })
}

enum Reader {
    Empty,
    Loading(Instant),
    Failed(SharedString),
    Ready { body: Box<Body>, content: Content },
}

enum Content {
    /// Nothing to show.
    None,
    Text(Entity<Markdown>),
    Web {
        page: WebPage,
        /// With images from the network.
        images: bool,
        /// In the web view.
        placed: bool,
    },
}

struct Search {
    query: String,
    hits: Vec<Envelope>,
    notes: Vec<String>,
    /// The servers have not answered yet; `hits` are from this Mac.
    running: bool,
    _task: Task<()>,
}

pub struct Mailbox {
    mail: Mail,
    settings: Settings,
    /// Drawn by the system, below our own drawing.
    sidebar: Option<Sidebar>,
    accounts: Vec<Account>,
    folders: Vec<Folder>,
    view: View,
    tab: Tab,
    list: Vec<Envelope>,
    /// When the list on screen was asked for.
    asked: Instant,
    /// Being moved away. Hidden at once, before the server confirms.
    leaving: HashSet<i64>,
    /// Folders with nothing older to fetch, or where fetching failed.
    exhausted: HashSet<i64>,
    /// True once fetched, until the list on screen includes the result.
    loading_older: HashMap<i64, bool>,
    syncing: HashSet<i64>,
    /// The message in the reader. Kept while it is open, even if it leaves the list.
    selected: Option<Envelope>,
    reader: Reader,
    _reading: Option<Task<()>>,
    /// Made for the first HTML message.
    web: Option<Rc<WebPane>>,
    search_input: Entity<InputState>,
    search: Option<Search>,
    offline: HashMap<String, SharedString>,
    watchers: HashMap<String, AbortHandle>,
    /// To add the first account.
    welcome: Option<Entity<AccountForm>>,
    notice: Option<(SharedString, Task<()>)>,
    badge: Option<u32>,
    reloading: bool,
    reload_again: bool,
    list_scroll: UniformListScrollHandle,
    reader_scroll: ScrollHandle,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

fn web_theme(cx: &App) -> WebTheme {
    let p = cx.palette();
    let css = |c: gpui::Hsla| {
        let c = c.to_rgb();
        format!("rgb({:.0} {:.0} {:.0})", c.r * 255., c.g * 255., c.b * 255.)
    };
    WebTheme { dark: p.page.l < 0.5, page: css(p.page), text: css(p.text), link: css(p.accent) }
}

/// Shown instead of the mailbox when the local data can't be opened.
pub enum Root {
    Mailbox(Entity<Mailbox>),
    Failed(SharedString),
}

impl Root {
    pub fn new(mail: anyhow::Result<Mail>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        match mail {
            Ok(mail) => Self::Mailbox(cx.new(|cx| Mailbox::new(mail, window, cx))),
            Err(e) => Self::Failed(format!("{e:#}").into()),
        }
    }
}

impl Mailbox {
    fn new(mail: Mail, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search_input = cx.new(|cx| InputState::new_singleline(cx).submit_on(SubmitOn::Enter));
        let subscriptions = vec![
            cx.subscribe_in(&search_input, window, |this, _, e: &InputStateEvent, window, cx| match e {
                InputStateEvent::TextChanged => this.search_changed(cx),
                // Into the results.
                InputStateEvent::Submit => {
                    window.focus(&this.focus, cx);
                    if let Some(first) = this.rows().first().cloned() {
                        this.select(first, cx);
                    }
                }
                _ => {}
            }),
            cx.observe_window_appearance(window, |this, window, cx| {
                theme::apply(window.appearance(), cx);
                if let Reader::Ready { content: Content::Web { images, .. }, .. } = this.reader {
                    this.rebuild_page(images, cx);
                }
            }),
        ];

        let mut events = mail.subscribe();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let event = match events.recv().await {
                    Ok(e) => Some(e),
                    Err(RecvError::Lagged(_)) => None,
                    Err(RecvError::Closed) => return,
                };
                if this.update_in(cx, |this, window, cx| this.on_event(event, window, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();

        let accounts = mail.accounts();
        let folders = mail.folders(None).unwrap_or_default();
        let settings = mail.settings();
        let sidebar = Sidebar::new(window, view::SIDEBAR.into());
        sidebar.iter().for_each(|s| s.show(settings.show_sidebar));
        let mut this = Self {
            settings,
            sidebar,
            view: View::AllInboxes,
            tab: PRIMARY,
            folders,
            list: Vec::new(),
            asked: Instant::now(),
            leaving: HashSet::new(),
            exhausted: HashSet::new(),
            loading_older: HashMap::new(),
            syncing: HashSet::new(),
            selected: None,
            reader: Reader::Empty,
            _reading: None,
            web: None,
            search_input,
            search: None,
            offline: HashMap::new(),
            watchers: HashMap::new(),
            welcome: None,
            notice: None,
            badge: None,
            reloading: false,
            reload_again: false,
            list_scroll: UniformListScrollHandle::new(),
            reader_scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
            accounts: Vec::new(),
            mail,
        };
        window.focus(&this.focus, cx);
        for a in &accounts {
            this.watch(&a.id);
        }
        this.accounts = accounts;
        if this.accounts.is_empty() {
            this.welcome(window, cx);
        }
        this.reload(cx);
        this
    }

    fn watch(&mut self, account: &str) {
        let (mail, id) = (self.mail.clone(), account.to_owned());
        let task = rt::spawn(async move { mail.watch(&id).await });
        if let Some(old) = self.watchers.insert(account.to_owned(), task.abort_handle()) {
            old.abort();
        }
    }

    fn on_event(&mut self, event: Option<Event>, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Some(Event::Account { account }) => self.account_changed(&account, window, cx),
            Some(Event::Settings) => self.settings_changed(cx),
            Some(Event::Offline { account, error }) => {
                tracing::info!(account, "offline: {error}");
                self.offline.insert(account, error.into());
                cx.notify();
            }
            Some(Event::Online { account }) => {
                self.offline.remove(&account);
                self.exhausted.clear();
                cx.notify();
            }
            Some(Event::Folder { .. }) | None => self.reload(cx),
        }
    }

    // What is shown ----------------------------------------------------------

    fn rows(&self) -> &[Envelope] {
        match &self.search {
            Some(s) => &s.hits,
            None => &self.list,
        }
    }

    fn shown_folders(&self) -> Vec<i64> {
        shown(&self.folders, self.view, self.tab)
    }

    /// The tabs of the current view that have mail in them, or none if a single
    /// one would hold everything.
    fn tabs(&self) -> Vec<Tab> {
        let accounts: HashSet<&str> = match self.view {
            View::AllInboxes => self.accounts.iter().map(|a| a.id.as_str()).collect(),
            View::Folder(id) => self.folder(id).filter(|f| f.role == Role::Inbox).map(|f| f.account.as_str()).into_iter().collect(),
        };
        let used = |name: &str| {
            self.folders.iter().any(|f| f.role == Role::Category && f.name == name && f.total > 0 && accounts.contains(f.account.as_str()))
        };
        let others: Vec<Tab> = CATEGORIES[1..].iter().filter(|n| used(n)).map(|n| Tab::Category(n)).collect();
        if others.is_empty() {
            return others;
        }
        [PRIMARY].into_iter().chain(others).chain([Tab::All]).collect()
    }

    /// Unread messages in a tab of the current view.
    fn unread_in(&self, tab: Tab) -> u32 {
        shown(&self.folders, self.view, tab).into_iter().filter_map(|id| self.folder(id)).map(|f| f.unread).sum()
    }

    fn open_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab != tab {
            self.tab = tab;
            self.list.clear();
            self.asked = Instant::now();
            self.deselect();
            self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
            self.reload(cx);
        }
        self.open_view(self.view, window, cx);
    }

    fn folder(&self, id: i64) -> Option<&Folder> {
        self.folders.iter().find(|f| f.id == id)
    }

    /// Read everything on screen again. Calls made meanwhile are combined.
    fn reload(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.reloading, true) {
            self.reload_again = true;
            return;
        }
        let (mail, view, tab) = (self.mail.clone(), self.view, self.tab);
        let hits: Vec<i64> = self.search.iter().flat_map(|s| &s.hits).map(|e| e.id).collect();
        let selected = self.selected.as_ref().map(|e| e.id);
        cx.spawn(async move |this, cx| {
            let loaded = rt::blocking(move || -> anyhow::Result<_> {
                let folders = mail.folders(None)?;
                let list = mail.list(&shown(&folders, view, tab), MAX_ROWS, 0)?;
                // Hits that were moved are gone; the others may have new flags.
                let hits: HashMap<i64, Option<Envelope>> = hits.into_iter().map(|id| (id, mail.envelope(id).ok())).collect();
                let selected = selected.and_then(|id| mail.envelope(id).ok());
                Ok((folders, list, hits, selected))
            })
            .await;
            this.update(cx, |this, cx| {
                this.reloading = false;
                match loaded {
                    Ok((folders, list, mut hits, selected)) => {
                        this.folders = folders;
                        this.update_badge();
                        // Its last message may just have left.
                        if this.tab != PRIMARY && !this.tabs().contains(&this.tab) {
                            this.tab = PRIMARY;
                            this.reload_again = true;
                        }
                        if this.view == view && this.tab == tab {
                            this.list = list;
                            this.list.retain(|e| !this.leaving.contains(&e.id));
                        }
                        if let Some(s) = &mut this.search {
                            s.hits.retain_mut(|e| match hits.remove(&e.id) {
                                Some(Some(new)) => {
                                    *e = new;
                                    true
                                }
                                Some(None) => false,
                                // Found after the reload started.
                                None => true,
                            });
                        }
                        if let (Some(old), Some(new)) = (&mut this.selected, selected)
                            && old.id == new.id
                        {
                            *old = new;
                        }
                    }
                    Err(e) => this.say(format!("Could not read local mail: {e:#}"), cx),
                }
                if std::mem::take(&mut this.reload_again) {
                    this.reload(cx);
                } else {
                    this.loading_older.retain(|_, fetched| !*fetched);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Show a message at the bottom of the list for a while.
    fn say(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let clear = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(8)).await;
            this.update(cx, |this, cx| {
                this.notice = None;
                cx.notify();
            })
            .ok();
        });
        self.notice = Some((text.into(), clear));
        cx.notify();
    }

    fn open_view(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_search(cx);
        window.focus(&self.focus, cx);
        if self.view != view {
            self.view = view;
            self.list.clear();
            self.asked = Instant::now();
            self.deselect();
            self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
            self.reload(cx);
        }
        for id in self.shown_folders() {
            self.sync(id, cx);
        }
        cx.notify();
    }

    fn sync(&mut self, folder: i64, cx: &mut Context<Self>) {
        self.exhausted.remove(&folder);
        if !self.syncing.insert(folder) {
            return;
        }
        let mail = self.mail.clone();
        cx.spawn(async move |this, cx| {
            let result = rt::io(async move { mail.sync_folder(folder).await }).await;
            this.update(cx, |this, cx| {
                this.syncing.remove(&folder);
                if let Err(e) = result {
                    this.say(format!("Could not check for mail: {e:#}"), cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        for id in self.shown_folders() {
            self.sync(id, cx);
        }
        // An account waiting to reconnect tries again now.
        for id in self.offline.keys().cloned().collect::<Vec<_>>() {
            self.watch(&id);
        }
        cx.notify();
    }

    /// Fetch older mail once the oldest message of a folder comes into view.
    fn scrolled(&mut self, visible: Range<usize>, cx: &mut Context<Self>) {
        if self.search.is_some() {
            return;
        }
        for folder in self.shown_folders() {
            if self.exhausted.contains(&folder) || self.loading_older.contains_key(&folder) || self.syncing.contains(&folder) {
                continue;
            }
            if self.folder(folder).is_none_or(|f| self.offline.contains_key(&f.account)) {
                continue;
            }
            let Some(last) = self.list.iter().rposition(|e| e.folder_id == folder) else { continue };
            if visible.end + 30 < last {
                continue;
            }
            self.loading_older.insert(folder, false);
            let mail = self.mail.clone();
            cx.spawn(async move |this, cx| {
                let result = rt::io(async move { mail.load_older(folder).await }).await;
                this.update(cx, |this, cx| {
                    match result {
                        Ok(0) => {
                            this.loading_older.remove(&folder);
                            this.exhausted.insert(folder);
                        }
                        Ok(_) => {
                            this.loading_older.insert(folder, true);
                            this.reload(cx);
                        }
                        Err(e) => {
                            this.loading_older.remove(&folder);
                            // Not again until the next check for mail.
                            this.exhausted.insert(folder);
                            this.say(format!("Could not load older mail: {e:#}"), cx);
                        }
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    // Reading ----------------------------------------------------------------

    fn deselect(&mut self) {
        self.selected = None;
        self.reader = Reader::Empty;
        self._reading = None;
    }

    fn select(&mut self, e: Envelope, cx: &mut Context<Self>) {
        if self.selected.as_ref().is_some_and(|s| s.id == e.id) && !matches!(self.reader, Reader::Failed(_)) {
            return;
        }
        let (id, unread, mail, theme) = (e.id, e.unread && self.settings.mark_read, self.mail.clone(), web_theme(cx));
        let images = self.wants_images(&e);
        self.selected = Some(e);
        self.reader = Reader::Loading(Instant::now());
        self.reader_scroll.set_offset(Default::default());
        // Replacing the task cancels the previous one.
        self._reading = Some(cx.spawn(async move |this, cx| {
            // Holding down an arrow key shouldn't fetch everything it passes.
            cx.background_executor().timer(Duration::from_millis(90)).await;
            let fetch = mail.clone();
            let result = rt::io(async move {
                let (_, body) = fetch.body(id).await?;
                let page = body.html.as_ref().map(|html| web_page(html, images, &theme));
                let text = body.render();
                let text = (page.is_none() && !text.is_empty()).then(|| text.to_markdown());
                anyhow::Ok((body, page, text))
            })
            .await;
            let ok = result.is_ok();
            this.update(cx, |this, cx| {
                this.reader = match result {
                    Ok((body, page, text)) => {
                        let content = match (page, text) {
                            (Some(page), _) => Content::Web { page, images, placed: false },
                            (None, Some(t)) => Content::Text(cx.new(|cx| Markdown::new(t, cx))),
                            (None, None) => Content::None,
                        };
                        Reader::Ready { body: Box::new(body), content }
                    }
                    Err(e) => Reader::Failed(format!("{e:#}").into()),
                };
                cx.notify();
                if ok && unread {
                    this.run("mark as read", async move { mail.set_read(id, true).await }, cx);
                }
            })
            .ok();
        }));
        cx.notify();
    }

    /// Build the page of the open message again, for other colors or with images.
    fn rebuild_page(&mut self, remote_images: bool, cx: &mut Context<Self>) {
        let (Some(e), Reader::Ready { body, .. }) = (&self.selected, &self.reader) else { return };
        let Some(html) = body.html.clone() else { return };
        let (id, theme) = (e.id, web_theme(cx));
        cx.spawn(async move |this, cx| {
            let page = rt::blocking(move || web_page(&html, remote_images, &theme)).await;
            this.update(cx, |this, cx| {
                if let Reader::Ready { content, .. } = &mut this.reader
                    && this.selected.as_ref().is_some_and(|e| e.id == id)
                {
                    *content = Content::Web { page, images: remote_images, placed: false };
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Whether to load images without being asked. Not for junk, whose senders
    /// would learn that the address is in use.
    fn wants_images(&self, e: &Envelope) -> bool {
        self.settings.load_images && self.folder(e.folder_id).is_none_or(|f| f.role != Role::Junk)
    }

    fn load_images(&mut self, cx: &mut Context<Self>) {
        if let Reader::Ready { content: Content::Web { page, images: false, .. }, .. } = &self.reader
            && page.remote_images > 0
        {
            self.rebuild_page(true, cx);
        }
    }

    /// Bring the web view in line with the reader.
    fn update_web(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Reader::Ready { content: Content::Web { page, placed, .. }, .. }, Some(e)) = (&mut self.reader, &self.selected) else {
            return self.web.iter().for_each(|w| w.hide());
        };
        if self.web.is_none() {
            let (this, handle, cx_async) = (cx.weak_entity(), window.window_handle(), cx.to_async());
            let clicked = move || {
                let focus = |_, window: &mut Window, cx: &mut App| {
                    this.update(cx, |this, cx| window.focus(&this.focus, cx)).ok();
                };
                handle.update(&mut cx_async.clone(), focus).ok();
            };
            self.web = WebPane::new(self.mail.clone(), window, cx, clicked).map(Rc::new);
        }
        let Some(web) = &self.web else { return };
        if !std::mem::replace(placed, true) {
            web.load(e.id, page, cx.palette().page, self.settings.text_size);
        }
    }

    /// The web view, if a message is in it.
    fn page(&self) -> Option<&Rc<WebPane>> {
        let shown = matches!(self.reader, Reader::Ready { content: Content::Web { .. }, .. });
        self.web.as_ref().filter(|_| shown)
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let rows = self.rows();
        let current = self.selected.as_ref().and_then(|s| rows.iter().position(|e| e.id == s.id));
        let next = match current {
            Some(i) => i.saturating_add_signed(by).min(rows.len().saturating_sub(1)),
            None => 0,
        };
        self.go_to(next, cx);
    }

    fn go_to(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(e) = self.rows().get(index).cloned() {
            self.list_scroll.scroll_to_item(index, ScrollStrategy::Nearest);
            self.select(e, cx);
        }
    }

    // Acting on the open message ----------------------------------------------

    /// Run something in the background and only report failure.
    fn run(&mut self, what: &'static str, work: impl Future<Output = anyhow::Result<()>> + Send + 'static, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            if let Err(e) = rt::io(work).await {
                this.update(cx, |this, cx| this.say(format!("Could not {what}: {e:#}"), cx)).ok();
            }
        })
        .detach();
    }

    fn file(&mut self, trash: bool, cx: &mut Context<Self>) {
        let Some(e) = &self.selected else { return };
        let id = e.id;
        let index = self.rows().iter().position(|e| e.id == id);
        self.leaving.insert(id);
        self.list.retain(|e| e.id != id);
        if let Some(s) = &mut self.search {
            s.hits.retain(|e| e.id != id);
        }
        self.deselect();
        // On to the message that took its place, or the new last one.
        if let Some(i) = index
            && !self.rows().is_empty()
        {
            self.go_to(i.min(self.rows().len() - 1), cx);
        }
        let mail = self.mail.clone();
        cx.spawn(async move |this, cx| {
            let result = rt::io(async move { if trash { mail.trash(id).await } else { mail.archive(id).await } }).await;
            this.update(cx, |this, cx| {
                this.leaving.remove(&id);
                if let Err(e) = result {
                    this.say(format!("Could not {}: {e:#}", if trash { "move to Trash" } else { "archive" }), cx);
                    this.reload(cx);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn toggle_read(&mut self, cx: &mut Context<Self>) {
        let Some(e) = &self.selected else { return };
        let (mail, id, read) = (self.mail.clone(), e.id, e.unread);
        self.run("change the message", async move { mail.set_read(id, read).await }, cx);
    }

    fn toggle_star(&mut self, cx: &mut Context<Self>) {
        let Some(e) = &self.selected else { return };
        let (mail, id, on) = (self.mail.clone(), e.id, !e.flagged);
        self.run("change the message", async move { mail.set_flagged(id, on).await }, cx);
    }

    fn save_attachment(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(e) = &self.selected else { return };
        let (mail, id, dir) = (self.mail.clone(), e.id, self.settings.attachments_dir());
        self.say("Downloading…", cx);
        cx.spawn(async move |this, cx| {
            let result = rt::io(async move {
                let dir = dir?;
                std::fs::create_dir_all(&dir)?;
                mail.save_attachment(id, index, &dir).await
            })
            .await;
            this.update(cx, |this, cx| match result {
                Ok(path) => {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    this.say(format!("Saved {name} to {}", this.attachments_folder()), cx);
                    cx.reveal_path(&path);
                }
                Err(e) => this.say(format!("Could not save the attachment: {e:#}"), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Name of the folder that attachments go to.
    fn attachments_folder(&self) -> String {
        let dir = self.settings.attachments_dir().ok();
        dir.as_deref().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Downloads".into())
    }

    /// Open the sender's HTML in the browser, with images if they are loaded here.
    fn show_original(&mut self, cx: &mut Context<Self>) {
        let images = matches!(self.reader, Reader::Ready { content: Content::Web { images: true, .. }, .. });
        let Some(e) = &self.selected else { return };
        let (mail, id) = (self.mail.clone(), e.id);
        self.run(
            "open the original",
            async move {
                let path = mail.export_html(id, images).await?;
                std::process::Command::new("open").arg(path).spawn()?;
                Ok(())
            },
            cx,
        );
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(web) = self.page() {
            web.copy();
        } else if let Reader::Ready { content: Content::Text(text), .. } = &self.reader
            && let Some(s) = text.read(cx).selected_text()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(s));
        }
    }

    fn select_all(&mut self) {
        if let Some(web) = self.page() {
            web.select_all();
        }
    }

    // Writing ----------------------------------------------------------------

    fn new_message(&mut self, cx: &mut Context<Self>) {
        let account = match self.view {
            View::Folder(id) => self.folder(id).map(|f| f.account.clone()),
            View::AllInboxes => None,
        };
        match self.mail.compose(account.as_deref()) {
            Ok(draft) => compose::open(self.mail.clone(), draft, cx),
            Err(e) => self.say(format!("{e:#}"), cx),
        }
    }

    fn answer(&mut self, kind: Answer, cx: &mut Context<Self>) {
        let Some(e) = &self.selected else { return };
        let (mail, id) = (self.mail.clone(), e.id);
        cx.spawn(async move |this, cx| {
            let from = mail.clone();
            let draft = rt::io(async move {
                match kind {
                    Answer::Reply => from.reply(id, false).await,
                    Answer::ReplyAll => from.reply(id, true).await,
                    Answer::Forward => from.forward(id).await,
                }
            })
            .await;
            this.update(cx, |this, cx| match draft {
                Ok(draft) => cx.defer(move |cx| compose::open(mail, draft, cx)),
                Err(e) => this.say(format!("Could not open the message: {e:#}"), cx),
            })
            .ok();
        })
        .detach();
    }

    // Searching --------------------------------------------------------------

    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.search_input.focus_handle(cx), cx);
        self.search_input.update(cx, |s, cx| {
            let end = s.content().len();
            s.set_selected_range(0..end);
            cx.notify();
        });
    }

    fn leave_search(&mut self, cx: &mut Context<Self>) {
        if self.search.take().is_some() {
            self.deselect();
        }
        self.search_input.update(cx, |s, cx| s.set_content_silent("", cx));
        cx.notify();
    }

    /// Search one account when a folder of it is open, otherwise all of them.
    fn search_scope(&self) -> Option<String> {
        match self.view {
            View::AllInboxes => None,
            View::Folder(id) => self.folder(id).map(|f| f.account.clone()),
        }
    }

    fn search_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.search_input.read(cx).content().trim().to_owned();
        if self.search.as_ref().is_some_and(|s| s.query == query) {
            return;
        }
        if query.is_empty() {
            return self.leave_search(cx);
        }
        let (mail, scope, q) = (self.mail.clone(), self.search_scope(), query.clone());
        let task = cx.spawn(async move |this, cx| {
            // What is already here, right away.
            cx.background_executor().timer(Duration::from_millis(60)).await;
            let (m, s, text) = (mail.clone(), scope.clone(), q.clone());
            let local = rt::blocking(move || m.search_local(s.as_deref(), None, &text, MAX_HITS)).await;
            this.update(cx, |this, cx| {
                if let (Some(s), Ok(hits)) = (&mut this.search, local) {
                    s.hits = hits;
                    this.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
                    cx.notify();
                }
            })
            .ok();
            // Then the servers, once typing pauses.
            cx.background_executor().timer(Duration::from_millis(500)).await;
            let result = rt::io(async move { mail.search(scope.as_deref(), None, &q, MAX_HITS).await }).await;
            this.update(cx, |this, cx| {
                if let Some(s) = &mut this.search {
                    s.running = false;
                    match result {
                        Ok(r) => (s.hits, s.notes) = (r.hits, r.notes),
                        Err(e) => s.notes = vec![format!("{e:#}")],
                    }
                    cx.notify();
                }
            })
            .ok();
        });
        if self.search.is_none() {
            self.asked = Instant::now();
        }
        // Keep the old hits until there are new ones, so the list doesn't flash.
        let hits = self.search.take().map(|s| s.hits).unwrap_or_default();
        self.search = Some(Search { query, hits, notes: Vec::new(), running: true, _task: task });
        cx.notify();
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.leave_search(cx);
    }

    // Accounts and settings ---------------------------------------------------

    /// Ask for the first account. There is nothing else to show.
    fn welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mail = self.mail.clone();
        self.welcome = Some(cx.new(|cx| AccountForm::new(mail, None, true, window, cx)));
        cx.notify();
    }

    fn account_changed(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.accounts = self.mail.accounts();
        self.offline.remove(id);
        if self.accounts.iter().any(|a| a.id == id) {
            if self.welcome.take().is_some() {
                window.focus(&self.focus, cx);
            }
            // Starts with a sync, which also makes the inbox tabs.
            self.watch(id);
        } else {
            if let Some(w) = self.watchers.remove(id) {
                w.abort();
            }
            self.view = View::AllInboxes;
            self.list.clear();
            self.leave_search(cx);
            self.deselect();
            if self.accounts.is_empty() {
                self.welcome(window, cx);
            }
        }
        self.reload(cx);
        cx.notify();
    }

    fn settings_changed(&mut self, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.settings, self.mail.settings());
        self.accounts = self.mail.accounts();
        self.sidebar.iter().for_each(|s| s.show(self.settings.show_sidebar));
        if old.icon != self.settings.icon {
            icons::apply(self.settings.icon.as_deref());
        }
        self.update_badge();
        if let (Reader::Ready { content: Content::Web { images, .. }, .. }, Some(e)) = (&self.reader, &self.selected) {
            let current = *images;
            let images = if old.load_images == self.settings.load_images { current } else { self.wants_images(e) };
            if images != current || old.text_size != self.settings.text_size {
                self.rebuild_page(images, cx);
            }
        }
        cx.notify();
    }

    fn update_badge(&mut self) {
        let unread = self.folders.iter().filter(|f| f.role == Role::Inbox).map(|f| self.inbox_unread(f)).sum();
        let badge = if self.settings.dock_badge { unread } else { 0 };
        if self.badge.replace(badge) != Some(badge) {
            native::dock_badge(badge);
        }
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = self.mail.change_settings(|s| s.show_sidebar = !s.show_sidebar) {
            self.say(format!("{e:#}"), cx);
        }
    }

    /// Hide or show an account's folders.
    fn toggle_account(&mut self, id: &str, cx: &mut Context<Self>) {
        let change = |s: &mut Settings| match s.collapsed.iter().position(|c| c == id) {
            Some(i) => drop(s.collapsed.remove(i)),
            None => s.collapsed.push(id.to_owned()),
        };
        if let Err(e) = self.mail.change_settings(change) {
            self.say(format!("{e:#}"), cx);
        }
    }

    /// The color of an account, or none while there is only one.
    fn account_color(&self, id: &str) -> Option<AccountColor> {
        let account = self.accounts.iter().find(|a| a.id == id)?;
        (self.accounts.len() > 1).then(|| account.color())
    }

    /// Settings of one account.
    fn open_account(&self, id: &str, cx: &mut Context<Self>) {
        let target = Target::Account(id.to_owned());
        cx.defer(move |cx| settings::open(target, cx));
    }
}

#[derive(Clone, Copy)]
enum Answer {
    Reply,
    ReplyAll,
    Forward,
}

impl Focusable for Mailbox {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

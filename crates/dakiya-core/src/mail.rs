//! The engine: accounts, sync, reading, searching, filing and sending.

use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast};

use crate::config::{self, Account, AccountColor, Auth, Config, OAuthClient, Protocol, Provider, Settings, Storage};
use crate::imap::{Credential, Imap};
use crate::mime::{self, AttachmentInfo, Body};
use crate::net::Rejected;
use crate::oauth::{Resource, Tokenizer};
use crate::pop::Pop;
use crate::query::Query;
use crate::secrets::Secrets;
use crate::send::{self, Draft};
use crate::store::{ANSWERED, CATEGORIES, Envelope, FLAGGED, Folder, Incoming, Role, SEEN, StorageStats, Store};

/// Headers fetched the first time a folder is opened, and per older page.
const PAGE: u32 = 300;
/// With more new mail than this, start the window over instead of catching up.
const MAX_CATCH_UP: usize = 2_000;
/// Connections per account. Gmail allows 15 in total across all clients.
const MAX_CONNECTIONS: usize = 4;
/// How long to trust the sums that are kept for a category. Counting again
/// means listing all of its messages.
const RECOUNT: Duration = Duration::from_secs(6 * 60 * 60);
/// Largest embedded image to show, as transferred.
const MAX_INLINE: u64 = 25 << 20;
/// Check a pooled connection before reuse if it sat idle this long.
const STALE: Duration = Duration::from_secs(20);

#[derive(Debug, Clone)]
pub enum Event {
    /// The cached contents of a folder changed.
    Folder {
        account: String,
        folder: i64,
    },
    /// Background work failed; it will be retried.
    Offline {
        account: String,
        error: String,
    },
    Online {
        account: String,
    },
    /// An account was added, signed in to again, removed, or has other tabs.
    /// [`Mail::watch`] it from the start.
    Account {
        account: String,
    },
    /// Something in [`Config`] changed that needs no new connection.
    Settings,
}

#[derive(Debug, Clone, Default)]
pub struct SearchResult {
    pub hits: Vec<Envelope>,
    /// Accounts or folders that could not be searched, or only partly.
    pub notes: Vec<String>,
}

#[derive(Clone)]
pub struct Mail {
    inner: Arc<Inner>,
}

struct Inner {
    home: PathBuf,
    config: RwLock<Config>,
    store: Store,
    secrets: Secrets,
    tokens: Tokenizer,
    pools: Mutex<HashMap<String, Arc<Pool>>>,
    events: broadcast::Sender<Event>,
    /// When all messages of a category were last counted.
    counted: Mutex<HashMap<i64, Instant>>,
}

struct Pool {
    idle: Mutex<Vec<(Imap, Instant)>>,
    slots: Arc<Semaphore>,
}

/// A borrowed connection. It returns to the pool only after [`Lease::done`];
/// if an operation fails half way the connection is dropped, since its state
/// is unknown.
struct Lease {
    imap: Option<Imap>,
    pool: Arc<Pool>,
    _slot: OwnedSemaphorePermit,
}

impl Deref for Lease {
    type Target = Imap;
    fn deref(&self) -> &Imap {
        self.imap.as_ref().expect("present until done")
    }
}

impl DerefMut for Lease {
    fn deref_mut(&mut self) -> &mut Imap {
        self.imap.as_mut().expect("present until done")
    }
}

impl Lease {
    fn done(mut self) {
        let imap = self.imap.take().expect("present until done");
        self.pool.idle.lock().unwrap().push((imap, Instant::now()));
    }
}

impl Mail {
    /// Open the default home, or `DAKIYA_HOME`.
    pub fn open() -> Result<Self> {
        Self::open_at(&config::home()?)
    }

    pub fn open_at(home: &Path) -> Result<Self> {
        let config = Config::load(home)?;
        std::fs::create_dir_all(home).with_context(|| format!("creating {}", home.display()))?;
        let store = Store::open(&home.join("mail.db"), body_limit(&config.storage))?;
        let secrets = Secrets::open(home);
        let inner = Inner {
            home: home.into(),
            store,
            tokens: Tokenizer::new(secrets.clone())?,
            secrets,
            pools: Mutex::default(),
            events: broadcast::channel(256).0,
            counted: Mutex::default(),
            config: RwLock::new(config),
        };
        Ok(Self { inner: Arc::new(inner) })
    }

    pub fn config(&self) -> Config {
        self.inner.config.read().unwrap().clone()
    }

    pub fn accounts(&self) -> Vec<Account> {
        self.inner.config.read().unwrap().accounts.clone()
    }

    pub fn account(&self, id: &str) -> Result<Account> {
        self.inner.config.read().unwrap().account(id).cloned()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    fn emit(&self, e: Event) {
        // Fails only when nobody is listening.
        self.inner.events.send(e).ok();
    }

    fn changed(&self, f: &Folder) {
        self.emit(Event::Folder { account: f.account.clone(), folder: f.id });
    }

    fn update_config<R>(&self, f: impl FnOnce(&mut Config) -> Result<R>) -> Result<R> {
        let mut cfg = self.inner.config.write().unwrap();
        // Start from the file, so the app and the CLI don't undo each other's edits.
        let mut next = Config::load(&self.inner.home)?;
        let r = f(&mut next)?;
        next.save(&self.inner.home)?;
        *cfg = next;
        Ok(r)
    }

    pub fn settings(&self) -> Settings {
        self.inner.config.read().unwrap().settings.clone()
    }

    pub fn change_settings(&self, change: impl FnOnce(&mut Settings)) -> Result<()> {
        self.update_config(|c| {
            change(&mut c.settings);
            Ok(())
        })?;
        self.emit(Event::Settings);
        Ok(())
    }

    /// Change what may be kept on disk, and drop what is over the new limits.
    pub fn change_storage(&self, change: impl FnOnce(&mut Storage)) -> Result<()> {
        let storage = self.update_config(|c| {
            change(&mut c.storage);
            Ok(c.storage.clone())
        })?;
        self.inner.store.set_body_limit(body_limit(&storage))?;
        self.prune()?;
        self.emit(Event::Settings);
        Ok(())
    }

    // Accounts ---------------------------------------------------------------

    /// Change the name and signature that an account writes with.
    pub fn set_identity(&self, id: &str, name: &str, signature: &str) -> Result<()> {
        let id = self.account(id)?.id;
        self.update_config(|c| {
            for a in c.accounts.iter_mut().filter(|a| a.id == id) {
                (a.name, a.signature) = (name.trim().into(), signature.trim_end().into());
            }
            Ok(())
        })?;
        self.emit(Event::Settings);
        Ok(())
    }

    pub fn set_color(&self, id: &str, color: AccountColor) -> Result<()> {
        let id = self.account(id)?.id;
        self.update_config(|c| {
            c.accounts.iter_mut().filter(|a| a.id == id).for_each(|a| a.color = Some(color));
            Ok(())
        })?;
        self.emit(Event::Settings);
        Ok(())
    }

    pub fn set_oauth_client(&self, provider: Provider, client: OAuthClient) -> Result<()> {
        self.update_config(|c| {
            match provider {
                Provider::Gmail => c.oauth.google = Some(client),
                Provider::Outlook => c.oauth.microsoft = Some(client),
                Provider::Custom => bail!("OAuth is only supported for Gmail and Outlook"),
            }
            Ok(())
        })
    }

    /// Choose which inbox tabs a Gmail account has besides Primary, to match its
    /// settings there. Takes effect with the next [`Mail::sync_account`].
    pub fn set_tabs(&self, id: &str, tabs: &[&str]) -> Result<()> {
        let id = self.account(id)?.id;
        let find = |t: &&str| CATEGORIES[1..].iter().find(|c| c.eq_ignore_ascii_case(t)).map(|c| c.to_lowercase());
        let tabs = tabs.iter().map(|t| find(t).with_context(|| format!("Gmail has no tab {t:?}"))).collect::<Result<Vec<_>>>()?;
        self.update_config(|c| {
            c.accounts.iter_mut().filter(|a| a.id == id).for_each(|a| a.tabs = Some(tabs.clone()));
            Ok(())
        })?;
        self.emit(Event::Account { account: id });
        Ok(())
    }

    pub fn has_oauth_client(&self, provider: Provider) -> bool {
        crate::oauth::is_configured(&self.config().oauth, provider)
    }

    /// Sign in, check that it works, then save the account. `password` is
    /// ignored for OAuth, where `open_browser` receives the sign-in URL.
    pub async fn add_account(&self, account: Account, password: Option<&str>, open_browser: impl FnOnce(&str)) -> Result<()> {
        account.validate()?;
        ensure!(!self.accounts().iter().any(|a| a.id == account.id), "account {:?} already exists", account.id);
        // Runs on failure, and also when the caller gives up waiting.
        struct Forget<'a>(&'a Mail, &'a str, bool);
        impl Drop for Forget<'_> {
            fn drop(&mut self) {
                if self.2 {
                    self.0.inner.secrets.forget(self.1).ok();
                    self.0.inner.tokens.forget(self.1);
                }
            }
        }
        let mut forget = Forget(self, &account.id, true);
        self.sign_in(&account, password, open_browser).await?;
        self.verify(&account).await?;
        self.update_config(|c| c.add(account.clone()))?;
        forget.2 = false;
        self.emit(Event::Account { account: account.id.clone() });
        Ok(())
    }

    /// Replace the stored credentials of an existing account.
    pub async fn login(&self, id: &str, password: Option<&str>, open_browser: impl FnOnce(&str)) -> Result<()> {
        let account = self.account(id)?;
        self.sign_in(&account, password, open_browser).await?;
        self.inner.pools.lock().unwrap().remove(&account.id);
        self.verify(&account).await?;
        self.emit(Event::Account { account: account.id });
        Ok(())
    }

    async fn sign_in(&self, account: &Account, password: Option<&str>, open_browser: impl FnOnce(&str)) -> Result<()> {
        match account.auth {
            Auth::Password => {
                let password = password.filter(|p| !p.is_empty()).context("a password is required")?;
                self.inner.secrets.set_password(&account.id, password)
            }
            Auth::OAuth => self.inner.tokens.login(account, &self.config().oauth, open_browser).await,
        }
    }

    /// Check that the server accepts the saved credentials.
    pub async fn verify(&self, account: &Account) -> Result<()> {
        match account.protocol {
            Protocol::Imap => {
                let imap = self.connect(account).await?;
                imap.logout().await;
            }
            Protocol::Pop => self.pop(account).await?.quit().await,
        }
        Ok(())
    }

    /// Remove an account, its credentials and its cached mail from this Mac.
    pub fn remove_account(&self, id: &str) -> Result<()> {
        let account = self.account(id)?;
        self.update_config(|c| {
            c.accounts.retain(|a| a.id != account.id);
            c.settings.default_account.take_if(|id| *id == account.id);
            c.settings.collapsed.retain(|id| *id != account.id);
            Ok(())
        })?;
        self.inner.pools.lock().unwrap().remove(&account.id);
        self.inner.tokens.forget(&account.id);
        let forgotten = self.inner.secrets.forget(&account.id).and_then(|()| self.inner.store.forget_account(&account.id));
        // It is gone from the configuration in any case.
        self.emit(Event::Account { account: account.id });
        forgotten
    }

    async fn credential(&self, account: &Account) -> Result<Credential> {
        match account.auth {
            Auth::OAuth => Ok(Credential::Token(self.inner.tokens.token(account, &self.config().oauth, Resource::Mail).await?)),
            Auth::Password => {
                // The Keychain may stop to ask the user for permission.
                let (secrets, id) = (self.inner.secrets.clone(), account.id.clone());
                Ok(Credential::Password(tokio::task::spawn_blocking(move || secrets.password(&id)).await??))
            }
        }
    }

    async fn connect(&self, account: &Account) -> Result<Imap> {
        let credential = self.credential(account).await?;
        Imap::connect(account, &credential).await.inspect_err(|e| self.check_rejected(account, e))
    }

    /// Don't keep trying credentials that the server turned down.
    fn check_rejected(&self, account: &Account, e: &anyhow::Error) {
        if e.is::<Rejected>() {
            self.inner.secrets.reread(&account.id);
            self.inner.tokens.forget(&account.id);
        }
    }

    fn pool(&self, account: &str) -> Arc<Pool> {
        let mut pools = self.inner.pools.lock().unwrap();
        pools
            .entry(account.into())
            .or_insert_with(|| Arc::new(Pool { idle: Mutex::default(), slots: Arc::new(Semaphore::new(MAX_CONNECTIONS)) }))
            .clone()
    }

    async fn imap(&self, account: &Account) -> Result<Lease> {
        self.lease(account, STALE).await
    }

    /// Borrow a connection, checking first that it is alive if it has been
    /// idle for `trust` or longer.
    async fn lease(&self, account: &Account, trust: Duration) -> Result<Lease> {
        ensure!(account.protocol == Protocol::Imap, "{} uses POP, which only supports reading the inbox", account.id);
        let pool = self.pool(&account.id);
        let slot = pool.slots.clone().acquire_owned().await?;
        loop {
            let Some((mut imap, since)) = pool.idle.lock().unwrap().pop() else { break };
            if since.elapsed() >= trust {
                let alive = tokio::time::timeout(Duration::from_secs(5), imap.noop()).await;
                if !matches!(alive, Ok(Ok(()))) {
                    continue;
                }
            }
            return Ok(Lease { imap: Some(imap), pool, _slot: slot });
        }
        let imap = self.connect(account).await?;
        Ok(Lease { imap: Some(imap), pool, _slot: slot })
    }

    /// POP servers lock the mailbox, so callers hold the account's only slot.
    async fn pop(&self, account: &Account) -> Result<Pop> {
        let Credential::Password(password) = self.credential(account).await? else { bail!("POP needs a password") };
        Pop::connect(account, &password).await.inspect_err(|e| self.check_rejected(account, e))
    }

    async fn pop_slot(&self, account: &Account) -> Result<OwnedSemaphorePermit> {
        Ok(self.pool(&account.id).slots.clone().acquire_many_owned(MAX_CONNECTIONS as u32).await?)
    }

    // Folders and lists ------------------------------------------------------

    pub fn folders(&self, account: Option<&str>) -> Result<Vec<Folder>> {
        self.inner.store.folders(account)
    }

    pub fn folder(&self, id: i64) -> Result<Folder> {
        self.inner.store.folder(id)
    }

    /// A folder by name or role (`inbox`, `sent`, `trash`, ...).
    pub fn find_folder(&self, account: &str, name: &str) -> Result<Folder> {
        let folders = self.folders(Some(account))?;
        ensure!(!folders.is_empty(), "{account} has not been synced yet; run `dakiya sync`");
        let role = |f: &Folder| format!("{:?}", f.role).eq_ignore_ascii_case(name) && f.role != Role::Other;
        folders
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case(name))
            .or_else(|| folders.iter().find(|f| role(f)))
            .cloned()
            .with_context(|| format!("{account} has no folder {name:?}"))
    }

    pub fn list(&self, folders: &[i64], limit: u32, offset: u32) -> Result<Vec<Envelope>> {
        self.inner.store.list(folders, limit, offset)
    }

    pub fn envelope(&self, id: i64) -> Result<Envelope> {
        self.inner.store.envelope(id)
    }

    // Sync -------------------------------------------------------------------

    /// Refresh the folder list and the inbox.
    pub async fn sync_account(&self, id: &str) -> Result<()> {
        let account = self.account(id)?;
        if account.protocol == Protocol::Pop {
            self.inner.store.set_folders(&account.id, &[("INBOX".into(), "Inbox".into(), Role::Inbox)])?;
        } else {
            let mut c = self.lease(&account, Duration::ZERO).await?;
            let mut folders = c.folders().await?;
            if c.is_gmail()
                && let Some(inbox) = folders.iter().find(|f| f.2 == Role::Inbox).map(|f| f.0.clone())
            {
                folders.extend(Folder::categories(&inbox, |name| account.has_tab(name)));
            }
            c.done();
            self.inner.store.set_folders(&account.id, &folders)?;
        }
        self.sync_inbox(&account.id).await
    }

    /// Refresh the inbox and, on Gmail, its categories.
    async fn sync_inbox(&self, account: &str) -> Result<()> {
        self.sync_folder(self.find_folder(account, "inbox")?.id).await?;
        for f in self.folders(Some(account))?.iter().filter(|f| f.role == Role::Category) {
            // The inbox itself is what counts.
            if let Err(e) = self.sync_folder(f.id).await {
                tracing::warn!("category {}: {e:#}", f.name);
            }
        }
        Ok(())
    }

    /// Update the unread counts of every folder. One round trip each.
    pub async fn refresh_counts(&self, id: &str) -> Result<()> {
        let account = self.account(id)?;
        if account.protocol == Protocol::Pop {
            return Ok(());
        }
        let mut c = self.imap(&account).await?;
        for f in self.folders(Some(&account.id))?.into_iter().filter(|f| f.role != Role::Category) {
            // One unreadable folder shouldn't hide the others' counts.
            match c.counts(f.mailbox()).await {
                Ok(n) if n != (f.total, f.unread) => {
                    self.inner.store.set_counts(f.id, n.0, n.1)?;
                    self.changed(&f);
                }
                Ok(_) => {}
                Err(e) => tracing::debug!("counts for folder {}: {e:#}", f.id),
            }
        }
        c.done();
        Ok(())
    }

    /// Bring the cached window of a folder up to date: new mail, flag changes
    /// and removals.
    pub async fn sync_folder(&self, folder: i64) -> Result<()> {
        let f = self.folder(folder)?;
        let account = self.account(&f.account)?;
        if account.protocol == Protocol::Pop {
            self.sync_pop(&account, &f, false).await?;
            self.changed(&f);
            return Ok(());
        }
        if let Some(filter) = f.filter() {
            return self.sync_category(&account, &f, &filter).await;
        }
        let store = &self.inner.store;
        let mut c = self.lease(&account, Duration::ZERO).await?;
        let (total, unread) = c.counts(f.mailbox()).await?;
        let m = c.select(f.mailbox()).await?;
        let validity = m.uid_validity.unwrap_or(0);
        if f.uid_validity != 0 && f.uid_validity != validity {
            store.reset_folder(f.id)?;
        }
        let f = self.folder(folder)?;
        let mut window = store.window(f.id)?;
        let modseq = m.highest_modseq.unwrap_or(0);
        let next = m.uid_next.unwrap_or(0);

        let unchanged = modseq != 0 && modseq == f.modseq && next != 0 && next == f.uid_next && total == f.total;
        if !unchanged && m.exists == 0 {
            store.remove(f.id, &window.iter().map(|w| w.0).collect::<Vec<_>>())?;
        } else if !unchanged {
            if let Some(&(newest, _)) = window.last() {
                let mut fresh = Vec::new();
                if next == 0 || next > newest + 1 {
                    // `n:*` always matches the last message, even below n.
                    fresh = c.search(&format!("UID {}:*", newest + 1)).await?;
                    fresh.retain(|u| *u > newest);
                }
                if fresh.len() > MAX_CATCH_UP {
                    store.remove(f.id, &window.iter().map(|w| w.0).collect::<Vec<_>>())?;
                    window.clear();
                } else {
                    let server: HashMap<u32, u32> = c.flags(window[0].0, newest).await?.into_iter().collect();
                    let gone: Vec<u32> = window.iter().map(|w| w.0).filter(|u| !server.contains_key(u)).collect();
                    let changed: Vec<(u32, u32)> =
                        window.iter().filter_map(|(u, old)| server.get(u).filter(|n| *n != old).map(|n| (*u, *n))).collect();
                    // Anything the server has inside our range that we don't.
                    let have: std::collections::HashSet<u32> = window.iter().map(|w| w.0).collect();
                    fresh.extend(server.keys().filter(|u| !have.contains(u)));
                    store.remove(f.id, &gone)?;
                    store.set_flags(f.id, &changed)?;
                    let fetched = c.headers_by_uid(&fresh).await?;
                    store.upsert(f.id, &fetched, true)?;
                }
            }
            if window.is_empty() {
                let from = m.exists.saturating_sub(PAGE - 1).max(1);
                let fetched = c.headers(&format!("{from}:{}", m.exists), false).await?;
                store.upsert(f.id, &fetched, true)?;
            }
        }
        c.done();
        store.set_counts(f.id, total, unread)?;
        store.set_sync_state(f.id, validity, next, modseq)?;
        self.changed(&f);
        Ok(())
    }

    /// The same for a category, whose messages are scattered over the inbox.
    async fn sync_category(&self, account: &Account, f: &Folder, filter: &str) -> Result<()> {
        let store = &self.inner.store;
        let mut c = self.lease(account, Duration::ZERO).await?;
        let m = c.select(f.mailbox()).await?;
        let validity = m.uid_validity.unwrap_or(0);
        if f.uid_validity != 0 && f.uid_validity != validity {
            store.reset_folder(f.id)?;
            self.inner.counted.lock().unwrap().remove(&f.id);
        }
        let f = &self.folder(f.id)?;
        let (modseq, next) = (m.highest_modseq.unwrap_or(0), m.uid_next.unwrap_or(0));
        let recount = self.inner.counted.lock().unwrap().get(&f.id).is_none_or(|t| t.elapsed() > RECOUNT);
        if !recount && modseq != 0 && modseq == f.modseq && next == f.uid_next {
            c.done();
            return Ok(());
        }

        let mut window: HashMap<u32, u32> = store.window(f.id)?.into_iter().collect();
        // Everything when counting, otherwise only the part that is cached.
        let oldest = window.keys().min().copied().unwrap_or(0);
        let range = if recount || window.is_empty() { String::new() } else { format!("UID {oldest}:* ") };
        let found = if m.exists == 0 { Vec::new() } else { c.search(&format!("{range}{filter}")).await? };
        let mut current: Vec<u32> = found.iter().copied().filter(|u| *u >= oldest).collect();
        if current.iter().filter(|u| !window.contains_key(u)).count() > MAX_CATCH_UP {
            store.remove(f.id, &window.keys().copied().collect::<Vec<_>>())?;
            window.clear();
        }
        if window.is_empty() {
            current.truncate(PAGE as usize);
        }

        let here: std::collections::HashSet<u32> = current.iter().copied().collect();
        let gone: Vec<u32> = window.keys().copied().filter(|u| !here.contains(u)).collect();
        let (kept, fresh): (Vec<u32>, Vec<u32>) = current.iter().partition(|u| window.contains_key(u));
        let mut changed = c.flags_of(&kept).await?;
        changed.retain(|(u, flags)| window.get(u) != Some(flags));
        let fetched = c.headers_by_uid(&fresh).await?;

        let is_unread = |flags: u32| (flags & SEEN == 0) as i64;
        let (total, unread) = if recount {
            let unseen = if found.is_empty() { Vec::new() } else { c.search(&format!("UNSEEN {filter}")).await? };
            (found.len() as i64, unseen.len() as i64)
        } else {
            let mut unread = f.unread as i64;
            unread += fetched.iter().map(|m| is_unread(m.flags)).sum::<i64>();
            unread -= gone.iter().map(|u| is_unread(window[u])).sum::<i64>();
            unread += changed.iter().map(|(u, flags)| is_unread(*flags) - is_unread(window[u])).sum::<i64>();
            (f.total as i64 + fetched.len() as i64 - gone.len() as i64, unread)
        };
        c.done();

        store.remove(f.id, &gone)?;
        store.set_flags(f.id, &changed)?;
        store.upsert(f.id, &fetched, true)?;
        store.set_counts(f.id, total.max(0) as u32, unread.max(0) as u32)?;
        store.set_sync_state(f.id, validity, next, modseq)?;
        if recount {
            self.inner.counted.lock().unwrap().insert(f.id, Instant::now());
        }
        self.changed(f);
        Ok(())
    }

    /// Fetch the page before the oldest cached message. Returns how many
    /// messages were added; 0 means the start of the folder.
    pub async fn load_older(&self, folder: i64) -> Result<usize> {
        let f = self.folder(folder)?;
        let account = self.account(&f.account)?;
        if account.protocol == Protocol::Pop {
            return self.sync_pop(&account, &f, true).await;
        }
        let Some((oldest, _)) = self.inner.store.window(f.id)?.first().copied() else {
            self.sync_folder(folder).await?;
            return Ok(self.inner.store.window(f.id)?.len());
        };
        let mut c = self.imap(&account).await?;
        c.open(f.mailbox(), f.uid_validity).await?;
        if let Some(filter) = f.filter() {
            // Look back in growing steps, because listing all older messages of
            // a large category for each page would add up.
            let (mut older, mut before, mut step) = (Vec::new(), oldest, 5_000);
            while older.len() < PAGE as usize && before > 1 {
                let from = before.saturating_sub(step).max(1);
                older.extend(c.search(&format!("UID {from}:{} {filter}", before - 1)).await?);
                (before, step) = (from, step.saturating_mul(4));
            }
            older.truncate(PAGE as usize);
            let added = c.headers_by_uid(&older).await?;
            c.done();
            self.inner.store.upsert(f.id, &added, true)?;
            return Ok(added.len());
        }
        // If the oldest cached message was deleted meanwhile, its successor in
        // the folder isn't known; list the older UIDs instead.
        let added = match c.sequence_of(oldest).await? {
            Some(1) => Vec::new(),
            Some(seq) => c.headers(&format!("{}:{}", seq.saturating_sub(PAGE).max(1), seq - 1), false).await?,
            None if oldest <= 1 => Vec::new(),
            None => {
                let mut older = c.search(&format!("UID 1:{}", oldest - 1)).await?;
                older.truncate(PAGE as usize);
                c.headers_by_uid(&older).await?
            }
        };
        c.done();
        self.inner.store.upsert(f.id, &added, true)?;
        Ok(added.len())
    }

    async fn sync_pop(&self, account: &Account, f: &Folder, older: bool) -> Result<usize> {
        // POP has no numbers that survive a session, so messages get local
        // UIDs counting up from here for new mail and down for older pages.
        const BASE: u32 = 1 << 30;
        let store = &self.inner.store;
        let _slot = self.pop_slot(account).await?;
        let mut pop = self.pop(account).await?;
        let entries = pop.entries().await?;
        let known = store.uidls(f.id)?;
        let position = |uidl: &str| entries.iter().position(|e| e.uidl == uidl);

        let on_server: std::collections::HashSet<&str> = entries.iter().map(|e| e.uidl.as_str()).collect();
        let gone: Vec<u32> = known.iter().filter(|(k, _)| !on_server.contains(k.as_str())).map(|(_, u)| *u).collect();
        store.remove(f.id, &gone)?;

        let oldest = known.keys().filter_map(|k| position(k)).min();
        let page = PAGE as usize;
        let first_sync = oldest.is_none();
        let range = match oldest {
            Some(at) if older => at.saturating_sub(page)..at,
            Some(at) => at..entries.len(),
            None => entries.len().saturating_sub(page)..entries.len(),
        };
        let wanted: Vec<_> = entries[range].iter().filter(|e| !known.contains_key(&e.uidl)).collect();
        let mut next = if older {
            known.values().min().copied().unwrap_or(BASE) - wanted.len() as u32
        } else {
            known.values().max().map_or(BASE, |m| m + 1)
        };
        let mut added = 0;
        // Save as we go: each message costs a round trip.
        for chunk in wanted.chunks(50) {
            let mut batch = Vec::new();
            for e in chunk {
                batch.push(Incoming {
                    uid: next,
                    uidl: Some(e.uidl.clone()),
                    // POP has no read state. Treat what predates the account as read.
                    flags: if first_sync || older { SEEN } else { 0 },
                    size: e.size,
                    headers: mime::parse_headers(&pop.top(e.number).await?),
                    ..Incoming::default()
                });
                next += 1;
            }
            added += batch.len();
            store.upsert(f.id, &batch, true)?;
        }
        pop.quit().await;
        let unread = store.window(f.id)?.iter().filter(|(_, flags)| flags & SEEN == 0).count();
        store.set_counts(f.id, entries.len() as u32, unread as u32)?;
        Ok(added)
    }

    /// Keep an account's inbox up to date until the returned future is dropped.
    /// Failures are reported as events and retried with increasing delays.
    pub async fn watch(&self, id: &str) {
        let mut delay = Duration::from_secs(5);
        let mut offline = false;
        loop {
            // The account may have been removed or changed.
            let Ok(account) = self.account(id) else { return };
            let started = Instant::now();
            let result = self.watch_once(&account, &mut offline).await;
            if started.elapsed() > Duration::from_secs(60) {
                delay = Duration::from_secs(5);
            }
            if let Err(e) = result {
                offline = true;
                self.emit(Event::Offline { account: id.into(), error: format!("{e:#}") });
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(300));
            }
        }
    }

    async fn watch_once(&self, account: &Account, offline: &mut bool) -> Result<()> {
        self.sync_account(&account.id).await?;
        if std::mem::take(offline) {
            self.emit(Event::Online { account: account.id.clone() });
        }
        self.refresh_counts(&account.id).await?;
        let inbox = self.find_folder(&account.id, "inbox")?;
        if account.protocol == Protocol::Pop {
            loop {
                tokio::time::sleep(Duration::from_secs(300)).await;
                self.sync_folder(inbox.id).await?;
            }
        }
        // A connection of its own: IDLE occupies it completely.
        let mut c = self.connect(account).await?;
        let mut counted = Instant::now();
        c.select(inbox.mailbox()).await?;
        // Mail may have arrived between the first sync and this SELECT.
        self.sync_inbox(&account.id).await?;
        loop {
            // Also checks now and then without being told to, in case a
            // notification got lost, and keeps home routers from dropping
            // the connection as unused.
            c = c.idle(Duration::from_secs(5 * 60)).await?;
            self.sync_inbox(&account.id).await?;
            if counted.elapsed() >= Duration::from_secs(5 * 60) {
                self.refresh_counts(&account.id).await?;
                counted = Instant::now();
            }
        }
    }

    // Reading ----------------------------------------------------------------

    /// The text of a message, from the cache or the server. Doesn't mark it read.
    pub async fn body(&self, id: i64) -> Result<(Envelope, Body)> {
        let e = self.envelope(id)?;
        if let Some(body) = self.inner.store.body(&e)?
            // Cached before content IDs were kept.
            && !body.attachments.iter().any(|a| a.inline && a.cid.is_none())
        {
            return Ok((e, body));
        }
        let account = self.account(&e.account)?;
        let body = match account.protocol {
            Protocol::Pop => mime::parse_message(&self.pop_message(&account, &e).await?),
            Protocol::Imap => {
                let f = self.folder(e.folder_id)?;
                let mut c = self.imap(&account).await?;
                c.open(f.mailbox(), f.uid_validity).await?;
                match c.body(e.uid).await {
                    Ok(b) => {
                        c.done();
                        b
                    }
                    // Some servers describe odd messages in ways the parser
                    // rejects. Parse those ourselves, if they aren't huge.
                    Err(err) if e.size < 25 << 20 => {
                        tracing::debug!("structured fetch failed, falling back: {err:#}");
                        drop(c);
                        let mut c = self.imap(&account).await?;
                        c.open(f.mailbox(), f.uid_validity).await?;
                        let raw = c.whole(e.uid).await?;
                        c.done();
                        mime::parse_message(&raw)
                    }
                    Err(err) => return Err(err),
                }
            }
        };
        self.inner.store.put_body(&e, &body)?;
        self.inner.store.set_has_attachments(e.id, body.files().next().is_some())?;
        Ok((e, body))
    }

    async fn pop_message(&self, account: &Account, e: &Envelope) -> Result<Vec<u8>> {
        let _slot = self.pop_slot(account).await?;
        let mut pop = self.pop(account).await?;
        let entry = pop.entries().await?.into_iter().find(|x| Some(&x.uidl) == e.uidl.as_ref());
        let raw = pop.retrieve(entry.context("the message is no longer on the server")?.number).await?;
        pop.quit().await;
        Ok(raw)
    }

    /// Download attachment `index` (into [`Body::attachments`]) to `dir`.
    pub async fn save_attachment(&self, id: i64, index: usize, dir: &Path) -> Result<PathBuf> {
        let (e, body) = self.body(id).await?;
        let a = body.attachments.get(index).with_context(|| format!("no attachment {index}"))?;
        write_new(dir, &mime::safe_file_name(&a.name), &self.download(&e, a).await?)
    }

    /// The image that the HTML of a message refers to as `cid:…`, with its type.
    pub async fn inline_image(&self, id: i64, cid: &str) -> Result<(String, Vec<u8>)> {
        let (e, body) = self.body(id).await?;
        let cid = percent_encoding::percent_decode_str(cid).decode_utf8_lossy();
        let a = body.attachments.iter().find(|a| a.cid.as_deref() == Some(&*cid)).context("no such part")?;
        ensure!(a.mime.starts_with("image/"), "not an image");
        ensure!(a.size < MAX_INLINE, "too large to show");
        Ok((a.mime.clone(), self.download(&e, a).await?))
    }

    async fn download(&self, e: &Envelope, a: &AttachmentInfo) -> Result<Vec<u8>> {
        let account = self.account(&e.account)?;
        Ok(if let Some(n) = a.section.strip_prefix('#') {
            let raw = match account.protocol {
                Protocol::Pop => self.pop_message(&account, e).await?,
                Protocol::Imap => {
                    let f = self.folder(e.folder_id)?;
                    let mut c = self.imap(&account).await?;
                    c.open(f.mailbox(), f.uid_validity).await?;
                    let raw = c.whole(e.uid).await?;
                    c.done();
                    raw
                }
            };
            mime::extract_attachment(&raw, n.parse()?).context("the attachment is no longer in the message")?
        } else {
            let f = self.folder(e.folder_id)?;
            let mut c = self.imap(&account).await?;
            c.open(f.mailbox(), f.uid_validity).await?;
            let raw = c.section(e.uid, &a.section).await?;
            c.done();
            mime::decode_bytes(&raw, &a.encoding)
        })
    }

    /// Write the original HTML, stripped of scripts and (unless asked) remote
    /// images, to a private file for the browser. Overwritten by the next call.
    pub async fn export_html(&self, id: i64, remote_images: bool) -> Result<PathBuf> {
        let (_, body) = self.body(id).await?;
        let html = body.html.context("this message has no HTML version")?;
        let path = self.inner.home.join("original.html");
        write_private(&path, crate::html::safe_document(&html, remote_images).as_bytes())?;
        Ok(path)
    }

    // Search -----------------------------------------------------------------

    /// Search the cached headers only. Instant, but limited to what is cached.
    pub fn search_local(&self, account: Option<&str>, folder: Option<i64>, query: &str, limit: u32) -> Result<Vec<Envelope>> {
        self.inner.store.search(account, folder, &Query::parse(query), limit)
    }

    /// Search on the servers, across all accounts unless one is given.
    /// Results are merged, newest first.
    pub async fn search(&self, account: Option<&str>, folder: Option<i64>, query: &str, limit: u32) -> Result<SearchResult> {
        let q = Query::parse(query);
        ensure!(!q.is_empty(), "type something to search for");
        let accounts = match (account, folder) {
            (Some(a), _) => vec![self.account(a)?],
            (None, Some(f)) => vec![self.account(&self.folder(f)?.account)?],
            (None, None) => self.accounts(),
        };
        let q = &q;
        let searches = accounts.iter().map(|a| async move { (a, self.search_account(a, folder, q, limit).await) });
        let mut out = SearchResult::default();
        for (a, r) in futures::future::join_all(searches).await {
            match r {
                Ok(r) => {
                    out.hits.extend(r.hits);
                    out.notes.extend(r.notes);
                }
                Err(e) if accounts.len() == 1 => return Err(e),
                Err(e) => out.notes.push(format!("{}: {e:#}", a.id)),
            }
        }
        out.hits.sort_by_key(|e| std::cmp::Reverse(e.date));
        out.hits.truncate(limit as usize);
        Ok(out)
    }

    async fn search_account(&self, account: &Account, folder: Option<i64>, q: &Query, limit: u32) -> Result<SearchResult> {
        if account.protocol == Protocol::Pop {
            return Ok(SearchResult {
                hits: self.inner.store.search(Some(&account.id), folder, q, limit)?,
                notes: vec![format!("{}: POP can't search on the server, so only cached headers were searched", account.id)],
            });
        }
        let folders = self.folders(Some(&account.id))?;
        let targets: Vec<&Folder> = match folder {
            Some(id) => folders.iter().filter(|f| f.id == id).collect(),
            // Gmail's All Mail holds everything except spam and trash.
            None => match folders.iter().find(|f| f.role == Role::All) {
                Some(all) => vec![all],
                None => folders.iter().filter(|f| !matches!(f.role, Role::Junk | Role::Trash | Role::Flagged | Role::Category)).collect(),
            },
        };
        let mut out = SearchResult::default();
        let mut c = self.imap(account).await?;
        for f in targets {
            let found = async {
                let m = c.select(f.mailbox()).await?;
                let validity = m.uid_validity.unwrap_or(0);
                if f.uid_validity != 0 && f.uid_validity != validity {
                    self.inner.store.reset_folder(f.id)?;
                }
                if f.uid_validity != validity {
                    // Remember which generation these UIDs belong to.
                    self.inner.store.set_sync_state(f.id, validity, 0, 0)?;
                }
                if m.exists == 0 {
                    return Ok(Vec::new());
                }
                let mut criteria = q.to_imap(account.is_gmail());
                if let Some(filter) = f.filter() {
                    criteria += &format!(" {filter}");
                }
                let mut uids = c.search(&criteria).await?;
                uids.truncate(limit as usize);
                let have: Vec<u32> = self.inner.store.by_uids(f.id, &uids)?.iter().map(|e| e.uid).collect();
                let missing: Vec<u32> = uids.iter().copied().filter(|u| !have.contains(u)).collect();
                if !missing.is_empty() {
                    let fetched = c.headers_by_uid(&missing).await?;
                    self.inner.store.upsert(f.id, &fetched, false)?;
                }
                self.inner.store.by_uids(f.id, &uids)
            }
            .await;
            match found {
                Ok(hits) => out.hits.extend(hits),
                Err(e) if folder.is_some() => return Err(e),
                Err(e) => {
                    out.notes.push(format!("{} / {}: {e:#}", account.id, f.name));
                    // The connection may be mid-response.
                    c = self.imap(account).await?;
                }
            }
        }
        c.done();
        Ok(out)
    }

    // Filing -----------------------------------------------------------------

    pub async fn set_read(&self, id: i64, read: bool) -> Result<()> {
        self.mark(id, SEEN, read).await
    }

    pub async fn set_flagged(&self, id: i64, flagged: bool) -> Result<()> {
        self.mark(id, FLAGGED, flagged).await
    }

    /// Shows up locally at once, and is undone if the server refuses.
    async fn mark(&self, id: i64, flag: u32, on: bool) -> Result<()> {
        let e = self.envelope(id)?;
        let f = self.folder(e.folder_id)?;
        let account = self.account(&e.account)?;
        self.inner.store.mark(id, flag, on)?;
        self.changed(&f);
        if account.protocol == Protocol::Pop {
            return Ok(());
        }
        let result = async {
            let mut c = self.imap(&account).await?;
            c.open(f.mailbox(), f.uid_validity).await?;
            c.store(e.uid, flag, on).await?;
            c.done();
            Ok(())
        }
        .await;
        if result.is_err() {
            self.inner.store.mark(id, flag, !on)?;
            self.changed(&f);
        }
        result
    }

    fn can_file(&self, account: &str) -> Result<()> {
        ensure!(self.account(account)?.protocol == Protocol::Imap, "{account} uses POP, which can't move mail");
        Ok(())
    }

    pub async fn archive(&self, id: i64) -> Result<()> {
        let account = self.envelope(id)?.account;
        self.can_file(&account)?;
        let folders = self.folders(Some(&account))?;
        let target = folders.iter().find(|f| f.role == Role::Archive).or_else(|| folders.iter().find(|f| f.role == Role::All));
        self.move_to(id, target.with_context(|| format!("{account} has no Archive folder"))?.id).await
    }

    /// Move to Trash. Nothing in dakiya deletes mail permanently.
    pub async fn trash(&self, id: i64) -> Result<()> {
        let account = self.envelope(id)?.account;
        self.can_file(&account)?;
        let folders = self.folders(Some(&account))?;
        let target = folders.iter().find(|f| f.role == Role::Trash);
        self.move_to(id, target.with_context(|| format!("{account} has no Trash folder"))?.id).await
    }

    pub async fn move_to(&self, id: i64, target: i64) -> Result<()> {
        let e = self.envelope(id)?;
        let (from, to) = (self.folder(e.folder_id)?, self.folder(target)?);
        ensure!(from.account == to.account, "can't move mail between accounts");
        ensure!(to.role != Role::Category, "Gmail decides which mail is in {}", to.name);
        if from.mailbox() == to.mailbox() {
            return Ok(());
        }
        let account = self.account(&e.account)?;
        let mut c = self.imap(&account).await?;
        c.open(from.mailbox(), from.uid_validity).await?;
        c.move_to(e.uid, to.mailbox()).await.with_context(|| format!("moving to {}", to.name))?;
        c.done();
        // From the inbox and its categories alike.
        for f in self.folders(Some(&account.id))?.iter().filter(|f| f.mailbox() == from.mailbox()) {
            if !self.inner.store.by_uids(f.id, &[e.uid])?.is_empty() {
                self.inner.store.remove(f.id, &[e.uid])?;
                self.inner.store.set_counts(f.id, f.total.saturating_sub(1), f.unread.saturating_sub(e.unread as u32))?;
                self.changed(f);
            }
        }
        self.changed(&to);
        Ok(())
    }

    // Sending ----------------------------------------------------------------

    /// An empty message from `account`, or else from the usual one.
    pub fn compose(&self, account: Option<&str>) -> Result<Draft> {
        let config = self.config();
        let usual = config.settings.default_account.as_deref().and_then(|id| config.account(id).ok());
        let account = match account {
            Some(id) => config.account(id)?,
            None => usual.or(config.accounts.first()).context("add an account first")?,
        };
        Ok(send::blank(account))
    }

    pub async fn reply(&self, id: i64, all: bool) -> Result<Draft> {
        let (e, body) = self.body(id).await?;
        Ok(send::reply(&self.account(&e.account)?, &e, &body, all))
    }

    pub async fn forward(&self, id: i64) -> Result<Draft> {
        let (e, body) = self.body(id).await?;
        Ok(send::forward(&self.account(&e.account)?, &e, &body))
    }

    /// Send. Returns warnings about follow-up steps: once this succeeds the
    /// message is out, whatever happens to the copy in Sent.
    pub async fn send(&self, draft: &Draft) -> Result<Vec<String>> {
        let account = self.account(&draft.account)?;
        match &account.smtp {
            Some(server) => {
                let message = draft.build(&account, false)?;
                send::smtp(&account, server, &self.credential(&account).await?, &message).await?;
            }
            None => {
                ensure!(account.provider == Provider::Outlook, "{} has no SMTP server", account.id);
                let message = draft.build(&account, true)?;
                let token = self.inner.tokens.token(&account, &self.config().oauth, Resource::Graph).await?;
                send::graph(self.inner.tokens.http(), &token, &message).await?;
            }
        }
        let mut warnings = Vec::new();
        // Gmail and Outlook file sent mail themselves.
        if account.provider == Provider::Custom
            && account.protocol == Protocol::Imap
            && let Err(e) = self.file_sent(&account, draft).await
        {
            warnings.push(format!("sent, but no copy was saved to the Sent folder: {e:#}"));
        }
        if let Some(id) = draft.reply_of
            && let Err(e) = self.mark(id, ANSWERED, true).await
        {
            tracing::debug!("marking as answered: {e:#}");
        }
        Ok(warnings)
    }

    async fn file_sent(&self, account: &Account, draft: &Draft) -> Result<()> {
        if self.folders(Some(&account.id))?.is_empty() {
            self.sync_account(&account.id).await?;
        }
        let sent = self
            .folders(Some(&account.id))?
            .into_iter()
            .find(|f| f.role == Role::Sent)
            .ok_or_else(|| anyhow!("{} has no Sent folder", account.id))?;
        let copy = draft.build(account, true)?.formatted();
        let mut c = self.imap(account).await?;
        c.append(sent.mailbox(), &copy).await?;
        c.done();
        self.changed(&sent);
        Ok(())
    }

    // Storage ----------------------------------------------------------------

    pub fn storage(&self) -> Result<StorageStats> {
        self.inner.store.stats()
    }

    /// Trim cached headers to the configured limit. Call when no list is on
    /// screen, since it drops the older pages that were loaded.
    pub fn prune(&self) -> Result<()> {
        self.inner.store.prune_headers(self.config().storage.headers_per_folder)
    }

    pub fn clear_cache(&self) -> Result<()> {
        std::fs::remove_file(self.inner.home.join("original.html")).ok();
        self.inner.store.clear_bodies()
    }
}

fn body_limit(storage: &Storage) -> u64 {
    storage.body_cache_mb.max(1) * 1_000_000
}

fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::remove_file(path).ok();
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    f.write_all(data)?;
    Ok(())
}

/// Save without overwriting: `a.pdf`, `a (2).pdf`, ...
fn write_new(dir: &Path, name: &str, data: &[u8]) -> Result<PathBuf> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    };
    for n in 1..1000 {
        let path = dir.join(if n == 1 { name.to_owned() } else { format!("{stem} ({n}){ext}") });
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                f.write_all(data)?;
                quarantine(&path);
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("saving {}", path.display())),
        }
    }
    bail!("too many files named {name} in {}", dir.display())
}

/// Have Gatekeeper treat the file as downloaded, as browsers do.
fn quarantine(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        let now = chrono::Utc::now().timestamp();
        xattr::set(path, "com.apple.quarantine", format!("0083;{now:x};dakiya;").as_bytes()).ok();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = path;
}

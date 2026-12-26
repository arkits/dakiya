//! The local cache: headers, a header search index, and a size-capped body
//! cache, all in one SQLite file.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};
use serde::Serialize;

use crate::mime::{Body, Headers};
use crate::query::Query;

pub const SEEN: u32 = 1;
pub const FLAGGED: u32 = 2;
pub const ANSWERED: u32 = 4;
pub const DRAFT: u32 = 8;

/// Search hits outside the synced window that are kept around, newest first.
const LOOSE_KEEP: u32 = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Inbox,
    Flagged,
    Drafts,
    Sent,
    Archive,
    /// Gmail's All Mail.
    All,
    Junk,
    Trash,
    Other,
    /// One of Gmail's inbox tabs. See [`CATEGORIES`].
    Category,
}

/// Gmail's inbox tabs. They aren't folders on the server: each is a search of
/// the inbox, cached like a folder of its own.
pub const CATEGORIES: [&str; 5] = ["Primary", "Promotions", "Social", "Updates", "Forums"];

impl Role {
    /// In the order of their numbers in the database.
    const ALL: [Role; 10] = [
        Role::Inbox,
        Role::Flagged,
        Role::Drafts,
        Role::Sent,
        Role::Archive,
        Role::All,
        Role::Junk,
        Role::Trash,
        Role::Other,
        Role::Category,
    ];

    fn from_i64(n: i64) -> Self {
        Self::ALL.get(n as usize).copied().unwrap_or(Role::Other)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Folder {
    pub id: i64,
    pub account: String,
    /// Name on the wire (modified UTF-7).
    #[serde(skip)]
    pub path: String,
    /// Name for people.
    pub name: String,
    pub role: Role,
    pub total: u32,
    pub unread: u32,
    #[serde(skip)]
    pub uid_validity: u32,
    #[serde(skip)]
    pub uid_next: u32,
    #[serde(skip)]
    pub modseq: u64,
}

impl Folder {
    /// A row for each of Gmail's inbox tabs, as [`Store::set_folders`] takes
    /// them. Empty if only Primary is left, which is then the whole inbox.
    ///
    /// The search is part of the path. Choosing other tabs therefore makes new
    /// rows, and nothing cached for the old ones is mistaken for theirs.
    pub fn categories(inbox: &str, has_tab: impl Fn(&str) -> bool) -> Vec<(String, String, Role)> {
        let on: Vec<&str> = CATEGORIES[1..].iter().copied().filter(|n| has_tab(n)).collect();
        if on.is_empty() {
            return Vec::new();
        }
        let term = |name: &&str| format!("category:{}", name.to_lowercase());
        // By exclusion, so that every message is in at least one tab.
        let primary = on.iter().map(|n| format!("-{}", term(n))).collect::<Vec<_>>().join(" ");
        // A tab character can't occur in the name of a real folder.
        let row = |name: &str, search: String| (format!("{inbox}\t{search}"), name.to_owned(), Role::Category);
        std::iter::once(row(CATEGORIES[0], primary)).chain(on.iter().map(|n| row(n, term(n)))).collect()
    }

    /// The folder on the server that holds these messages.
    pub fn mailbox(&self) -> &str {
        self.path.split('\t').next().unwrap_or(&self.path)
    }

    /// For a category, the search that finds its messages in the inbox.
    pub fn filter(&self) -> Option<String> {
        self.path.split_once('\t').map(|(_, search)| format!("X-GM-RAW \"{search}\""))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Envelope {
    pub id: i64,
    pub folder_id: i64,
    pub account: String,
    #[serde(skip)]
    pub uid: u32,
    /// POP's permanent identifier.
    #[serde(skip)]
    pub uidl: Option<String>,
    #[serde(skip)]
    pub gm_msgid: Option<i64>,
    pub date: i64,
    pub from_name: String,
    pub from_addr: String,
    pub to: String,
    pub subject: String,
    pub unread: bool,
    pub flagged: bool,
    pub answered: bool,
    pub has_attachments: bool,
    pub size: u64,
    #[serde(skip)]
    pub thread_key: i64,
}

impl Envelope {
    /// The sender as shown in a list.
    pub fn sender(&self) -> &str {
        if self.from_name.is_empty() { &self.from_addr } else { &self.from_name }
    }

    /// Gmail shows one message under many labels; key its body by message.
    fn body_key(&self) -> String {
        match self.gm_msgid {
            Some(id) => format!("g:{}:{id}", self.account),
            None => format!("u:{}:{}", self.folder_id, self.uid),
        }
    }
}

/// A message as reported by the server.
#[derive(Debug, Clone, Default)]
pub struct Incoming {
    pub uid: u32,
    pub uidl: Option<String>,
    pub gm_msgid: Option<i64>,
    pub flags: u32,
    pub size: u64,
    /// When the server received it; falls back to the Date header.
    pub received: Option<i64>,
    pub headers: Headers,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct StorageStats {
    pub disk_bytes: u64,
    pub headers: u64,
    pub bodies: u64,
    pub body_bytes: u64,
    pub body_limit: u64,
}

pub struct Store {
    conn: Mutex<Connection>,
    body_limit: AtomicU64,
}

const SCHEMA: &str = "
CREATE TABLE folders (
    id INTEGER PRIMARY KEY,
    account TEXT NOT NULL,
    path TEXT NOT NULL,
    name TEXT NOT NULL,
    role INTEGER NOT NULL,
    total INTEGER NOT NULL DEFAULT 0,
    unread INTEGER NOT NULL DEFAULT 0,
    uid_validity INTEGER NOT NULL DEFAULT 0,
    uid_next INTEGER NOT NULL DEFAULT 0,
    modseq INTEGER NOT NULL DEFAULT 0,
    UNIQUE (account, path)
);
CREATE TABLE messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    uid INTEGER NOT NULL,
    uidl TEXT,
    gm_msgid INTEGER,
    -- 1: part of the contiguous synced window. 0: a stray search hit.
    windowed INTEGER NOT NULL,
    flags INTEGER NOT NULL,
    size INTEGER NOT NULL,
    date INTEGER NOT NULL,
    from_name TEXT NOT NULL,
    from_addr TEXT NOT NULL,
    to_addrs TEXT NOT NULL,
    subject TEXT NOT NULL,
    has_attachments INTEGER NOT NULL,
    thread_key INTEGER NOT NULL,
    UNIQUE (folder_id, uid)
);
CREATE INDEX messages_by_date ON messages (folder_id, date);
CREATE VIRTUAL TABLE messages_fts USING fts5(
    subject, from_name, from_addr, to_addrs,
    content='messages', content_rowid='id', tokenize='unicode61 remove_diacritics 2'
);
CREATE TRIGGER messages_ai AFTER INSERT ON messages BEGIN
    INSERT INTO messages_fts(rowid, subject, from_name, from_addr, to_addrs)
    VALUES (new.id, new.subject, new.from_name, new.from_addr, new.to_addrs);
END;
CREATE TRIGGER messages_ad AFTER DELETE ON messages BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, subject, from_name, from_addr, to_addrs)
    VALUES ('delete', old.id, old.subject, old.from_name, old.from_addr, old.to_addrs);
END;
CREATE TABLE bodies (
    key TEXT PRIMARY KEY,
    data BLOB NOT NULL,
    used INTEGER NOT NULL
);
CREATE INDEX bodies_by_use ON bodies (used);
";

const ENVELOPE: &str = "SELECT m.id, m.folder_id, f.account, m.uid, m.uidl, m.gm_msgid, m.date, m.from_name, m.from_addr, m.to_addrs, m.subject, m.flags, m.has_attachments, m.size, m.thread_key FROM messages m JOIN folders f ON f.id = m.folder_id";

fn envelope(r: &Row) -> rusqlite::Result<Envelope> {
    let flags: u32 = r.get(11)?;
    Ok(Envelope {
        id: r.get(0)?,
        folder_id: r.get(1)?,
        account: r.get(2)?,
        uid: r.get(3)?,
        uidl: r.get(4)?,
        gm_msgid: r.get(5)?,
        date: r.get(6)?,
        from_name: r.get(7)?,
        from_addr: r.get(8)?,
        to: r.get(9)?,
        subject: r.get(10)?,
        unread: flags & SEEN == 0,
        flagged: flags & FLAGGED != 0,
        answered: flags & ANSWERED != 0,
        has_attachments: r.get(12)?,
        size: r.get::<_, i64>(13)? as u64,
        thread_key: r.get(14)?,
    })
}

fn folder(r: &Row) -> rusqlite::Result<Folder> {
    Ok(Folder {
        id: r.get(0)?,
        account: r.get(1)?,
        path: r.get(2)?,
        name: r.get(3)?,
        role: Role::from_i64(r.get(4)?),
        total: r.get(5)?,
        unread: r.get(6)?,
        uid_validity: r.get(7)?,
        uid_next: r.get(8)?,
        modseq: r.get::<_, i64>(9)? as u64,
    })
}

const FOLDER: &str = "SELECT id, account, path, name, role, total, unread, uid_validity, uid_next, modseq FROM folders";

fn marks(n: usize) -> String {
    vec!["?"; n].join(",")
}

impl Store {
    pub fn open(path: &Path, body_limit: u64) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        // Must be set before the first table exists. Lets eviction shrink the file.
        conn.execute_batch(
            "PRAGMA auto_vacuum = INCREMENTAL;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA journal_size_limit = 4194304;
             PRAGMA foreign_keys = ON;",
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
        let store = Self { conn: Mutex::new(conn), body_limit: body_limit.into() };
        {
            let mut c = store.lock();
            // Immediate, so the CLI and the app can't both create the schema.
            let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
            match version {
                0 => {
                    tx.execute_batch(SCHEMA)?;
                    tx.pragma_update(None, "user_version", 1)?;
                }
                1 => {}
                v => anyhow::bail!("{} was written by a newer dakiya (schema {v})", path.display()),
            }
            tx.commit()?;
        }
        Ok(store)
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        // A panic mid-query leaves the connection usable: transactions roll back.
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // Folders ----------------------------------------------------------------

    /// Replace an account's folder list, keeping the state of known folders.
    pub fn set_folders(&self, account: &str, folders: &[(String, String, Role)]) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        for (path, name, role) in folders {
            tx.execute(
                "INSERT INTO folders (account, path, name, role) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (account, path) DO UPDATE SET name = ?3, role = ?4",
                params![account, path, name, *role as i64],
            )?;
        }
        let known: Vec<(i64, String)> = tx
            .prepare("SELECT id, path FROM folders WHERE account = ?")?
            .query_map([account], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, path) in known {
            if !folders.iter().any(|f| f.0 == path) {
                clear_folder(&tx, id)?;
                tx.execute("DELETE FROM folders WHERE id = ?", [id])?;
            }
        }
        Ok(tx.commit()?)
    }

    pub fn folders(&self, account: Option<&str>) -> Result<Vec<Folder>> {
        let c = self.lock();
        let mut st = c.prepare_cached(&format!("{FOLDER} WHERE ?1 IS NULL OR account = ?1 ORDER BY account, role, name COLLATE NOCASE"))?;
        Ok(st.query_map([account], folder)?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn folder(&self, id: i64) -> Result<Folder> {
        self.lock().query_row(&format!("{FOLDER} WHERE id = ?"), [id], folder).context("no such folder")
    }

    pub fn set_counts(&self, folder: i64, total: u32, unread: u32) -> Result<()> {
        self.lock().execute("UPDATE folders SET total = ?, unread = ? WHERE id = ?", params![total, unread, folder])?;
        Ok(())
    }

    pub fn set_sync_state(&self, folder: i64, uid_validity: u32, uid_next: u32, modseq: u64) -> Result<()> {
        self.lock().execute(
            "UPDATE folders SET uid_validity = ?, uid_next = ?, modseq = ? WHERE id = ?",
            params![uid_validity, uid_next, modseq as i64, folder],
        )?;
        Ok(())
    }

    /// Drop everything cached for a folder (its UIDVALIDITY changed).
    pub fn reset_folder(&self, folder: i64) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        clear_folder(&tx, folder)?;
        Ok(tx.commit()?)
    }

    pub fn forget_account(&self, account: &str) -> Result<()> {
        self.set_folders(account, &[])?;
        // LIKE would treat `_` in an account id as a wildcard.
        self.lock().execute("DELETE FROM bodies WHERE substr(key, 1, length(?1)) = ?1", [format!("g:{account}:")])?;
        self.reclaim()
    }

    // Messages ---------------------------------------------------------------

    /// Insert or refresh messages. `windowed` marks them as part of the synced
    /// window, as opposed to stray search hits.
    pub fn upsert(&self, folder: i64, messages: &[Incoming], windowed: bool) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        {
            let mut st = tx.prepare_cached(
                "INSERT INTO messages (folder_id, uid, uidl, gm_msgid, windowed, flags, size, date, from_name, from_addr, to_addrs, subject, has_attachments, thread_key)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                 ON CONFLICT (folder_id, uid) DO UPDATE SET flags = ?6, windowed = max(windowed, ?5)",
            )?;
            for m in messages {
                let h = &m.headers;
                st.execute(params![
                    folder,
                    m.uid,
                    m.uidl,
                    m.gm_msgid,
                    windowed,
                    m.flags,
                    m.size as i64,
                    m.received.unwrap_or(h.date),
                    h.from_name,
                    h.from_addr,
                    h.to,
                    h.subject,
                    h.has_attachments,
                    h.thread_key
                ])?;
            }
        }
        Ok(tx.commit()?)
    }

    /// Newest first, from any number of folders.
    pub fn list(&self, folders: &[i64], limit: u32, offset: u32) -> Result<Vec<Envelope>> {
        let c = self.lock();
        let sql = format!(
            "{ENVELOPE} WHERE m.folder_id IN ({}) AND m.windowed = 1 ORDER BY m.date DESC, m.uid DESC LIMIT {limit} OFFSET {offset}",
            marks(folders.len())
        );
        let mut st = c.prepare_cached(&sql)?;
        Ok(st.query_map(params_from_iter(folders), envelope)?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn envelope(&self, id: i64) -> Result<Envelope> {
        self.lock()
            .query_row(&format!("{ENVELOPE} WHERE m.id = ?"), [id], envelope)
            .optional()?
            .with_context(|| format!("no message {id} in the local cache"))
    }

    pub fn by_uids(&self, folder: i64, uids: &[u32]) -> Result<Vec<Envelope>> {
        let c = self.lock();
        let mut st = c.prepare_cached(&format!("{ENVELOPE} WHERE m.folder_id = ? AND m.uid = ?"))?;
        let mut out = Vec::new();
        for uid in uids {
            out.extend(st.query_row(params![folder, uid], envelope).optional()?);
        }
        Ok(out)
    }

    /// `(uid, flags)` for the synced window, ascending.
    pub fn window(&self, folder: i64) -> Result<Vec<(u32, u32)>> {
        let c = self.lock();
        let mut st = c.prepare_cached("SELECT uid, flags FROM messages WHERE folder_id = ? AND windowed = 1 ORDER BY uid")?;
        Ok(st.query_map([folder], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn uidls(&self, folder: i64) -> Result<std::collections::HashMap<String, u32>> {
        let c = self.lock();
        let mut st = c.prepare_cached("SELECT uidl, uid FROM messages WHERE folder_id = ? AND uidl IS NOT NULL")?;
        Ok(st.query_map([folder], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_flags(&self, folder: i64, flags: &[(u32, u32)]) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        {
            let mut st = tx.prepare_cached("UPDATE messages SET flags = ?1 WHERE folder_id = ?2 AND uid = ?3 AND flags != ?1")?;
            for (uid, f) in flags {
                st.execute(params![f, folder, uid])?;
            }
        }
        Ok(tx.commit()?)
    }

    /// Set or clear one flag, adjusting the folder's unread count. On Gmail the
    /// same message in other folders changes with it.
    pub fn mark(&self, id: i64, flag: u32, on: bool) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        let ids: Vec<(i64, i64, u32)> = tx
            .prepare_cached(
                "SELECT m.id, m.folder_id, m.flags FROM messages m JOIN folders f ON f.id = m.folder_id,
                    (SELECT x.id, x.gm_msgid, y.account FROM messages x JOIN folders y ON y.id = x.folder_id WHERE x.id = ?) t
                 WHERE m.id = t.id OR (m.gm_msgid = t.gm_msgid AND f.account = t.account)",
            )?
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, folder, old) in ids {
            let new = if on { old | flag } else { old & !flag };
            if new == old {
                continue;
            }
            tx.execute("UPDATE messages SET flags = ? WHERE id = ?", params![new, id])?;
            if flag == SEEN {
                tx.execute("UPDATE folders SET unread = max(0, unread + ?) WHERE id = ?", params![if on { -1 } else { 1 }, folder])?;
            }
        }
        Ok(tx.commit()?)
    }

    pub fn set_has_attachments(&self, id: i64, yes: bool) -> Result<()> {
        self.lock().execute("UPDATE messages SET has_attachments = ?1 WHERE id = ?2 AND has_attachments != ?1", params![yes, id])?;
        Ok(())
    }

    /// Forget messages that are gone from the folder on the server.
    pub fn remove(&self, folder: i64, uids: &[u32]) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        for uid in uids {
            tx.execute("DELETE FROM messages WHERE folder_id = ? AND uid = ?", params![folder, uid])?;
            tx.execute("DELETE FROM bodies WHERE key = ?", [format!("u:{folder}:{uid}")])?;
        }
        Ok(tx.commit()?)
    }

    pub fn search(&self, account: Option<&str>, folder: Option<i64>, q: &Query, limit: u32) -> Result<Vec<Envelope>> {
        let c = self.lock();
        let (after, before) = q.range();
        let fts = q.to_fts();
        let join = if fts.is_some() { "JOIN messages_fts s ON s.rowid = m.id AND messages_fts MATCH ?1" } else { "" };
        let sql = format!(
            "{ENVELOPE} {join} WHERE (?1 IS NULL OR 1) AND (?2 IS NULL OR f.account = ?2) AND (?3 IS NULL OR f.id = ?3)
             AND m.date >= ?4 AND m.date < ?5
             AND (?6 IS NULL OR (m.flags & 1 = 0) = ?6) AND (?7 IS NULL OR (m.flags & 2 != 0) = ?7)
             AND (NOT ?8 OR m.has_attachments) ORDER BY m.date DESC, f.role LIMIT ?9"
        );
        let mut st = c.prepare_cached(&sql)?;
        let rows = st.query_map(params![fts, account, folder, after, before, q.unread, q.flagged, q.attachment, limit], envelope)?;
        let mut hits = rows.collect::<rusqlite::Result<Vec<Envelope>>>()?;
        // Gmail shows one message in several places.
        let mut seen = std::collections::HashSet::new();
        hits.retain(|e| e.gm_msgid.is_none_or(|id| seen.insert((e.account.clone(), id))));
        Ok(hits)
    }

    // Bodies -----------------------------------------------------------------

    pub fn body(&self, e: &Envelope) -> Result<Option<Body>> {
        let key = e.body_key();
        let c = self.lock();
        let data: Option<Vec<u8>> = c.query_row("SELECT data FROM bodies WHERE key = ?", [&key], |r| r.get(0)).optional()?;
        let Some(data) = data else { return Ok(None) };
        c.execute("UPDATE bodies SET used = unixepoch('subsec') * 1000 WHERE key = ?", [&key])?;
        drop(c);
        // An unreadable entry is just a cache miss.
        Ok(zstd::decode_all(&data[..]).ok().and_then(|json| serde_json::from_slice(&json).ok()))
    }

    pub fn put_body(&self, e: &Envelope, body: &Body) -> Result<()> {
        let data = zstd::encode_all(&serde_json::to_vec(body)?[..], 9)?;
        if data.len() as u64 > self.body_limit() {
            return Ok(());
        }
        self.lock().execute(
            "INSERT OR REPLACE INTO bodies (key, data, used) VALUES (?, ?, unixepoch('subsec') * 1000)",
            params![e.body_key(), data],
        )?;
        self.evict(self.body_limit())
    }

    /// Drop the least recently used bodies until they fit in `limit` bytes.
    fn evict(&self, limit: u64) -> Result<()> {
        let c = self.lock();
        let total: i64 = c.query_row("SELECT coalesce(sum(length(data)), 0) FROM bodies", [], |r| r.get(0))?;
        if total as u64 <= limit {
            return Ok(());
        }
        // Go a little under, so a full cache doesn't evict on every message.
        let target = (limit / 10 * 9) as i64;
        c.execute(
            "DELETE FROM bodies WHERE key IN (
                SELECT key FROM (SELECT key, sum(length(data)) OVER (ORDER BY used DESC, key) AS running FROM bodies)
                WHERE running > ?)",
            [target],
        )?;
        drop(c);
        self.reclaim()
    }

    fn body_limit(&self) -> u64 {
        self.body_limit.load(Ordering::Relaxed)
    }

    pub fn set_body_limit(&self, bytes: u64) -> Result<()> {
        self.body_limit.store(bytes, Ordering::Relaxed);
        self.evict(bytes)
    }

    // Housekeeping -----------------------------------------------------------

    /// Trim headers to the newest `per_folder` in each folder.
    pub fn prune_headers(&self, per_folder: u32) -> Result<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        let folders: Vec<i64> = tx.prepare("SELECT id FROM folders")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let mut removed = 0;
        for f in folders {
            removed += tx.execute(
                "DELETE FROM messages WHERE folder_id = ?1 AND windowed = 1 AND uid <
                    (SELECT uid FROM messages WHERE folder_id = ?1 AND windowed = 1 ORDER BY uid DESC LIMIT 1 OFFSET ?2)",
                params![f, per_folder.max(1) - 1],
            )?;
        }
        removed += tx.execute(
            "DELETE FROM messages WHERE windowed = 0 AND id NOT IN (SELECT id FROM messages WHERE windowed = 0 ORDER BY id DESC LIMIT ?)",
            [LOOSE_KEEP],
        )?;
        tx.commit()?;
        drop(c);
        if removed > 0 { self.reclaim() } else { Ok(()) }
    }

    pub fn clear_bodies(&self) -> Result<()> {
        self.lock().execute("DELETE FROM bodies", [])?;
        self.reclaim()
    }

    /// Hand freed pages back to the file system.
    fn reclaim(&self) -> Result<()> {
        let c = self.lock();
        // Each row returned is one freed page, so the statement must be drained.
        let mut st = c.prepare("PRAGMA incremental_vacuum")?;
        let mut rows = st.query([])?;
        while rows.next()?.is_some() {}
        drop(rows);
        drop(st);
        // Fails harmlessly while another process is reading.
        c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).ok();
        Ok(())
    }

    pub fn stats(&self) -> Result<StorageStats> {
        let c = self.lock();
        let one = |sql: &str| c.query_row(sql, [], |r| r.get::<_, i64>(0)).map(|n| n as u64);
        let mut disk_bytes = 0;
        if let Some(path) = c.path() {
            for suffix in ["", "-wal", "-shm"] {
                disk_bytes += std::fs::metadata(format!("{path}{suffix}")).map_or(0, |m| m.len());
            }
        }
        Ok(StorageStats {
            disk_bytes,
            headers: one("SELECT count(*) FROM messages")?,
            bodies: one("SELECT count(*) FROM bodies")?,
            body_bytes: one("SELECT coalesce(sum(length(data)), 0) FROM bodies")?,
            body_limit: self.body_limit(),
        })
    }
}

fn clear_folder(c: &Connection, folder: i64) -> Result<()> {
    let prefix = format!("u:{folder}:");
    c.execute("DELETE FROM bodies WHERE substr(key, 1, length(?1)) = ?1", [prefix])?;
    c.execute("DELETE FROM messages WHERE folder_id = ?", [folder])?;
    c.execute("UPDATE folders SET total = 0, unread = 0, uid_validity = 0, uid_next = 0, modseq = 0 WHERE id = ?", [folder])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(limit: u64) -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("mail.db"), limit).unwrap();
        s.set_folders("a", &[("INBOX".into(), "Inbox".into(), Role::Inbox), ("All".into(), "All".into(), Role::All)]).unwrap();
        (dir, s)
    }

    fn msg(uid: u32, subject: &str) -> Incoming {
        Incoming {
            uid,
            size: 1000,
            received: Some(1_700_000_000 + uid as i64),
            headers: Headers {
                from_name: "Ana López".into(),
                from_addr: format!("ana{uid}@example.com"),
                to: "me@example.com".into(),
                subject: subject.into(),
                thread_key: uid as i64,
                ..Headers::default()
            },
            ..Incoming::default()
        }
    }

    fn body(n: usize) -> Body {
        // Incompressible, so sizes are predictable.
        let mut x = n as u64 + 1;
        let text = (0..2000)
            .map(|_| {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                char::from(33 + (x >> 33) as u8 % 90)
            })
            .collect();
        Body { text: Some(text), ..Body::default() }
    }

    #[test]
    fn lists_and_searches() {
        let (_d, s) = open(1 << 20);
        s.upsert(1, &[msg(1, "Quarterly report"), msg(2, "Lunch?")], true).unwrap();
        let list = s.list(&[1], 10, 0).unwrap();
        assert_eq!(list.iter().map(|e| e.uid).collect::<Vec<_>>(), [2, 1]);
        let find = |q: &str| s.search(Some("a"), None, &Query::parse(q), 10).unwrap().len();
        assert_eq!(find("quart"), 1);
        assert_eq!(find("from:lopez"), 2);
        assert_eq!(find("subject:lopez"), 0);
        assert_eq!(find("from:ana2@example.com"), 1);
        assert_eq!(find("is:unread"), 2);
        assert_eq!(find("lunch before:2001-01-01"), 0);
        assert_eq!(find("\"* OR NEAR("), 0);
        s.remove(1, &[1]).unwrap();
        assert_eq!(find("quart"), 0);
    }

    #[test]
    fn search_hits_stay_out_of_the_list() {
        let (_d, s) = open(1 << 20);
        s.upsert(1, &[msg(5, "old hit")], false).unwrap();
        assert!(s.list(&[1], 10, 0).unwrap().is_empty());
        assert_eq!(s.search(None, None, &Query::parse("hit"), 10).unwrap().len(), 1);
        // Syncing over it makes it a regular message.
        s.upsert(1, &[msg(5, "old hit")], true).unwrap();
        assert_eq!(s.list(&[1], 10, 0).unwrap().len(), 1);
    }

    #[test]
    fn marking_follows_gmail_labels() {
        let (_d, s) = open(1 << 20);
        let m = Incoming { gm_msgid: Some(42), ..msg(1, "x") };
        s.upsert(1, std::slice::from_ref(&m), true).unwrap();
        s.upsert(2, &[Incoming { uid: 9, ..m }], true).unwrap();
        s.set_counts(1, 1, 1).unwrap();
        let (a, b) = (s.list(&[1], 1, 0).unwrap().remove(0), s.list(&[2], 1, 0).unwrap().remove(0));
        s.mark(a.id, SEEN, true).unwrap();
        s.mark(a.id, SEEN, true).unwrap();
        assert!(!s.envelope(b.id).unwrap().unread);
        assert_eq!(s.folder(1).unwrap().unread, 0);
        // And the body is stored once.
        s.put_body(&a, &body(1)).unwrap();
        assert!(s.body(&b).unwrap().is_some());
        assert_eq!(s.stats().unwrap().bodies, 1);
    }

    #[test]
    fn body_cache_is_bounded_and_lru() {
        let (_d, s) = open(20_000);
        let msgs: Vec<_> = (1..=40).map(|i| msg(i, "m")).collect();
        s.upsert(1, &msgs, true).unwrap();
        let list = s.list(&[1], 100, 0).unwrap();
        let tick = || std::thread::sleep(std::time::Duration::from_millis(2));
        s.put_body(&list[0], &body(0)).unwrap();
        for (i, e) in list.iter().enumerate().skip(1) {
            tick();
            s.put_body(e, &body(i)).unwrap();
            tick();
            // Keep the first one hot.
            assert!(s.body(&list[0]).unwrap().is_some(), "evicted the most recently used body");
            assert!(s.stats().unwrap().body_bytes <= 20_000);
        }
        assert!(s.body(&list[1]).unwrap().is_none());
    }

    #[test]
    fn file_shrinks_after_clearing() {
        let (_d, s) = open(100 << 20);
        let msgs: Vec<_> = (1..=1000).map(|i| msg(i, "m")).collect();
        s.upsert(1, &msgs, true).unwrap();
        for (i, e) in s.list(&[1], 1000, 0).unwrap().iter().enumerate() {
            s.put_body(e, &body(i)).unwrap();
        }
        let before = s.stats().unwrap().disk_bytes;
        s.clear_bodies().unwrap();
        let after = s.stats().unwrap().disk_bytes;
        assert!(after < before / 3, "{before} -> {after}");
    }

    #[test]
    fn headers_are_pruned_to_the_newest() {
        let (_d, s) = open(1 << 20);
        s.upsert(1, &(1..=100).map(|i| msg(i, "m")).collect::<Vec<_>>(), true).unwrap();
        s.prune_headers(30).unwrap();
        let w = s.window(1).unwrap();
        assert_eq!((w.len(), w[0].0), (30, 71));
        s.prune_headers(5000).unwrap();
        assert_eq!(s.window(1).unwrap().len(), 30);
    }

    #[test]
    fn dropping_an_account_drops_its_mail() {
        let (_d, s) = open(1 << 20);
        s.upsert(1, &[msg(1, "x"), Incoming { gm_msgid: Some(7), ..msg(2, "y") }], true).unwrap();
        for e in s.list(&[1], 10, 0).unwrap() {
            s.put_body(&e, &body(1)).unwrap();
        }
        s.forget_account("a").unwrap();
        let st = s.stats().unwrap();
        assert_eq!((st.headers, st.bodies), (0, 0));
    }
}

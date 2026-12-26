//! One authenticated IMAP connection.
//!
//! Commands go through [`Imap::run`] rather than async-imap's fetch, store and
//! search helpers. Those end their stream silently when the server answers `NO`
//! or `BAD`, which would make a rate-limited flag check look like an empty
//! folder and a failed store look like success.

use std::collections::BTreeSet;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use async_imap::extensions::idle::IdleResponse;
use async_imap::types::Mailbox;
use imap_proto::{
    AttributeValue, BodyStructure, ContentEncoding, MailboxDatum, MessageSection, NameAttribute, Response, SectionPath, Status,
};

use crate::config::{Account, Security};
use crate::mime::{self, AttachmentInfo, Body};
use crate::net::{self, Rejected, Stream};
use crate::oauth;
use crate::store::{ANSWERED, DRAFT, FLAGGED, Incoming, Role, SEEN};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(90);

pub enum Credential {
    Password(String),
    /// An OAuth access token.
    Token(String),
}

#[derive(Debug, Clone, Copy, Default)]
struct Caps {
    gmail: bool,
    mov: bool,
    uidplus: bool,
    condstore: bool,
    idle: bool,
}

pub struct Imap {
    session: async_imap::Session<Stream>,
    caps: Caps,
    selected: Option<String>,
}

struct XOAuth2(Option<String>);

impl async_imap::Authenticator for XOAuth2 {
    type Response = String;
    fn process(&mut self, _: &[u8]) -> String {
        // A second challenge carries error details; an empty reply ends the exchange.
        self.0.take().unwrap_or_default()
    }
}

fn flag_bits<'a>(flags: impl IntoIterator<Item = &'a str>) -> u32 {
    flags.into_iter().fold(0, |bits, f| {
        bits | match f.to_ascii_lowercase().as_str() {
            "\\seen" => SEEN,
            "\\flagged" => FLAGGED,
            "\\answered" => ANSWERED,
            "\\draft" => DRAFT,
            _ => 0,
        }
    })
}

fn flag_name(flag: u32) -> &'static str {
    match flag {
        SEEN => "\\Seen",
        FLAGGED => "\\Flagged",
        ANSWERED => "\\Answered",
        _ => "\\Draft",
    }
}

fn role(path: &str, leaf: &str, attrs: &[NameAttribute]) -> Role {
    if path.eq_ignore_ascii_case("INBOX") {
        return Role::Inbox;
    }
    for a in attrs {
        match a {
            NameAttribute::All => return Role::All,
            NameAttribute::Archive => return Role::Archive,
            NameAttribute::Drafts => return Role::Drafts,
            NameAttribute::Flagged => return Role::Flagged,
            NameAttribute::Junk => return Role::Junk,
            NameAttribute::Sent => return Role::Sent,
            NameAttribute::Trash => return Role::Trash,
            _ => {}
        }
    }
    // Servers without SPECIAL-USE.
    match leaf.to_ascii_lowercase().as_str() {
        "sent" | "sent items" | "sent messages" | "sent mail" => Role::Sent,
        "drafts" | "draft" => Role::Drafts,
        "trash" | "deleted" | "deleted items" | "deleted messages" => Role::Trash,
        "junk" | "spam" | "junk email" | "junk e-mail" => Role::Junk,
        "archive" | "archives" => Role::Archive,
        _ => Role::Other,
    }
}

/// `1,2,3,7` -> `1:3,7`, which keeps commands short.
fn uid_set(uids: impl IntoIterator<Item = u32>) -> String {
    let sorted: BTreeSet<u32> = uids.into_iter().collect();
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for u in sorted {
        match ranges.last_mut() {
            Some((_, end)) if *end + 1 == u => *end = u,
            _ => ranges.push((u, u)),
        }
    }
    ranges.iter().map(|(a, b)| if a == b { a.to_string() } else { format!("{a}:{b}") }).collect::<Vec<_>>().join(",")
}

/// The server's own words in an async-imap error, which prints them as
/// `no response: code: None, info: Some("…")`.
fn reason(error: &str) -> &str {
    let text = error.split_once("info: Some(\"").and_then(|(_, t)| t.strip_suffix("\")")).unwrap_or(error);
    // A machine-readable code like `[AUTHENTICATIONFAILED]`.
    text.strip_prefix('[').and_then(|t| t.split_once("] ")).map_or(text, |(_, t)| t)
}

impl Imap {
    pub async fn connect(account: &Account, credential: &Credential) -> Result<Self> {
        let work = Self::connect_inner(account, credential);
        tokio::time::timeout(Duration::from_secs(45), work)
            .await
            .with_context(|| format!("timed out signing in to {}", account.incoming.host))?
    }

    async fn connect_inner(account: &Account, credential: &Credential) -> Result<Self> {
        let server = &account.incoming;
        let mut client = async_imap::Client::new(net::connect(server).await?);
        client.read_response().await?.context("the server closed the connection")?;
        if server.security == Security::StartTls {
            client.run_command_and_check_ok("STARTTLS", None).await.context("STARTTLS")?;
            // Dropping the client also drops anything injected before TLS.
            client = async_imap::Client::new(net::upgrade(client.into_inner(), &server.host).await?);
        }
        let login = account.login();
        let session = match credential {
            Credential::Password(p) => client.login(login, p).await,
            Credential::Token(t) => client.authenticate("XOAUTH2", XOAuth2(Some(oauth::xoauth2(login, t)?))).await,
        }
        .map_err(|(e, _)| Rejected(format!("{} rejected the sign-in for {login}: {}", server.host, reason(&e.to_string()))))?;

        let mut this = Self { session, caps: Caps::default(), selected: None };
        let caps = this.session.capabilities().await?;
        this.caps = Caps {
            gmail: caps.has_str("X-GM-EXT-1"),
            mov: caps.has_str("MOVE"),
            uidplus: caps.has_str("UIDPLUS"),
            condstore: caps.has_str("CONDSTORE"),
            idle: caps.has_str("IDLE"),
        };
        Ok(this)
    }

    /// Run a command, passing each untagged response to `on`. Fails unless the
    /// server completes it with `OK`.
    async fn run(&mut self, command: &str, mut on: impl FnMut(&Response<'_>)) -> Result<()> {
        let name = command.split(' ').take(2).collect::<Vec<_>>().join(" ");
        let work = async {
            let id = self.session.run_command(command).await?;
            loop {
                let res = self.session.read_response().await?.context("the server closed the connection")?;
                match res.parsed() {
                    Response::Done { tag, status, outcome } if *tag == id => match status {
                        Status::Ok => return Ok(()),
                        _ => bail!("{}", outcome.information.as_deref().unwrap_or("command refused")),
                    },
                    Response::Data { status: Status::Bye, outcome } => {
                        bail!("server ended the session: {}", outcome.information.as_deref().unwrap_or_default())
                    }
                    other => on(other),
                }
            }
        };
        tokio::time::timeout(COMMAND_TIMEOUT, work).await.map_err(|_| anyhow!("timed out"))?.with_context(|| format!("IMAP {name}"))
    }

    /// Whether the server understands Gmail's extensions.
    pub fn is_gmail(&self) -> bool {
        self.caps.gmail
    }

    pub async fn noop(&mut self) -> Result<()> {
        self.run("NOOP", |_| {}).await
    }

    /// `(path, display name, role)` of every folder that can hold messages.
    pub async fn folders(&mut self) -> Result<Vec<(String, String, Role)>> {
        let mut out = Vec::new();
        self.run("LIST \"\" \"*\"", |r| {
            let Response::MailboxData(MailboxDatum::List(l)) = r else { return };
            if l.name_attributes.iter().any(|a| match a {
                NameAttribute::NoSelect => true,
                NameAttribute::Extension(e) => e.eq_ignore_ascii_case("\\NonExistent"),
                _ => false,
            }) {
                return;
            }
            let path = l.name.to_string();
            let mut name = utf7_imap::decode_utf7_imap(path.clone());
            if let Some(d) = l.delimiter.as_deref().filter(|d| !d.is_empty()) {
                name = name.replace(d, "/");
            }
            let name = ["[Gmail]/", "[Google Mail]/"].iter().find_map(|p| name.strip_prefix(p)).unwrap_or(&name).to_owned();
            let leaf = name.rsplit('/').next().unwrap_or(&name);
            let role = role(&path, leaf, &l.name_attributes);
            let name = if role == Role::Inbox { "Inbox".into() } else { mime::clean(&name) };
            out.push((path, name, role));
        })
        .await?;
        ensure!(!out.is_empty(), "the server returned no folders");
        Ok(out)
    }

    /// `(messages, unread)`
    pub async fn counts(&mut self, path: &str) -> Result<(u32, u32)> {
        if self.selected.as_deref() == Some(path) {
            // For the selected folder, STATUS answers from this session's view,
            // which only advances on commands like NOOP.
            self.noop().await?;
        }
        let work = self.session.status(path, "(MESSAGES UNSEEN)");
        let m = tokio::time::timeout(COMMAND_TIMEOUT, work).await.context("STATUS timed out")??;
        Ok((m.exists, m.unseen.unwrap_or(0)))
    }

    /// Select a folder, even if it is selected already, to learn its state.
    pub async fn select(&mut self, path: &str) -> Result<Mailbox> {
        self.selected = None;
        let condstore = self.caps.condstore;
        let work = async { if condstore { self.session.select_condstore(path).await } else { self.session.select(path).await } };
        let m = tokio::time::timeout(COMMAND_TIMEOUT, work).await.context("SELECT timed out")?.context("opening the folder")?;
        self.selected = Some(path.into());
        Ok(m)
    }

    /// Select a folder unless it already is, checking that cached UIDs still apply.
    pub async fn open(&mut self, path: &str, uid_validity: u32) -> Result<()> {
        if self.selected.as_deref() != Some(path) {
            let m = self.select(path).await?;
            if uid_validity != 0 && m.uid_validity != Some(uid_validity) {
                self.selected = None;
                bail!("this folder was rebuilt on the server; sync it and try again");
            }
        }
        Ok(())
    }

    /// Headers by sequence number (`by_uid = false`) or UID.
    pub async fn headers(&mut self, set: &str, by_uid: bool) -> Result<Vec<Incoming>> {
        let gmail = if self.caps.gmail { " X-GM-MSGID X-GM-THRID" } else { "" };
        let command = format!(
            "{}FETCH {set} (UID FLAGS INTERNALDATE RFC822.SIZE{gmail} BODY.PEEK[HEADER.FIELDS ({})])",
            if by_uid { "UID " } else { "" },
            mime::LIST_FIELDS
        );
        let mut out = Vec::new();
        self.run(&command, |r| {
            let Response::Fetch(_, attrs) = r else { return };
            let mut m = Incoming::default();
            let mut complete = false;
            let mut thread = None;
            for a in attrs {
                match a {
                    AttributeValue::Uid(u) => m.uid = *u,
                    AttributeValue::Flags(f) => m.flags = flag_bits(f.iter().map(|f| f.as_ref())),
                    AttributeValue::Rfc822Size(s) => m.size = *s as u64,
                    AttributeValue::GmailMsgId(id) => m.gm_msgid = Some(*id as i64),
                    AttributeValue::GmailThrId(id) => thread = Some(*id as i64),
                    AttributeValue::InternalDate(d) => {
                        m.received = chrono::DateTime::parse_from_str(d.trim(), "%d-%b-%Y %H:%M:%S %z").ok().map(|d| d.timestamp())
                    }
                    AttributeValue::BodySection { data, .. } => {
                        m.headers = mime::parse_headers(data.as_deref().unwrap_or_default());
                        complete = true;
                    }
                    _ => {}
                }
            }
            if let Some(t) = thread {
                m.headers.thread_key = t;
            }
            // Skip unsolicited flag updates, which look like partial results.
            if complete && m.uid != 0 {
                out.push(m);
            }
        })
        .await?;
        Ok(out)
    }

    pub async fn headers_by_uid(&mut self, uids: &[u32]) -> Result<Vec<Incoming>> {
        let mut out = Vec::new();
        for chunk in uids.chunks(500) {
            out.extend(self.headers(&uid_set(chunk.iter().copied()), true).await?);
        }
        Ok(out)
    }

    /// `(uid, flags)` for a UID range.
    pub async fn flags(&mut self, from: u32, to: u32) -> Result<Vec<(u32, u32)>> {
        self.fetch_flags(&format!("{from}:{to}")).await
    }

    async fn fetch_flags(&mut self, set: &str) -> Result<Vec<(u32, u32)>> {
        let mut out = Vec::new();
        self.run(&format!("UID FETCH {set} (UID FLAGS)"), |r| {
            let Response::Fetch(_, attrs) = r else { return };
            let (mut uid, mut flags) = (None, None);
            for a in attrs {
                match a {
                    AttributeValue::Uid(u) => uid = Some(*u),
                    AttributeValue::Flags(f) => flags = Some(flag_bits(f.iter().map(|f| f.as_ref()))),
                    _ => {}
                }
            }
            if let (Some(uid), Some(flags)) = (uid, flags) {
                out.push((uid, flags));
            }
        })
        .await?;
        Ok(out)
    }

    pub async fn flags_of(&mut self, uids: &[u32]) -> Result<Vec<(u32, u32)>> {
        let mut out = Vec::new();
        for chunk in uids.chunks(1_000) {
            out.extend(self.fetch_flags(&uid_set(chunk.iter().copied())).await?);
        }
        Ok(out)
    }

    /// The position of a UID in the folder, or `None` if it is gone.
    pub async fn sequence_of(&mut self, uid: u32) -> Result<Option<u32>> {
        let mut found = None;
        self.run(&format!("UID FETCH {uid} (UID)"), |r| match r {
            Response::Fetch(seq, attrs) if attrs.contains(&AttributeValue::Uid(uid)) => found = Some(*seq),
            _ => {}
        })
        .await?;
        Ok(found)
    }

    /// Matching UIDs, newest first.
    pub async fn search(&mut self, criteria: &str) -> Result<Vec<u32>> {
        let mut uids = BTreeSet::new();
        self.run(&format!("UID SEARCH {criteria}"), |r| {
            if let Response::MailboxData(MailboxDatum::Search(ids)) = r {
                uids.extend(ids);
            }
        })
        .await?;
        Ok(uids.into_iter().rev().collect())
    }

    async fn fetch_sections(&mut self, uid: u32, items: &str) -> Result<Vec<(SectionPath, Vec<u8>)>> {
        let mut out = Vec::new();
        self.run(&format!("UID FETCH {uid} ({items})"), |r| {
            let Response::Fetch(_, attrs) = r else { return };
            for a in attrs {
                if let AttributeValue::BodySection { section, data, .. } = a {
                    let path = match section {
                        Some(SectionPath::Full(MessageSection::Header)) => SectionPath::Full(MessageSection::Header),
                        Some(SectionPath::Part(p, None)) => SectionPath::Part(p.clone(), None),
                        _ => SectionPath::Part(Vec::new(), None),
                    };
                    out.push((path, data.as_deref().unwrap_or_default().to_vec()));
                }
            }
        })
        .await?;
        Ok(out)
    }

    /// Fetch just the text of a message, plus a description of its attachments.
    pub async fn body(&mut self, uid: u32) -> Result<Body> {
        let mut plan = Plan::default();
        let mut found = false;
        self.run(&format!("UID FETCH {uid} (UID BODYSTRUCTURE)"), |r| {
            let Response::Fetch(_, attrs) = r else { return };
            for a in attrs {
                if let AttributeValue::BodyStructure(b) = a {
                    plan.visit(b, &mut Vec::new(), false, true);
                    found = true;
                }
            }
        })
        .await?;
        ensure!(found, "the message is no longer on the server");

        let mut items = format!("BODY.PEEK[HEADER.FIELDS ({})]", mime::BODY_FIELDS);
        for t in &plan.texts {
            let path = section(&t.path);
            // Base64 needs 4 bytes for every 3, plus line breaks.
            let limit = mime::MAX_TEXT / 2 * 3;
            let partial = if t.octets as usize > limit { format!("<0.{limit}>") } else { String::new() };
            items.push_str(&format!(" BODY.PEEK[{path}]{partial}"));
        }
        let sections = self.fetch_sections(uid, &items).await?;
        let mut body = sections
            .iter()
            .find(|(p, _)| *p == SectionPath::Full(MessageSection::Header))
            .map(|(_, raw)| mime::body_headers(raw))
            .context("the message is no longer on the server")?;

        let mut parts = Vec::new();
        for t in &plan.texts {
            let raw = sections.iter().find(|(p, _)| matches!(p, SectionPath::Part(v, _) if *v == t.path)).map(|(_, d)| &d[..]);
            let subtype = if t.html { "html" } else { "plain" };
            parts.push(mime::TextPart {
                html: t.html,
                alternative: t.alternative,
                content: mime::decode_text(raw.unwrap_or_default(), subtype, &t.charset, &t.encoding),
            });
            body.truncated |= t.octets as usize > mime::MAX_TEXT / 2 * 3;
        }
        body.set_parts(parts);
        body.attachments = plan.attachments;
        Ok(body)
    }

    /// The complete message, for servers whose BODYSTRUCTURE can't be parsed.
    pub async fn whole(&mut self, uid: u32) -> Result<Vec<u8>> {
        let parts = self.fetch_sections(uid, "BODY.PEEK[]").await?;
        parts.into_iter().next().map(|p| p.1).context("the message is no longer on the server")
    }

    pub async fn section(&mut self, uid: u32, path: &str) -> Result<Vec<u8>> {
        ensure!(path.bytes().all(|b| b.is_ascii_digit() || b == b'.'), "bad section {path:?}");
        let parts = self.fetch_sections(uid, &format!("BODY.PEEK[{path}]")).await?;
        parts.into_iter().next().map(|p| p.1).context("the attachment is no longer on the server")
    }

    pub async fn store(&mut self, uid: u32, flag: u32, on: bool) -> Result<()> {
        let sign = if on { '+' } else { '-' };
        self.run(&format!("UID STORE {uid} {sign}FLAGS.SILENT ({})", flag_name(flag)), |_| {}).await
    }

    pub async fn move_to(&mut self, uid: u32, target: &str) -> Result<()> {
        if self.caps.mov {
            return Ok(self.session.uid_mv(uid.to_string(), target).await?);
        }
        self.session.uid_copy(uid.to_string(), target).await?;
        self.run(&format!("UID STORE {uid} +FLAGS.SILENT (\\Deleted)"), |_| {}).await?;
        // A plain EXPUNGE would also remove messages other clients marked.
        if self.caps.uidplus {
            self.run(&format!("UID EXPUNGE {uid}"), |_| {}).await?;
        }
        Ok(())
    }

    pub async fn append(&mut self, path: &str, message: &[u8]) -> Result<()> {
        let work = self.session.append(path, Some("(\\Seen)"), None, message);
        Ok(tokio::time::timeout(COMMAND_TIMEOUT, work).await.context("APPEND timed out")??)
    }

    /// Wait for something to happen in the selected folder, up to `limit`.
    pub async fn idle(mut self, limit: Duration) -> Result<Self> {
        if !self.caps.idle {
            // Poll instead.
            tokio::time::sleep(limit.min(Duration::from_secs(120))).await;
            self.noop().await?;
            return Ok(self);
        }
        let mut handle = self.session.idle();
        handle.init().await?;
        let (wait, _stop) = handle.wait_with_timeout(limit);
        // async-imap restarts its own timeout at every keepalive, so it may
        // never fire. Servers do lose notifications; look again after `limit`.
        if let Ok(woken) = tokio::time::timeout(limit, wait).await {
            // Interrupts only come from `_stop`, which we never trigger, or a lost connection.
            if let IdleResponse::ManualInterrupt = woken? {
                bail!("connection lost while waiting for mail");
            }
        }
        drop(_stop);
        self.session = tokio::time::timeout(Duration::from_secs(30), handle.done()).await.context("the server stopped responding")??;
        Ok(self)
    }

    pub async fn logout(mut self) {
        tokio::time::timeout(Duration::from_secs(3), self.session.logout()).await.ok();
    }
}

struct TextRef {
    path: Vec<u32>,
    html: bool,
    alternative: bool,
    charset: String,
    encoding: String,
    octets: u32,
}

/// What to fetch for a message, worked out from its BODYSTRUCTURE.
#[derive(Default)]
struct Plan {
    texts: Vec<TextRef>,
    attachments: Vec<AttachmentInfo>,
}

fn section(path: &[u32]) -> String {
    path.iter().map(u32::to_string).collect::<Vec<_>>().join(".")
}

fn encoding(e: &ContentEncoding) -> String {
    match e {
        ContentEncoding::SevenBit => "7bit",
        ContentEncoding::EightBit => "8bit",
        ContentEncoding::Binary => "binary",
        ContentEncoding::Base64 => "base64",
        ContentEncoding::QuotedPrintable => "quoted-printable",
        ContentEncoding::Other(o) => o,
    }
    .to_owned()
}

impl Plan {
    fn visit(&mut self, part: &BodyStructure, path: &mut Vec<u32>, alternative: bool, first: bool) {
        let (common, other) = match part {
            BodyStructure::Multipart { common, bodies, .. } => {
                let alternative = alternative || common.ty.subtype.eq_ignore_ascii_case("alternative");
                for (i, b) in bodies.iter().enumerate() {
                    path.push(i as u32 + 1);
                    self.visit(b, path, alternative, i == 0);
                    path.pop();
                }
                return;
            }
            BodyStructure::Basic { common, other, .. }
            | BodyStructure::Text { common, other, .. }
            | BodyStructure::Message { common, other, .. } => (common, other),
        };
        // A message that isn't multipart has one part, numbered 1.
        let path = if path.is_empty() { vec![1] } else { path.clone() };
        let param = |params: &imap_proto::BodyParams, key: &str| {
            params.iter().flatten().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.to_string())
        };
        let mime = format!("{}/{}", common.ty.ty, common.ty.subtype).to_ascii_lowercase();
        let disposition = common.disposition.as_ref();
        let attached = disposition.is_some_and(|d| d.ty.eq_ignore_ascii_case("attachment"));
        let name = disposition
            .and_then(|d| param(&d.params, "filename").or_else(|| param(&d.params, "filename*").map(|v| rfc2231(&v))))
            .or_else(|| param(&common.ty.params, "name"))
            .or_else(|| param(&common.ty.params, "name*").map(|v| rfc2231(&v)));
        if matches!(mime.as_str(), "text/plain" | "text/html") && !attached && (first || alternative || name.is_none()) {
            self.texts.push(TextRef {
                path,
                html: mime == "text/html",
                alternative,
                charset: param(&common.ty.params, "charset").unwrap_or_else(|| "utf-8".into()),
                encoding: encoding(&other.transfer_encoding),
                octets: other.octets,
            });
            return;
        }
        let name = name.map(|n| decode_words(&n));
        self.attachments.push(AttachmentInfo {
            name: mime::attachment_name(name.as_deref(), &mime, self.attachments.len()),
            inline: !attached && other.id.is_some(),
            mime,
            size: other.octets as u64,
            section: section(&path),
            encoding: encoding(&other.transfer_encoding),
            cid: other.id.as_deref().and_then(mime::content_id),
        });
    }
}

/// `utf-8''na%C3%AFve.pdf`
fn rfc2231(v: &str) -> String {
    let mut parts = v.splitn(3, '\'');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(_), Some(_), Some(rest)) => {
            let encoded = format!("x={}", rest.replace('+', "%2B").replace('&', "%26"));
            url::form_urlencoded::parse(encoded.as_bytes()).next().map(|(_, v)| v.into_owned()).unwrap_or_default()
        }
        _ => v.to_owned(),
    }
}

/// Encoded words (`=?utf-8?...`) aren't allowed in parameters but are common.
fn decode_words(s: &str) -> String {
    if !s.contains("=?") {
        return s.to_owned();
    }
    mime::parse_headers(format!("Subject: {}\r\n\r\n", s.replace(['\r', '\n'], " ")).as_bytes()).subject
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(structure: &str) -> Plan {
        let raw = format!("* 1 FETCH (BODYSTRUCTURE {structure})\r\n");
        let (_, res) = Response::parse(raw.as_bytes()).unwrap();
        let Response::Fetch(_, attrs) = res else { panic!() };
        let AttributeValue::BodyStructure(b) = &attrs[0] else { panic!("{attrs:?}") };
        let mut p = Plan::default();
        p.visit(b, &mut Vec::new(), false, true);
        p
    }

    #[test]
    fn login_errors() {
        assert_eq!(
            reason(r#"no response: code: None, info: Some("[AUTHENTICATIONFAILED] Authentication failed.")"#),
            "Authentication failed."
        );
        assert_eq!(reason("connection lost"), "connection lost");
    }

    #[test]
    fn sets() {
        assert_eq!(uid_set([9, 1, 2, 3, 7, 2]), "1:3,7,9");
        assert_eq!(uid_set([]), "");
    }

    #[test]
    fn plans_a_typical_message() {
        let p = plan(
            r#"((("TEXT" "PLAIN" ("CHARSET" "utf-8") NIL NIL "QUOTED-PRINTABLE" 20 1 NIL NIL NIL NIL)("TEXT" "HTML" ("CHARSET" "utf-8") NIL NIL "BASE64" 90 2 NIL NIL NIL NIL) "ALTERNATIVE" ("BOUNDARY" "b") NIL NIL NIL)("APPLICATION" "PDF" ("NAME" "=?utf-8?q?caf=C3=A9=2Epdf?=") NIL NIL "BASE64" 4000 NIL ("ATTACHMENT" NIL) NIL NIL)("IMAGE" "PNG" NIL "<logo>" NIL "BASE64" 300 NIL ("INLINE" ("FILENAME" "l.png")) NIL NIL) "MIXED" ("BOUNDARY" "a") NIL NIL NIL)"#,
        );
        let paths: Vec<_> = p.texts.iter().map(|t| (section(&t.path), t.html)).collect();
        assert_eq!(paths, [("1.1".into(), false), ("1.2".into(), true)]);
        let a: Vec<_> = p.attachments.iter().map(|a| (a.name.as_str(), a.section.as_str(), a.inline)).collect();
        assert_eq!(a, [("café.pdf", "2", false), ("l.png", "3", true)]);
    }

    #[test]
    fn plans_a_single_part_message() {
        let p = plan(r#"("TEXT" "PLAIN" ("CHARSET" "us-ascii") NIL NIL "7BIT" 20 1 NIL NIL NIL NIL)"#);
        assert_eq!(section(&p.texts[0].path), "1");
    }

    #[test]
    fn roles_and_names() {
        assert!(role("inbox", "inbox", &[]) == Role::Inbox);
        assert!(role("Deleted Items", "Deleted Items", &[]) == Role::Trash);
        assert!(role("x", "x", &[NameAttribute::Sent]) == Role::Sent);
        assert_eq!(rfc2231("utf-8''na%C3%AFve%20a+b.pdf"), "naïve a+b.pdf");
        assert_eq!(utf7_imap::decode_utf7_imap("Entw&APw-rfe &- x".into()), "Entwürfe & x");
    }

    /// Some servers lose a notification but keep sending keepalives.
    #[tokio::test]
    async fn idle_ends_despite_keepalives() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (r, mut w) = listener.accept().await.unwrap().0.into_split();
            let mut lines = BufReader::new(r).lines();
            w.write_all(b"* OK hi\r\n").await.unwrap();
            while let Ok(Some(line)) = lines.next_line().await {
                let (tag, command) = line.split_once(' ').unwrap();
                if command.starts_with("CAPABILITY") {
                    w.write_all(b"* CAPABILITY IMAP4rev1 IDLE\r\n").await.unwrap();
                } else if command == "IDLE" {
                    w.write_all(b"+ idling\r\n").await.unwrap();
                    let mut keepalive = tokio::time::interval(Duration::from_millis(20));
                    loop {
                        tokio::select! {
                            _ = keepalive.tick() => w.write_all(b"* OK Still here\r\n").await.unwrap(),
                            _ = lines.next_line() => break,
                        }
                    }
                }
                w.write_all(format!("{tag} OK done\r\n").as_bytes()).await.unwrap();
            }
        });
        let mut account = Account::migadu("t", "a@example.com", "", crate::config::Protocol::Imap);
        account.incoming = crate::config::Server::parse(&format!("127.0.0.1:{port}"), 143).unwrap();
        let c = Imap::connect(&account, &Credential::Password("x".into())).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), c.idle(Duration::from_millis(200))).await.expect("idle never ended").unwrap();
    }
}

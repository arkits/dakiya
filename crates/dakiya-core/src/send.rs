//! Composing and sending.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::Engine;
use lettre::message::header::ContentType;
use lettre::message::{Attachment, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use rand::RngCore;

use crate::config::{Account, Security, Server};
use crate::imap::Credential;
use crate::mime::{Body, Contact};
use crate::store::Envelope;

/// Providers cap messages around 25 MB, and base64 adds a third.
const MAX_ATTACHMENTS: u64 = 18 * 1024 * 1024;

/// A message being written. Address fields are what the user typed.
#[derive(Debug, Clone, Default)]
pub struct Draft {
    pub account: String,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub text: String,
    pub attachments: Vec<PathBuf>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    /// The cached message this answers, to flag it as answered.
    pub reply_of: Option<i64>,
}

/// Split on commas and semicolons outside quotes and angle brackets.
fn split_addresses(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut quoted, mut angle) = (Vec::new(), String::new(), false, false);
    for c in s.chars() {
        match c {
            '"' => quoted = !quoted,
            '<' if !quoted => angle = true,
            '>' if !quoted => angle = false,
            ',' | ';' | '\n' if !quoted && !angle => {
                out.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    out.push(cur);
    out.into_iter().map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()).collect()
}

fn mailbox(s: &str) -> Result<Mailbox> {
    let (name, addr) = match s.rsplit_once('<') {
        Some((name, addr)) => (name.trim().trim_matches('"').trim(), addr.trim_end().trim_end_matches('>')),
        None => ("", s),
    };
    let address = addr.trim().parse().map_err(|_| anyhow!("{s:?} is not a valid email address"))?;
    Ok(Mailbox::new((!name.is_empty()).then(|| name.to_owned()), address))
}

fn mailboxes(s: &str) -> Result<Vec<Mailbox>> {
    split_addresses(s).iter().map(|a| mailbox(a)).collect()
}

impl Draft {
    pub fn build(&self, account: &Account, keep_bcc: bool) -> Result<Message> {
        let (to, cc, bcc) = (mailboxes(&self.to)?, mailboxes(&self.cc)?, mailboxes(&self.bcc)?);
        ensure!(!to.is_empty() || !cc.is_empty() || !bcc.is_empty(), "add at least one recipient");

        let from = Mailbox::new((!account.name.is_empty()).then(|| account.name.clone()), account.email.parse()?);
        // lettre's own ids contain this machine's host name.
        let mut id = [0u8; 16];
        rand::rng().fill_bytes(&mut id);
        let id: String = id.iter().map(|b| format!("{b:02x}")).collect();
        let id = format!("<{id}@{}>", from.email.domain());

        let mut b = Message::builder().from(from).message_id(Some(id)).subject(self.subject.replace(['\r', '\n'], " "));
        if keep_bcc {
            b = b.keep_bcc();
        }
        b = to.into_iter().fold(b, |b, m| b.to(m));
        b = cc.into_iter().fold(b, |b, m| b.cc(m));
        b = bcc.into_iter().fold(b, |b, m| b.bcc(m));
        let angle = |id: &str| format!("<{}>", id.replace(['<', '>', '\r', '\n', ' '], ""));
        if let Some(id) = &self.in_reply_to {
            b = b.in_reply_to(angle(id));
            let mut refs = self.references.clone();
            refs.push(id.clone());
            // Keep the root and the most recent ones.
            if refs.len() > 20 {
                refs.drain(1..refs.len() - 19);
            }
            b = b.references(refs.iter().map(|r| angle(r)).collect::<Vec<_>>().join(" "));
        }

        let text = SinglePart::plain(self.text.clone());
        if self.attachments.is_empty() {
            return Ok(b.singlepart(text)?);
        }
        let mut parts = MultiPart::mixed().singlepart(text);
        let mut total = 0;
        for path in &self.attachments {
            let read = || -> Result<Vec<u8>> {
                let len = std::fs::metadata(path)?.len();
                total += len;
                ensure!(total <= MAX_ATTACHMENTS, "attachments are over {} MB", MAX_ATTACHMENTS >> 20);
                Ok(std::fs::read(path)?)
            };
            let data = { read }().with_context(|| format!("attaching {}", path.display()))?;
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "attachment".into());
            parts = parts.singlepart(Attachment::new(name.clone()).body(data, mime_for(&name)));
        }
        Ok(b.multipart(parts)?)
    }
}

fn mime_for(name: &str) -> ContentType {
    let ext = name.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    let mime = match ext.as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "txt" | "log" | "md" => "text/plain; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "zip" => "application/zip",
        "json" => "application/json",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    };
    ContentType::parse(mime).expect("static content types are valid")
}

fn prefixed(prefix: &str, subject: &str) -> String {
    let has = subject.get(..prefix.len()).is_some_and(|s| s.eq_ignore_ascii_case(prefix));
    if has { subject.to_owned() } else { format!("{prefix} {subject}") }
}

fn join(list: &[Contact]) -> String {
    let quote = |c: &Contact| {
        // Quote names that would otherwise split the address list.
        if c.name.contains([',', ';', '<', '>', '"', '@']) {
            format!("\"{}\" <{}>", c.name.replace('"', ""), c.addr)
        } else {
            c.to_string()
        }
    };
    list.iter().map(quote).collect::<Vec<_>>().join(", ")
}

fn date(ts: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_opt(ts, 0).single().map(|d| d.format("%a, %-d %b %Y at %H:%M").to_string()).unwrap_or_default()
}

/// The signature of `account`, set off from what is above it. Without the usual
/// `-- `, because many programs hide everything below that, quotes included.
pub fn signature(account: &Account) -> String {
    if account.signature.is_empty() { String::new() } else { format!("\n\n{}", account.signature) }
}

/// Start an empty message.
pub fn blank(account: &Account) -> Draft {
    Draft { account: account.id.clone(), text: signature(account), ..Draft::default() }
}

/// Start a reply. `all` keeps the other recipients in Cc.
pub fn reply(account: &Account, e: &Envelope, body: &Body, all: bool) -> Draft {
    let me = |c: &Contact| c.addr.eq_ignore_ascii_case(&account.email);
    // Answering our own message continues the conversation with its recipients.
    let own = body.from.iter().any(me);
    let to: Vec<Contact> = match () {
        _ if own => body.to.clone(),
        _ if !body.reply_to.is_empty() => body.reply_to.clone(),
        _ => body.from.clone(),
    };
    let mut cc: Vec<Contact> = Vec::new();
    if all {
        for c in body.to.iter().chain(&body.cc) {
            let taken = |l: &[Contact]| l.iter().any(|x| x.addr.eq_ignore_ascii_case(&c.addr));
            if !me(c) && !taken(&to) && !taken(&cc) {
                cc.push(c.clone());
            }
        }
    }
    let quoted: String = body
        .render()
        .to_plain()
        .lines()
        .map(|l| if l.is_empty() || l.starts_with('>') { format!(">{l}\n") } else { format!("> {l}\n") })
        .collect();
    Draft {
        account: account.id.clone(),
        to: join(&to),
        cc: join(&cc),
        subject: prefixed("Re:", &e.subject),
        text: format!("{}\n\nOn {}, {} wrote:\n{quoted}", signature(account), date(e.date), e.sender()),
        in_reply_to: body.message_id.clone(),
        references: body.references.clone(),
        reply_of: Some(e.id),
        ..Draft::default()
    }
}

/// Start a forward. Attachments are not carried over.
pub fn forward(account: &Account, e: &Envelope, body: &Body) -> Draft {
    let mut text = format!(
        "{}\n\n---------- Forwarded message ----------\nFrom: {}\nDate: {}\nSubject: {}\nTo: {}\n",
        signature(account),
        join(&body.from),
        date(e.date),
        e.subject,
        join(&body.to)
    );
    text.push_str(&format!("\n{}\n", body.render().to_plain()));
    Draft { account: account.id.clone(), subject: prefixed("Fwd:", &e.subject), text, ..Draft::default() }
}

pub(crate) async fn smtp(account: &Account, server: &Server, credential: &Credential, message: &Message) -> Result<()> {
    let tls = || TlsParameters::new(server.host.clone()).context("TLS setup");
    let tls = match server.security {
        Security::Tls => Tls::Wrapper(tls()?),
        Security::StartTls => Tls::Required(tls()?),
        Security::None if server.is_loopback() => Tls::None,
        Security::None => bail!("refusing to send mail to {} without TLS", server.host),
    };
    let (secret, mechanisms) = match credential {
        Credential::Password(p) => (p, vec![Mechanism::Plain, Mechanism::Login]),
        Credential::Token(t) => (t, vec![Mechanism::Xoauth2]),
    };
    AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&server.host)
        .port(server.port)
        .tls(tls)
        .credentials(Credentials::new(account.login().into(), secret.clone()))
        .authentication(mechanisms)
        .timeout(Some(Duration::from_secs(90)))
        .build()
        .send(message.clone())
        .await
        .with_context(|| format!("sending through {}", server.host))?;
    Ok(())
}

/// Send raw MIME through Microsoft Graph, which also files it under Sent.
pub(crate) async fn graph(http: &reqwest::Client, token: &str, message: &Message) -> Result<()> {
    let mime = base64::engine::general_purpose::STANDARD.encode(message.formatted());
    let res = http
        .post("https://graph.microsoft.com/v1.0/me/sendMail")
        .bearer_auth(token)
        .header("Content-Type", "text/plain")
        .timeout(Duration::from_secs(120))
        .body(mime)
        .send()
        .await
        .context("contacting Microsoft Graph")?;
    if res.status().is_success() {
        return Ok(());
    }
    let status = res.status();
    let detail: serde_json::Value = res.json().await.unwrap_or_default();
    bail!("Outlook refused the message ({status}): {}", detail["error"]["message"].as_str().unwrap_or("no details"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Protocol;

    fn me() -> Account {
        Account::migadu("m", "me@example.com", "Me", Protocol::Imap)
    }

    fn contact(s: &str) -> Contact {
        Contact { name: String::new(), addr: s.into() }
    }

    fn envelope(subject: &str) -> Envelope {
        Envelope {
            id: 5,
            folder_id: 1,
            account: "m".into(),
            uid: 1,
            uidl: None,
            gm_msgid: None,
            date: 0,
            from_name: "Ana".into(),
            from_addr: "ana@x.com".into(),
            to: String::new(),
            subject: subject.into(),
            unread: false,
            flagged: false,
            answered: false,
            has_attachments: false,
            size: 0,
            thread_key: 0,
        }
    }

    #[test]
    fn addresses() {
        let m = mailboxes(r#"a@x.com; "Doe, Jane" <jane@x.com>, Bob <bob@x.com>,"#).unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(m[1].name.as_deref(), Some("Doe, Jane"));
        assert!(mailboxes("nope").is_err());
    }

    #[test]
    fn builds() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.csv");
        std::fs::write(&file, "x,y").unwrap();
        let d = Draft {
            to: "a@x.com".into(),
            bcc: "secret@x.com".into(),
            subject: "Hi\r\nBcc: evil@x.com".into(),
            text: "héllo".into(),
            attachments: vec![file],
            in_reply_to: Some("1@x".into()),
            references: vec!["0@x".into()],
            ..Draft::default()
        };
        let m = d.build(&me(), false).unwrap();
        let raw = String::from_utf8(m.formatted()).unwrap();
        assert!(!raw.contains("secret@x.com"), "{raw}");
        assert!(!raw.contains("\r\nBcc:"));
        assert!(raw.contains("In-Reply-To: <1@x>\r\n") && raw.contains("References: <0@x> <1@x>\r\n"));
        assert!(raw.contains("@example.com>\r\n") && raw.contains("a.csv"));
        assert_eq!(m.envelope().to().len(), 2);
        assert!(Draft::default().build(&me(), false).is_err());
        // Graph reads recipients from the headers, so Bcc has to stay.
        assert!(String::from_utf8(d.build(&me(), true).unwrap().formatted()).unwrap().contains("secret@x.com"));
    }

    #[test]
    fn signatures() {
        assert_eq!(blank(&me()).text, "");
        let a = Account { signature: "Me\nExample Ltd".into(), ..me() };
        assert_eq!(blank(&a).text, "\n\nMe\nExample Ltd");
        let e = envelope("Hi");
        let r = reply(&a, &e, &Body::default(), false);
        assert!(r.text.starts_with("\n\nMe\nExample Ltd\n\nOn "), "{:?}", r.text);
        assert!(forward(&a, &e, &Body::default()).text.starts_with("\n\nMe\nExample Ltd\n\n-----"));
    }

    #[test]
    fn reply_all_leaves_me_out() {
        let e = envelope("re: plan");
        let body = Body {
            from: vec![contact("ana@x.com")],
            to: vec![contact("ME@example.com"), contact("bob@x.com")],
            cc: vec![contact("bob@x.com"), contact("cy@x.com")],
            text: Some("one\n> two\n".into()),
            message_id: Some("9@x".into()),
            ..Body::default()
        };
        let d = reply(&me(), &e, &body, true);
        assert_eq!((d.to.as_str(), d.cc.as_str()), ("ana@x.com", "bob@x.com, cy@x.com"));
        assert_eq!(d.subject, "re: plan");
        assert!(d.text.ends_with("Ana wrote:\n> one\n>> two\n"), "{:?}", d.text);
        assert_eq!(reply(&me(), &e, &body, false).cc, "");
        assert_eq!(forward(&me(), &e, &body).subject, "Fwd: re: plan");
    }
}

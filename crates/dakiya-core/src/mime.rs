//! Headers and bodies. IMAP and POP both end up here, so every message is
//! decoded the same way.

use mail_parser::{Address, HeaderValue, MessageParser, MimeHeaders};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The header fields worth a round trip when listing a folder.
pub const LIST_FIELDS: &str = "FROM TO CC SUBJECT DATE MESSAGE-ID IN-REPLY-TO REFERENCES CONTENT-TYPE";
/// The header fields needed to show and answer an opened message.
pub const BODY_FIELDS: &str = "FROM TO CC REPLY-TO MESSAGE-ID IN-REPLY-TO REFERENCES";

/// Longest text part kept. Anything beyond is cut and marked truncated.
pub const MAX_TEXT: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Headers {
    pub from_name: String,
    pub from_addr: String,
    pub to: String,
    pub subject: String,
    /// Unix seconds; 0 when missing or unparseable.
    pub date: i64,
    /// Same for all messages of a conversation.
    pub thread_key: i64,
    /// A guess from the content type; corrected when the message is opened.
    pub has_attachments: bool,
}

/// An opened message. This is what the body cache stores.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Body {
    pub from: Vec<Contact>,
    pub to: Vec<Contact>,
    pub cc: Vec<Contact>,
    pub reply_to: Vec<Contact>,
    pub message_id: Option<String>,
    pub references: Vec<String>,
    pub text: Option<String>,
    pub html: Option<String>,
    pub attachments: Vec<AttachmentInfo>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Contact {
    pub name: String,
    pub addr: String,
}

impl std::fmt::Display for Contact {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.name.is_empty() { f.write_str(&self.addr) } else { write!(f, "{} <{}>", self.name, self.addr) }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttachmentInfo {
    pub name: String,
    pub mime: String,
    /// Bytes as transferred, so base64 parts are about a third larger than the file.
    pub size: u64,
    /// IMAP section (`2.1`), or `#n` for the n-th attachment of a whole message.
    pub section: String,
    /// Content-Transfer-Encoding, needed to decode the section.
    pub encoding: String,
    /// Referenced from the HTML (`cid:`) rather than attached by the sender.
    pub inline: bool,
    /// Content-ID without its brackets, which the HTML refers to as `cid:…`.
    #[serde(default)]
    pub cid: Option<String>,
}

/// Content-IDs come as `<id>`, but not every sender writes the brackets.
pub fn content_id(raw: &str) -> Option<String> {
    let id = raw.trim().trim_start_matches('<').trim_end_matches('>');
    (!id.is_empty()).then(|| id.to_owned())
}

fn contacts(a: Option<&Address>) -> Vec<Contact> {
    let Some(a) = a else { return Vec::new() };
    a.iter()
        .filter_map(|x| {
            let addr = clean(x.address()?);
            (!addr.is_empty()).then(|| Contact { name: clean(x.name().unwrap_or_default()), addr })
        })
        .collect()
}

/// Collapse whitespace and drop control characters: header text ends up on one
/// line of a terminal or list row. Bidi overrides go too, since they let a
/// sender disguise an address or file name.
pub fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for word in s.split(|c: char| c.is_whitespace() || c.is_control()) {
        let start = out.len();
        if start > 0 {
            out.push(' ');
        }
        let before = out.len();
        out.extend(word.chars().filter(|c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}')));
        if out.len() == before {
            out.truncate(start);
        }
    }
    out
}

fn ids(v: &HeaderValue) -> Vec<String> {
    match v {
        HeaderValue::Text(t) => vec![t.to_string()],
        HeaderValue::TextList(l) => l.iter().map(|t| t.to_string()).collect(),
        _ => Vec::new(),
    }
}

fn thread_key(references: &[String], in_reply_to: &[String], message_id: Option<&str>) -> i64 {
    let root = references.first().or(in_reply_to.first()).map(String::as_str).or(message_id);
    root.map_or(0, |id| i64::from_le_bytes(Sha256::digest(id.as_bytes())[..8].try_into().unwrap()))
}

pub fn parse_headers(raw: &[u8]) -> Headers {
    let Some(msg) = MessageParser::default().parse_headers(raw) else { return Headers::default() };
    let from = contacts(msg.from()).into_iter().next();
    let mut to = contacts(msg.to());
    to.extend(contacts(msg.cc()));
    Headers {
        from_name: from.as_ref().map(|c| c.name.clone()).unwrap_or_default(),
        from_addr: from.map(|c| c.addr).unwrap_or_default(),
        // Enough for display and search; mailing-list blasts can have thousands.
        to: to.iter().take(8).map(|c| c.to_string()).collect::<Vec<_>>().join(", "),
        subject: clean(msg.subject().unwrap_or_default()),
        date: msg.date().map_or(0, |d| d.to_timestamp()),
        thread_key: thread_key(&ids(msg.references()), &ids(msg.in_reply_to()), msg.message_id()),
        has_attachments: msg
            .content_type()
            .is_some_and(|c| c.ctype().eq_ignore_ascii_case("multipart") && c.subtype().is_some_and(|s| s.eq_ignore_ascii_case("mixed"))),
    }
}

/// Fill in the address and threading fields of a [`Body`] from raw headers.
pub fn body_headers(raw: &[u8]) -> Body {
    let Some(msg) = MessageParser::default().parse_headers(raw) else { return Body::default() };
    body_from_headers(&msg)
}

fn body_from_headers(msg: &mail_parser::Message) -> Body {
    let mut references = ids(msg.references());
    if references.is_empty() {
        references = ids(msg.in_reply_to());
    }
    Body {
        from: contacts(msg.from()),
        to: contacts(msg.to()),
        cc: contacts(msg.cc()),
        reply_to: contacts(msg.reply_to()),
        message_id: msg.message_id().map(Into::into),
        references,
        ..Body::default()
    }
}

/// A displayable part of a message, in order.
pub struct TextPart {
    pub html: bool,
    /// One of several renditions of the same content.
    pub alternative: bool,
    pub content: String,
}

/// Parse a complete message (POP, or servers with a broken BODYSTRUCTURE).
pub fn parse_message(raw: &[u8]) -> Body {
    let Some(msg) = MessageParser::default().parse(raw) else { return Body::default() };
    let mut body = body_from_headers(&msg);
    // Parts outside an alternative are listed in both `text_body` and `html_body`.
    let mut ids: Vec<u32> = msg.text_body.iter().chain(&msg.html_body).copied().collect();
    ids.sort_unstable();
    ids.dedup();
    let parts = ids.iter().filter_map(|id| {
        let p = msg.part(*id)?;
        Some(TextPart {
            html: p.is_text_html(),
            alternative: !(msg.text_body.contains(id) && msg.html_body.contains(id)),
            content: p.text_contents()?.to_owned(),
        })
    });
    body.set_parts(parts.collect());
    for (n, part) in msg.attachments().enumerate() {
        let mime = part.content_type().map_or_else(
            || if part.message().is_some() { "message/rfc822".to_owned() } else { "application/octet-stream".to_owned() },
            |c| format!("{}/{}", c.ctype(), c.subtype().unwrap_or("octet-stream")).to_ascii_lowercase(),
        );
        body.attachments.push(AttachmentInfo {
            name: attachment_name(part.attachment_name(), &mime, n),
            mime,
            size: part.raw_len() as u64,
            section: format!("#{n}"),
            encoding: String::new(),
            inline: part.content_id().is_some() && !part.content_disposition().is_some_and(|d| d.is_attachment()),
            cid: part.content_id().and_then(content_id),
        });
    }
    body
}

/// The decoded bytes of attachment `#n` of a complete message.
pub fn extract_attachment(raw: &[u8], n: u32) -> Option<Vec<u8>> {
    let msg = MessageParser::default().parse(raw)?;
    let part = msg.attachment(n)?;
    Some(match part.message() {
        Some(inner) => inner.raw_message().to_vec(),
        None => part.contents().to_vec(),
    })
}

pub fn attachment_name(name: Option<&str>, mime: &str, n: usize) -> String {
    if let Some(name) = name.map(clean).filter(|s| !s.is_empty()) {
        return name;
    }
    let ext = match mime {
        "message/rfc822" => "eml",
        "text/calendar" => "ics",
        "image/jpeg" => "jpg",
        m if m.starts_with("image/") || m == "application/pdf" => m.split('/').nth(1).unwrap_or("bin"),
        _ => "bin",
    };
    format!("attachment-{}.{ext}", n + 1)
}

/// Decode one MIME part given its body and the fields IMAP reported for it.
/// Going through the parser keeps charset and encoding quirks in one place.
fn with_part<R>(raw: &[u8], content_type: &str, encoding: &str, f: impl FnOnce(&mail_parser::MessagePart) -> R) -> Option<R> {
    let one_line = |s: &str| s.replace(['\r', '\n'], " ");
    let mut msg = format!(
        "MIME-Version: 1.0\r\nContent-Type: {}\r\nContent-Transfer-Encoding: {}\r\n\r\n",
        one_line(content_type),
        one_line(encoding)
    )
    .into_bytes();
    msg.extend_from_slice(raw);
    let parsed = MessageParser::default().parse(&msg)?;
    parsed.part(0).map(f)
}

pub fn decode_text(raw: &[u8], subtype: &str, charset: &str, encoding: &str) -> String {
    let ct = format!("text/{subtype}; charset=\"{}\"", charset.replace(['"', '\\'], ""));
    with_part(raw, &ct, encoding, |p| p.text_contents().unwrap_or_default().to_owned())
        .unwrap_or_else(|| String::from_utf8_lossy(raw).into_owned())
}

pub fn decode_bytes(raw: &[u8], encoding: &str) -> Vec<u8> {
    with_part(raw, "application/octet-stream", encoding, |p| p.contents().to_vec()).unwrap_or_else(|| raw.to_vec())
}

impl Body {
    /// Assemble the parts. If any is HTML, the HTML version also includes the
    /// plain parts that have no HTML rendition, such as a mailing-list footer.
    pub fn set_parts(&mut self, parts: Vec<TextPart>) {
        let has_html = parts.iter().any(|p| p.html);
        let (mut text, mut html) = (String::new(), String::new());
        for p in &parts {
            if !p.html {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&p.content);
            }
            if p.html {
                html.push_str(&p.content);
            } else if has_html && !p.alternative {
                let escaped = p.content.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
                html.push_str(&format!("<div style=\"white-space:pre-wrap\">{}</div>", escaped.replace('\n', "<br>\n")));
            }
        }
        self.text = self.cut(text);
        self.html = self.cut(html);
    }

    /// Ready to display. HTML wins: many senders neglect the plain rendition.
    pub fn render(&self) -> crate::html::Rendered {
        match (&self.html, &self.text) {
            (Some(h), _) => crate::html::from_html(h),
            (None, Some(t)) => crate::html::from_text(t),
            (None, None) => Default::default(),
        }
    }

    fn cut(&mut self, mut s: String) -> Option<String> {
        if s.trim().is_empty() {
            return None;
        }
        if s.len() > MAX_TEXT {
            s.truncate(s.floor_char_boundary(MAX_TEXT));
            self.truncated = true;
        }
        Some(s)
    }

    /// Attachments a person would call attachments.
    pub fn files(&self) -> impl Iterator<Item = (usize, &AttachmentInfo)> {
        self.attachments.iter().enumerate().filter(|(_, a)| !a.inline)
    }
}

/// A file name that stays inside the target directory.
pub fn safe_file_name(name: &str) -> String {
    let name: String = clean(name).chars().map(|c| if matches!(c, '/' | '\\' | ':') { '_' } else { c }).collect();
    let mut name = name.trim_start_matches(['.', ' ']).to_owned();
    if name.len() > 200 {
        // Keep the extension.
        let ext = name.rfind('.').map(|i| name[i..].to_owned()).filter(|e| e.len() <= 12).unwrap_or_default();
        name.truncate(name.floor_char_boundary(200 - ext.len()));
        name.push_str(&ext);
    }
    if name.is_empty() { "attachment".into() } else { name }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIXED: &str = "From: =?utf-8?q?Ren=C3=A9e?= <r@example.com>\r\n\
To: a@example.com, B <b@example.com>\r\n\
Subject: =?utf-8?B?SGVsbG8g8J+Riw==?=\r\n\
Date: Thu, 24 Dec 2026 10:00:00 +0000\r\n\
Message-ID: <2@x>\r\nIn-Reply-To: <1@x>\r\nReferences: <0@x> <1@x>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: multipart/alternative; boundary=c\r\n\r\n\
--c\r\nContent-Type: text/plain; charset=iso-8859-1\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\ncaf=E9\r\n\
--c\r\nContent-Type: text/html\r\n\r\n<p>caf\u{e9}</p>\r\n--c--\r\n\
--b\r\nContent-Type: application/pdf; name=\"../../x.pdf\"\r\nContent-Disposition: attachment\r\nContent-Transfer-Encoding: base64\r\n\r\naGVsbG8=\r\n--b--\r\n";

    #[test]
    fn headers() {
        let h = parse_headers(MIXED.as_bytes());
        assert_eq!((h.from_name.as_str(), h.from_addr.as_str()), ("Renée", "r@example.com"));
        assert_eq!(h.subject, "Hello 👋");
        assert_eq!(h.to, "a@example.com, B <b@example.com>");
        assert_eq!(h.date, 1_798_106_400);
        assert!(h.has_attachments);
        // The thread root is the first reference, so its own key matches.
        assert_eq!(h.thread_key, parse_headers(b"Message-ID: <0@x>\r\n\r\n").thread_key);
    }

    #[test]
    fn whole_message() {
        let b = parse_message(MIXED.as_bytes());
        assert_eq!(b.text.as_deref().map(str::trim), Some("café"));
        assert!(b.html.as_deref().unwrap().contains("café"));
        assert_eq!(b.references, ["0@x", "1@x"]);
        assert_eq!(b.attachments.len(), 1);
        assert_eq!(b.attachments[0].mime, "application/pdf");
        assert_eq!(extract_attachment(MIXED.as_bytes(), 0).unwrap(), b"hello");
    }

    #[test]
    fn html_keeps_plain_only_parts() {
        let part = |html, alternative, content: &str| TextPart { html, alternative, content: content.into() };
        let mut b = Body::default();
        b.set_parts(vec![part(false, true, "hi"), part(true, true, "<b>hi</b>"), part(false, false, "-- \n<list> footer")]);
        assert_eq!(b.render().to_plain(), "hi\n--\n<list> footer");
    }

    #[test]
    fn html_only_is_not_reported_as_text() {
        let b = parse_message(b"Content-Type: text/html\r\n\r\n<b>x</b>");
        assert!(b.text.is_none() && b.html.is_some());
    }

    #[test]
    fn parts() {
        assert_eq!(decode_text(b"caf=E9", "plain", "iso-8859-1", "quoted-printable"), "café");
        assert_eq!(decode_bytes(b"aGVs\r\nbG8=", "base64"), b"hello");
        assert_eq!(decode_bytes(&[0, 255, 13, 10, 1], "binary"), [0, 255, 13, 10, 1]);
    }

    #[test]
    fn file_names_cannot_escape() {
        assert_eq!(safe_file_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(safe_file_name(".zshrc"), "zshrc");
        assert_eq!(safe_file_name("gpj.\u{202e}exe"), "gpj.exe");
        assert_eq!(safe_file_name(""), "attachment");
        let long = safe_file_name(&format!("{}.pdf", "é".repeat(300)));
        assert!(long.len() <= 200 && long.ends_with(".pdf"));
    }

    #[test]
    fn hostile_input_does_not_panic() {
        for raw in [&b""[..], b"\0\0\0", b"Subject:", b"Content-Type: multipart/mixed; boundary=\r\n\r\n--"] {
            parse_headers(raw);
            parse_message(raw);
        }
    }
}

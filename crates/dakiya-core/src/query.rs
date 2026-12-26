//! The search language: `from:ana subject:"q3 report" after:2026-01-01 is:unread budget`.
//!
//! Gmail understands the raw text. For everyone else it becomes an IMAP
//! `SEARCH`, and for the local index an FTS5 query plus filters.

use chrono::{NaiveDate, NaiveTime};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Query {
    pub raw: String,
    pub words: Vec<String>,
    pub from: Vec<String>,
    pub to: Vec<String>,
    pub subject: Vec<String>,
    pub after: Option<NaiveDate>,
    pub before: Option<NaiveDate>,
    pub unread: Option<bool>,
    pub flagged: Option<bool>,
    pub attachment: bool,
}

/// Split on whitespace, keeping `"quoted phrases"` (also after `key:`) whole.
fn tokens(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut quoted) = (Vec::new(), String::new(), false);
    for c in s.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    out.push(cur);
    out.retain(|t| !t.is_empty());
    out
}

fn date(s: &str) -> Option<NaiveDate> {
    let s = s.replace('/', "-");
    NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok()
}

/// An IMAP quoted string. Line breaks would end the command, so they go.
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars().filter(|c| !matches!(c, '\r' | '\n' | '\0')) {
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

impl Query {
    pub fn parse(raw: &str) -> Self {
        let mut q = Self { raw: raw.trim().into(), ..Self::default() };
        for t in tokens(raw) {
            let known = t.split_once(':').is_some_and(|(k, v)| {
                let v = v.to_owned();
                match k.to_ascii_lowercase().as_str() {
                    _ if v.is_empty() => false,
                    "from" => {
                        q.from.push(v);
                        true
                    }
                    "to" => {
                        q.to.push(v);
                        true
                    }
                    "subject" => {
                        q.subject.push(v);
                        true
                    }
                    "after" | "since" => {
                        q.after = date(&v);
                        q.after.is_some()
                    }
                    "before" => {
                        q.before = date(&v);
                        q.before.is_some()
                    }
                    "is" => match v.as_str() {
                        "unread" => q.unread.replace(true).is_some() || q.unread.is_some(),
                        "read" => q.unread.replace(false).is_some() || q.unread.is_some(),
                        "starred" | "flagged" => q.flagged.replace(true).is_some() || q.flagged.is_some(),
                        _ => false,
                    },
                    "has" if v.starts_with("attachment") => {
                        q.attachment = true;
                        true
                    }
                    _ => false,
                }
            });
            if !known {
                q.words.push(t);
            }
        }
        q
    }

    pub fn is_empty(&self) -> bool {
        self.raw.is_empty()
    }

    /// Arguments for `UID SEARCH`.
    pub fn to_imap(&self, gmail: bool) -> String {
        let mut keys = Vec::new();
        if gmail {
            // Gmail writes dates with slashes.
            let raw = self.raw.split(' ').map(|t| match t.split_once(':') {
                Some((k @ ("after" | "before"), v)) => format!("{k}:{}", v.replace('-', "/")),
                _ => t.to_owned(),
            });
            keys.push(format!("X-GM-RAW {}", quote(&raw.collect::<Vec<_>>().join(" "))));
        } else {
            keys.extend(self.from.iter().map(|v| format!("FROM {}", quote(v))));
            keys.extend(self.to.iter().map(|v| format!("TO {}", quote(v))));
            keys.extend(self.subject.iter().map(|v| format!("SUBJECT {}", quote(v))));
            keys.extend(self.words.iter().map(|v| format!("TEXT {}", quote(v))));
            keys.extend(self.after.map(|d| format!("SINCE {}", d.format("%d-%b-%Y"))));
            keys.extend(self.before.map(|d| format!("BEFORE {}", d.format("%d-%b-%Y"))));
            keys.extend(self.unread.map(|u| if u { "UNSEEN" } else { "SEEN" }.to_owned()));
            keys.extend(self.flagged.map(|f| if f { "FLAGGED" } else { "UNFLAGGED" }.to_owned()));
            if self.attachment {
                keys.push("HEADER Content-Type \"multipart/mixed\"".into());
            }
            if keys.is_empty() {
                keys.push("ALL".into());
            }
        }
        let keys = keys.join(" ");
        if keys.is_ascii() { keys } else { format!("CHARSET UTF-8 {keys}") }
    }

    /// An FTS5 expression, or `None` when only filters are set. Every term is
    /// quoted, so user input is never parsed as FTS syntax.
    pub fn to_fts(&self) -> Option<String> {
        let term = |v: &String| format!("\"{}\"*", v.replace('"', "\"\""));
        let mut parts: Vec<String> = self.words.iter().map(term).collect();
        parts.extend(self.from.iter().map(|v| format!("{{from_name from_addr}} : {}", term(v))));
        parts.extend(self.to.iter().map(|v| format!("to_addrs : {}", term(v))));
        parts.extend(self.subject.iter().map(|v| format!("subject : {}", term(v))));
        (!parts.is_empty()).then(|| parts.join(" AND "))
    }

    /// `[after, before)` in Unix seconds.
    pub fn range(&self) -> (i64, i64) {
        let ts = |d: NaiveDate| d.and_time(NaiveTime::MIN).and_utc().timestamp();
        (self.after.map_or(i64::MIN, ts), self.before.map_or(i64::MAX, ts))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses() {
        let q = Query::parse(r#"from:ana subject:"q3 report" after:2026-01-02 is:unread has:attachment budget http://x"#);
        assert_eq!(q.from, ["ana"]);
        assert_eq!(q.subject, ["q3 report"]);
        assert_eq!(q.after, NaiveDate::from_ymd_opt(2026, 1, 2));
        assert_eq!(q.unread, Some(true));
        assert!(q.attachment);
        assert_eq!(q.words, ["budget", "http://x"]);
    }

    #[test]
    fn imap() {
        let q = Query::parse("from:ana after:2026-01-02 is:read budget");
        assert_eq!(q.to_imap(false), r#"FROM "ana" TEXT "budget" SINCE 02-Jan-2026 SEEN"#);
        assert_eq!(q.to_imap(true), r#"X-GM-RAW "from:ana after:2026/01/02 is:read budget""#);
        assert_eq!(Query::parse("café").to_imap(false), r#"CHARSET UTF-8 TEXT "café""#);
    }

    #[test]
    fn cannot_inject() {
        let q = Query::parse("a\\ b\r\nA1 LOGOUT");
        assert!(!q.to_imap(true).contains('\n') && !q.to_imap(false).contains('\r'));
        assert!(q.to_imap(false).starts_with(r#"TEXT "a\\""#));
        assert_eq!(Query::parse("x* OR").to_fts().unwrap(), r#""x*"* AND "OR"*"#);
    }
}

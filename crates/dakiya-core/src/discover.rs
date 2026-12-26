//! Find the mail servers of an address, so that people don't have to.

/// Each as `host:port`.
#[derive(Debug, Clone, PartialEq)]
pub struct Servers {
    pub imap: String,
    pub pop: String,
    pub smtp: String,
}

/// Hosts whose servers aren't named after the domain, by where the domain's mail
/// is delivered.
const HOSTS: [(&str, [&str; 3]); 4] = [
    ("migadu.com", ["imap.migadu.com:993", "pop.migadu.com:995", "smtp.migadu.com:465"]),
    ("messagingengine.com", ["imap.fastmail.com:993", "pop.fastmail.com:995", "smtp.fastmail.com:465"]),
    ("icloud.com", ["imap.mail.me.com:993", "", "smtp.mail.me.com:587"]),
    ("yahoodns.net", ["imap.mail.yahoo.com:993", "pop.mail.yahoo.com:995", "smtp.mail.yahoo.com:465"]),
];

/// The usual names, going by the address alone.
pub fn usual(email: &str) -> Servers {
    let domain = email.rsplit('@').next().unwrap_or_default().trim().to_ascii_lowercase();
    Servers { imap: format!("imap.{domain}:993"), pop: format!("pop.{domain}:995"), smtp: format!("smtp.{domain}:465") }
}

/// Like [`usual`], but knows some hosts by the domain's MX records. Blocks for
/// up to a few seconds.
pub fn find(email: &str) -> Servers {
    let usual = usual(email);
    let domain = email.rsplit('@').next().unwrap_or_default().trim();
    // It becomes an argument of a program.
    let sane = domain.starts_with(|c: char| c.is_ascii_alphanumeric())
        && domain.contains('.')
        && domain.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'));
    if !sane {
        return usual;
    }
    let out = std::process::Command::new("/usr/bin/dig").args(["+short", "+time=2", "+tries=1", "MX", domain]).output();
    match out {
        Ok(o) if o.status.success() => from_mx(&String::from_utf8_lossy(&o.stdout)).unwrap_or(usual),
        _ => usual,
    }
}

/// `records` has lines like `10 aspmx1.migadu.com.`
fn from_mx(records: &str) -> Option<Servers> {
    records.lines().filter_map(|l| l.split_whitespace().nth(1)).find_map(|mx| {
        let mx = mx.trim_end_matches('.').to_ascii_lowercase();
        let (_, [imap, pop, smtp]) =
            HOSTS.iter().find(|(h, _)| mx.strip_suffix(h).is_some_and(|rest| rest.is_empty() || rest.ends_with('.')))?;
        Some(Servers { imap: (*imap).into(), pop: (*pop).into(), smtp: (*smtp).into() })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_by_mx() {
        assert_eq!(from_mx("20 aspmx2.migadu.com.\n10 aspmx1.migadu.com.\n").unwrap().imap, "imap.migadu.com:993");
        assert_eq!(from_mx("10 mx.example.com.\n"), None);
        assert_eq!(from_mx("10 mx.notmigadu.com.\n"), None);
        assert_eq!(from_mx(""), None);
    }

    #[test]
    fn otherwise_named_after_the_domain() {
        assert_eq!(usual("ana@Example.com").smtp, "smtp.example.com:465");
        // Nothing is looked up for these.
        assert_eq!(find("x@-f.example").imap, "imap.-f.example:993");
        assert_eq!(find("x@localhost").imap, "imap.localhost:993");
    }
}

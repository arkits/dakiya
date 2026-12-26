//! Accounts and settings, stored as TOML. Never contains a password or token.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub settings: Settings,
    pub storage: Storage,
    pub oauth: OAuthClients,
    #[serde(rename = "account")]
    pub accounts: Vec<Account>,
}

/// What the Settings window offers, apart from accounts and storage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Load images from the network when a message is opened, which tells the
    /// sender. Never done in Junk.
    pub load_images: bool,
    pub mark_read: bool,
    /// Size of message text, in percent.
    pub text_size: u16,
    /// Unread messages on the Dock icon.
    pub dock_badge: bool,
    pub show_sidebar: bool,
    /// Name of the app's icon. Unset means the usual one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Accounts whose folders are hidden in the sidebar.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub collapsed: Vec<String>,
    /// Account that new messages are from. Unset means the first one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_account: Option<String>,
    /// Where attachments are saved. Unset means Downloads.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachments: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            load_images: true,
            mark_read: true,
            text_size: 100,
            dock_badge: true,
            show_sidebar: true,
            icon: None,
            collapsed: Vec::new(),
            default_account: None,
            attachments: None,
        }
    }
}

impl Settings {
    /// Where attachments go.
    pub fn attachments_dir(&self) -> Result<PathBuf> {
        match &self.attachments {
            Some(dir) => Ok(dir.clone()),
            None => Ok(directories::BaseDirs::new().context("no home directory")?.home_dir().join("Downloads")),
        }
    }
}

/// Limits on what is kept on disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Storage {
    /// Compressed text of opened messages. Least recently read goes first.
    pub body_cache_mb: u64,
    /// Newest headers kept per folder. Older ones load on demand.
    pub headers_per_folder: u32,
}

impl Default for Storage {
    fn default() -> Self {
        Self { body_cache_mb: 200, headers_per_folder: 5_000 }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OAuthClients {
    pub google: Option<OAuthClient>,
    pub microsoft: Option<OAuthClient>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthClient {
    pub client_id: String,
    /// Google issues one for desktop apps and requires it, although it isn't
    /// confidential. Microsoft public clients have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Gmail,
    Outlook,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Auth {
    OAuth,
    Password,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    Tls,
    StartTls,
    /// Plaintext. Only accepted for loopback hosts.
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    pub host: String,
    pub port: u16,
    pub security: Security,
}

impl Server {
    pub fn tls(host: &str, port: u16) -> Self {
        Self { host: host.into(), port, security: Security::Tls }
    }

    /// `host[:port]`. The port decides how the connection is secured.
    pub fn parse(s: &str, default_port: u16) -> Result<Self> {
        let s = s.trim();
        let (host, port) = match s.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().with_context(|| format!("bad port in {s:?}"))?),
            None => (s, default_port),
        };
        ensure!(!host.is_empty(), "missing server name");
        let mut server = Self::tls(host, port);
        if matches!(port, 143 | 110 | 587 | 25) {
            server.security = Security::StartTls;
        } else if server.is_loopback() {
            server.security = Security::None;
        }
        Ok(server)
    }

    pub fn is_loopback(&self) -> bool {
        self.host == "localhost" || self.host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Imap,
    Pop,
}

/// Tells accounts apart where their mail is mixed. No red, which means unread.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccountColor {
    #[default]
    Blue,
    Green,
    Purple,
    Orange,
    Teal,
    Pink,
    Gray,
}

impl AccountColor {
    /// In the order they are given out.
    pub const ALL: [Self; 7] = [Self::Blue, Self::Green, Self::Purple, Self::Orange, Self::Teal, Self::Pink, Self::Gray];
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    /// Short handle, also the key for its secrets and cached mail.
    pub id: String,
    pub email: String,
    #[serde(default)]
    pub name: String,
    /// Put below new messages, replies and forwards.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub signature: String,
    /// Always set once the account is part of a [`Config`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<AccountColor>,
    pub provider: Provider,
    pub auth: Auth,
    /// Login name, when it isn't the email address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// The inbox tabs that are on in Gmail, besides Primary. Unset means all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tabs: Option<Vec<String>>,
    pub protocol: Protocol,
    pub incoming: Server,
    /// Unset for Outlook, which sends through Microsoft Graph.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smtp: Option<Server>,
}

impl Account {
    fn preset(id: &str, email: &str, name: &str, provider: Provider, auth: Auth, imap: &str, smtp: Option<Server>) -> Self {
        Self {
            id: id.into(),
            email: email.into(),
            name: name.into(),
            signature: String::new(),
            color: None,
            provider,
            auth,
            username: None,
            tabs: None,
            protocol: Protocol::Imap,
            incoming: Server::tls(imap, 993),
            smtp,
        }
    }

    pub fn gmail(id: &str, email: &str, name: &str, auth: Auth) -> Self {
        Self::preset(id, email, name, Provider::Gmail, auth, "imap.gmail.com", Some(Server::tls("smtp.gmail.com", 465)))
    }

    pub fn outlook(id: &str, email: &str, name: &str) -> Self {
        Self::preset(id, email, name, Provider::Outlook, Auth::OAuth, "outlook.office365.com", None)
    }

    /// Any other host. The servers start out as Migadu's.
    pub fn migadu(id: &str, email: &str, name: &str, protocol: Protocol) -> Self {
        let mut a =
            Self::preset(id, email, name, Provider::Custom, Auth::Password, "imap.migadu.com", Some(Server::tls("smtp.migadu.com", 465)));
        if protocol == Protocol::Pop {
            a.protocol = Protocol::Pop;
            a.incoming = Server::tls("pop.migadu.com", 995);
        }
        a
    }

    /// A short name for an account at your own domain: `ana@mail.example.com`
    /// becomes `example`.
    pub fn id_for(email: &str) -> String {
        let domain = email.rsplit('@').next().unwrap_or_default().to_ascii_lowercase();
        let labels: Vec<&str> = domain.split('.').collect();
        let id = labels.iter().rev().nth(1).unwrap_or(&"");
        let id: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
        if id.is_empty() { "mail".into() } else { id }
    }

    pub fn color(&self) -> AccountColor {
        self.color.unwrap_or_default()
    }

    pub fn login(&self) -> &str {
        self.username.as_deref().unwrap_or(&self.email)
    }

    /// Whether an inbox tab is on. Mail of the others belongs in Primary.
    pub fn has_tab(&self, name: &str) -> bool {
        self.tabs.as_ref().is_none_or(|t| t.iter().any(|t| t.eq_ignore_ascii_case(name)))
    }

    pub fn is_gmail(&self) -> bool {
        self.provider == Provider::Gmail
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.id.is_empty() && self.id.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)),
            "account id may only contain letters, digits, '-', '_' and '.'"
        );
        ensure!(self.email.parse::<lettre::Address>().is_ok(), "{:?} is not an email address", self.email);
        for s in std::iter::once(&self.incoming).chain(&self.smtp) {
            ensure!(!s.host.is_empty(), "server host is empty");
            ensure!(s.security != Security::None || s.is_loopback(), "refusing to send credentials to {} without TLS", s.host);
        }
        ensure!(self.auth != Auth::OAuth || self.provider != Provider::Custom, "OAuth is only supported for Gmail and Outlook");
        Ok(())
    }
}

/// Where dakiya keeps its files. `DAKIYA_HOME` overrides the default.
pub fn home() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("DAKIYA_HOME") {
        return Ok(dir.into());
    }
    let dirs = directories::BaseDirs::new().context("no home directory")?;
    Ok(dirs.data_dir().join("dakiya"))
}

impl Config {
    pub fn path(home: &Path) -> PathBuf {
        home.join("config.toml")
    }

    pub fn load(home: &Path) -> Result<Self> {
        let path = Self::path(home);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let mut cfg: Self = toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        for a in &cfg.accounts {
            a.validate().with_context(|| format!("account {:?} in {}", a.id, path.display()))?;
        }
        cfg.color_accounts();
        Ok(cfg)
    }

    pub fn save(&self, home: &Path) -> Result<()> {
        std::fs::create_dir_all(home)?;
        let path = Self::path(home);
        // Write then rename, so a crash can't leave a truncated config.
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, toml::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))
    }

    pub fn account(&self, id: &str) -> Result<&Account> {
        self.accounts.iter().find(|a| a.id == id || a.email == id).with_context(|| format!("no account {id:?}"))
    }

    pub fn add(&mut self, account: Account) -> Result<()> {
        account.validate()?;
        if self.accounts.iter().any(|a| a.id == account.id) {
            bail!("account {:?} already exists", account.id);
        }
        self.accounts.push(account);
        self.color_accounts();
        Ok(())
    }

    /// Give accounts without a color one that no other has, if there is any left.
    fn color_accounts(&mut self) {
        for i in 0..self.accounts.len() {
            if self.accounts[i].color.is_none() {
                let free = AccountColor::ALL.into_iter().find(|c| !self.accounts.iter().any(|a| a.color == Some(*c)));
                self.accounts[i].color = free.or(Some(AccountColor::ALL[i % AccountColor::ALL.len()]));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Config::default();
        c.add(Account::gmail("g", "a@gmail.com", "A", Auth::OAuth)).unwrap();
        c.add(Account::outlook("o", "a@outlook.com", "A")).unwrap();
        c.add(Account::migadu("m", "a@example.com", "A", Protocol::Pop)).unwrap();
        c.save(dir.path()).unwrap();
        let back = Config::load(dir.path()).unwrap();
        assert_eq!(back.accounts.len(), 3);
        assert_eq!(back.account("m").unwrap().incoming.host, "pop.migadu.com");
        assert!(back.account("o").unwrap().smtp.is_none());
        assert!(c.add(Account::outlook("o", "b@outlook.com", "")).is_err());
    }

    #[test]
    fn accounts_get_different_colors() {
        let mut c = Config::default();
        c.add(Account { color: Some(AccountColor::Green), ..Account::outlook("o", "a@outlook.com", "") }).unwrap();
        for n in 0..8 {
            c.add(Account::outlook(&format!("o{n}"), "a@outlook.com", "")).unwrap();
        }
        let colors: Vec<_> = c.accounts.iter().map(Account::color).collect();
        use AccountColor::*;
        assert_eq!(colors[..7], [Green, Blue, Purple, Orange, Teal, Pink, Gray]);
        assert!(c.accounts.iter().all(|a| a.color.is_some()));
    }

    #[test]
    fn settings_have_defaults() {
        let dir = tempfile::tempdir().unwrap();
        // As written before there were any settings.
        std::fs::write(Config::path(dir.path()), "[storage]\nbody_cache_mb = 50\n").unwrap();
        let mut c = Config::load(dir.path()).unwrap();
        assert_eq!((c.storage.body_cache_mb, &c.settings), (50, &Settings::default()));
        assert!(c.settings.load_images);
        c.settings.load_images = false;
        c.settings.attachments = Some("/tmp/x".into());
        c.save(dir.path()).unwrap();
        let back = Config::load(dir.path()).unwrap().settings;
        assert_eq!(back, c.settings);
        assert_eq!(back.attachments_dir().unwrap(), PathBuf::from("/tmp/x"));
    }

    #[test]
    fn plaintext_only_on_loopback() {
        let mut a = Account::migadu("m", "a@example.com", "", Protocol::Imap);
        a.incoming.security = Security::None;
        assert!(a.validate().is_err());
        a.incoming.host = "127.0.0.1".into();
        assert!(a.validate().is_ok());
    }

    #[test]
    fn servers() {
        assert_eq!(Server::parse("mail.example.com", 993).unwrap(), Server::tls("mail.example.com", 993));
        assert_eq!(Server::parse("mail.example.com:587", 465).unwrap().security, Security::StartTls);
        assert!(Server::parse("x:y", 1).is_err());
    }

    #[test]
    fn ids_from_addresses() {
        assert_eq!(Account::id_for("ana@example.com"), "example");
        assert_eq!(Account::id_for("ana@mail.Example.com"), "example");
        assert_eq!(Account::id_for("nonsense"), "mail");
    }
}

//! Passwords and OAuth tokens, kept in the macOS Keychain.
//!
//! `DAKIYA_SECRETS=file` stores them in a 0600 file under the dakiya home
//! instead. That exists for tests and headless machines.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tokens {
    pub refresh: String,
}

#[derive(Clone)]
pub enum Secrets {
    Keychain,
    File(PathBuf),
}

#[cfg(target_os = "macos")]
const SERVICE: &str = "dev.dakiya.mail";

impl Secrets {
    pub fn open(home: &Path) -> Self {
        if cfg!(not(target_os = "macos")) || std::env::var("DAKIYA_SECRETS").is_ok_and(|v| v == "file") {
            Self::File(home.join("secrets.json"))
        } else {
            Self::Keychain
        }
    }

    pub fn set_password(&self, account: &str, password: &str) -> Result<()> {
        self.set(&format!("{account}/password"), password)
    }

    pub fn password(&self, account: &str) -> Result<String> {
        self.get(&format!("{account}/password"))?
            .with_context(|| format!("no password saved for {account}; run `dakiya account login {account}`"))
    }

    pub fn set_tokens(&self, account: &str, tokens: &Tokens) -> Result<()> {
        self.set(&format!("{account}/oauth"), &serde_json::to_string(tokens)?)
    }

    pub fn tokens(&self, account: &str) -> Result<Tokens> {
        let raw = self
            .get(&format!("{account}/oauth"))?
            .with_context(|| format!("{account} is not signed in; run `dakiya account login {account}`"))?;
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn forget(&self, account: &str) -> Result<()> {
        self.delete(&format!("{account}/password"))?;
        self.delete(&format!("{account}/oauth"))
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        match self {
            #[cfg(target_os = "macos")]
            Self::Keychain => {
                security_framework::passwords::set_generic_password(SERVICE, key, value.as_bytes()).context("saving to the Keychain")
            }
            #[cfg(not(target_os = "macos"))]
            Self::Keychain => anyhow::bail!("no Keychain on this platform"),
            Self::File(path) => {
                let mut all = read_file(path)?;
                all.insert(key.into(), value.into());
                write_file(path, &all)
            }
        }
    }

    fn get(&self, key: &str) -> Result<Option<String>> {
        match self {
            #[cfg(target_os = "macos")]
            Self::Keychain => match security_framework::passwords::get_generic_password(SERVICE, key) {
                Ok(v) => Ok(Some(String::from_utf8(v)?)),
                Err(e) if e.code() == NOT_FOUND => Ok(None),
                Err(e) => Err(e).context("reading from the Keychain"),
            },
            #[cfg(not(target_os = "macos"))]
            Self::Keychain => anyhow::bail!("no Keychain on this platform"),
            Self::File(path) => Ok(read_file(path)?.remove(key)),
        }
    }

    fn delete(&self, key: &str) -> Result<()> {
        match self {
            #[cfg(target_os = "macos")]
            Self::Keychain => match security_framework::passwords::delete_generic_password(SERVICE, key) {
                Err(e) if e.code() != NOT_FOUND => Err(e).context("deleting from the Keychain"),
                _ => Ok(()),
            },
            #[cfg(not(target_os = "macos"))]
            Self::Keychain => anyhow::bail!("no Keychain on this platform"),
            Self::File(path) => {
                let mut all = read_file(path)?;
                if all.remove(key).is_some() {
                    write_file(path, &all)?;
                }
                Ok(())
            }
        }
    }
}

/// errSecItemNotFound
#[cfg(target_os = "macos")]
const NOT_FOUND: i32 = -25300;

type Map = std::collections::BTreeMap<String, String>;

fn read_file(path: &Path) -> Result<Map> {
    match std::fs::read(path) {
        Ok(b) => Ok(serde_json::from_slice(&b)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(e.into()),
    }
}

fn write_file(path: &Path, all: &Map) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().create(true).truncate(true).write(true).mode(0o600).open(path)?;
    f.write_all(&serde_json::to_vec(all)?)?;
    Ok(())
}

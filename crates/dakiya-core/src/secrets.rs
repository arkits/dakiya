//! Passwords and OAuth tokens, kept in the macOS Keychain.
//!
//! `DAKIYA_SECRETS=file` stores them in a 0600 file under the dakiya home
//! instead. That exists for tests and headless machines.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tokens {
    pub refresh: String,
}

/// Reads each secret at most once per run, because macOS may ask the user for
/// permission on every read: once per connection would be a pile of prompts.
#[derive(Clone)]
pub struct Secrets(Arc<Inner>);

struct Inner {
    store: Store,
    /// Held while reading, so that connections opened together share one prompt.
    known: Mutex<HashMap<String, Known>>,
}

enum Known {
    Value(String),
    /// The user said no. Asking again on every retry would be nagging.
    Refused,
}

enum Store {
    Keychain,
    File(PathBuf),
    /// Counts reads, and gives permission or not.
    #[cfg(test)]
    Fake {
        reads: std::sync::atomic::AtomicUsize,
        allow: bool,
    },
}

enum Read {
    Value(String),
    Missing,
    Refused,
}

impl Secrets {
    pub fn open(home: &Path) -> Self {
        Self::with(if cfg!(not(target_os = "macos")) || std::env::var("DAKIYA_SECRETS").is_ok_and(|v| v == "file") {
            Store::File(home.join("secrets.json"))
        } else {
            Store::Keychain
        })
    }

    fn with(store: Store) -> Self {
        Self(Arc::new(Inner { store, known: Mutex::default() }))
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

    /// Read from storage again next time, because the server turned down what
    /// we have: another program may have saved something newer.
    pub fn reread(&self, account: &str) {
        let mut known = self.0.known.lock().unwrap();
        known.remove(&format!("{account}/password"));
        known.remove(&format!("{account}/oauth"));
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        let mut known = self.0.known.lock().unwrap();
        // Even if saving fails, this is the one that works.
        known.insert(key.into(), Known::Value(value.into()));
        self.0.store.set(key, value)
    }

    fn get(&self, key: &str) -> Result<Option<String>> {
        let mut known = self.0.known.lock().unwrap();
        if !known.contains_key(key) {
            let read = match self.0.store.get(key)? {
                Read::Value(v) => Known::Value(v),
                Read::Refused => Known::Refused,
                Read::Missing => return Ok(None),
            };
            known.insert(key.into(), read);
        }
        match &known[key] {
            Known::Value(v) => Ok(Some(v.clone())),
            Known::Refused => {
                let account = key.split('/').next().unwrap_or(key);
                bail!("macOS was told not to share the saved sign-in for {account}; reopen dakiya to be asked again, or sign in again")
            }
        }
    }

    fn delete(&self, key: &str) -> Result<()> {
        let mut known = self.0.known.lock().unwrap();
        known.remove(key);
        self.0.store.delete(key)
    }
}

impl Store {
    fn set(&self, key: &str, value: &str) -> Result<()> {
        match self {
            #[cfg(target_os = "macos")]
            Self::Keychain => keychain::set(key, value).context("saving to the Keychain"),
            #[cfg(not(target_os = "macos"))]
            Self::Keychain => bail!("no Keychain on this platform"),
            Self::File(path) => {
                let mut all = read_file(path)?;
                all.insert(key.into(), value.into());
                write_file(path, &all)
            }
            #[cfg(test)]
            Self::Fake { .. } => Ok(()),
        }
    }

    fn get(&self, key: &str) -> Result<Read> {
        match self {
            #[cfg(target_os = "macos")]
            Self::Keychain => keychain::get(key).context("reading from the Keychain"),
            #[cfg(not(target_os = "macos"))]
            Self::Keychain => bail!("no Keychain on this platform"),
            Self::File(path) => Ok(read_file(path)?.remove(key).map_or(Read::Missing, Read::Value)),
            #[cfg(test)]
            Self::Fake { reads, allow } => {
                reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(20));
                Ok(if *allow { Read::Value("secret".into()) } else { Read::Refused })
            }
        }
    }

    fn delete(&self, key: &str) -> Result<()> {
        match self {
            #[cfg(target_os = "macos")]
            Self::Keychain => keychain::delete(key).context("deleting from the Keychain"),
            #[cfg(not(target_os = "macos"))]
            Self::Keychain => bail!("no Keychain on this platform"),
            Self::File(path) => {
                let mut all = read_file(path)?;
                if all.remove(key).is_some() {
                    write_file(path, &all)?;
                }
                Ok(())
            }
            #[cfg(test)]
            Self::Fake { .. } => Ok(()),
        }
    }
}

/// macOS ties an item to the programs that may read it without asking. Unless
/// a program is signed with a certificate from Apple, that means one exact
/// build of it. Callers hold a lock, since turning prompts off affects the
/// whole process.
#[cfg(target_os = "macos")]
mod keychain {
    use anyhow::Result;
    use security_framework::base::Error;
    use security_framework::item::{ItemClass, ItemSearchOptions, Reference, SearchResult};
    use security_framework::os::macos::keychain::SecKeychain;
    use security_framework::passwords::{get_generic_password, set_generic_password};

    use super::Read;

    const SERVICE: &str = "dev.dakiya.mail";

    /// errSecItemNotFound
    pub const NOT_FOUND: i32 = -25300;
    /// errSecAuthFailed
    pub const NOT_ALLOWED: i32 = -25293;
    /// errSecUserCanceled
    const CANCELLED: i32 = -128;

    pub fn get(key: &str) -> Result<Read> {
        if let Ok(v) = quietly(key) {
            return Ok(Read::Value(String::from_utf8(v)?));
        }
        let value = match get_generic_password(SERVICE, key) {
            Ok(v) => String::from_utf8(v)?,
            Err(e) if e.code() == NOT_FOUND => return Ok(Read::Missing),
            Err(e) if matches!(e.code(), NOT_ALLOWED | CANCELLED) => return Ok(Read::Refused),
            Err(e) => return Err(e.into()),
        };
        // The user agreed. macOS checks two lists of programs, asks for each,
        // and can end up with us in only one, so that it asks again next time
        // in spite of "Always Allow". Then make the item ours.
        if let Err(e) = set_if_foreign(key, &value) {
            tracing::warn!("keeping Keychain permission: {e:#}");
        }
        Ok(Read::Value(value))
    }

    pub fn set(key: &str, value: &str) -> Result<()> {
        if set_if_foreign(key, value)? {
            return Ok(());
        }
        Ok(set_generic_password(SERVICE, key, value.as_bytes())?)
    }

    /// Replace an item that belongs to another build, which makes it ours.
    /// Updating it would work too, but leave it readable by neither.
    fn set_if_foreign(key: &str, value: &str) -> Result<bool> {
        if !quietly(key).is_err_and(|e| e.code() == NOT_ALLOWED) {
            return Ok(false);
        }
        delete(key)?;
        // The old copy is gone, so don't give up at the first problem.
        set_generic_password(SERVICE, key, value.as_bytes()).or_else(|_| set_generic_password(SERVICE, key, value.as_bytes()))?;
        Ok(true)
    }

    /// Read without asking the user anything.
    pub fn quietly(key: &str) -> Result<Vec<u8>, Error> {
        let _quiet = SecKeychain::disable_user_interaction()?;
        get_generic_password(SERVICE, key)
    }

    /// Unlike `SecItemDelete`, this also works on items of other builds.
    pub fn delete(key: &str) -> Result<()> {
        let found = ItemSearchOptions::new().class(ItemClass::generic_password()).service(SERVICE).account(key).load_refs(true).search();
        match found {
            Ok(items) => {
                for item in items {
                    if let SearchResult::Ref(Reference::KeychainItem(item)) = item {
                        item.delete();
                    }
                }
                Ok(())
            }
            Err(e) if e.code() == NOT_FOUND => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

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

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::*;

    fn fake(allow: bool) -> Secrets {
        Secrets::with(Store::Fake { reads: Default::default(), allow })
    }

    fn reads(s: &Secrets) -> usize {
        let Store::Fake { reads, .. } = &s.0.store else { unreachable!() };
        reads.load(Ordering::SeqCst)
    }

    #[test]
    fn asks_once_however_many_connections_open() {
        for allow in [true, false] {
            let s = fake(allow);
            std::thread::scope(|scope| {
                for _ in 0..8 {
                    scope.spawn(|| assert_eq!(s.password("a").is_ok(), allow));
                }
            });
            assert_eq!(s.password("a").is_ok(), allow);
            assert_eq!(reads(&s), 1);
        }
    }

    #[test]
    fn signing_in_again_undoes_a_refusal() {
        let s = fake(false);
        assert!(s.password("a").unwrap_err().to_string().contains("sign in again"));
        s.set_password("a", "new").unwrap();
        assert_eq!(s.password("a").unwrap(), "new");
        assert_eq!(reads(&s), 1);
    }

    #[test]
    fn picks_up_a_password_saved_by_another_program() {
        let dir = tempfile::tempdir().unwrap();
        let open = || Secrets::with(Store::File(dir.path().join("secrets.json")));
        let (app, cli) = (open(), open());
        app.set_password("a", "old").unwrap();
        cli.set_password("a", "new").unwrap();
        assert_eq!(app.password("a").unwrap(), "old");
        app.reread("a");
        assert_eq!(app.password("a").unwrap(), "new");
        app.forget("a").unwrap();
        assert!(app.password("a").is_err());
    }

    /// Uses the real Keychain, but only in ways that never prompt. Copies of this program
    /// with different signatures stand in for two builds, and every step is a
    /// new process, since a running one may not see what others changed.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "writes to the login Keychain"]
    fn signing_in_from_another_build_takes_over_the_item() {
        const KEY: &str = "dakiya-self-test/password";
        if let Ok(step) = std::env::var("DAKIYA_KEYCHAIN_STEP") {
            let read = || keychain::quietly(KEY).map_err(|e| e.code());
            match step.split_once(' ').unwrap_or((&step, "")) {
                ("set", value) => keychain::set(KEY, value).unwrap(),
                ("reads", value) => assert_eq!(read().unwrap(), value.as_bytes()),
                ("refused", _) => assert_eq!(read(), Err(keychain::NOT_ALLOWED)),
                ("delete", _) => keychain::delete(KEY).unwrap(),
                ("missing", _) => assert_eq!(read(), Err(keychain::NOT_FOUND)),
                _ => panic!("{step}"),
            }
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        for build in ["a", "b"] {
            let path = dir.path().join(build);
            std::fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
            let id = format!("dakiya.test.{build}");
            let signed = std::process::Command::new("codesign").args(["-f", "-s", "-", "-i", &id]).arg(&path).status();
            assert!(signed.unwrap().success());
        }
        let run = |build: &str, step: &str| {
            let test = std::process::Command::new(dir.path().join(build))
                .args(["--ignored", "signing_in_from_another_build"])
                .env("DAKIYA_KEYCHAIN_STEP", step)
                .output();
            test.unwrap().status.success()
        };
        let steps = [
            ("a", "set one"),
            ("a", "reads one"),
            ("a", "set two"),
            ("a", "reads two"),
            ("b", "refused"),
            ("b", "set three"),
            ("b", "reads three"),
            ("b", "set four"),
            ("b", "reads four"),
            ("a", "refused"),
        ];
        let failed = steps.iter().find(|(build, step)| !run(build, step));
        let deleted = run("a", "delete") && run("b", "missing");
        assert_eq!(failed, None);
        assert!(deleted);
    }
}

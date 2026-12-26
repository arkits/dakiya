//! End-to-end tests against real servers. Run with `scripts/test-servers.sh`.

use std::time::Duration;

use dakiya_core::{Account, Config, Event, Mail, Protocol, Role, Security, Server};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

const IMAP: u16 = 31143;
/// scripts/fake-gmail.py
const GMAIL: u16 = 31144;
const POP: u16 = 31110;
const SMTP: u16 = 31025;

fn local(port: u16) -> Server {
    Server { host: "127.0.0.1".into(), port, security: Security::None }
}

/// A fresh mailbox per test: the server accepts any user name.
struct Fixture {
    dir: tempfile::TempDir,
    mail: Mail,
    user: String,
}

impl Fixture {
    async fn new(test: &str, protocol: Protocol) -> Self {
        // Only ever set to the same value, before anything reads it.
        unsafe { std::env::set_var("DAKIYA_SECRETS", "file") };
        let dir = tempfile::tempdir().unwrap();
        let mail = Mail::open_at(dir.path()).unwrap();
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let user = format!("{test}-{nanos}@example.com");
        Self { dir, mail, user }.with_account(protocol).await
    }

    async fn with_account(self, protocol: Protocol) -> Self {
        let mut a = Account::migadu("t", &self.user, "Tester", protocol);
        a.incoming = local(if protocol == Protocol::Pop { POP } else { IMAP });
        a.smtp = Some(local(SMTP));
        self.mail.add_account(a, Some("secret"), |_| {}).await.unwrap();
        self
    }

    async fn raw(&self) -> Raw {
        Raw::login(&self.user).await
    }

    fn inbox(&self) -> i64 {
        self.mail.find_folder("t", "inbox").unwrap().id
    }

    fn subjects(&self) -> Vec<String> {
        self.mail.list(&[self.inbox()], 10_000, 0).unwrap().into_iter().map(|e| e.subject).collect()
    }
}

/// Another mail client, for changing things behind dakiya's back.
struct Raw(BufReader<TcpStream>, u32);

impl Raw {
    async fn login(user: &str) -> Self {
        Self::login_at(IMAP, user).await
    }

    async fn login_at(port: u16, user: &str) -> Self {
        let mut r = Self(BufReader::new(TcpStream::connect(("127.0.0.1", port)).await.unwrap()), 0);
        let mut greeting = String::new();
        r.0.read_line(&mut greeting).await.unwrap();
        r.run(&format!("LOGIN {user} secret")).await;
        r
    }

    async fn run(&mut self, command: &str) -> String {
        self.1 += 1;
        let tag = format!("r{}", self.1);
        self.0.write_all(format!("{tag} {command}\r\n").as_bytes()).await.unwrap();
        let mut all = String::new();
        loop {
            let mut line = String::new();
            assert!(self.0.read_line(&mut line).await.unwrap() > 0, "connection closed");
            all.push_str(&line);
            if line.starts_with(&tag) {
                assert!(line.starts_with(&format!("{tag} OK")), "{command}: {line}");
                return all;
            }
        }
    }

    async fn append(&mut self, folder: &str, message: &str) {
        let message = message.replace("\r\n", "\n").replace('\n', "\r\n");
        self.run(&format!("APPEND {folder} {{{}+}}\r\n{message}", message.len())).await;
    }

    async fn plain(&mut self, folder: &str, n: u32) {
        self.append(folder, &format!("From: Sender {n} <s{n}@example.com>\nTo: me@example.com\nSubject: Message {n}\nMessage-ID: <{n}@example.com>\nDate: Thu, 24 Dec 2026 10:00:00 +0000\n\nBody number {n}\n")).await;
    }
}

fn rich() -> String {
    // A 3 MB attachment, to show it isn't downloaded with the text.
    let blob = "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVphYmNkZWZnaGlqa2xtbm9wcXJzdHV2d3h5ejAxMjM0NTY3\n".repeat(38_000);
    format!(
        "From: =?utf-8?q?Ren=C3=A9e?= <renee@example.com>\nTo: me@example.com, bob@example.com\nSubject: Rich\nMessage-ID: <rich@example.com>\nReferences: <root@example.com>\n\
MIME-Version: 1.0\nContent-Type: multipart/mixed; boundary=m\n\n\
--m\nContent-Type: multipart/alternative; boundary=a\n\n\
--a\nContent-Type: text/plain; charset=iso-8859-1\nContent-Transfer-Encoding: quoted-printable\n\nplain caf=E9 xylophone\n\
--a\nContent-Type: text/html; charset=utf-8\nContent-Transfer-Encoding: base64\n\nPGgxPkhlbGxvPC9oMT48cD5jYWbDqSA8Yj5odG1sPC9iPjwvcD48aW1nIHNyYz0iaHR0cHM6Ly90LmV4YW1wbGUvcC5naWYiPg==\n--a--\n\
--m\nContent-Type: application/octet-stream; name=\"big file.bin\"\nContent-Disposition: attachment; filename=\"big file.bin\"\nContent-Transfer-Encoding: base64\n\n{blob}\n--m--\n"
    )
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs scripts/test-servers.sh"]
async fn imap_sync_tracks_the_server() {
    let f = Fixture::new("sync", Protocol::Imap).await;
    let mut raw = f.raw().await;
    raw.plain("INBOX", 1).await;
    raw.plain("INBOX", 2).await;
    f.mail.sync_account("t").await.unwrap();
    assert_eq!(f.subjects().len(), 2);
    let folder = f.mail.folder(f.inbox()).unwrap();
    assert_eq!((folder.total, folder.unread), (2, 2));
    assert!(f.mail.folders(Some("t")).unwrap().iter().any(|f| f.role == Role::Trash));

    // New mail, a flag change and a deletion, all from another client.
    raw.plain("INBOX", 3).await;
    raw.run("SELECT INBOX").await;
    raw.run("STORE 2 +FLAGS (\\Seen \\Flagged)").await;
    raw.run("STORE 1 +FLAGS (\\Deleted)").await;
    raw.run("EXPUNGE").await;
    f.mail.sync_folder(f.inbox()).await.unwrap();
    let mut s = f.subjects();
    s.sort();
    assert_eq!(s, ["Message 2", "Message 3"]);
    let two = f.mail.list(&[f.inbox()], 10, 0).unwrap().into_iter().find(|e| e.subject == "Message 2").unwrap();
    assert!(!two.unread && two.flagged);
    assert_eq!(f.mail.folder(f.inbox()).unwrap().unread, 1);

    // Emptied entirely.
    raw.run("STORE 1:* +FLAGS (\\Deleted)").await;
    raw.run("EXPUNGE").await;
    f.mail.sync_folder(f.inbox()).await.unwrap();
    assert!(f.subjects().is_empty());

    // Deleted and recreated: same UIDs, different messages.
    raw.run("CREATE Proj").await;
    raw.plain("Proj", 10).await;
    f.mail.sync_account("t").await.unwrap();
    let proj = f.mail.find_folder("t", "Proj").unwrap().id;
    f.mail.sync_folder(proj).await.unwrap();
    raw.run("DELETE Proj").await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    raw.run("CREATE Proj").await;
    raw.plain("Proj", 11).await;
    f.mail.sync_folder(proj).await.unwrap();
    let l = f.mail.list(&[proj], 10, 0).unwrap();
    assert_eq!(l.iter().map(|e| e.subject.as_str()).collect::<Vec<_>>(), ["Message 11"]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs scripts/test-servers.sh"]
async fn imap_pages_and_searches_beyond_the_window() {
    let f = Fixture::new("page", Protocol::Imap).await;
    let mut raw = f.raw().await;
    for n in 1..=700 {
        raw.plain("INBOX", n).await;
    }
    f.mail.sync_account("t").await.unwrap();
    assert_eq!(f.subjects().len(), 300);

    // Server search finds a body match in mail we never synced.
    let r = f.mail.search(None, None, "\"Body number 42\"", 50).await.unwrap();
    let mut found: Vec<_> = r.hits.iter().map(|e| e.subject.clone()).collect();
    found.sort();
    assert!(found.contains(&"Message 42".to_owned()) && !found.contains(&"Message 7".to_owned()), "{found:?} {:?}", r.notes);
    // Which must not disturb the window or paging.
    assert_eq!(f.subjects().len(), 300);
    f.mail.sync_folder(f.inbox()).await.unwrap();
    assert_eq!(f.mail.load_older(f.inbox()).await.unwrap(), 300);
    assert_eq!(f.mail.load_older(f.inbox()).await.unwrap(), 100);
    assert_eq!(f.mail.load_older(f.inbox()).await.unwrap(), 0);
    let mut all = f.subjects();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 700);

    // Structured and non-ASCII queries reach the server intact.
    let r = f.mail.search(Some("t"), Some(f.inbox()), "from:s17@example.com is:unread", 50).await.unwrap();
    assert_eq!(r.hits.len(), 1);
    raw.append("INBOX", "From: x@example.com\nSubject: =?utf-8?q?caf=C3=A9?=\n\nhi\n").await;
    assert_eq!(f.mail.search(None, None, "café", 50).await.unwrap().hits.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs scripts/test-servers.sh"]
async fn reading_downloads_only_text() {
    let f = Fixture::new("read", Protocol::Imap).await;
    let mut raw = f.raw().await;
    raw.append("INBOX", &rich()).await;
    f.mail.sync_account("t").await.unwrap();
    let e = f.mail.list(&[f.inbox()], 1, 0).unwrap().remove(0);
    assert_eq!(e.from_name, "Renée");
    assert!(e.has_attachments && e.unread && e.size > 3_000_000);

    let (_, body) = f.mail.body(e.id).await.unwrap();
    assert_eq!(body.text.as_deref().map(str::trim), Some("plain café xylophone"));
    let r = body.render();
    assert_eq!((r.to_markdown().as_str(), r.remote_images), ("# Hello\n\ncafé **html**", 1));
    assert_eq!(body.message_id.as_deref(), Some("rich@example.com"));

    // The 3 MB attachment left no trace on disk, and reading didn't mark it read.
    let s = f.mail.storage().unwrap();
    assert!(s.bodies == 1 && s.body_bytes < 2_000, "{s:?}");
    assert!(raw.run("STATUS INBOX (UNSEEN)").await.contains("UNSEEN 1"));

    let path = f.mail.save_attachment(e.id, 0, &f.dir.path().join("dl")).await.unwrap();
    assert_eq!(path.file_name().unwrap(), "big file.bin");
    let data = std::fs::read(&path).unwrap();
    assert_eq!(data.len(), 38_000 * 60);
    assert!(data.starts_with(b"ABCDEFGH"));
    // Saving again doesn't overwrite.
    let again = f.mail.save_attachment(e.id, 0, &f.dir.path().join("dl")).await.unwrap();
    assert_eq!(again.file_name().unwrap(), "big file (2).bin");

    let html = std::fs::read_to_string(f.mail.export_html(e.id, false).await.unwrap()).unwrap();
    assert!(html.contains("img-src data:;"));

    raw.append(
        "INBOX",
        "From: a@example.com\nSubject: Inline\nMIME-Version: 1.0\nContent-Type: multipart/related; boundary=r\n\n\
--r\nContent-Type: text/html\n\n<img src=\"cid:logo%40x\">\n\
--r\nContent-Type: image/png\nContent-ID: <logo@x>\nContent-Disposition: inline\nContent-Transfer-Encoding: base64\n\niVBORw0KGgo=\n--r--\n",
    )
    .await;
    f.mail.sync_account("t").await.unwrap();
    let e = f.mail.list(&[f.inbox()], 5, 0).unwrap().into_iter().find(|e| e.subject == "Inline").unwrap();
    assert_eq!(f.mail.inline_image(e.id, "logo%40x").await.unwrap(), ("image/png".to_owned(), b"\x89PNG\r\n\x1a\n".to_vec()));
    assert!(f.mail.inline_image(e.id, "other").await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs scripts/test-servers.sh"]
async fn flags_and_moves_reach_the_server() {
    let f = Fixture::new("move", Protocol::Imap).await;
    let mut raw = f.raw().await;
    for n in 1..=3 {
        raw.plain("INBOX", n).await;
    }
    f.mail.sync_account("t").await.unwrap();
    let find = |s: &str| f.mail.list(&[f.inbox()], 10, 0).unwrap().into_iter().find(|e| e.subject == s).unwrap();
    f.mail.set_read(find("Message 1").id, true).await.unwrap();
    f.mail.set_flagged(find("Message 1").id, true).await.unwrap();
    raw.run("SELECT INBOX").await;
    let flags = raw.run("FETCH 1 (FLAGS)").await;
    assert!(flags.contains("\\Seen") && flags.contains("\\Flagged"), "{flags}");

    f.mail.archive(find("Message 2").id).await.unwrap();
    f.mail.trash(find("Message 3").id).await.unwrap();
    assert_eq!(f.subjects(), ["Message 1"]);
    assert!(raw.run("STATUS Archive (MESSAGES)").await.contains("MESSAGES 1"));
    assert!(raw.run("STATUS Trash (MESSAGES)").await.contains("MESSAGES 1"));
    let inbox = f.mail.folder(f.inbox()).unwrap();
    assert_eq!((inbox.total, inbox.unread), (1, 0));

    // A message deleted elsewhere: the operation fails loudly or is a no-op,
    // but never corrupts the cache.
    let id = find("Message 1").id;
    raw.run("STORE 1 +FLAGS (\\Deleted)").await;
    raw.run("EXPUNGE").await;
    f.mail.set_read(id, false).await.ok();
    f.mail.sync_folder(f.inbox()).await.unwrap();
    assert!(f.subjects().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs scripts/test-servers.sh"]
async fn replies_are_sent_and_filed() {
    let f = Fixture::new("send", Protocol::Imap).await;
    let mut raw = f.raw().await;
    raw.append("INBOX", &rich()).await;
    f.mail.sync_account("t").await.unwrap();
    let e = f.mail.list(&[f.inbox()], 1, 0).unwrap().remove(0);
    let mut d = f.mail.reply(e.id, true).await.unwrap();
    d.text = format!("Merci !{}", d.text);
    d.bcc = "hidden@example.com".into();
    let marker = format!("marker {}", f.user);
    d.subject = marker.clone();
    assert_eq!(f.mail.send(&d).await.unwrap(), Vec::<String>::new());

    // What the recipient sees.
    let list = http("/api/v1/messages?limit=50").await;
    let list: serde_json::Value = serde_json::from_str(&list).unwrap();
    let got = list["messages"].as_array().unwrap().iter().find(|m| m["Subject"] == marker.as_str()).expect("delivered").clone();
    let sent = http(&format!("/api/v1/message/{}/raw", got["ID"].as_str().unwrap())).await;
    assert!(sent.contains("References: <root@example.com> <rich@example.com>"), "{sent}");
    assert!(sent.contains("In-Reply-To: <rich@example.com>"));
    assert!(!sent.lines().any(|l| l.starts_with("Bcc:") && !l.contains("example.com")));

    // Our copy, and the answered flag on the original.
    let folder = f.mail.find_folder("t", "sent").unwrap().id;
    f.mail.sync_folder(folder).await.unwrap();
    let copy = f.mail.list(&[folder], 10, 0).unwrap().remove(0);
    assert!(copy.subject == marker && !copy.unread);
    assert!(f.mail.envelope(e.id).unwrap().answered);
    raw.run("SELECT INBOX").await;
    assert!(raw.run("FETCH 1 (FLAGS)").await.contains("\\Answered"));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs scripts/test-servers.sh"]
async fn watch_reports_new_mail() {
    let f = Fixture::new("idle", Protocol::Imap).await;
    let mut raw = f.raw().await;
    let mut events = f.mail.subscribe();
    let mail = f.mail.clone();
    let task = tokio::spawn(async move { mail.watch("t").await });
    // Let it settle into IDLE.
    while let Ok(Ok(_)) = tokio::time::timeout(Duration::from_secs(2), events.recv()).await {}
    raw.plain("INBOX", 1).await;
    let event = tokio::time::timeout(Duration::from_secs(5), events.recv()).await.expect("push within 5s").unwrap();
    assert!(matches!(event, Event::Folder { .. }), "{event:?}");
    assert_eq!(f.subjects(), ["Message 1"]);
    task.abort();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs scripts/test-servers.sh"]
async fn pop_reads_without_deleting() {
    let f = Fixture::new("pop", Protocol::Pop).await;
    let mut raw = f.raw().await;
    for n in 1..=350 {
        raw.plain("INBOX", n).await;
    }
    raw.append("INBOX", &rich()).await;
    f.mail.sync_account("t").await.unwrap();
    assert_eq!(f.subjects().len(), 300);
    assert_eq!(f.mail.load_older(f.inbox()).await.unwrap(), 51);
    assert_eq!(f.mail.load_older(f.inbox()).await.unwrap(), 0);
    assert_eq!(f.subjects().len(), 351);

    raw.plain("INBOX", 999).await;
    f.mail.sync_folder(f.inbox()).await.unwrap();
    let new = f.mail.list(&[f.inbox()], 400, 0).unwrap().into_iter().find(|e| e.subject == "Message 999").unwrap();
    assert!(new.unread);
    assert_eq!(f.mail.folder(f.inbox()).unwrap().unread, 1);

    let rich = f.mail.search(None, None, "rich", 5).await.unwrap();
    assert_eq!((rich.hits.len(), rich.notes.len()), (1, 1));
    let (_, body) = f.mail.body(rich.hits[0].id).await.unwrap();
    assert_eq!(body.render().to_markdown(), "# Hello\n\ncafé **html**");
    assert_eq!(body.attachments[0].name, "big file.bin");
    assert!(f.mail.storage().unwrap().body_bytes < 2_000);
    let path = f.mail.save_attachment(rich.hits[0].id, 0, f.dir.path()).await.unwrap();
    assert_eq!(std::fs::metadata(path).unwrap().len(), 38_000 * 60);
    assert!(f.mail.trash(new.id).await.is_err());
    assert!(raw.run("STATUS INBOX (MESSAGES)").await.contains("MESSAGES 352"));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs scripts/test-servers.sh"]
async fn bad_password_saves_nothing() {
    unsafe { std::env::set_var("DAKIYA_SECRETS", "file") };
    let dir = tempfile::tempdir().unwrap();
    let mail = Mail::open_at(dir.path()).unwrap();
    let mut a = Account::migadu("t", "u@example.com", "", Protocol::Imap);
    a.incoming = local(IMAP);
    let err = mail.add_account(a, Some("wrong"), |_| {}).await.unwrap_err();
    assert!(format!("{err:#}").contains("rejected"), "{err:#}");
    assert!(Config::load(dir.path()).unwrap().accounts.is_empty());
    assert!(!std::fs::read_to_string(dir.path().join("secrets.json")).unwrap().contains("wrong"));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs scripts/test-servers.sh"]
async fn gmail_categories() {
    unsafe { std::env::set_var("DAKIYA_SECRETS", "file") };
    let dir = tempfile::tempdir().unwrap();
    let mail = Mail::open_at(dir.path()).unwrap();
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let user = format!("g{nanos}@gmail.com");
    let mut raw = Raw::login_at(GMAIL, &user).await;
    // 40 messages for people among 1,600 promotions, and one of a kind that has no tab.
    let message = |category: &str, n: u32| {
        format!("From: a@example.com\nSubject: {category} {n}\nMessage-ID: <{category}{n}@x>\nX-Category: {category}\n\nbody\n")
    };
    for n in 0..1_600 {
        raw.append("INBOX", &message("promotions", n)).await;
        if n % 40 == 0 {
            raw.append("INBOX", &message("primary", n)).await;
        }
    }
    raw.append("INBOX", &message("purchases", 1)).await;

    let mut a = Account::gmail("g", &user, "", dakiya_core::Auth::Password);
    a.incoming = local(GMAIL);
    mail.add_account(a, Some("secret"), |_| {}).await.unwrap();
    mail.sync_account("g").await.unwrap();

    let folder = |name: &str| mail.find_folder("g", name).unwrap();
    let subjects =
        |name: &str| -> Vec<String> { mail.list(&[folder(name).id], 10_000, 0).unwrap().into_iter().map(|e| e.subject).collect() };
    let counts = |name: &str| (folder(name).total, folder(name).unread);
    assert_eq!((counts("inbox"), counts("primary"), counts("promotions")), ((1_641, 1_641), (41, 41), (1_600, 1_600)));
    assert_eq!(counts("social"), (0, 0));
    // All of Primary, although most of it is older than the inbox's first page.
    let primary = subjects("primary");
    assert_eq!((primary.len(), primary[0].as_str(), primary[40].as_str()), (41, "purchases 1", "primary 0"));
    assert_eq!((subjects("inbox").len(), subjects("promotions").len()), (300, 300));

    // Older pages, down to the first message.
    let promotions = folder("promotions").id;
    let mut pages = Vec::new();
    loop {
        match mail.load_older(promotions).await.unwrap() {
            0 => break,
            n => pages.push(n),
        }
    }
    assert_eq!(pages, [300, 300, 300, 300, 100]);

    // Reading in one place counts in both, here and after hearing from the server.
    let e = mail.list(&[folder("primary").id], 1, 0).unwrap().remove(0);
    mail.set_read(e.id, true).await.unwrap();
    raw.append("INBOX", &message("primary", 9_999)).await;
    raw.append("INBOX", &message("social", 1)).await;
    for _ in 0..2 {
        mail.sync_account("g").await.unwrap();
        assert_eq!((counts("inbox"), counts("primary"), counts("social")), ((1_643, 1_642), (42, 41), (1, 1)));
    }
    assert_eq!(subjects("primary")[..2], ["primary 9999", "purchases 1"]);

    // A local search finds a message once, and only inside a category if asked.
    assert_eq!(mail.search_local(None, None, "primary 9999", 10).unwrap().len(), 1);
    let found = mail.search(None, Some(promotions), "purchases", 10).await.unwrap();
    assert!(found.hits.is_empty(), "{:?}", found.hits);

    // Gone from the inbox means gone from the tab.
    let e = mail.list(&[folder("primary").id], 1, 0).unwrap().remove(0);
    mail.trash(e.id).await.unwrap();
    assert_eq!((counts("inbox").0, counts("primary").0), (1_642, 41));
    assert!(!subjects("inbox").contains(&e.subject));
    let e = mail.list(&[folder("primary").id], 1, 0).unwrap().remove(0);
    assert!(mail.move_to(e.id, promotions).await.is_err());

    // Mail of a tab that is off in Gmail is in Primary.
    assert!(mail.set_tabs("g", &["nonsense"]).is_err());
    mail.set_tabs("g", &["Promotions"]).unwrap();
    mail.sync_account("g").await.unwrap();
    assert_eq!((counts("primary").0, subjects("primary")[0].as_str()), (42, "social 1"));
    assert!(mail.find_folder("g", "social").is_err());
    mail.set_tabs("g", &[]).unwrap();
    mail.sync_account("g").await.unwrap();
    assert!(mail.find_folder("g", "primary").is_err());
}

async fn http(path: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", 31080)).await.unwrap();
    s.write_all(format!("GET {path} HTTP/1.0\r\nHost: localhost\r\n\r\n").as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    String::from_utf8_lossy(&out).split_once("\r\n\r\n").unwrap().1.to_owned()
}

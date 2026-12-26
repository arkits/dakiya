//! `dakiya` on the command line.

use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;

use anyhow::{Context, Result, bail, ensure};
use chrono::{Datelike, Local, TimeZone};
use clap::{Args, Parser, Subcommand, ValueEnum};
use dakiya_core::config::OAuthClient;
use dakiya_core::{Account, Auth, Draft, Envelope, Event, Mail, Protocol, Provider, Server};
use serde_json::json;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Parser)]
#[command(name = "dakiya", version, about = "Mail for Gmail, Outlook.com and your own domain, without downloading all of it")]
struct Cli {
    /// Print JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Add, list, sign in to or remove accounts.
    #[command(subcommand)]
    Account(AccountCommand),
    /// Set the OAuth client used to sign in to Gmail or Outlook.
    Oauth {
        provider: OAuthProvider,
        client_id: String,
        /// Google only. Google issues one for desktop apps and requires it.
        #[arg(long)]
        client_secret: Option<String>,
    },
    /// Fetch new mail headers.
    Sync {
        /// Only this account.
        account: Option<String>,
    },
    /// List folders.
    Folders { account: Option<String> },
    /// List messages, newest first.
    List {
        #[arg(short, long)]
        account: Option<String>,
        /// Folder name, or a role such as inbox, sent, archive or trash.
        #[arg(short, long, default_value = "inbox")]
        folder: String,
        #[arg(short = 'n', long, default_value_t = 25)]
        limit: u32,
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
        page: u32,
        #[arg(short, long)]
        unread: bool,
    },
    /// Show a message and mark it read.
    Read {
        id: i64,
        /// Don't mark it read.
        #[arg(long)]
        peek: bool,
        /// Open the original HTML in the browser, without remote images.
        #[arg(long)]
        open: bool,
        /// With --open, also load remote images. This tells senders you opened it.
        #[arg(long, requires = "open")]
        images: bool,
    },
    /// Search on the mail servers.
    ///
    /// Supports from:, to:, subject:, after:YYYY-MM-DD, before:, is:unread,
    /// is:starred, has:attachment and "quoted phrases". Gmail accepts all of its
    /// own operators. Put -- before a query that starts with a dash.
    Search {
        #[arg(required = true, num_args = 1..)]
        query: Vec<String>,
        #[arg(short, long)]
        account: Option<String>,
        /// Only this folder. Needs --account.
        #[arg(short, long, requires = "account")]
        folder: Option<String>,
        #[arg(short = 'n', long, default_value_t = 25)]
        limit: u32,
        /// Only search headers that are already on this Mac.
        #[arg(long)]
        local: bool,
    },
    /// Write a message. The text comes from --body, stdin or $EDITOR.
    Send {
        #[arg(long)]
        to: String,
        #[command(flatten)]
        compose: Compose,
        /// Account to send from. Optional if there is only one.
        #[arg(long)]
        from: Option<String>,
        #[arg(short, long, default_value = "")]
        subject: String,
    },
    /// Answer a message.
    Reply {
        id: i64,
        /// Include the other recipients.
        #[arg(long)]
        all: bool,
        #[command(flatten)]
        compose: Compose,
    },
    /// Pass a message on. Its attachments are not included.
    Forward {
        id: i64,
        #[arg(long)]
        to: String,
        #[command(flatten)]
        compose: Compose,
    },
    /// Change the read or starred state.
    Mark {
        state: Mark,
        #[arg(required = true)]
        ids: Vec<i64>,
    },
    /// Move messages to the archive.
    Archive {
        #[arg(required = true)]
        ids: Vec<i64>,
    },
    /// Move messages to the trash.
    Trash {
        #[arg(required = true)]
        ids: Vec<i64>,
    },
    /// Move messages to a folder of the same account.
    Move {
        folder: String,
        #[arg(required = true)]
        ids: Vec<i64>,
    },
    /// Save attachments.
    Save {
        id: i64,
        /// Attachment number as shown by `read`. All of them if omitted.
        number: Option<usize>,
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// Print new mail as it arrives.
    Watch,
    /// Show or free the disk space dakiya uses.
    Storage {
        /// Delete cached message texts. They are fetched again when needed.
        #[arg(long)]
        clear: bool,
    },
}

#[derive(Subcommand)]
enum AccountCommand {
    Add(AddAccount),
    List,
    /// Sign in again, for example after changing the password.
    Login {
        id: String,
    },
    /// Choose the inbox tabs of a Gmail account besides Primary, to match its
    /// settings in Gmail: promotions, social, updates, forums.
    Tabs {
        id: String,
        tabs: Vec<String>,
    },
    /// Remove an account, its credentials and its cached mail from this Mac.
    Remove {
        id: String,
    },
}

#[derive(Args)]
struct AddAccount {
    kind: Kind,
    email: String,
    /// Your name, as recipients see it.
    #[arg(long, default_value = "")]
    name: String,
    /// Short handle for this account. Defaults to the kind, or your domain.
    #[arg(long)]
    id: Option<String>,
    /// Gmail: use an app password instead of OAuth.
    #[arg(long)]
    app_password: bool,
    /// Other: use POP instead of IMAP. Loses server search and folders.
    #[arg(long)]
    pop: bool,
    /// Other: IMAP or POP server, as host or host:port. Defaults to Migadu's.
    #[arg(long)]
    server: Option<String>,
    /// Other: SMTP server, as host or host:port. Defaults to Migadu's.
    #[arg(long)]
    smtp: Option<String>,
    /// Login name, if it isn't the email address.
    #[arg(long)]
    username: Option<String>,
}

#[derive(Clone, Copy, ValueEnum)]
enum Kind {
    Gmail,
    Outlook,
    /// Migadu, or any other IMAP or POP host.
    #[value(aliases = ["migadu", "custom"])]
    Other,
}

#[derive(Clone, Copy, ValueEnum)]
enum OAuthProvider {
    Google,
    Microsoft,
}

#[derive(Clone, Copy, ValueEnum)]
enum Mark {
    Read,
    Unread,
    Starred,
    Unstarred,
}

#[derive(Args)]
struct Compose {
    #[arg(long, default_value = "")]
    cc: String,
    #[arg(long, default_value = "")]
    bcc: String,
    #[arg(short, long)]
    body: Option<String>,
    #[arg(long)]
    attach: Vec<PathBuf>,
    /// Send without asking.
    #[arg(short, long)]
    yes: bool,
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_env("DAKIYA_LOG").unwrap_or_else(|_| "off".into()))
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("tokio runtime");
    if let Err(e) = runtime.block_on(run(cli)) {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<()> {
    let mail = Mail::open()?;
    let json = cli.json;
    match cli.command {
        Command::Account(c) => account(&mail, c, json).await,
        Command::Oauth { provider, client_id, client_secret } => {
            let provider = match provider {
                OAuthProvider::Google => Provider::Gmail,
                OAuthProvider::Microsoft => Provider::Outlook,
            };
            mail.set_oauth_client(provider, OAuthClient { client_id, client_secret })
        }
        Command::Sync { account } => {
            let ids = match account {
                Some(a) => vec![mail.account(&a)?.id],
                None => mail.accounts().into_iter().map(|a| a.id).collect(),
            };
            ensure!(!ids.is_empty(), "no accounts yet; add one with `dakiya account add`");
            let results = parallel(ids, |id| {
                let mail = mail.clone();
                async move {
                    let r = async {
                        mail.sync_account(&id).await?;
                        mail.refresh_counts(&id).await
                    };
                    (r.await, id)
                }
            })
            .await;
            mail.prune()?;
            let failed = results.iter().filter(|(r, _)| r.is_err()).count();
            for (r, id) in &results {
                match r {
                    Err(e) => eprintln!("{id}: {e:#}"),
                    Ok(()) if !json => {
                        let f = mail.find_folder(id, "inbox")?;
                        println!("{id}: {} unread of {}", f.unread, f.total);
                    }
                    Ok(()) => {}
                }
            }
            ensure!(failed == 0, "{failed} of {} accounts failed", results.len());
            Ok(())
        }
        Command::Folders { account } => {
            let account = account.map(|a| mail.account(&a)).transpose()?.map(|a| a.id);
            let folders = mail.folders(account.as_deref())?;
            if json {
                return print_json(&folders);
            }
            let mut last = "";
            for f in &folders {
                if f.account != last {
                    println!("{}{}", if last.is_empty() { "" } else { "\n" }, f.account);
                    last = &f.account;
                }
                println!("  {} {:>7}", fit(&f.name, 40), if f.unread > 0 { f.unread.to_string() } else { String::new() });
            }
            Ok(())
        }
        Command::List { account, folder, limit, page, unread } => {
            let accounts = match account {
                Some(a) => vec![mail.account(&a)?],
                None => mail.accounts(),
            };
            ensure!(!accounts.is_empty(), "no accounts yet; add one with `dakiya account add`");
            let one = accounts.len() == 1;
            let mut ids = Vec::new();
            for a in &accounts {
                match mail.find_folder(&a.id, &folder) {
                    Ok(f) => ids.push(f.id),
                    Err(e) if one => return Err(e),
                    Err(_) => {}
                }
            }
            ensure!(!ids.is_empty(), "no account has a folder {folder:?}");
            // First look at a folder other than the inbox.
            for id in &ids {
                if mail.list(&[*id], 1, 0)?.is_empty() {
                    mail.sync_folder(*id).await?;
                }
            }
            let end = limit * page;
            // Filter before paging, so every page is full.
            let fetch = || -> Result<Vec<Envelope>> {
                let mut l = mail.list(&ids, u32::MAX, 0)?;
                l.retain(|e| !unread || e.unread);
                Ok(l)
            };
            let mut l = fetch()?;
            // Page back on the servers until the requested page is covered.
            while (l.len() as u32) < end && !unread {
                let mut added = 0;
                for id in &ids {
                    added += mail.load_older(*id).await?;
                }
                if added == 0 {
                    break;
                }
                l = fetch()?;
            }
            let l: Vec<_> = l.into_iter().skip((end - limit) as usize).take(limit as usize).collect();
            print_list(&l, json, !one)
        }
        Command::Read { id, peek, open, images } => {
            if open {
                let path = mail.export_html(id, images).await?;
                open_with_system(&path.to_string_lossy());
                return Ok(());
            }
            let (e, body) = mail.body(id).await?;
            if !peek && e.unread {
                mail.set_read(id, true).await?;
            }
            let r = body.render();
            if json {
                return print_json(&json!({
                    "message": e, "to": body.to, "cc": body.cc, "message_id": body.message_id,
                    "text": r.to_plain(), "attachments": body.attachments, "truncated": body.truncated,
                }));
            }
            let join = |l: &[dakiya_core::mime::Contact]| l.iter().map(|c| c.to_string()).collect::<Vec<_>>().join(", ");
            println!("From:    {}", if body.from.is_empty() { e.sender().to_owned() } else { join(&body.from) });
            println!("To:      {}", join(&body.to));
            if !body.cc.is_empty() {
                println!("Cc:      {}", join(&body.cc));
            }
            println!(
                "Date:    {}",
                Local.timestamp_opt(e.date, 0).single().map(|d| d.format("%a %-d %b %Y %H:%M").to_string()).unwrap_or_default()
            );
            println!("Subject: {}\n", e.subject);
            println!("{}", if r.is_empty() { "(no text)".into() } else { r.to_plain() });
            if body.truncated {
                println!("\n(cut off: this message is very long)");
            }
            if body.files().next().is_some() {
                println!("\nAttachments (dakiya save {id} [number]):");
                for (i, a) in body.files() {
                    println!("  {}. {} ({})", i + 1, a.name, size(a.size));
                }
            }
            if r.remote_images > 0 && std::io::stdout().is_terminal() {
                println!("\n{} remote images not loaded. See the original with: dakiya read {id} --open", r.remote_images);
            }
            Ok(())
        }
        Command::Search { query, account, folder, limit, local } => {
            let account = account.map(|a| mail.account(&a)).transpose()?.map(|a| a.id);
            let folder = match (&account, folder) {
                (Some(a), Some(f)) => Some(mail.find_folder(a, &f)?.id),
                _ => None,
            };
            // Words the shell already unquoted are phrases.
            let query: Vec<String> =
                query.into_iter().map(|w| if w.contains(' ') && !w.contains(['"', ':']) { format!("\"{w}\"") } else { w }).collect();
            let query = query.join(" ");
            let many = account.is_none() && mail.accounts().len() > 1;
            if local {
                return print_list(&mail.search_local(account.as_deref(), folder, &query, limit)?, json, many);
            }
            let r = mail.search(account.as_deref(), folder, &query, limit).await?;
            print_list(&r.hits, json, many)?;
            for n in r.notes {
                eprintln!("note: {n}");
            }
            Ok(())
        }
        Command::Send { to, compose, from, subject } => {
            let account = match from {
                Some(a) => mail.account(&a)?,
                None => match mail.accounts().as_slice() {
                    [one] => one.clone(),
                    [] => bail!("no accounts yet; add one with `dakiya account add`"),
                    _ => bail!("several accounts: choose one with --from"),
                },
            };
            send(&mail, Draft { account: account.id, to, subject, ..Draft::default() }, compose).await
        }
        Command::Reply { id, all, compose } => send(&mail, mail.reply(id, all).await?, compose).await,
        Command::Forward { id, to, compose } => {
            let draft = Draft { to, ..mail.forward(id).await? };
            send(&mail, draft, compose).await
        }
        Command::Mark { state, ids } => {
            for id in ids {
                match state {
                    Mark::Read => mail.set_read(id, true).await?,
                    Mark::Unread => mail.set_read(id, false).await?,
                    Mark::Starred => mail.set_flagged(id, true).await?,
                    Mark::Unstarred => mail.set_flagged(id, false).await?,
                }
            }
            Ok(())
        }
        Command::Archive { ids } => {
            for id in ids {
                mail.archive(id).await.with_context(|| format!("message {id}"))?;
            }
            Ok(())
        }
        Command::Trash { ids } => {
            for id in ids {
                mail.trash(id).await.with_context(|| format!("message {id}"))?;
            }
            Ok(())
        }
        Command::Move { folder, ids } => {
            for id in ids {
                let target = mail.find_folder(&mail.envelope(id)?.account, &folder)?;
                mail.move_to(id, target.id).await.with_context(|| format!("message {id}"))?;
            }
            Ok(())
        }
        Command::Save { id, number, dir } => {
            let (_, body) = mail.body(id).await?;
            let wanted: Vec<usize> = match number {
                Some(n) => vec![n.checked_sub(1).context("attachments are numbered from 1")?],
                None => body.files().map(|(i, _)| i).collect(),
            };
            ensure!(!wanted.is_empty(), "this message has no attachments");
            for i in wanted {
                println!("{}", mail.save_attachment(id, i, &dir).await?.display());
            }
            Ok(())
        }
        Command::Watch => watch(&mail, json).await,
        Command::Storage { clear } => {
            if clear {
                mail.clear_cache()?;
            }
            mail.prune()?;
            let s = mail.storage()?;
            if json {
                return print_json(&s);
            }
            println!("On disk         {}", size(s.disk_bytes));
            println!("Message texts   {} of at most {} ({} messages)", size(s.body_bytes), size(s.body_limit), s.bodies);
            println!("Headers         {} messages", s.headers);
            println!("Attachments     never cached");
            Ok(())
        }
    }
}

async fn parallel<T, F: Future<Output = R> + Send + 'static, R: Send + 'static>(items: Vec<T>, f: impl Fn(T) -> F) -> Vec<R> {
    let tasks: Vec<_> = items.into_iter().map(|i| tokio::spawn(f(i))).collect();
    let mut out = Vec::new();
    for t in tasks {
        match t.await {
            Ok(r) => out.push(r),
            Err(e) => std::panic::resume_unwind(e.into_panic()),
        }
    }
    out
}

async fn account(mail: &Mail, command: AccountCommand, json: bool) -> Result<()> {
    match command {
        AccountCommand::List => {
            let accounts = mail.accounts();
            if json {
                return print_json(&accounts);
            }
            for a in accounts {
                println!("{} {} {:?}", fit(&a.id, 12), fit(&a.email, 36), a.protocol);
            }
            Ok(())
        }
        AccountCommand::Add(a) => {
            let account = a.build()?;
            let password = (account.auth == Auth::Password).then(|| read_password(&account)).transpose()?;
            mail.add_account(account.clone(), password.as_deref(), show_url).await?;
            eprintln!("Added {} as {:?}. Run `dakiya sync` to fetch mail.", account.email, account.id);
            Ok(())
        }
        AccountCommand::Login { id } => {
            let account = mail.account(&id)?;
            let password = (account.auth == Auth::Password).then(|| read_password(&account)).transpose()?;
            mail.login(&id, password.as_deref(), show_url).await?;
            eprintln!("Signed in to {}.", account.email);
            Ok(())
        }
        AccountCommand::Tabs { id, tabs } => mail.set_tabs(&id, &tabs.iter().map(String::as_str).collect::<Vec<_>>()),
        AccountCommand::Remove { id } => mail.remove_account(&id),
    }
}

impl AddAccount {
    fn build(self) -> Result<Account> {
        let other_only = self.server.is_some() || self.smtp.is_some() || self.pop;
        ensure!(!other_only || matches!(self.kind, Kind::Other), "--server, --smtp and --pop are not for Gmail or Outlook");
        // Half of Migadu's servers with half of another host's is never right.
        ensure!(self.server.is_some() == self.smtp.is_some(), "--server and --smtp go together");
        ensure!(!self.app_password || matches!(self.kind, Kind::Gmail), "--app-password is for Gmail");
        let id = self.id.unwrap_or_else(|| match self.kind {
            Kind::Gmail => "gmail".into(),
            Kind::Outlook => "outlook".into(),
            Kind::Other => Account::id_for(&self.email),
        });
        let protocol = if self.pop { Protocol::Pop } else { Protocol::Imap };
        let mut a = match self.kind {
            Kind::Gmail => Account::gmail(&id, &self.email, &self.name, if self.app_password { Auth::Password } else { Auth::OAuth }),
            Kind::Outlook => Account::outlook(&id, &self.email, &self.name),
            Kind::Other => {
                let mut a = Account::migadu(&id, &self.email, &self.name, protocol);
                if let (Some(incoming), Some(smtp)) = (&self.server, &self.smtp) {
                    a.incoming = Server::parse(incoming, a.incoming.port)?;
                    a.smtp = Some(Server::parse(smtp, 465)?);
                }
                a
            }
        };
        a.username = self.username;
        Ok(a)
    }
}

fn read_password(account: &Account) -> Result<String> {
    if std::io::stdin().is_terminal() {
        let what = if account.is_gmail() { "App password" } else { "Password" };
        return Ok(rpassword::prompt_password(format!("{what} for {}: ", account.email))?);
    }
    let mut s = String::new();
    std::io::stdin().read_line(&mut s)?;
    Ok(s.trim_end_matches(['\r', '\n']).to_owned())
}

fn show_url(url: &str) {
    eprintln!("Sign in with your browser. If it doesn't open, visit:\n{url}");
    open_with_system(url);
}

fn open_with_system(target: &str) {
    let program = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    if let Err(e) = std::process::Command::new(program).arg(target).spawn() {
        eprintln!("could not run {program}: {e}");
    }
}

async fn send(mail: &Mail, mut draft: Draft, c: Compose) -> Result<()> {
    let interactive = std::io::stdin().is_terminal();
    if !c.cc.is_empty() {
        draft.cc = if draft.cc.is_empty() { c.cc } else { format!("{}, {}", draft.cc, c.cc) };
    }
    draft.bcc = c.bcc;
    draft.attachments = c.attach;
    let body = match c.body {
        Some(b) => Some(b),
        None if interactive => None,
        None => {
            let mut s = String::new();
            std::io::stdin().read_to_string(&mut s)?;
            Some(s)
        }
    };
    draft.text = match body {
        Some(b) => format!("{}\n{}", b.trim_end(), draft.text),
        None => edit(&draft.text)?,
    };
    // Catch bad addresses and unreadable attachments before asking.
    draft.build(&mail.account(&draft.account)?, false)?;
    if !c.yes {
        ensure!(interactive, "not sending without confirmation; pass --yes");
        eprint!(
            "Send {:?} to {}? [y/N] ",
            draft.subject,
            [&draft.to, &draft.cc, &draft.bcc].into_iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(", ")
        );
        std::io::stderr().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        ensure!(matches!(answer.trim(), "y" | "Y" | "yes"), "not sent");
    }
    for w in mail.send(&draft).await? {
        eprintln!("warning: {w}");
    }
    eprintln!("Sent.");
    Ok(())
}

fn edit(text: &str) -> Result<String> {
    let path = std::env::temp_dir().join(format!("dakiya-{}.txt", std::process::id()));
    std::fs::write(&path, text)?;
    let editor = std::env::var("VISUAL").or_else(|_| std::env::var("EDITOR")).unwrap_or_else(|_| "vi".into());
    // Through the shell, since the variable may contain arguments.
    let status = std::process::Command::new("sh").arg("-c").arg(format!("{editor} \"$1\"")).arg("sh").arg(&path).status();
    let edited = std::fs::read_to_string(&path);
    std::fs::remove_file(&path).ok();
    ensure!(status?.success(), "the editor failed; nothing was sent");
    let edited = edited?;
    ensure!(!edited.trim().is_empty() && edited != text, "nothing written; nothing was sent");
    Ok(edited)
}

async fn watch(mail: &Mail, json: bool) -> Result<()> {
    let accounts = mail.accounts();
    ensure!(!accounts.is_empty(), "no accounts yet; add one with `dakiya account add`");
    let mut events = mail.subscribe();
    for a in &accounts {
        let (mail, id) = (mail.clone(), a.id.clone());
        tokio::spawn(async move { mail.watch(&id).await });
    }
    eprintln!("Waiting for mail. Press Ctrl-C to stop.");
    let mut newest: std::collections::HashMap<i64, i64> = std::collections::HashMap::new();
    loop {
        let event = tokio::select! {
            e = events.recv() => e,
            _ = tokio::signal::ctrl_c() => return Ok(()),
        };
        match event {
            Ok(Event::Folder { account, folder }) if mail.find_folder(&account, "inbox")?.id == folder => {
                let l = mail.list(&[folder], 50, 0)?;
                let top = l.iter().map(|e| e.id).max().unwrap_or(0);
                // What is there at the start isn't new.
                let last = *newest.entry(folder).or_insert(top);
                let fresh: Vec<_> = l.into_iter().filter(|e| e.id > last).collect();
                if !fresh.is_empty() {
                    print_list(&fresh, json, accounts.len() > 1)?;
                    newest.insert(folder, top);
                }
            }
            Ok(Event::Offline { account, error }) => eprintln!("{account}: {error}; retrying"),
            Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(e) => return Err(e.into()),
        }
    }
}

// Output ---------------------------------------------------------------------

fn print_json(v: &impl serde::Serialize) -> Result<()> {
    writeln!(std::io::stdout(), "{}", serde_json::to_string_pretty(v)?)?;
    Ok(())
}

/// Pad or cut to exactly `width` columns.
fn fit(s: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    let full = s.width() > width;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > width - full as usize {
            break;
        }
        out.push(c);
        used += w;
    }
    if full {
        out.push('…');
        used += 1;
    }
    out + &" ".repeat(width.saturating_sub(used))
}

fn size(n: u64) -> String {
    match n {
        0..1_000 => format!("{n} B"),
        1_000..1_000_000 => format!("{:.0} KB", n as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", n as f64 / 1e6),
        _ => format!("{:.2} GB", n as f64 / 1e9),
    }
}

fn when(ts: i64) -> String {
    let (Some(d), now) = (Local.timestamp_opt(ts, 0).single(), Local::now()) else { return String::new() };
    if d.date_naive() == now.date_naive() {
        d.format("%H:%M").to_string()
    } else if d.year() == now.year() {
        d.format("%-d %b").to_string()
    } else {
        d.format("%Y-%m-%d").to_string()
    }
}

fn print_list(l: &[Envelope], json: bool, show_account: bool) -> Result<()> {
    if json {
        return print_json(&l);
    }
    if l.is_empty() {
        eprintln!("No messages.");
        return Ok(());
    }
    let bold = std::io::stdout().is_terminal();
    let columns: usize = std::env::var("COLUMNS").ok().and_then(|c| c.parse().ok()).unwrap_or(100);
    let mut out = std::io::stdout().lock();
    for e in l {
        let marks = format!(
            "{}{}{}",
            if e.unread { '●' } else { ' ' },
            if e.flagged { '★' } else { ' ' },
            if e.has_attachments { '+' } else { ' ' }
        );
        let account = if show_account { fit(&e.account, 9) + " " } else { String::new() };
        let head = format!("{:>6} {marks} {account}{:>10}  {}  ", e.id, when(e.date), fit(e.sender(), 22));
        let subject = fit(&e.subject, columns.saturating_sub(head.width()).max(20));
        let (on, off) = if bold && e.unread { ("\x1b[1m", "\x1b[0m") } else { ("", "") };
        // Stop quietly when piped into `head`.
        if writeln!(out, "{on}{head}{}{off}", subject.trim_end()).is_err() {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_is_consistent() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }

    #[test]
    fn fits_wide_text() {
        assert_eq!(fit("abc", 5), "abc  ");
        assert_eq!(fit("abcdef", 4), "abc…");
        assert_eq!(fit("日本語", 5).width(), 5);
    }
}

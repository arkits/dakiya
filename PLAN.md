# dakiya: plan

A macOS mail client in Rust: one core library, a CLI (`dakiya`) and a GPUI app
(`Dakiya.app`) on top of it. Gmail, Outlook.com and any IMAP/POP + SMTP host
(Migadu is a preset).

## The space problem

Thunderbird's search index needs message bodies on disk, so it downloads all of
them, attachments included. dakiya treats the server as the archive and the
disk as a small cache with a hard limit.

| Data | What dakiya keeps | Limit |
| --- | --- | --- |
| Headers (from, to, subject, date, flags) | newest N per folder; older pages load as you scroll and are pruned again | `headers_per_folder`, default 5,000 |
| Bodies | only messages you opened, text/HTML parts only, zstd-compressed | `body_cache_mb`, default 200; least recently used goes first |
| Attachments | never cached; fetched when you save one | 0 |
| Search index | FTS5 over the headers we already have | follows the headers |

- **Search runs on the server.** Gmail gets the raw query (`X-GM-RAW`, so all of
  Gmail's operators work). Other IMAP servers get a translated `SEARCH`. Local
  FTS fills in instantly while the server answers.
- **Opening a message fetches only its text.** `BODYSTRUCTURE` first, then just
  the text parts. A 25 MB message with a PDF costs a few KB.
- **Gmail labels don't multiply bodies.** The body cache is keyed by
  `X-GM-MSGID`, so a message in Inbox and All Mail is stored once.
- **The file shrinks.** SQLite runs with incremental auto-vacuum, so evicted
  data is returned to the disk.

### POP is the exception

POP has no server-side search, no folders, and no way to fetch part of a
message. dakiya uses `TOP` for headers and leaves mail on the server, but
opening a message downloads all of it (only the text is kept), and search covers
headers only. Migadu offers IMAP on the same mailbox, so the preset defaults to
IMAP and `--pop` opts in to POP.

## Accounts

| | Read | Send | Auth |
| --- | --- | --- | --- |
| Gmail | IMAP | SMTP | OAuth (`https://mail.google.com/`) or app password |
| Outlook.com | IMAP | Microsoft Graph `sendMail` | OAuth |
| Any other host | IMAP or POP | SMTP | password |

- OAuth is the system browser + PKCE + a loopback redirect. No embedded webview.
- Outlook sends through Graph because Microsoft disables SMTP AUTH on newer
  consumer mailboxes, with no user-side switch.
- Tokens and passwords live in the macOS Keychain, never in the config file.
- You must register your own OAuth clients; see README. Google expires refresh
  tokens after 7 days while a project is in "Testing", so publish it.

## Layout

```
crates/dakiya-core   config, keychain, oauth, imap, pop, send, store, search, html -> text
crates/dakiya-cli    `dakiya` binary; every command has --json
crates/dakiya-app    GPUI + gpuikit app
```

GPUI: `gpui-unofficial` ~1.14 with `gpuikit` 0.9 (the pair gpuikit is published
against). Core owns a tokio runtime; the UI awaits its handles.

## Milestones

- **M1 Core + CLI (done)**: accounts, OAuth, sync, read, server search, send/reply,
  flags, archive/trash/move, attachments, cache limits. Integration tests against
  real Dovecot and SMTP servers.
- **M2 App (done)**: accounts sidebar, message list, reader, search, compose/reply,
  settings, light/dark, live updates via IDLE.
- **M3 Daily driver**: drafts synced to the server, outbox with undo-send,
  conversation view, notifications, contact completion, moving to any folder from
  the app (the CLI can).
- **M4 Ship**: signed + notarized bundle, `mailto:` handler, auto-update.

## Decisions worth revisiting

- Remote images load by default, over TLS only, except in Junk; a setting turns them
  off. The app shows HTML in a `WKWebView` with scripts, navigation and storage off.
  Embedded (`cid:`) images are fetched when shown and not cached. The command line tool turns HTML into text.
- Trackers are blanked in the document (`trackers.rs`), not hidden: a web view loads
  images it doesn't show. They are found by size, by being hidden, and by a list of
  known addresses. Ordinary images with an address per recipient can't be told apart;
  only loading them through a proxy would help against those.
- The servers of other hosts are guessed from the domain, and from its MX record for a
  few big ones (`discover.rs`).
- Gmail's tabs aren't IMAP folders. Each is a search of the inbox
  (`X-GM-RAW "category:…"`) with a cached window of its own, so *Primary* reaches
  back as far as it needs to without loading everything in between. *Primary* is
  whatever is in no other tab.
- The sidebar's glass is the system's own: an `NSSplitViewController` sidebar lies
  below GPUI's view, which paints no background there. Imitations miss how it
  follows the macOS version, the active window and Reduce Transparency.
- Nothing is deleted permanently. "Delete" moves to Trash.
- Plaintext connections are refused except to localhost.

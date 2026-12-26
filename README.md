<img src="assets/icon/dakiya.png" width="96" height="96" alt="">

# dakiya

A macOS mail client for Gmail, Outlook.com and your own domain, written in Rust
with [GPUI](https://www.gpui.rs) and [gpuikit](https://crates.io/crates/gpuikit).
It comes as an app and as a command line tool.

Your mail stays on the server. dakiya keeps headers and the messages you
recently opened, and asks the server when you search. In a test mailbox of 6,000
messages and 634 MB, it used 180 KB after the first sync and 1.7 MB with 5,000
headers and 200 opened messages.

![The main window](assets/screenshot.png)

## Install

You need Rust and the Xcode command line tools.

```sh
scripts/bundle.sh                        # builds dist/Dakiya.app
cp -R dist/Dakiya.app /Applications/
ln -s /Applications/Dakiya.app/Contents/MacOS/dakiya ~/.local/bin/dakiya   # optional
```

The app and the command line tool share accounts and cached mail. macOS asks
once per saved password; choose *Always Allow*. Each program asks separately,
and so does each rebuild, unless you have a signing certificate from Apple.
A free one will do: in Xcode, Settings > Accounts, add your Apple ID, then Manage
Certificates > + > Apple Development. `bundle.sh` uses it from then on.

## Accounts

Add accounts under Settings > Accounts (`cmd-,`), or with `dakiya account add`. Each
account can have a signature, and has a color that marks its mail in *All inboxes*.
Click an account in the sidebar to hide or show its folders.

### Any other host

Choose *Other* and enter your address and mailbox password. dakiya fills in the servers
it expects for your domain, as `host:port`. Replace them if your provider names others.
Ports 143, 110, 587 and 25 use STARTTLS, everything else TLS.

Pick IMAP unless you have a reason not to. POP works too, but it has no folders, no
server search, and no way to archive or delete. Opening a message over POP downloads
all of it, although only its text is kept. dakiya never deletes mail from a POP server.

### Gmail

There are two ways to sign in.

**App password.** The quick one. Turn on 2-Step Verification, create a password at
[myaccount.google.com/apppasswords](https://myaccount.google.com/apppasswords),
and paste it.

**Google sign-in (OAuth).** Google only lets registered apps do this, so you
register your own copy once:

1. Create a project in the [Google Cloud console](https://console.cloud.google.com/auth/overview)
   and fill in the app name and email. Choose *External*.
2. Under *Audience*, choose *Publish app*. Left in *Testing*, Google answers
   `Error 403: access_denied` unless you list yourself as a test user, and even then
   signs you out every 7 days. You don't need to submit it for verification.
3. Under *Clients*, create a client of type *Desktop app*.
4. Paste its client ID and secret into dakiya, then sign in. Google warns that the
   app isn't verified. It is your own: choose *Advanced*, then continue.

The inbox has Gmail's tabs: *Primary*, *Promotions*, *Social*, *Updates* and
*Forums*, as far as there is mail in them, and *All*. Gmail doesn't tell other programs which
tabs you turned off, so choose them in Settings > Accounts, or
use `dakiya account tabs gmail promotions updates`. Mail of the others is in *Primary*.
On the command line tabs work like folders: `dakiya list --folder promotions`.

### Outlook.com

Microsoft only offers OAuth, and also needs a registered app:

1. Open [app registrations](https://entra.microsoft.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade).
   Since June 2024 an app has to belong to a directory. A personal account gets
   one by [signing up for Azure](https://azure.microsoft.com/free).
2. Create a registration whose supported account types include *personal Microsoft
   accounts*.
3. Under *Authentication*, add the platform *Mobile and desktop applications* with
   the redirect URI `http://localhost`. No secret or API permissions are needed.
4. Paste the application (client) ID into dakiya, then sign in.

IMAP must be on in Outlook.com under Settings, Mail, Forwarding and IMAP. Sending goes
through Microsoft Graph, because newer mailboxes don't accept SMTP.

To build the client IDs in, set `DAKIYA_GOOGLE_CLIENT_ID`,
`DAKIYA_GOOGLE_CLIENT_SECRET` and `DAKIYA_MICROSOFT_CLIENT_ID` when compiling.

## Keys

| | |
| --- | --- |
| `j` `k` or arrows | next, previous |
| `r` `a` `f` | reply, reply all, forward |
| `c` | new message |
| `e` | archive |
| `#` or delete | move to Trash |
| `u` `s` | read or unread, star |
| `i` | load remote images, if they are off |
| `/` | search, `esc` to leave |
| `cmd-enter` | send |
| `ctrl-cmd-s` | show or hide the sidebar |
| `cmd-,` | settings |

Search understands `from:`, `to:`, `subject:`, `after:2026-01-31`, `before:`,
`is:unread`, `is:starred`, `has:attachment` and quoted phrases. Gmail accounts take
all of Gmail's own operators.

Settings > General has nine more app icons. The Dock keeps your choice after dakiya quits.
Only the default one follows macOS's dark, clear and tinted icon styles.

## Command line

```sh
dakiya account add other you@example.com      # Migadu, unless you pass --server and --smtp
dakiya sync
dakiya list --unread
dakiya read 42
dakiya search "from:mira kiln"
dakiya reply 42 --help
dakiya storage            # what is on disk; can also free it
```

Every command takes `--json`.

## Storage

Everything is in `~/Library/Application Support/dakiya`. Settings > Storage shows how
much that is, and limits it: by default to 200 MB of opened messages, of which the least
recently read go first, and 5,000 headers per folder. These and all other settings are in
`config.toml` there.

Attachments are never cached. Passwords and tokens are in the macOS Keychain.

## Privacy

HTML messages are shown in a web view without scripts, cookies or navigation, and
nothing it loads is stored. Links open in your browser.

Trackers are taken out before a message is shown: images too small to see, hidden ones,
and those of more than eighty known mail trackers. The message says how many there were.

Other remote images load by default, always encrypted. They can still tell the sender that
you opened the message, and from which IP address, because any image can have an address
made just for you. To decide for each message instead, turn off
*Load images* in Settings > Reading. In Junk they never load until you ask.

Connections are always encrypted, except to servers on this Mac. Nothing is deleted
permanently; deleting moves mail to Trash.

## Development

```sh
cargo test --workspace
scripts/test-servers.sh      # against Dovecot and Mailpit in Docker
```

`DAKIYA_HOME` and `DAKIYA_SECRETS=file` keep a test setup away from your own.
[`drive.rs`](crates/dakiya-app/src/drive.rs) runs the app offscreen from a script and
takes screenshots. [`assets/icon/build.py`](assets/icon/build.py) draws the app icons,
and needs Xcode. [PLAN.md](PLAN.md) has the design and what comes next.

Created in [T3 Code](https://t3.codes).

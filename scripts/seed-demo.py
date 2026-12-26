#!/usr/bin/env python3
"""Fill the test server (scripts/test-servers.sh up) with demo mail.

usage: seed-demo.py <address> [bulk-count]
With bulk-count, instead adds that many messages of about 100 KB each.
"""
import imaplib, random, sys, time
from datetime import datetime, timedelta, timezone
from email.message import EmailMessage

user = sys.argv[1]
box = imaplib.IMAP4("127.0.0.1", 31143)
box.login(user, "secret")
now = datetime.now(timezone.utc)


def add(folder, sender, subject, text, ago, html=None, files=(), flags="", refs=None, mid=None, to=user, cc=None):
    m = EmailMessage()
    m["From"], m["To"], m["Subject"] = sender, to, subject
    if cc:
        m["Cc"] = cc
    when = now - ago
    m["Date"] = when
    m["Message-ID"] = mid or f"<{random.getrandbits(64):x}@demo.example>"
    if refs:
        m["References"] = refs
        m["In-Reply-To"] = refs.split()[-1]
    m.set_content(text)
    if html:
        m.add_alternative(html, subtype="html")
    for name, kind, data in files:
        main, sub = kind.split("/")
        m.add_attachment(data, maintype=main, subtype=sub, filename=name)
    status, detail = box.append(folder, flags, imaplib.Time2Internaldate(when.timestamp()), m.as_bytes())
    assert status == "OK", detail


if len(sys.argv) > 2:
    words = "invoice meeting budget launch review contract travel photos schedule update draft release".split()
    blob = random.randbytes(75_000)
    for n in range(int(sys.argv[2])):
        who = random.randrange(400)
        add("INBOX", f"Person {who} <person{who}@company{who % 50}.example>", " ".join(random.choices(words, k=6)) + f" {n}",
            " ".join(random.choices(words, k=300)), timedelta(minutes=n), files=[("scan.pdf", "application/pdf", blob)])
    sys.exit()

H, D = lambda h: timedelta(hours=h), lambda d: timedelta(days=d)
box.create("Receipts")
box.create("Travel")

add("INBOX", "Mira Okafor <mira@fieldnotes.example>", "Kiln schedule for January",
    "Hi,\n\nThe glaze tests from Tuesday came out better than I expected. Two notes before we book the kiln:\n\n"
    "1. The ash glaze ran on the taller pieces, so keep it 2 cm off the foot.\n"
    "2. Cone 6 was enough. We don't need to go hotter.\n\n"
    "I can take the 9th or the 14th. Which works for you?\n\nThe full log is at https://fieldnotes.example/kiln/log\n\nMira\n",
    H(0.4), files=[("glaze-tests.pdf", "application/pdf", b"%PDF-1.4 demo" * 9000)], mid="<kiln@demo.example>", cc="Tomas Lindqvist <tomas@fieldnotes.example>")
add("INBOX", "Northline Rail <tickets@northline.example>", "Your booking: Göteborg to Oslo, 9 January",
    "Booking NR-4471\nGöteborg C 07:55\nOslo S 11:40\nSeat 42, coach 3",
    H(3), html="""<html><head><style>td{padding:4px}</style></head><body><div style="display:none">Seat 42, coach 3</div>
<table width="100%"><tr><td><img src="https://cdn.northline.example/logo.png" alt="Northline"></td></tr></table>
<h2>You're booked</h2><p>Booking <b>NR-4471</b>, one adult. Bring this message or the app.</p>
<table><tr><td>Departs</td><td><b>Göteborg C, 07:55</b></td></tr><tr><td>Arrives</td><td><b>Oslo S, 11:40</b></td></tr>
<tr><td>Seat</td><td>42, coach 3</td></tr><tr><td>Paid</td><td>449 kr</td></tr></table>
<h3>Before you travel</h3><ul><li>Board at least five minutes early.</li><li>Bikes need <a href="https://northline.example/bikes">a separate ticket</a>.</li>
<li>Changes are free until 8 January.</li></ul><p><a href="https://northline.example/manage?b=NR-4471">Manage this booking</a></p>
<img src="https://t.northline.example/open.gif" width="1" height="1"></body></html>""")
add("INBOX", "Tomas Lindqvist <tomas@fieldnotes.example>", "Re: Kiln schedule for January",
    "The 14th is better for me, I'm away until the 11th.\n\n> I can take the 9th or the 14th. Which works for you?\n", H(5), refs="<kiln@demo.example>")
add("INBOX", "Registry <no-reply@registry.example>", "example.org renews on 21 January",
    "Your domain example.org renews automatically on 21 January for $14.00. No action is needed.", H(9), flags="\\Seen")
add("INBOX", "Priya Raman <priya@harbor.example>", "Notes from the harbor walk",
    "Three things worth keeping from today:\n\n- The west stairs are closed until spring.\n- Light is best before nine.\n- Ask the ferry office about the archive photos.\n\nP.",
    D(1), flags="\\Seen \\Flagged")
add("INBOX", "Ledger <statements@ledger.example>", "Your December statement is ready", "Sign in to view it.", D(1.3), flags="\\Seen",
    files=[("statement-2026-12.pdf", "application/pdf", b"%PDF demo" * 20000)])
add("INBOX", "Rust Weekly <hello@weekly.example>", "Issue 683: async closures one year on", "Read online.", D(2), flags="\\Seen",
    html="<h1>Issue 683</h1><p>A short one before the holidays.</p>" + "".join(
        f'<h3><a href="https://weekly.example/{i}">{t}</a></h3><p>{d}</p>' for i, (t, d) in enumerate([
            ("Async closures one year on", "What stuck, what didn't, and where <code>Send</code> bounds still hurt."),
            ("A tour of incremental vacuum", "Getting space back from SQLite without rewriting the file."),
            ("Rendering text on the GPU", "Glyph atlases, subpixel positions and why your fonts look thin.")])))
for i, (who, subject) in enumerate([
    ("Hanna Weiss <hanna@studio.example>", "Print proofs, second round"), ("City Library <holds@library.example>", "A hold is ready for pickup"),
    ("Jonas Berg <jonas@berg.example>", "Lunch on Thursday?"), ("Parcel Service <track@parcel.example>", "Delivered: 1 package"),
    ("Ana Lopez <ana@cooperative.example>", "Minutes and the vote on the roof"), ("Climbing Gym <desk@gym.example>", "Holiday opening hours"),
    ("Sam Whitfield <sam@orchard.example>", "Apple trees, finally"), ("Cloud Billing <billing@cloud.example>", "Invoice for November"),
    ("Mira Okafor <mira@fieldnotes.example>", "Clay order"), ("Photo Club <list@photoclub.example>", "[photoclub] Theme for the spring show"),
    ("Dr. Elin Holm <reception@holm.example>", "Your appointment on 12 January"), ("Jonas Berg <jonas@berg.example>", "That recipe I mentioned"),
]):
    add("INBOX", who, subject, f"{subject}.\n\nMore soon.\n", D(3 + i * 1.7), flags="\\Seen")
add("Sent", user, "Clay order", "Two bags of the grey stoneware, please.", D(12), flags="\\Seen", to="mira@fieldnotes.example")
add("Archive", "Old Landlord <landlord@flat.example>", "Deposit returned", "The deposit went out today.", D(200), flags="\\Seen")
add("Receipts", "Hardware Store <shop@hardware.example>", "Receipt 20418", "Sandpaper, 3 sheets.", D(20), flags="\\Seen")
print("seeded", user)

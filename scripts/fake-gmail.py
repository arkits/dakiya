#!/usr/bin/env python3
"""A tiny IMAP server with the parts of Gmail's extensions that dakiya uses.

usage: fake-gmail.py [port]

Mail lives in memory, one mailbox per user name, with any password but "wrong".
A message is in the category that its X-Category header names, and in none
without one. Logs each SEARCH, so tests can see how much was asked for.
"""
import re
import socketserver
import sys
import threading

LOCK = threading.RLock()
USERS = {}


class Message:
    def __init__(self, uid, gid, flags, raw):
        self.uid, self.gid, self.flags, self.raw = uid, gid, flags, raw
        head = raw.split(b"\r\n\r\n")[0].decode("utf-8", "replace")
        self.headers = head
        found = re.search(r"(?im)^X-Category: *(\S+)", head)
        self.category = found.group(1).lower() if found else ""


class Account:
    def __init__(self):
        self.boxes = {"INBOX": [], "[Gmail]/All Mail": [], "[Gmail]/Trash": []}
        self.modseq, self.next = 1, 1

    def add(self, box, raw, flags, gid=None):
        self.modseq += 1
        self.next += 1
        self.boxes[box].append(Message(self.next, gid or 9000 + self.next, set(flags), raw))


def in_set(spec, n, last):
    for part in spec.split(","):
        a, _, b = part.partition(":")
        a = last if a == "*" else int(a)
        b = a if not b else last if b == "*" else int(b)
        if min(a, b) <= n <= max(a, b):
            return True
    return False


def matches(m, criteria, last):
    for key in re.findall(r'UID \S+|UNSEEN|X-GM-RAW "[^"]*"|ALL', criteria):
        if key.startswith("UID") and not in_set(key[4:], m.uid, last):
            return False
        if key == "UNSEEN" and "\\Seen" in m.flags:
            return False
        if key.startswith("X-GM-RAW"):
            for term in key[10:-1].split():
                want = not term.startswith("-")
                term = term.lstrip("-")
                hit = m.category == term[9:] if term.startswith("category:") else term.lower() in m.headers.lower()
                if hit != want:
                    return False
    return True


class Session(socketserver.StreamRequestHandler):
    def send(self, line):
        self.wfile.write(line if isinstance(line, bytes) else line.encode() + b"\r\n")

    def handle(self):
        self.send("* OK fake Gmail")
        self.account = self.box = None
        while line := self.rfile.readline():
            tag, _, command = line.decode().rstrip("\r\n").partition(" ")
            with LOCK:
                try:
                    end = self.run(command)
                except Exception as e:
                    end = f"BAD {e!r}"
            self.send(f"{tag} {end or 'OK done'}")
            if command.upper().startswith("LOGOUT"):
                return

    def fetch(self, spec, items, by_uid):
        box = self.account.boxes[self.box]
        last = box[-1].uid if box else 0
        for n, m in enumerate(box, 1):
            if not in_set(spec, m.uid if by_uid else n, last if by_uid else len(box)):
                continue
            out = [f"UID {m.uid}"]
            if "FLAGS" in items:
                out.append(f"FLAGS ({' '.join(sorted(m.flags))})")
            if "INTERNALDATE" in items:
                out.append(f'INTERNALDATE "24-Dec-2026 10:{m.uid // 60 % 60:02}:{m.uid % 60:02} +0000"')
            if "RFC822.SIZE" in items:
                out.append(f"RFC822.SIZE {len(m.raw)}")
            if "X-GM-MSGID" in items:
                out.append(f"X-GM-MSGID {m.gid} X-GM-THRID {m.gid}")
            if "BODYSTRUCTURE" in items:
                size = len(m.raw.split(b"\r\n\r\n", 1)[1])
                out.append(f'BODYSTRUCTURE ("TEXT" "PLAIN" ("CHARSET" "utf-8") NIL NIL "8BIT" {size} 1 NIL NIL NIL)')
            data = " ".join(out).encode()
            for section in re.findall(r"BODY\.PEEK\[([^\]]*)\]", items):
                head, body = m.raw.split(b"\r\n\r\n", 1)
                part = head + b"\r\n\r\n" if section.startswith("HEADER") else body if section else m.raw
                data += f" BODY[{section}] {{{len(part)}}}\r\n".encode() + part
            self.send(f"* {n} FETCH (".encode() + data + b")\r\n")

    def run(self, command):
        verb, _, rest = command.partition(" ")
        verb = verb.upper()
        if verb == "UID":
            verb, _, rest = rest.partition(" ")
            verb = "UID " + verb.upper()
        if verb == "CAPABILITY":
            self.send("* CAPABILITY IMAP4rev1 UIDPLUS MOVE CONDSTORE X-GM-EXT-1")
        elif verb == "LOGIN":
            user, password = [w.strip('"') for w in rest.split(" ")]
            if password == "wrong":
                return "NO [AUTHENTICATIONFAILED] Invalid credentials (Failure)"
            self.account = USERS.setdefault(user, Account())
        elif verb == "LIST":
            for name, attrs in (("INBOX", ""), ("[Gmail]/All Mail", "\\All"), ("[Gmail]/Trash", "\\Trash")):
                self.send(f'* LIST (\\HasNoChildren {attrs}) "/" "{name}"'.replace(" )", ")"))
        elif verb == "STATUS":
            name = re.match(r'"([^"]*)"|(\S+)', rest)
            box = self.account.boxes[name.group(1) or name.group(2)]
            unseen = sum("\\Seen" not in m.flags for m in box)
            self.send(f"* STATUS {name.group(0)} (MESSAGES {len(box)} UNSEEN {unseen})")
        elif verb == "SELECT":
            self.box = (re.match(r'"([^"]*)"', rest) or re.match(r"(\S+)", rest)).group(1)
            self.send(f"* {len(self.account.boxes[self.box])} EXISTS")
            self.send("* FLAGS (\\Seen \\Flagged \\Answered)")
            self.send("* OK [UIDVALIDITY 7] ok")
            self.send(f"* OK [UIDNEXT {self.account.next + 1}] ok")
            self.send(f"* OK [HIGHESTMODSEQ {self.account.modseq}] ok")
        elif verb == "UID SEARCH":
            box = self.account.boxes[self.box]
            last = box[-1].uid if box else 0
            uids = [m.uid for m in box if matches(m, rest, last)]
            print(f"SEARCH {rest} -> {len(uids)}", flush=True)
            self.send("* SEARCH" + "".join(f" {u}" for u in uids))
        elif verb in ("FETCH", "UID FETCH"):
            spec, _, items = rest.partition(" ")
            self.fetch(spec, items, verb == "UID FETCH")
        elif verb == "UID STORE":
            spec, action, flags = rest.split(" ", 2)
            self.account.modseq += 1
            touched = {m.gid for m in self.account.boxes[self.box] if in_set(spec, m.uid, 0)}
            for m in (m for box in self.account.boxes.values() for m in box if m.gid in touched):
                change = set(flags.strip("()").split())
                m.flags = m.flags | change if action[0] == "+" else m.flags - change
        elif verb == "UID MOVE":
            spec, target = rest.split(" ", 1)
            box = self.account.boxes[self.box]
            for m in [m for m in box if in_set(spec, m.uid, 0)]:
                box.remove(m)
                self.account.add(target.strip('"'), m.raw, m.flags, m.gid)
        elif verb == "APPEND":
            size = int(re.search(r"\{(\d+)\+?\}$", rest).group(1))
            if not rest.endswith("+}"):
                self.send("+ go on")
            raw = self.rfile.read(size)
            self.rfile.readline()
            flags = re.search(r"\(([^)]*)\)", rest)
            self.account.add("INBOX", raw, flags.group(1).split() if flags else [])
        elif verb not in ("NOOP", "LOGOUT"):
            return f"BAD unknown command {verb}"


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


if __name__ == "__main__":
    Server(("127.0.0.1", int(sys.argv[1]) if len(sys.argv) > 1 else 31144), Session).serve_forever()

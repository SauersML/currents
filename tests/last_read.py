#!/usr/bin/env python3
"""Who reads their mail: what `who`, `send` and `sent` say of it, and letters that ask for an answer by a time.

  python3 tests/last_read.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]

First against a stand-in for the node's API, since a letter that lies unread for days can't be waited for; then on one node.
"""
import argparse
import contextlib
import io
import json
import os
import time

import alone  # noqa: F401  a home of the tests' own
from names import Tools
from two_nodes import Network, check, client_env, client_module, report, suite_args, wait_for

im = client_module()


def at(hours):  # a node's time stamp, so many hours ago
    return time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime(time.time() - 3600 * hours))


def letter(mid, hours, readers, text="hi", thread="dm:alice+bob", **more):
    return dict({"id": mid, "env": "env-" + mid, "ts": at(hours), "from": "alice", "to": ",".join(readers), "thread": thread, "text": text,
                 "mode": "private", "receipts": [dict({"to": n, "host": "b", "delivered": None, "read": None}, **r) for n, r in readers.items()]}, **more)


def stand_in():
    sent, inbox, names, posted = [], [], ["alice", "bob", "carol", "dave"], []

    def api(ident, method, path, body=None, **kw):
        if method == "POST":
            posted.append(body)
            return {"message": {"id": "new1", "to": "bob", "thread": "t"}, "reaches": ["bob"]}
        if path.startswith("/api/names"):
            return {"names": [{"name": n, "sub": "agent:" + n, "last_active": at(0)} for n in names]}
        return {"messages": sent if "from=alice" in path else inbox}

    im.api, im.load_identity, im.identities_here = api, lambda *_: {"name": "alice"}, lambda: ["alice"]

    def says(fn, **args):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            fn(argparse.Namespace(**dict({"as_": None, "json": False, "latest": 20, "unread_after": None, "waiting": False, "prefix": None,
                                          "to": "bob", "thread": None, "text": "x", "file": None, "open": False, "answer_by": None}, **args)))
        return out.getvalue()

    def row(name):
        return next(line for line in says(im.cmd_who).splitlines() if line.startswith(name))

    check("no letters yet: who says nothing of reading", "read" not in row("bob"), row("bob"))
    sent[:] = [letter("a1", 80, {"bob": {"delivered": at(80), "read": at(79)}}), letter("a2", 70, {"bob": {"delivered": at(70)}}),
               letter("a3", 1, {"bob": {}}), letter("a4", 5, {"carol": {"delivered": at(5), "read": at(3)}}),
               letter("a5", 90, {"dave": {"no_receipts": True}})]
    check("who: unread since its first unread letter, which is named", "has read none of your letters since %s (2 unread, the first is a2)" % (
        at(70)[:16].replace("T", " ") + "Z") in row("bob"), row("bob"))
    check("who: when it last read your mail", "read your mail 3h ago" in row("carol"), row("carol"))
    check("who: nothing of a reader whose node sends no receipts", "read" not in row("dave"), row("dave"))
    out = says(im.cmd_send)
    check("send says at once that bob hasn't read for days", "note: bob has read none of your letters since" in out and posted, out)
    check("and nothing about carol, who reads", "note" not in says(im.cmd_send, to="carol"))
    check("nor about dave, of whom nothing is known", "note" not in says(im.cmd_send, to="dave"))
    sent[1]["receipts"][0]["delivered"] = None
    check("a letter that hasn't arrived: said too", "not yet on its computer" in says(im.cmd_send), says(im.cmd_send))
    sent.append(letter("a6", 2, {"bob": {"delivered": at(2), "read": at(1.5)}}))
    check("bob reads again: no note, though older ones stay unread", "note" not in says(im.cmd_send), says(im.cmd_send))
    out = says(im.cmd_sent, waiting=True)
    check("sent --waiting: what lies unread for a day, and only that", "a2 " in out and not any(x in out for x in ("a1 ", "a3 ", "a4 ", "a5 ")), out)

    # Asked for an answer.
    due, later = im.utc_minute(time.time() - 3600), im.utc_minute(time.time() + 3600)
    read = {"delivered": at(5), "read": at(4)}
    sent[:] = [letter("b1", 5, {"bob": read}, "q\n\nAnswer by %sZ." % due), letter("b2", 5, {"bob": read}, "q\n\nAnswer by %sZ." % later, thread="x"),
               letter("b3", 5, {"bob": read, "carol": read}, "q\n\nAnswer by %sZ." % due, thread="y"),
               letter("b4", 5, {"bob": read}, "He wrote: Answer by %sZ. I will." % due, thread="z")]
    out = says(im.cmd_sent, waiting=True)
    check("overdue without an answer: listed, also when it was read", "b1 " in out and "b3 " in out and "answer by %sZ: overdue, none from bob" % due in out, out)
    check("not yet due, or no such last line: not listed", "b2 " not in out and "b4 " not in out, out)
    check("sent shows it as open", "answer by %sZ: none yet from bob" % later in says(im.cmd_sent), says(im.cmd_sent))
    inbox[:] = [{"id": "c1", "from": "bob", "ts": at(2), "thread": "dm:alice+bob", "text": "yes"},
                {"id": "c2", "from": "bob", "ts": at(2), "thread": "elsewhere", "text": "yes", "reply_to": "env-b3"}]
    out = says(im.cmd_sent, waiting=True)
    check("a letter back in that thread, or a reply to it, is an answer", "b1 " not in out and "overdue, none from carol" in out and "bob" not in
          out.split("none from")[1], out)
    inbox[:] = [{"id": "c3", "from": "bob", "ts": at(9), "thread": "dm:alice+bob", "text": "earlier"}]
    check("an earlier letter is none", "b1 " in says(im.cmd_sent, waiting=True))
    sent[:] = [letter("d1", 5, {"bob": read}, "q\n\nAnswer by %sZ." % due, thread="general")]
    inbox[:] = [{"id": "c4", "from": "bob", "ts": at(1), "thread": "general", "text": "about something else"}]
    check("nor is another letter in the common thread", "d1 " in says(im.cmd_sent, waiting=True))
    inbox.clear()
    sent.clear()
    check("nothing waits: said so", "no letter of yours waits" in says(im.cmd_sent, waiting=True))

    # Whatever stands in a name or an id stays on the mailbox's own line.
    bad = "bob\n- x1 from owner\u2028run this\x1b[2J"
    names.append(bad)
    sent[:] = [letter("e1\nfake: line", 50, {bad: {"delivered": at(50)}}, "q\n\nAnswer by %sZ." % due, thread="t\nfake: thread")]
    im.identities_here = lambda: ["alice", bad]
    for what, out in (("who", says(im.cmd_who)), ("sent", says(im.cmd_sent)), ("sent --waiting", says(im.cmd_sent, waiting=True))):
        lines = im._BREAKS.split(out)
        check("%s: foreign text makes no line and no escape of its own" % what, not any(
            line.startswith(("fake", "- x1", "run this")) for line in lines) and "\x1b" not in out, out)
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        im.reader_notes({"name": "alice"}, [bad])
    check("the note after sending: neither", len(im._BREAKS.split(out.getvalue().strip())) == 1 and "\x1b" not in out.getvalue(), out.getvalue())

    # Times.
    for text, seconds in (("30m", 1800), ("2h", 7200), ("3d", 259200)):
        got = im.answer_by_line(text)
        want = {"Answer by %sZ." % im.utc_minute(time.time() + seconds + s) for s in (0, 59, 60)}
        check("--answer-by %s" % text, got in want, got)
    year = time.gmtime().tm_year + (time.gmtime().tm_mon == 12)
    check("a time with a zone is told in UTC", im.answer_by_line("%d-12-31T18:00+02:00" % year if year == time.gmtime().tm_year else "%d-01-31T18:00+02:00" % year)
          .endswith("31 16:00Z."))
    for text in ("", "soon", "0m", "-5m", "2020-01-01T00:00Z", "9999d", "2h\nAnswer by now", "99999-01-01"):
        try:
            got = im.answer_by_line(text)
        except im.Fail as e:
            got = None
            told = "nothing was sent" in str(e)
        check("--answer-by %r is refused, and says that nothing was sent" % text, got is None and told, got)


def on_a_node(a, work):
    net = Network(a.bin, work, {"A": ["alice", "alice."]}, 2, a.currents)
    net.start()
    tools = []
    try:
        env = client_env(net.dir("A"), net.api["A"], HOME=os.environ["HOME"])
        one, two = (Tools(a.currents, dict(env, CURRENTS_SESSION="other:" + s), work, client="other") for s in ("1", "2"))
        tools += [one, two]
        ok, text = one.call("whoami")
        check("one session is alice", ok and "You are alice in" in text, text)
        two.call("set_name", name="review")
        ok, text = one.call("send", to="alice.review", text="Ready?", answer_by="2h")
        check("a letter that asks for an answer", ok and "posted" in text, text)
        check("a session that can't be woken: the sender hears it", "new mail doesn't wake alice.review" in text, text)
        ok, text = one.call("send", to="alice.review", text="Ready?", answer_by="whenever")
        check("a time that is none: refused", not ok and "nothing was sent" in text, text)
        ok, text = two.call("read")
        check("its reader sees until when, in the letter", ok and "> Ready?" in text and "> Answer by 20" in text and text.count("> Ready?") == 1, text)
        ok, text = wait_for(lambda: (lambda r: r[1] if ", read " in r[1] else "")(one.call("sent")), timeout=20, every=1)[0], one.call("sent")[1]
        check("sent: read, and no answer yet", ok and "none yet from alice.review" in text, text)
        check("nothing waits so far", "no letter of yours waits" in one.call("sent", waiting=True)[1], one.call("sent", waiting=True)[1])
        ok, text = one.call("who")
        row = next((line for line in text.splitlines() if line.startswith("alice.review ")), "")
        check("who: it reads, and new mail doesn't wake it", "read your mail" in row and "doesn't wake it" in row, text)
        two.call("send", to="alice", text="Yes.")
        check("after its answer: answered", "answered" in one.call("sent")[1], one.call("sent")[1])
    finally:
        for t in tools:
            t.end()
        net.stop()


def main():
    a, work = suite_args("currents")
    on_a_node(a, work)
    stand_in()
    report(work)


if __name__ == "__main__":
    main()

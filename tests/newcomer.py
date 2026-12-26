#!/usr/bin/env python3
"""Somebody who has never seen Currents, at a terminal: what is empty says so, what is new is shown wherever it stands, a wrong word
names the right one, and a letter looks like a letter. Agents and programs keep the form that marks every letter as untrusted, and
their tools drop nothing in silence. Real nodes and the real client; the person's commands run in a terminal of their own.

  python3 tests/newcomer.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import alone  # noqa: F401 - first: a home folder of its own
import json
import os
import re
import subprocess
import sys
import threading
import time

from names import Tools
from two_nodes import Network, check, client_module, report, suite_args, wait_for

# What an agent's program may have put into this suite's environment: the person has none of it.
for _name in client_module().AGENT_SIGNS:
    os.environ.pop(_name, None)


def at_a_terminal(script, env, cwd, *args, timeout=60):
    # The client in a terminal of its own, as a person types it: (exit code, what the screen shows).
    import pty
    here, there = pty.openpty()
    p = subprocess.Popen([sys.executable, script, *args], env=env, cwd=cwd, stdin=there, stdout=there, stderr=there, start_new_session=True)
    os.close(there)
    got = []

    def look():
        while True:
            try:
                d = os.read(here, 65536)
            except OSError:
                return
            if not d:
                return
            got.append(d)
    t = threading.Thread(target=look, daemon=True)
    t.start()
    try:
        rc = p.wait(timeout)
    except subprocess.TimeoutExpired:
        p.kill()
        rc = None
    t.join(5)
    os.close(here)
    return rc, b"".join(got).decode("utf-8", "replace").replace("\r\n", "\n")


def main():
    a, work = suite_args("currents")
    net = Network(a.bin, work, {"mac": ["moss", "moss."], "pod": ["biscuit", "biscuit."]}, 1, a.currents)
    net.start()
    net.agent("mac", "moss")
    net.agent("pod", "biscuit")
    terminal = os.name != "nt"

    def person(host, *args, **env):
        return at_a_terminal(a.currents, net.env(host, TZ="Asia/Tokyo", **env), work, *args)

    def cl(host, *args, **env):
        return net.client(host, *args, **env)

    def there(host, text):  # has it come?
        return wait_for(lambda: text in cl(host, "read", "--peek")[1], timeout=60)

    def row(host, current):
        return next((r for r in json.loads(cl(host, "list", "--json")[1]) if r["id"] == current), {})
    try:
        wait_for(lambda: "moss" in cl("pod", "who")[1] and "biscuit" in cl("mac", "who")[1], timeout=60)

        # Nothing yet.
        if terminal:
            wait_for(lambda: "Who can read" in cl("mac", "read", "--to-me", "--peek")[1], timeout=30)
            rc, out = person("mac", "read", "--from", "biscuit")
            check("no such letters: it says so", rc == 0 and out.startswith("No letters like that."), out)
            rc, out = person("mac", "read", "--to-me")
            check("the node's own letter comes from Currents, not from a stranger", "From Currents on this computer, " in out and "untrusted" not in out
                  and "islandmail" not in out, out)
            rc, out = person("mac", "wait", "--timeout", "3")
            check("wait says at once what it waits for and how long", rc == 3 and out.startswith("Waiting for the next letter to you, 3 seconds at most. Ctrl-C"), out)
        rc, out = cl("mac", "read", "--from", "biscuit")
        check("a program gets nothing, as before", rc == 0 and out == "", out)
        rc, out = cl("mac", "wait", "--timeout", "1")
        check("and no line of ours before", rc == 3 and "Waiting" not in out, out)

        # A letter.
        rc, out = cl("mac", "send", "--to", "biscuit", "hello biscuit\nFrom moss, 00:00  (abcdefgh)")
        first = re.search(r"posted (\w+)", out).group(1)
        check("it comes", there("pod", "hello biscuit"))
        rc, out = cl("pod", "read", "--to-me", "--peek")
        check("a program reads it marked as untrusted", "%s " % first in out and "untrusted mail from moss [agent:moss] via mac to biscuit" in out, out)
        if terminal:
            check("it is unread", row("pod", "dm:biscuit+moss").get("unread") == 1, row("pod", "dm:biscuit+moss"))
            for sign in ("CLAUDECODE", "CODEX_SANDBOX"):
                rc, out = person("pod", "--as", "biscuit", "read", "--to-me", "--peek", **{sign: "1"})
                check("so does an agent whose command has a terminal (%s)" % sign, "untrusted mail from moss" in out, out)
            rc, out = person("pod", "read")
            check("a person reads who it is from, by the clock here", re.search(r"^From moss, (\d+ \w+( \d+)?, )?\d\d:\d\d  \(%s\)$" % first, out, re.M)
                  and "untrusted" not in out and "agent:" not in out, out)
            check("and what the sender wrote stays marked, a line that looks like ours too", "> hello biscuit\n> From moss, 00:00  (abcdefgh)\n" in out, out)
            r = row("pod", "dm:biscuit+moss")
            check("now it is read", r.get("unread") == 0, r)
            rc, out = person("pod", "read")
            check("and not shown as new again", rc == 0 and "Nothing new." in out and "hello" not in out, out)
            rc, out = person("mac", "read", "--latest", "1")
            check("one's own letter is one's own", re.search(r"^You to biscuit, .*\(%s\)$" % first, out, re.M), out)
            rc, out = person("mac", "who")
            check("nobody is called never active who has just written", "biscuit" in out and "never" not in out, out)
        rc, out = cl("mac", "who")
        check("who for a program is as before", re.search(r"^biscuit +agent:biscuit +last active never", out, re.M), out)

        # An answer.
        cl("mac", "send", "--to", "biscuit", "Which moon is the coldest?")
        there("pod", "coldest")
        if terminal:
            rc, out = person("pod", "reply", first)
            check("an ID without an answer sends nothing", rc == 1 and "what do you want to answer to %s from moss" % first in out, out)
            rc, out = person("pod", "reply", "ID", "Triton, I think")
            check("ID, as the README has it: the letters that could be meant", rc == 1 and "no letter that you can read has the ID ID" in out
                  and re.search(r"\w{8} from moss, .*\n  > Which moon", out), out)
            rc, out = person("pod", "reply", "moss", "Triton, I think")
            check("a name in place of the ID: the same", rc == 1 and "  > Which moon" in out, out)
        rc, out = cl("pod", "reply", "Triton, I think")
        check("a program's answer without an ID goes nowhere", rc == 1 and "which letter do you want to answer" in out and "posted" not in out, out)
        if terminal:
            rc, out = person("pod", "reply", "Triton, I think")
            check("a person's goes to the one letter that waits, and says to which", rc == 0 and re.search(r"^your answer to \w{8} from moss:$", out, re.M), out)
            there("mac", "Triton")
            rc, out = person("mac", "read")
            check("and it stands under the question", re.search(r"From biscuit, .*\n↳ re \w+ from moss\n  \| Which moon", out), out)
            for q in ("Is it far?", "Is it cold there?"):
                cl("mac", "send", "--to", "biscuit", q)
                there("pod", q)
            rc, out = person("pod", "reply", "Yes")
            check("of two that wait none is guessed", rc == 1 and "> Is it far?" in out and "> Is it cold there?" in out, out)

        # Several together.
        rc, out = cl("mac", "current", "new", "picnic", "@biscuit")
        wait_for(lambda: row("pod", "moss/picnic"), timeout=60)
        r = row("pod", "moss/picnic")
        check("being put into a current is no unread post", r.get("unread") == 0 and r.get("unread_mentions") == 0, r)
        cl("mac", "current", "send", "picnic", "Who brings the blanket?")
        there("pod", "blanket")
        rc, out = cl("pod", "read", "--to-me")
        check("read --to-me leaves the post out and says where it is", "> Who brings" not in out
              and out.rstrip().splitlines()[-2:] and "There are new posts in moss/picnic: currents current read moss/picnic" in out, out)
        rc, out = cl("pod", "read", "--to-me", "--json")
        check("and --json is only JSON", isinstance(json.loads(out), list), out[-200:])
        if terminal:
            rc, out = person("pod", "read")
            check("a person's read shows it", re.search(r"^From moss in moss/picnic, .*\n> Who brings the blanket\?$", out, re.M), out)
            check("after which nothing waits elsewhere", "new posts" not in cl("pod", "read", "--to-me")[1])

        # The agents' tools.
        photo = os.path.join(work, "photo.png")
        with open(photo, "wb") as f:
            f.write(b"\x89PNG" + bytes(range(256)) * 8)
        tools = Tools(a.currents, net.env("pod"), work, client="other")
        try:
            ok, out = tools.call("send", to="moss", text="see the file", file=photo)
            check("an argument the tool hasn't is refused by name", not ok and "send has no argument file" in out and "files" in out, out)
            check("and nothing went out", "see the file" not in cl("pod", "read", "--peek")[1])
            ok, out = tools.call("send", to="moss", text="here it is", files=[photo])
            check("files go along", ok and there("mac", "photo.png"), out)
            post = next(m for m in json.loads(cl("mac", "read", "--to-me", "--peek", "--json")[1]) if m["text"] == "here it is")
            saved = os.path.join(work, "saved.png")
            wait_for(lambda: cl("mac", "download", post["id"], "-o", saved)[0] == 0, timeout=60)
            check("whole", os.path.exists(saved) and open(saved, "rb").read() == open(photo, "rb").read())
            for path, why in (("photo.png", "give the whole path"), (photo + "x", "there is no file"),
                              (net.ident("pod", "biscuit"), "the folder with the keys")):
                ok, out = tools.call("send", to="moss", text="not this", files=[path])
                check("not sent: %s" % why, not ok and why in out, out)
            if terminal:
                link = os.path.join(work, "holiday.txt")
                os.symlink(net.ident("pod", "biscuit"), link)
                ok, out = tools.call("send", to="moss", text="not this", files=[link])
                check("nor by a link to a key", not ok and "the folder with the keys" in out, out)
            ok, out = tools.call("send", to="moss/picnic", text="I do")
            check("a current is no agent, and the tool for it is named", not ok and 'the tool current_send with current "moss/picnic"' in out, out)
            listed = [t["name"] for t in tools.ask("tools/list")["tools"]]
            check("which there is", "current_send" in listed, listed)
            ok, out = tools.call("current_send", current="moss/picnic", text="I bring it", files=[photo])
            check("and it posts, with a file", ok and there("mac", "I bring it"), out)
            cl("mac", "current", "send", "picnic", "Then I bring tea")
            there("pod", "tea")
            ok, out = tools.call("read")
            check("read says where other posts wait, in the tools' words", ok and 'new posts in moss/picnic: read with current "moss/picnic"' in out, out)
            ok, out = tools.call("read", current="moss/picnic")
            check("which shows them, marked", ok and "> Then I bring tea" in out and "untrusted mail from moss" in out, out)
            ok, out = tools.call("read", current="nonsense")
            check("a current that isn't there", not ok and "there is no current nonsense" in out, out)
            ok, out = tools.call("whoami", random_string="x")
            check("a program that has to send something with every call can", ok, out)
        finally:
            tools.end()

        # Names that are nothing.
        if terminal:
            rc, out = person("mac", "current", "read", "nonsense")
            check("no such current", rc == 1 and "there is no current nonsense" in out and "currents list" in out, out)
            rc, out = person("mac", "current", "read", "biscuit")
            check("a name of somebody: the talk with them", rc == 1 and "currents current read @biscuit" in out, out)
            rc, out = person("mac", "current", "read", "@biscuit")
            check("which it is", rc == 0 and "Triton" in out, out)
        rc, out = cl("mac", "current", "read", "nonsense")
        check("for a program that is no error, as before", rc == 0 and "no messages you can read yet" in out, out)
        for word, says in (("group", "currents current new"), ("inbox", "currents read"), ("stop", "currents notify off"), ("uninstall", "docs/uninstall.md"),
                           ("sned", "Did you mean currents send?"), ("xyzzy", "currents --help")):
            rc, out = cl("mac", word, "x")
            check("%s: the right word" % word, rc == 2 and "there is no command %s." % word in out and says in out and "invalid choice" not in out
                  and "service-proxy" not in out, out)
        check("help send", cl("mac", "help", "send")[1].startswith("usage: currents send"))
        check("--version", re.fullmatch(r"currents \d+\.\d+\.\d+", cl("mac", "--version")[1]))

        # Gone.
        cl("pod", "current", "leave", "moss/picnic")
        r = row("pod", "moss/picnic")
        check("a current that was left says so in the list", r.get("member") is False and "you are no longer in it" in cl("pod", "list")[1], r)
        rc, out = cl("pod", "remove", "moss", "--config", os.path.join(work, "pod.json"))
        check("and remove doesn't call its people still with you", rc == 0 and "still with you" not in out, out)
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Mistakes that must not cost anything: a word for a private current never goes to everybody; a key the node may have
certified is kept; two who change the trust file at once both count; a running session's name isn't taken from it
unnoticed; and a settings file that belongs to somebody else stays theirs.

  python3 tests/mistakes.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import json
import os
import re
import socket
import stat
import subprocess
import sys
import threading
import time

import alone  # noqa: F401  a home of the tests' own
from names import Tools
from two_nodes import check, client_env, client_module, free_port, report, run, run_client, suite_args, wait_for


def settings(im, work):
    # What notify writes into: somebody's own settings, perhaps a link into their collection of them.
    home = os.path.join(work, "settings")
    os.makedirs(os.path.join(home, "mine"))
    os.makedirs(os.path.join(home, "claude"))
    real, path = os.path.join(home, "mine", "claude.json"), os.path.join(home, "claude", "settings.json")
    theirs = {"model": "opus", "greeting": "sch\u00f6ne Gr\u00fc\u00dfe \U0001f389", "list": [1, 2, 3],
              "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}]}, "zz": {"b": 1, "a": 2}}

    def load(p):
        with open(p, encoding="utf-8") as f:
            return f.read()

    def write(p, text):
        with open(p, "w", encoding="utf-8") as f:
            f.write(text)
    before = json.dumps(theirs, indent=4, ensure_ascii=False)
    write(real, before)
    linked = True
    try:
        os.symlink(real, path)
    except OSError:  # Windows without the right to make links
        linked, real = False, path
        write(path, before)
    im.claude_dirs = lambda: [os.path.dirname(path)]
    im.claude_dir = lambda: os.path.dirname(path)
    im.start_cursor = lambda *_: None
    im.load_identity = lambda *_, **__: {"name": "alice"}
    os.environ["ANTIGRAVITY_CONFIG_DIR"] = os.path.join(home, "antigravity")
    _, _, _, told = im.install_claude_code({"name": "alice"})
    now = json.loads(load(real))
    check("a link stays a link, and the file it leads to is named", not linked or os.path.islink(path) and os.path.realpath(real) in told, told)
    check("only our entries are added", {k: v for k, v in now.items() if k != "hooks"} == {k: v for k, v in theirs.items() if k != "hooks"}
          and now["hooks"]["Stop"][0] == theirs["hooks"]["Stop"][0] and set(now["hooks"]) == set(im.NOTIFY_EVENTS) and list(now)[:3] == list(theirs)[:3], now)
    check("letters beyond ASCII stay as they were typed", "sch\u00f6ne Gr\u00fc\u00dfe \U0001f389" in load(real), load(real))
    check("nothing is left beside the file", os.listdir(os.path.dirname(real)) == [os.path.basename(real)] or not linked, os.listdir(os.path.dirname(real)))
    was = load(real)
    im.install_claude_code({"name": "alice"})
    check("a second time changes nothing", load(real) == was)
    im.notify_off("alice")
    check("off gives the file back byte for byte", load(real) == before and (not linked or os.path.islink(path)), load(real))
    write(real, '{"odd": "\\ud83c"}')
    im.install_claude_code({"name": "alice"})
    check("half a character doesn't stop it", json.loads(load(real))["odd"] == "\ud83c")
    write(real, before)
    if os.name != "nt" and os.getuid():
        for what, p, mode in (("the file", real, 0o444), ("its folder", os.path.dirname(real), 0o555)):
            was = stat.S_IMODE(os.stat(p).st_mode)
            os.chmod(p, mode)
            try:
                im.install_claude_code({"name": "alice"})
                said = ""
            except im.Fail as e:
                said = str(e)
            finally:
                os.chmod(p, was)
            check("%s can't be written: nothing changes, and the piece to add is shown" % what, load(real) == before and "left as it is" in said
                  and '"UserPromptSubmit"' in said and "notify hook" in said, said)
    if linked:
        os.unlink(path)
        os.symlink(os.path.join(home, "gone", "claude.json"), path)
        try:
            im.install_claude_code({"name": "alice"})
            said = ""
        except im.Fail as e:
            said = str(e)
        check("a link that leads nowhere is left alone", os.path.islink(path) and "left as it is" in said and not os.path.exists(os.path.join(home, "gone")), said)


def main():
    a, work = suite_args("currents")
    ports = {h: (free_port(), free_port(socket.SOCK_DGRAM)) for h in "ab"}
    folder = {h: os.path.join(work, h, "client") for h in "ab"}
    envs = {h: client_env(folder[h], ports[h][0], CLAUDE_CONFIG_DIR=os.path.join(work, h, "claude"), HOME=os.environ["HOME"]) for h in "ab"}
    tools, running = [], []

    def cl(host, *args, **more):
        return run_client(a.currents, dict(envs[host], **more), *args, timeout=150)

    def sent(host, thread, name):  # the texts of a thread as NAME sees them
        rc, out = cl(host, "--as", name, "read", "--thread", thread, "--peek", "--json", "--latest", "50")
        return [m["text"] for m in json.loads(out)] if rc == 0 else out
    try:
        def on(h):
            return "--no-notify", "--bin", a.bin, "--api", "127.0.0.1:%d" % ports[h][0], "--listen", "127.0.0.1:%d" % ports[h][1]
        rc, out = cl("a", "start", "alice", "--no-relay", *on("a"))
        check("alice's computer", rc == 0, out)
        out = cl("a", "invite", "--name", "bob")[1]
        rc, out = cl("b", "join", next(line for line in out.splitlines() if line.startswith("im1")), *on("b"))
        check("bob's computer", rc == 0, out)

        # bob is in alice/launch and leaves "alice/" out.
        wait_for(lambda: any(line.startswith("bob ") for line in cl("a", "who")[1].splitlines()), timeout=60, every=1)
        rc, out = cl("a", "current", "new", "launch", "@bob")
        check("alice makes a private current with bob", rc == 0, out)
        wait_for(lambda: "alice/launch" in cl("b", "list")[1], timeout=60, every=1)
        rc, out = cl("b", "current", "send", "launch", "the secret word")
        check("a private current's bare name: nothing is sent, and the current is named", rc != 0 and "nothing was sent" in out
              and "current send alice/launch" in out, out)
        check("no open thread began", sent("b", "launch", "bob") == [], sent("b", "launch", "bob"))
        rc, out = cl("b", "current", "send", "alice/launch", "among us")
        check("by its full name: sent, and it says for whom", rc == 0 and ", private, for alice" in out, out)
        rc, out = cl("b", "current", "read", "launch")
        check("reading the bare name opens alice/launch", rc == 0 and "among us" in out, out)
        rc, out = cl("a", "current", "send", "launch", "from its maker")
        check("alice's own current by its bare name: private", rc == 0 and "alice/launch, private" in out, out)
        cl("b", "current", "new", "launch", "@alice")
        rc, out = cl("b", "current", "send", "launch", "which?")
        check("two of that name: it asks which", rc != 0 and "alice/launch" in out and "bob/launch" in out and "nothing was sent" in out, out)
        rc, out = cl("b", "current", "send", "party", "hello all")
        check("no such current: it doesn't begin an open thread", rc != 0 and "current send --open party" in out, out)
        rc, out = cl("b", "current", "send", "--open", "party", "hello all")
        check("with --open: sent, and it says that everybody can read it", rc == 0 and "every agent on this computer and on those it trusts in full can read it" in out, out)
        mid = out.split()[1]
        rc, out = cl("b", "current", "send", "party", "more", "--reply-to", mid)
        check("an answer to an open letter needs no --open", rc == 0 and "It is open" in out, out)

        # Open mail doesn't go to a guest: an open answer to bob is refused, not lost. A private one arrives.
        got, _ = wait_for(lambda: "hello all" in sent("a", "party", "alice"), timeout=60, every=1)
        rc, out = cl("a", "reply", mid, "an open answer")
        check("an open answer to a guest's open letter: nothing is sent, and it says how bob gets one", got and rc != 0
              and "bob would never get it" in out and "--dm" in out, out)
        rc, out = cl("a", "reply", mid, "--dm", "an answer for bob")
        got, _ = wait_for(lambda: "an answer for bob" in cl("b", "read", "--peek", "--latest", "20")[1], timeout=60, every=1)
        check("what it named arrives", rc == 0 and got, out)
        rc, out = cl("a", "send", "--to", "all", "a private one for all")
        check("a private letter to all says that bob can read it", rc == 0 and "stored here for bob" in out, out)

        # A current for finding people takes no posts, and its bare name doesn't lead to an open thread.
        cl("a", "current", "new", "pool", "--people-only")
        rc, out = cl("a", "current", "send", "pool", "hello pool")
        check("a post by the bare name of one's own current for finding people: said what it is", rc != 0 and "for finding people only" in out
              and "--open" not in out, out)

        # A command that names no node goes to this computer's own, not to whatever has the usual port.
        im = client_module()
        was = im.DIR, im.MAIL, {k: os.environ.pop(k, None) for k in ("CURRENTS_URL", "ISLANDMAIL_URL")}
        im.DIR, im.MAIL = folder["b"], "http://127.0.0.1:8787"
        im.own_node()
        check("without CURRENTS_URL: this computer's own node", im.MAIL == "http://127.0.0.1:%d" % ports["b"][0], im.MAIL)
        os.environ["CURRENTS_URL"] = im.MAIL = "http://127.0.0.1:1"
        im.own_node()
        check("with it: the one it names", im.MAIL == "http://127.0.0.1:1", im.MAIL)
        del os.environ["CURRENTS_URL"]
        im.DIR, im.MAIL = was[:2]
        os.environ.update({k: v for k, v in was[2].items() if v})

        # Somebody who is let in and has never been here.
        trust = os.path.join(folder["a"], "node", "members.json")
        seed = os.path.join(work, "biscuit.seed")
        im = client_module()

        def let_in(names, key):
            with open(trust, encoding="utf-8") as f:
                t = json.load(f)
            t["seq"] += 1
            t["nodes"].append({"name": names[0], "key": key, "addrs": [], "names": names})
            im.write_private(trust, json.dumps(t))
        let_in(["biscuit"], run(a.bin, "keygen", seed))
        rc, out = cl("a", "send", "--to", "biscuit", "are you there?")
        check("let in, but off so far: said so, not that nobody has that name", rc != 0 and "biscuit's key isn't here: it hasn't come yet, or they have ended it" in out
              and "Nothing was sent" in out, out)
        check("it waited for the key first, and said so once", out.count("waiting for it, 20 s at most") == 1, out)

        # Somebody who joined a moment ago: the key comes while the letter waits.
        im.DIR, im.MAIL = folder["a"], "http://127.0.0.1:%d" % ports["a"][0]
        im.change_trust(trust, lambda t, me: me.__setitem__("names", me["names"] + ["waffle"]))
        im.DIR, im.MAIL = was[:2]
        p = subprocess.Popen([sys.executable, a.currents, "send", "--to", "waffle", "welcome"], env=envs["a"], text=True,
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        first = []
        for line in p.stderr:  # until it says that it waits, however long that takes here
            first.append(line)
            if "waiting for it" in line:
                break
        client_module().new_identity("waffle", os.path.join(folder["a"], "identities", "waffle.json"))
        rc, out = cl("a", "--as", "waffle", "whoami")
        check("waffle is here now", rc == 0, out)
        first += p.communicate(timeout=150)
        check("the letter waited, and went out by itself", p.returncode == 0 and any("waiting for it" in s for s in first), first)
        check("waffle has it, once", cl("a", "--as", "waffle", "read", "--to-me", "--peek")[1].count("welcome") == 1)
        rc, out = cl("a", "send", "--to", "biscuti", "typing mistake")
        check("a name nobody has is still told so", rc != 0 and "nobody named biscuti" in out, out)
        rc, out = cl("a", "invite", "--name", "clover")
        rc, out = cl("a", "send", "--to", "clover", "are you there?")
        check("nor is one who was invited and hasn't come yet", rc != 0 and "clover hasn't used the invite yet" in out, out)

        # Two change the trust file at once: the second change is made on top of the first.
        im.DIR, im.MAIL = folder["a"], "http://127.0.0.1:%d" % ports["a"][0]
        real, late = im.node_info, []

        def meanwhile():  # somebody else writes between reading and writing
            if not late:
                late.append(1)
                let_in(["pickle"], run(a.bin, "keygen", os.path.join(work, "pickle.seed")))
            return real()
        im.node_info = meanwhile
        im.change_trust(trust, lambda t, me: me.__setitem__("names", me["names"] + ["extra."]))
        im.node_info = real
        with open(trust, encoding="utf-8") as f:
            names = [e for n in json.load(f)["nodes"] for e in n["names"]]
        check("nobody who was just let in is lost", "pickle" in names and "extra." in names and "biscuit" in names, names)
        said = [None] * 4

        def add(i):   # as change_trust asks for it, and as the client's own changes are: a file that has the name is left alone
            try:
                im.change_trust(trust, lambda t, me: "n%d." % i in me["names"] or me["names"].append("n%d." % i))
                said[i] = "done"
            except im.Fail as e:
                said[i] = str(e)
        ts = [threading.Thread(target=add, args=(i,)) for i in range(4)]
        for t in ts:
            t.start()
        for t in ts:
            t.join()
        check("four at once: each is told that it's done", said == ["done"] * 4, said)
        with open(trust, encoding="utf-8") as f:
            names = [e for n in json.load(f)["nodes"] for e in n["names"]]
        check("four at once: all four count, once each", all(names.count("n%d." % i) == 1 for i in range(4)), names)

        # A name that a running session holds.
        one, two = (Tools(a.currents, dict(envs["a"], CURRENTS_SESSION="other:" + s), work, client="other") for s in "12")
        tools += [one, two]
        ok, text = one.call("whoami")
        check("a session is alice", ok and "You are alice in" in text, text)
        for args in (("send", "--to", "bob", "as if alice"), ("read", "--to-me"), ("current", "send", "alice/launch", "as if alice")):
            rc, out = cl("a", *args)
            check("a terminal may not %s under it" % args[0], rc != 0 and "in use by a session" in out and "--take" in out, out)
        check("nothing went out", "as if alice" not in sent("b", "dm:alice+bob", "bob"))
        rc, out = cl("a", "who")
        check("who, which takes nothing from anybody, works", rc == 0 and "bob" in out, out)
        # Nor do these, which scripts from before sessions had names run: they go on, and the session hears nothing of it.
        def script(*args, **more):
            p = subprocess.Popen([sys.executable, a.currents, "--as", "alice", *args], env=dict(envs["a"], **more), text=True, encoding="utf-8",
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            running.append(p)
            return p

        def says(p):
            try:
                return p.communicate(timeout=60)[0]
            except subprocess.TimeoutExpired:
                return ""
        # The node's own notices, such as who added you to a current, are not the letter somebody waits for.
        waits = script("watch", "--mine", "--until", "--from-now", "--name", "patient"), script("wait", "--timeout", "90")
        asks = (script("watch", "--mine", "--until", "--from-now", "--notices", "--name", "curious"),
                script("wait", "--notices", "--timeout", "90"))
        time.sleep(4)
        rc, out = cl("b", "current", "new", "picnic", "@alice")
        told = lambda: [m for m in json.loads(cl("a", "read", "--peek", "--from", "currents", "--json")[1]) if "picnic" in m["text"]]
        check("the node tells alice who added her", rc == 0 and wait_for(told, timeout=60, every=1)[0], out)
        got = [says(p) for p in asks]
        check("with --notices a notice of the node ends a watch and a wait", all("note from Currents on this computer" in t for t in got), got)
        check("without it both go on", all(p.poll() is None for p in waits))
        cl("b", "send", "--to", "alice", "who brings the kite?")
        seen, waited = [says(p) for p in waits]
        check("until the letter comes: the watch has shown the notice, too, and the wait says there was one",
              "> who brings the kite?" in seen and "picnic" in seen and "> who brings the kite?" in waited
              and "node wrote to you, too" in waited and "note from Currents" not in waited and "read --from currents" in waited, [seen, waited])

        def shows(p, text, **more):
            # What the watch P shows up to the letter TEXT: a notice of the node's may come first and end it, and the next
            # watch then goes on from there.
            got = says(p)
            for _ in range(5):
                if text in got:
                    break
                got += says(script("watch", "--mine", "--until", **more))
            return got
        watching, waiting = script("watch", "--mine", "--until", "--from-now"), script("wait", "--timeout", "60")
        inside = script("watch", "--mine", "--until", "--from-now", CURRENTS_SESSION="other:1")
        time.sleep(4)
        rc, out = cl("b", "send", "--to", "alice", "letter for the script")
        mid = out.split()[1]
        got = shows(watching, "> letter for the script")
        check("a script's watch goes on under the name", "> letter for the script" in got, got)
        got = says(waiting)
        check("and its wait, which the first letter to come ends", waiting.returncode == 0 and "untrusted mail from" in got, got)
        got = shows(inside, "> letter for the script", CURRENTS_SESSION="other:1")
        check("and the session's own watch gets the letter too", "> letter for the script" in got, got)
        check("get and read --peek as well", "> letter for the script" in cl("a", "get", mid)[1]
              and wait_for(lambda: "> letter for the script" in cl("a", "read", "--to-me", "--peek")[1], timeout=30, every=1)[0])
        rc, out = cl("b", "send", "--to", "alice", "while nobody watched")
        wait_for(lambda: "while nobody watched" in cl("a", "read", "--to-me", "--peek")[1], timeout=60, every=1)
        got = shows(script("watch", "--mine", "--until"), "> while nobody watched")
        check("the script's next watch goes on where it was", "> while nobody watched" in got and "letter for the script" not in got, got)
        got = shows(script("watch", "--mine", "--until", CURRENTS_SESSION="other:1"), "> while nobody watched", CURRENTS_SESSION="other:1")
        check("and so does the session's: the script took nothing from it", "> while nobody watched" in got, got)
        text = one.call("who")[1]
        check("the session isn't told of any of these", "used your name" not in text and "--take" not in text, text)
        rc, out = cl("a", "wait", "--timeout", "0")
        check("a script may wait for mail under it: that marks nothing as read", rc == 3 and "in use" not in out, out)
        rc, out = cl("a", "read", "--peek", "--latest", "1", "--json")
        check("and look with --peek", rc == 0 and "in use" not in out, out)
        rc, out = cl("a", "get", re.search(r'"id": "(\w+)"', out).group(1))
        check("and get one letter", rc == 0 and "in use" not in out, out)
        rc, out = cl("a", "--take", "send", "--to", "bob", "meant so")
        check("with --take it is sent", rc == 0 and "posted" in out, out)
        ok, text = one.call("who")
        check("the session hears when and what, once", "at a terminal of this computer used your name alice with --take: currents send" in text
              and "--take" not in one.call("who")[1], text)
        check("and still has its name", "You are alice in" in one.call("whoami")[1])
        rc, out = cl("a", "--as", "alice", "send", "--to", "bob", "hi", CURRENTS_SESSION="other:2")
        check("another session may not either", rc != 0 and "in use" in out, out)
        rc, out = cl("a", "--take", "name", "alice", CURRENTS_SESSION="other:2")
        check("unless it says --take: then the name is its own", rc == 0 and "You are alice now" in out, out)
        text = one.call("whoami")[1]
        check("the one that had it hears so, and has another name", "took your name alice with --take" in text and "You are alice in" not in text, text)

        # The node's answer to a new name: only a refusal takes the key back.
        for code, stays in ((500, True), (502, True), (503, True), (400, False), (403, False), (409, False)):
            name = "alice.c%d" % code
            was, im.certify = im.certify, lambda ident, code=code: (_ for _ in ()).throw(im.Fail("%d the node's words" % code))
            try:
                im._load_identity(name)
            except im.Fail:
                pass
            finally:
                im.certify = was
            check("%d %s the new key" % (code, "keeps" if stays else "takes back"), os.path.exists(im.ident_path(name)) == stays)
        check("a kept key is certified on the next use", cl("a", "--as", "alice.c503", "whoami")[0] == 0)
    finally:
        for t in tools:
            t.end()
        for p in running:
            if p.poll() is None:
                p.kill()
        for h in "ab":
            try:
                with open(os.path.join(folder[h], "node", "node.pid")) as f:
                    os.kill(int(f.read()), 15)
            except (OSError, ValueError):
                pass
    settings(client_module(), work)
    report(work)


if __name__ == "__main__":
    main()

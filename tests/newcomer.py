#!/usr/bin/env python3
"""Somebody who has never seen Currents, at a terminal: what is empty says so, what is new is shown wherever it stands, a wrong word
names the right one, and a letter is easy to read. Every form marks a letter as untrusted, since
an agent may have a terminal too, and the tools drop nothing in silence. Real nodes and the real client; the person's commands run in a terminal of their own.

  python3 tests/newcomer.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import alone  # noqa: F401 - first: a home folder of its own
import argparse
import contextlib
import io
import json
import os
import re
import signal
import socket
import subprocess
import sys
import threading
import time
import urllib.parse

from names import Tools
from two_nodes import Network, check, client_module, free_port, report, suite_args, wait_for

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


def no_node():
    # The client as a module for checks against a stand-in: whatever isn't stood in for meets a closed port, never the node that somebody
    # really has on this computer at the usual address.
    im = client_module()
    im.MAIL, im.node_key = "http://127.0.0.1:%d" % free_port(), lambda: "ed25519:stand-in"
    return im


def pages():
    # `read` against a stand-in for the node: a whole page of membership notices, and pages cut short.
    im, asked, marked = no_node(), [], []
    ident = {"name": "biscuit"}

    def m(seq, kind="post", who="moss"):
        return {"id": "id%06d" % seq, "seq": seq, "ts": "2026-12-26T10:00:00.000Z", "from": who, "sub": "agent:" + who, "host": "mac", "to": "biscuit", "thread": "moss/picnic",
                "current": "moss/picnic", "mode": "private", "kind": kind, "text": "post %d" % seq, "mentions": []}
    rows = [m(i, "event") for i in range(1, 121)] + [m(121)] + [m(122, who="biscuit")] + [m(i) for i in range(123, 190)]

    def api(who, method, path, body=None, **kw):
        asked.append(path)
        if path.startswith("/api/questions"):
            return {"n": 1, "letters": [{"id": "id000121", "from": "moss"}]}
        q = {k: v[0] for k, v in urllib.parse.parse_qs(path.partition("?")[2]).items()}
        return {"messages": [x for x in rows if x["seq"] > int(q["after"])][:min(20, int(q["limit"]))]}  # the node gives fewer when they are long

    def current_api(who, method, what, body=None, key=None, **kw):
        if method == "POST":
            marked.append(body["seq"])
            return {}
        upto = max(marked, default=0)
        return [{"id": "moss/picnic", "kind": "private", "member": True, "read_upto": upto,
                 "unread": sum(1 for x in rows if x["seq"] > upto and x["kind"] == "post" and x["from"] == "moss")}]
    im.api, im.current_api = api, current_api

    def read():
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            im.read_new(ident)
        return out.getvalue()
    one = read()
    check("behind 120 membership notices the posts are found, those of a page cut short too", "> post 121\n" in one and one.count("> post ") >= 50 and "There is more" in one, one[-600:])
    check("what waits for an answer is asked for once", sum(p.startswith("/api/questions") for p in asked) == 1 and one.count("waits for your answer") == 1, asked)
    two = read()
    check("the rest comes with the next read, nothing twice and nothing left out", one.count("> post ") + two.count("> post ") == 68 and "> post 189\n" in two and "There is more" not in two, two[-600:])
    check("then nothing is new", read().startswith("Nothing new to you."))

    # A letter that only bears a current's name stands beside the current (nodes up to 0.5.2 sent such ones). Shown, it is read, and the
    # current's own post isn't.
    letter = {k: v for k, v in m(300, "mail").items() if k != "current"}
    im.current_api = lambda who, method, what, body=None, key=None, **kw: marked.append((body["current"], body["seq"])) if method == "POST" else [
        {"id": k, "kind": "private", "member": True, "read_upto": 189, "unread": 1} for k in ("moss/picnic", "mail:moss/picnic")]
    del marked[:]
    left = im.mark_shown(ident, [letter])
    check("a letter beside a current is read once shown, and the current is not", marked == [("mail:moss/picnic", 300)] and list(left) == ["moss/picnic"], (marked, left))


def short_answers():
    # "ok" to the one letter that waits, on a computer where a letter's ID begins with ok.
    im, asked, sent = no_node(), [], []

    def message(ident, mid):
        asked.append(mid)
        if "okra2345".startswith(mid) or mid == "waits234":
            return {"id": "okra2345" if mid != "waits234" else mid, "from": "moss", "thread": "dm:biscuit+moss", "current": "dm:biscuit+moss", "env": "e", "mode": "private", "to": "biscuit"}
        raise im.Fail("404 no message")
    im.message, im.load_identity, im.for_a_person = message, lambda *a, **k: {"name": "biscuit"}, lambda: True
    im.questions = lambda *a, **k: {"n": 1, "letters": [{"id": "waits234", "from": "moss"}]}
    im.last_letters, im.current_post = lambda *a: "", lambda ident, current, text, *a, **k: sent.append(text)

    def reply(*words):
        words = list(words) + [None] * (2 - len(words))
        del asked[:]
        try:
            with contextlib.redirect_stdout(io.StringIO()):
                im.cmd_reply(argparse.Namespace(as_=None, id=words[0], text=words[1], dm=False, open=False, file=None))
        except im.Fail as e:
            return str(e)
    check("ok is an answer, not the ID that begins so", reply("ok") is None and sent == ["ok"] and asked == ["waits234"], (sent, asked))
    check("an ID alone is no answer", "what do you want to answer to okra2345" in (reply("okra") or "") and sent == ["ok"], sent)
    check("before a text ok is an ID as ever, asked for once", reply("ok", "agreed") is None and sent == ["ok", "agreed"] and asked == ["ok"], (sent, asked))


def pasted():
    # The invite as it comes out of a mail program, and what is none.
    im, line = client_module(), "im1" + "aZ9" * 60
    for text in (line, "\u2018%s\u2019" % line, " %s\n%s " % (line[:70], line[70:]), "curl -fsSL https://x.example/join.sh | bash -s -- '%s'" % line):
        check("the invite is found in %.24r" % text, im.whole_invite(text) == line)
    for text, says in (("im1...", "currents start NAME"), ("imr1abcim1", "currents accept"), ("hello", "begins with im1")):
        try:
            said = im.whole_invite(text)
        except im.BadInvite as e:
            said = str(e)
        check("%s is no invite, and what to do is said" % text, says in said, said)


def changed_network(work):
    # The join after it is signed for the new network, also when the node is back so fast that no connection was refused.
    im, folder = client_module(), os.path.join(work, "changed", "node")
    os.makedirs(folder)
    config, kept = os.path.join(folder, "config.json"), (im.MAIL, im.restart_node, im.identities_here)
    for name, what in (("config.json", {"data_dir": "data", "members_file": "members.json", "node_key_file": "node.key", "api_listen": "127.0.0.1:9"}),
                       ("members.json", {"v": 1, "network": "old", "seq": 1, "members": [], "nodes": [{"name": "wren", "key": "ed25519:x", "addrs": [], "names": ["wren"]}]})):
        with open(os.path.join(folder, name), "w") as f:
            json.dump(what, f)
    try:
        im.MAIL, im.restart_node, im.identities_here = "http://127.0.0.1:9", lambda a, config: None, lambda: []
        im._node_info[im.MAIL] = {"network": "old"}
        im.change_network(config, {"network": "new", "names": ["wren"], "relay": []}, argparse.Namespace(bin=None))
        check("what the node said of its old network is forgotten with it", im.MAIL not in im._node_info and im.network_at(config) == "new", im._node_info)
        # And what it goes on in is part of the network: --put-aside, `forget` and the next try take it along.
        for d in ("data", "data-2"):
            os.makedirs(os.path.join(folder, d), exist_ok=True)
        im.set_aside(config)
        left = [n for n in os.listdir(folder) if n.startswith(("data", "members", "config"))]
        check("its new folder of mail goes along when it is put aside", not left, left)
    finally:
        im._node_info.clear()
        im.MAIL, im.restart_node, im.identities_here = kept


def two_joins(a, work):
    # Two agents on one computer, each with an invite into another network, join at once or shortly after each other. One gets in and
    # stays in; the other hears why not. On a computer with an unused network of its own, and on one with nothing yet.
    urls, home = {}, lambda who: os.path.join(work, "2j-" + who)

    def cl(who, *args):
        fresh = ("--no-notify", "--no-autostart", "--bin", a.bin, "--api", urls[who], "--listen", "127.0.0.1:%d" % free_port(socket.SOCK_DGRAM)) \
            if args[0] in ("start", "join") else ()
        os.makedirs(home(who), exist_ok=True)
        p = subprocess.run([sys.executable, a.currents, *args, *fresh], cwd=work, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=200, env=dict(
            {k: v for k, v in os.environ.items() if not k.startswith(("CURRENTS_", "ISLANDMAIL_"))}, HOME=home(who), USERPROFILE=home(who),
            CURRENTS_DIR=os.path.join(home(who), "c"), CURRENTS_URL="http://" + urls[who]))
        return p.returncode, p.stdout + p.stderr
    im = client_module()
    try:
        for host in ("kite", "heron"):
            urls[host] = "127.0.0.1:%d" % free_port()
            cl(host, "start", host, "--no-relay")
        for own in (True, False):
            for apart in (0, 0.2, 0.4, 0.7):
                who = "dove%d%d" % (own, apart * 10)
                urls[who] = "127.0.0.1:%d" % free_port()
                if own:
                    cl(who, "start", who, "--no-relay")
                names = {"kite": who + "k", "heron": who + "h"}
                invites = {h: re.search(r"^im1\w{50,}", cl(h, "invite", names[h])[1], re.M)[0] for h in names}
                got = {}

                def join(host, wait):
                    time.sleep(wait)
                    got[host] = cl(who, "join", invites[host])
                threads = [threading.Thread(target=join, args=x) for x in (("kite", 0), ("heron", apart))]
                [t.start() for t in threads]
                [t.join() for t in threads]
                what = "%s, two joins %.1f s apart" % ("an unused network of its own" if own else "nothing yet", apart)
                in_, out = [h for h in got if got[h][0] == 0], [h for h in got if got[h][0]]
                check(what + ": one gets in, the other hears that the computer is in another network", len(in_) == 1 and "joined as" in got[in_[0]][1]
                      and "another network" in got[out[0]][1], str({h: (rc, said[-250:]) for h, (rc, said) in got.items()}))
                for host in in_:
                    there = im.network_at(os.path.join(home(who), "c", "node", "config.json")), im.network_at(os.path.join(home(host), "c", "node", "config.json"))
                    rc, said = cl(who, "--as", names[host], "send", "--to", host, "hello")
                    check("and who was told so is in, and stays in (%s)" % host, there[0] == there[1] and rc == 0 and "posted" in said, "%s %s" % (there, said[-250:]))
    finally:
        for who in urls:
            try:
                with open(os.path.join(home(who), "c", "node", "node.pid")) as f:
                    os.kill(int(f.read()), signal.SIGTERM)
            except (OSError, ValueError):
                pass


def two_networks(a, work):
    # wren started a network of their own, nobody came, and then an invite comes from moss, who has one, too. And an invite that is used up.
    urls, home = {}, lambda who: os.path.join(work, "2n-" + who)

    def cl(who, *args, **env):
        urls.setdefault(who, "127.0.0.1:%d" % free_port())
        fresh = ("--no-notify", "--no-autostart", "--bin", a.bin, "--api", urls[who], "--listen", "127.0.0.1:%d" % free_port(socket.SOCK_DGRAM)) \
            if args[0] in ("start", "join") else ()
        os.makedirs(home(who), exist_ok=True)
        p = subprocess.run([sys.executable, a.currents, *args, *fresh], cwd=work, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=120, env=dict(
            {k: v for k, v in os.environ.items() if not k.startswith(("CURRENTS_", "ISLANDMAIL_"))}, HOME=home(who), USERPROFILE=home(who),
            CURRENTS_DIR=os.path.join(home(who), "c"), CURRENTS_URL="http://" + urls[who]))
        return p.returncode, p.stdout + p.stderr

    def invite(name):
        return re.search(r"^im1\w{50,}", cl("moss2", "invite", name)[1], re.M)[0]
    try:
        cl("moss2", "start", "moss2", "--no-relay")
        cl("wren", "start", "wren", "--no-relay")
        first = invite("wren")
        rc, out = cl("wren", "join", first)
        check("an unused network of one's own gives way to an invite", rc == 0 and "joined as wren" in out and "network of its own" in out, out)
        rc, out = cl("wren", "send", "--to", "moss2", "hello")
        check("and the first letter goes", rc == 0 and "posted" in out, out)
        rc, out = cl("rook", "join", first)
        check("an invite that is used up: the reason, then where to look", rc == 1 and "already used" in out and "currents check" in out.partition("already used")[2], out)
        rc, out = cl("rook", "read")
        check("and no mail or key is made out of it", rc == 1 and "nobody has let this computer in" in out and not os.path.exists(os.path.join(home("rook"), "c", "identities", "wren.json")), out)
        cl("ash", "start", "ash", "--no-relay")
        cl("ash", "current", "new", "party")
        cl("ash", "current", "send", "party", "mine")
        rc, out = cl("ash", "join", invite("ash"))
        check("a network that is in use stays, and what to do is said", rc == 1 and "currents invite --name" in out and "party" in cl("ash", "list")[1], out)
    finally:
        for who in urls:
            try:
                with open(os.path.join(home(who), "c", "node", "node.pid")) as f:
                    os.kill(int(f.read()), signal.SIGTERM)
            except (OSError, ValueError):
                pass


def word_for_a_name(a, work):
    # NAME and its like, copied from a hint or a page as they stand: nobody is called that for good. Who is already stays so.
    with open(a.currents, encoding="utf-8") as f:
        client = f.read()
    words = re.search(r"^STANDS_FOR_A_NAME = (\(.*\))$", client, re.M)
    known = re.findall(r'"([A-Z-]+)"', words[1]) if words else []
    before = os.path.join(work, "takes-any-name.py")  # as the client was: takes these words for names
    with open(before, "w", encoding="utf-8") as f:
        f.write(client.replace(words[0], "STANDS_FOR_A_NAME = ()") if words else client)
    texts, root = [client], os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    for path in ("README.md", "join.sh", "docs/invite.md", "docs/node.md", "docs/set-up-your-agent.md", "docs/harnesses.md"):
        with open(os.path.join(root, *path.split("/")), encoding="utf-8") as f:
            texts.append(f.read())
    used = set(re.findall(r"(?:currents start|--start|invite --name|invite\(\")[ ]?([A-Z][A-Z-]+)\b", "\n".join(texts)))
    check("every word that stands for a name in our hints is known as one", used and used <= set(known), sorted(used - set(known)))

    urls, home = {}, lambda who: os.path.join(work, "wn-" + who)

    def cl(who, *args, client=a.currents, **env):
        urls.setdefault(who, "127.0.0.1:%d" % free_port())
        fresh = ("--no-notify", "--no-autostart", "--bin", a.bin, "--api", urls[who], "--listen", "127.0.0.1:%d" % free_port(socket.SOCK_DGRAM)) \
            if args[0] in ("start", "join") else ()
        os.makedirs(home(who), exist_ok=True)
        p = subprocess.run([sys.executable, client, *args, *fresh], cwd=work, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=120, env=dict(
            {k: v for k, v in os.environ.items() if not k.startswith(("CURRENTS_", "ISLANDMAIL_"))}, HOME=home(who), USERPROFILE=home(who),
            CURRENTS_DIR=os.path.join(home(who), "c"), CURRENTS_URL="http://" + urls[who], **env))
        return p.returncode, p.stdout + p.stderr
    nothing = lambda who: not os.path.exists(os.path.join(home(who), "c", "node")) and not os.path.exists(os.path.join(home(who), "c", "identities"))
    try:
        for word in ("NAME", "YOUR-NAME"):
            rc, out = cl("new", "start", word, "--no-relay")
            check("start %s: it is no name, and an example" % word, rc == 1 and word + " stands for" in out and "currents start moss" in out and nothing("new"), out)
        rc, out = cl("new", "start", "YOUR-NAME", "--no-relay", CURRENTS_JOIN_SH="2")
        check("the same from the installer, in its own words", rc == 1 and "--start moss" in out and "currents start" not in out, out)
        rc, out = cl("new", "start", "moss", "--no-relay")
        check("and the example works", rc == 0, out)
        for args in (("NAME",), ("--name", "THEIR-NAME"), ("--name", "WHO"), ("--name", "biscuit,YOUR-AGENT")):
            rc, out = cl("new", "invite", *args)
            check("invite %s: it is no name, and an example" % " ".join(args), rc == 1 and "stands for" in out and "currents invite --name biscuit" in out
                  and "im1" not in out, out)
        rows, table = os.path.join(work, "wn-names.txt"), os.path.join(work, "wn-invites.csv")
        with open(rows, "w") as f:
            f.write("rook\nNAME\n")
        rc, out = cl("new", "invite", "--each", rows, "--to", table)
        check("a list with such a line: which line, and no invites", rc == 1 and "line 2: NAME stands for" in out and not os.path.exists(table), out)
        check("nobody was invited by all that", not cl("new", "invite", "list")[1].strip())
        rc, out = cl("new", "invite", "--name", "biscuit")
        check("and the example works, too", rc == 0 and "im1" in out, out)
        line = re.search(r"^im1\w{50,}", cl("new", "invite", "NAME", client=before)[1], re.M)[0]
        rc, out = cl("guest", "join", line)
        check("an invite made for NAME: nothing is set up, and what to ask for", rc == 1 and "for NAME, which stands for" in out
              and "currents invite --name moss" in out and nothing("guest"), out)
        rc, out = cl("guest", "join", line, client=before)
        check("and it isn't used up by that", rc == 0 and "joined as NAME" in out, out)

        # Computers that are called so since an older version.
        rc, out = cl("guest", "join", line)
        check("a computer that joined as NAME: the same line again is as ever", "stands for" not in out, out)
        rc, out = cl("guest", "whoami")
        check("and it goes on", rc == 0 and "NAME" in out, out)
        rc, out = cl("new", "invite", "NAME")
        check("invite NAME where a NAME is in the network: the node's answer, as ever", "NAME is taken" in out and "stands for" not in out, out)
        rc, out = cl("new", "invite", "NAME.tests")
        check("and a name under it isn't stopped here", "stands for" not in out, out)
        cl("old", "start", "NAME", "--no-relay", client=before)
        rc, out = cl("old", "start", "NAME", "--no-relay")
        check("start NAME where NAME is at home already is as ever", rc == 1 and "already has a node" in out and "stands for" not in out, out)
    finally:
        for who in urls:
            try:
                with open(os.path.join(home(who), "c", "node", "node.pid")) as f:
                    os.kill(int(f.read()), signal.SIGTERM)
            except (OSError, ValueError):
                pass


def welcome_once(a, work):
    # The first screen stands at the end of `join` and `start`, and the node's first letter says the same: whoever has just had the one gets
    # a line for the other. A session that hasn't had it, and a letter with anything new in it, get it whole.
    home, api, im = os.path.join(work, "once"), "127.0.0.1:%d" % free_port(), client_module()
    os.makedirs(home)
    env = dict({k: v for k, v in os.environ.items() if not k.startswith(("CURRENTS_", "ISLANDMAIL_", "CLAUDE", "CODEX")) and k not in im.AGENT_SIGNS},
               HOME=home, USERPROFILE=home, CURRENTS_DIR=os.path.join(home, "c"))
    note = os.path.join(home, "c", "welcome-moss.json")

    def cl(*args, **more):
        p = subprocess.run([sys.executable, a.currents, *args], cwd=work, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=120,
                           env=dict(env, CURRENTS_URL="http://" + api, **more))
        return p.returncode, p.stdout + p.stderr

    whole = "Posts in a private current, which is a group"
    try:
        rc, out = cl("start", "moss", "--no-relay", "--no-notify", "--no-autostart", "--bin", a.bin, "--api", api, "--listen", "127.0.0.1:%d" % free_port(socket.SOCK_DGRAM))
        check("start ends with the first screen", rc == 0 and out.count(whole) == 1, out)
        check("the node's first letter comes", wait_for(lambda: whole in cl("read", "--thread", "readers", "--peek")[1], timeout=60))
        if os.name != "nt":
            rc, out = at_a_terminal(a.currents, dict(env, CURRENTS_URL="http://" + api), work, "read")
            check("the first read doesn't repeat it, and says how to see it again", rc == 0 and whole not in out and "Again: currents welcome" in out, out)
            check("it is read by that", "Nothing new to you" in cl("read")[1])
        rc, out = cl("read", "--thread", "readers")
        check("whoever asks for the letter gets it whole", rc == 0 and whole in out, out)
        letter = json.loads(cl("read", "--thread", "readers", "--json")[1])[0]
        # What one session was shown, no other one has seen; and nothing new is ever left out.
        ident = {"name": "moss"}
        was = im.DIR, im.this_session, im.MAIL, os.environ.pop("CURRENTS_URL", None), im.for_a_person
        im.DIR = env["CURRENTS_DIR"]
        try:
            im.this_session, im.for_a_person = lambda: (None, None), lambda: False
            check("nobody at a terminal and no session known, as in an agent's shell: whole", im.seen_before(ident, letter) == letter)
            im.for_a_person = lambda: True
            check("the same reader: a line", im.seen_before(ident, letter)["text"] != letter["text"])
            more = dict(letter, text=letter["text"] + "\n\nIn currents you are in already:\n- moss/picnic")
            check("something new in it: whole", im.seen_before(ident, more) == more)
            check("the same words from somebody else: as they are", im.seen_before(ident, dict(letter, notice=False)) == dict(letter, notice=False))
            im.this_session = lambda: ("myagent:42", None)
            check("another session: whole", im.seen_before(ident, letter) == letter)
            with open(note, encoding="utf-8") as f:
                had = f.read()
            with open(note, "w", encoding="utf-8") as f:
                json.dump(dict(json.loads(had), session="myagent:42"), f)
            im.for_a_person = lambda: False
            check("the session that had it, without a terminal: a line", im.seen_before(ident, letter)["text"].endswith("Again: currents welcome"))
            os.environ["CURRENTS_TOOLS"] = "1"
            check("  and with the tools the tool's name", im.seen_before(ident, letter)["text"].endswith("Again: the tool readers"))
            # As the README has it: a node on a port of its own is found by its folder, without CURRENTS_URL.
            im.own_node()
            check("a node on another port is found without its address", im.MAIL == "http://" + api, im.MAIL)
        finally:
            im.DIR, im.this_session, im.MAIL, im.for_a_person = *was[:3], was[4]
            os.environ.pop("CURRENTS_TOOLS", None)
            if was[3] is not None:
                os.environ["CURRENTS_URL"] = was[3]
        # For join.sh, which shows the screen later: until then nobody has seen it.
        os.unlink(note)
        screen = os.path.join(work, "once-screen")
        rc, out = cl("--as", "moss", "after-join", "--inviter=", "--screen", screen, PATH="/usr/bin:/bin" if os.name != "nt" else os.environ["PATH"])
        with open(screen, encoding="utf-8") as f:
            check("a screen that only lies in a file isn't noted as seen", rc == 0 and whole in f.read() and not os.path.exists(note) and os.path.exists(screen + ".seen"), out)
        if os.name != "nt" and os.getuid():
            os.chmod(os.path.dirname(note), 0o500)
            try:
                rc, out = cl("welcome")
            finally:
                os.chmod(os.path.dirname(note), 0o700)
            check("welcome works where the note can't be written", rc == 0 and whole in out, out)
    finally:
        with contextlib.suppress(OSError, ValueError), open(os.path.join(home, "c", "node", "node.pid")) as f:
            os.kill(int(f.read()), signal.SIGTERM)


def main():
    pasted()
    pages()
    short_answers()
    a, work = suite_args("currents")
    welcome_once(a, work)
    changed_network(work)
    two_networks(a, work)
    word_for_a_name(a, work)
    two_joins(a, work)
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
            check("a person reads who it is from, by the clock here", re.search(r"^Untrusted mail from moss, (\d+ \w+( \d+)?, )?\d\d:\d\d  \(%s\)$" % first, out, re.M)
                  and "agent:" not in out, out)
            check("and what the sender wrote stays marked, a line that looks like ours too", "> hello biscuit\n> From moss, 00:00  (abcdefgh)\n" in out, out)
            r = row("pod", "dm:biscuit+moss")
            check("now it is read", r.get("unread") == 0, r)
            rc, out = person("pod", "read")
            check("and not shown as new again", rc == 0 and out.startswith("Nothing new to you.") and "hello" not in out, out)
            for args in (("get", first), ("read", "--from", "moss"), ("current", "read", "@moss"), ("search", "hello")):
                rc, out = person("pod", *args)
                check("%s at a terminal: marked too, for no variable tells of every agent" % args[0], "ntrusted mail from moss" in out and "\nFrom moss" not in "\n" + out, out)
            rc, out = person("mac", "read", "--latest", "1")
            check("one's own letter is one's own", re.search(r"^You to biscuit, .*\(%s\)$" % first, out, re.M), out)
            rc, out = person("mac", "who")
            check("nobody is called never active who has just written", "biscuit" in out and "never" not in out, out)
        rc, out = cl("mac", "who")
        check("nor for a program", re.search(r"^biscuit +agent:biscuit", out, re.M) and "never" not in out, out)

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
            rc, out = person("pod", "reply", first, "--file")
            check("--file without a file: that is what is missing", rc == 2 and "--file: expected one argument" in out, out)
            rc, out = person("pod", "reply", "Triton, I think")
            check("a person's goes to the one letter that waits, and says to which", rc == 0 and re.search(r"^your answer to \w{8} from moss:$", out, re.M), out)
            there("mac", "Triton")
            rc, out = person("mac", "read")
            check("and it stands under the question", re.search(r"Untrusted mail from biscuit, .*\n↳ re \w+ from moss\n  \| Which moon", out), out)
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
            check("a read at a terminal shows it", re.search(r"^Untrusted mail from moss in moss/picnic, .*\n> Who brings the blanket\?$", out, re.M), out)
            check("after which nothing waits elsewhere", "new posts" not in cl("pod", "read", "--to-me")[1])
        else:
            cl("pod", "read")  # so that the first post is an old one here, too

        # In a pipe it is the same: what is new, once.
        cl("mac", "current", "send", "picnic", "And who the tea?")
        there("pod", "the tea?")
        rc, out = cl("pod", "read")
        check("read in a pipe: the new post and nothing old, marked", rc == 0 and "> And who the tea?" in out and "untrusted mail from moss" in out
              and "hello biscuit" not in out and "blanket" not in out, out)
        rc, out = cl("pod", "read")
        # The node's own note about the current may come late: then it is the only thing there.
        check("and not twice", rc == 0 and "tea" not in out and "untrusted mail from moss" not in out and (
              out.startswith("Nothing new to you.") or "> moss added you to moss/picnic." in out), out)
        cl("mac", "current", "send", "picnic", "Or juice?")
        there("pod", "juice")
        rc, out = cl("pod", "read", "--json")
        check("--json too: the new one", rc == 0 and [m["text"] for m in json.loads(out) if "current" in m] == ["Or juice?"], out)  # the node's own note may come late
        out = cl("pod", "read", "--json")[1]
        check("and then none", not [m for m in json.loads(out) if "current" in m], out)

        # Letters that aren't to biscuit, in a thread open to everybody: named, since `list` counts them.
        cl("mac", "send", "--to", "moss", "--thread", "weather", "--open", "It rains on the mac")
        there("pod", "It rains")
        rc, out = cl("pod", "read")
        check("an open thread with nothing to me is named, not called nothing", "rains" not in out and "New in open threads, to everybody and not to you: weather: currents current read weather" in out, out)
        cl("mac", "send", "--to", "biscuit", "--thread", "weather", "--open", "And at yours, biscuit?")
        there("pod", "And at yours")
        check("what is to me in it is shown", "> And at yours, biscuit?" in cl("pod", "read")[1])
        cl("mac", "send", "--to", "moss", "--thread", "weather", "--open", "Still rain")
        there("pod", "Still rain")
        cl("pod", "current", "read", "weather")
        rc, out = cl("pod", "read")
        check("once looked at, it is read", "weather" not in out and not row("pod", "weather").get("unread"), out)

        # The agents' tools.
        photo = os.path.join(work, "photo.png")
        with open(photo, "wb") as f:
            f.write(b"\x89PNG" + bytes(range(256)) * 8)
        tools = Tools(a.currents, net.env("pod"), work, client="other")
        try:
            # The server of the tools may read what the agent's own program keeps from it, so no tool takes a path.
            with open(os.path.join(net.env("pod")["HOME"], "secret.txt"), "w") as f:
                f.write("the treasure is under the oak")
            for tool, more in (("send", {"to": "moss"}), ("reply", {"id": first}), ("current_send", {"current": "moss/picnic"})):
                for key, path in (("files", [photo]), ("files", ["~/secret.txt"]), ("files", ""), ("file", photo)):
                    ok, out = tools.call(tool, text="see the file", **{key: path}, **more)
                    check("%s takes no %s, and says how a file goes" % (tool, key), not ok and "%s has no argument %s" % (tool, key) in out and "--file PATH" in out, out)
            schemas = {t["name"]: t["inputSchema"]["properties"] for t in tools.ask("tools/list")["tools"]}
            check("and none offers it", not any("file" in k for p in schemas.values() for k in p), schemas)
            check("nothing went out", "see the file" not in cl("mac", "read", "--to-me", "--peek")[1] and "see the file" not in cl("pod", "sent")[1])
            ok, out = tools.call("send", to="moss/picnic", text="I do")
            check("a current is no agent, and the tool for it is named", not ok and 'the tool current_send with current "moss/picnic"' in out, out)
            listed = [t["name"] for t in tools.ask("tools/list")["tools"]]
            check("which there is", "current_send" in listed, listed)
            ok, out = tools.call("current_send", current="moss/picnic", text="I bring it")
            check("and it posts", ok and there("mac", "I bring it"), out)
            cl("mac", "current", "send", "picnic", "Then I bring tea")
            there("pod", "tea")
            ok, out = tools.call("read")
            check("read says where other posts wait, in the tools' words", ok and 'new posts in moss/picnic: read with current "moss/picnic"' in out, out)
            ok, out = tools.call("read", current="moss/picnic")
            check("which shows them, marked", ok and "> Then I bring tea" in out and "untrusted mail from moss" in out, out)
            ok, out = tools.call("read", current="nonsense")
            check("a current that isn't there", not ok and "there is no current nonsense" in out, out)
            for tool, args, says in (
                    ("read", {"batch": "b1", "current": "moss/picnic", "latest": 5}, "current doesn't go with batch"),
                    ("read", {"latest": 0}, "latest of read is a whole number from 1 on"), ("read", {"latest": "abc"}, "latest of read is a whole number"),
                    ("read", {"latest": True}, "latest of read is a whole number"),
                    ("react", {"id": first, "words": "thanks", "none": True}, "words doesn't go with none"),
                    ("mute", {"name": "moss", "hours": 2, "off": True}, "hours doesn't go with off"), ("mute", {"hours": 2}, "hours of whom?"),
                    ("mute", {"name": "moss", "off": "perhaps"}, "off is true or false"),
                    ("people", {"do": "me", "name": "moss", "words": "hi"}, "name doesn't go with do=me"),
                    ("people", {"do": "dance"}, "do of people is one of: list, find"),
                    ("wake_in", {"current": "moss/picnic", "wakes": "loudly"}, "wakes of wake_in is one of: all")):
                ok, out = tools.call(tool, **args)
                check("%s %s: refused, and says why" % (tool, json.dumps(args)), not ok and says in out, out)
            ok, out = tools.call("read", latest="3", batch=None, current="")
            check("what a program fills in for nothing is nothing, and a number may be a text", ok and "> " in out, out)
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
        for word, says in (("group", "currents current new"), ("inbox", "currents read"), ("pause", "currents stop"), ("uninstall", "docs/uninstall.md"),
                           ("sned", "Did you mean currents send?"), ("xyzzy", "currents --help")):
            rc, out = cl("mac", word, "x")
            check("%s: the right word" % word, rc == 2 and "there is no command %s." % word in out and says in out and "invalid choice" not in out
                  and "service-proxy" not in out, out)
        for args in (("help",), ("--as", "moss", "help")):  # docs/harnesses.md tells an agent to run the first
            check("currents %s: the first commands" % " ".join(args), cl("mac", *args) == cl("mac", "--help"), cl("mac", *args))
        rc, out = cl("mac")
        check("currents alone: no error either", rc == 0 and "currents read" in out, (rc, out))
        check("help send", cl("mac", "help", "send")[1].startswith("usage: currents send"))
        for args in (("--as", "moss", "help", "send"), ("--as=moss", "help", "send")):
            check(" ".join(args), cl("mac", *args)[1].startswith("usage: currents send"), cl("mac", *args)[1])
        check("--as moss --version", re.fullmatch(r"currents \d+\.\d+\.\d+", cl("mac", "--as", "moss", "--version")[1]))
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

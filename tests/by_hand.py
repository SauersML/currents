#!/usr/bin/env python3
"""A node that somebody set up by hand: its config is not in the client's own folder, and currents-node is not where the installer puts it.
`allow` is told of the config with --config, as `invite` and `remove` are, and takes only that of the node it speaks to; `check` calls
nothing missing there.

  python3 tests/by_hand.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import contextlib
import json
import os
import re
import shutil
import signal
import socket
import threading
import time

from two_nodes import Network, check, free_port, open_again, report, run_client, suite_args, wait_for


def odd_program(first):
    # The address of a program that answers the first question with FIRST and is silent to every other one.
    s, asked = socket.create_server(("127.0.0.1", 0)), []

    def run():
        while True:
            c = s.accept()[0]
            asked.append(c)  # kept, so it stays open
            if len(asked) == 1:
                c.recv(4096)
                c.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: %d\r\n\r\n" % len(first) + first)
    threading.Thread(target=run, daemon=True).start()
    return "http://127.0.0.1:%d" % s.getsockname()[1]


def main():
    a, work = suite_args("currents")
    # The usual port may be a real node's on this machine: this copy of the client has another one in its place, and asks no web page.
    client = os.path.join(work, "client", "currents.py")
    shutil.copytree(os.path.dirname(os.path.abspath(a.currents)), os.path.dirname(client), ignore=shutil.ignore_patterns("__pycache__"))
    with open(a.currents, encoding="utf-8") as f, open(client, "w", encoding="utf-8") as out:
        out.write(re.sub(r"(?m)^RELEASES = .*$", 'RELEASES = "http://127.0.0.1:%d/latest"' % free_port(), f.read().replace("8787", str(free_port()))))
    net = Network(a.bin, work, {"a": ["moss", "heron"], "b": ["fern"], "c": ["birch"]}, 3, currents=client)
    net.trust("a", ["a", "b", "c"], scoped=["b"])
    home = os.path.join(work, "home")
    os.makedirs(home)
    path = os.pathsep.join(d for d in os.environ["PATH"].split(os.pathsep) if not any(shutil.which(n, path=d) for n in ("currents-node", "islandmail-node")))
    config = {h: os.path.join(work, h + ".json") for h in net.nodes}

    def cl(*args, url=True, **more):
        env = net.env("a", HOME=home, USERPROFILE=home, CLAUDE_CONFIG_DIR=os.path.join(home, "claude"), CODEX_HOME=os.path.join(home, "codex"), PATH=path)
        if not url:
            for k in ("CURRENTS_URL", "ISLANDMAIL_URL"):
                env.pop(k, None)
        env.update(more)
        return run_client(client, env, *args, timeout=150)

    def trust(h):
        with open_again(os.path.join(work, "trust-%s.json" % h)) as f:
            return f.read()

    def entry(h, key="nodes"):
        return next(n for n in json.loads(trust("a"))[key] if n["key"] == net.pub[h])
    try:
        if not net.start():
            return report(work)
        net.agent("a", "moss")
        rc, out = cl("whoami")
        check("moss has a key at the node", rc == 0, out)

        # Without --config each says which option names the file; with the config of another node nothing is changed there or here.
        each = {"allow NAME.": ("birch.",), "allow --to": ("fern", "--to", "heron"), "allow --guests": ("--guests",)}
        before = trust("a"), trust("c")
        for what, args in each.items():
            rc, out = cl("allow", *args)
            check(what + ": the message names --config", rc == 1 and "not in the usual place" in out and "with --config" in out, out)
            rc, out = cl("allow", *args, "--config", config["c"])
            check(what + ": the config of another node is refused", rc == 1 and "is not the config of the node at" in out, out)
        check("and nothing was changed", (trust("a"), trust("c")) == before)

        rc, out = cl("allow", "birch.", "--config", config["a"])
        check("allow NAME. --config", rc == 0 and out.startswith("allowed: ") and entry("c")["names"] == ["birch", "birch."], out)
        rc, out = cl("allow", "birch.", "--config", config["a"], url=False)
        check("the config alone says which node it is", rc == 0 and out.startswith("already allowed"), out)
        rc, out = cl("allow", "fern", "--to", "heron", "--config", config["a"])
        check("allow --to --config", rc == 0 and out.startswith("allowed: ") and entry("b", "scoped").get("share") == ["heron"], out)
        rc, out = cl("allow", "--guests", "--config", config["a"])
        check("allow --guests --config: the list, and the command for the change has the config, too", rc == 0 and "would also let in fern.anything" in out
              and "--guests --yes --config" in out and entry("b")["names"] == ["fern"], out)
        rc, out = cl("allow", "--guests", "--yes", "--config", config["a"])
        check("and the change", rc == 0 and "fern: now also fern.anything" in out and entry("b")["names"] == ["fern", "fern."], out)
        rc, out = cl("allow", "zoe.", "--config", config["a"])
        check("an invite it names has the config, too", rc == 1 and "invite --name zoe --config" in out, out)

        rows, said = {}, ""

        def look():
            nonlocal rows, said
            said = cl("check", "--json")[1]
            rows = {r["what"]: r for r in json.loads(said[said.index("{"):])["checks"]}
            return rows["node"]["state"] == "good"
        check("check: the node runs", wait_for(look, timeout=30, every=1)[0], said)
        row = rows["program"]
        check("check: nothing is missing, and nothing is to be done about its program", row["state"] == "note" and "set up by hand and runs" in row["says"]
              and "isn't in the usual place" in row["says"] and row["do"] is None and row["code"] == "P6", str(row))
        line = next((l for l in cl("check")[1].splitlines() if l.startswith("program ")), "")
        check("check: nor in its lines", "to do" not in line and "install" not in line and "set up by hand" in line, line)

        # The usual place has the config of another node than CURRENTS_URL names: no command changes who is let in there.
        rc, out = cl("invite", "--name", "sage", "--config", config["c"])
        check("an invite of the other node, with its config named", rc == 0 and "im1" in out, out[-300:])
        invite = re.search(r"im1[\w-]+", out)[0]
        usual = os.path.join(net.dir("a"), "node", "config.json")
        os.makedirs(os.path.dirname(usual), exist_ok=True)
        shutil.copyfile(config["c"], usual)
        rows = lambda: (trust("a"), trust("c"), cl("invite", "list", "--config", config["a"]), cl("invite", "list", "--config", config["c"]))
        before = rows()
        check("the invite is open", "sage" in before[3][1], str(before[2:]))
        for args in (("allow", "fern."), ("allow", "--guests"), ("allow", "--guests", "--yes"), ("allow", "fern", "--to", "heron"), ("remove", "fern"),
                     ("invite", "--name", "zoe"), ("invite", "list"), ("invite", "revoke", "sage"), ("accept", "imr1abc"), ("exchange", "fern"),
                     ("join", invite, "--bin", a.bin, "--no-notify"), ("join", "--put-aside", invite, "--bin", a.bin, "--no-notify")):
            rc, out = cl(*args)
            check("CURRENTS_URL names another node than the usual config: %s refuses" % " ".join(x for x in args[:3] if x not in (invite, "--bin")),
                  rc == 1 and ("CURRENTS_URL names the node" in out and "--config" in out or args[0] == "exchange" and "matching config" in out), out)
        check("and nothing was changed at either", rows() == before, str(rows()[2:]))
        rc, out = cl("invite", "revoke", "sage", "--config", config["c"])
        check("a config that is named counts", rc == 0 and "revoked 1" in out, out)

        # One name off a computer that stays.
        own = ("--config", config["a"])
        shown = lambda: (json.loads(trust("a"))["nodes"], json.loads(trust("a"))["scoped"])
        rc, out = cl("remove", "--only", "fern", *own)
        check("remove --only: the only name of a computer stays, and it says what puts out the computer", rc == 1 and "currents remove fern" in out and "Nothing was changed" in out, out)
        whole = json.loads(trust("a"))
        next(n for n in whole["nodes"] if n["key"] == net.pub["b"])["names"].append("plum")
        net.trust("a", [], change=lambda t: t.update(whole, seq=whole["seq"] + 1))
        before = shown()
        wait_for(lambda: cl("remove", "--only", "plum", *own)[0] == 0, timeout=30)
        rc, out = cl("remove", "--only", "plum", *own)
        total = re.search(r"--only plum --yes (\w+)", out)
        check("  another one: it says what would go and what stays, and changes nothing",
              rc == 0 and total and "computer of fern: plum." in out and "whoever runs it still has here: fern" in out and shown() == before, out)
        rc, out = cl("remove", "--only", "plum", "--yes", "x" + total[1] if total else "x", *own)
        check("  not with another sum than the one shown", rc == 1 and "not what was shown" in out and shown() == before, out)
        rc, out = cl("remove", "--only", "plum", "--yes", *own)
        left = json.loads(json.dumps(before))
        next(n for n in left[0] if n["key"] == net.pub["b"])["names"].remove("plum")
        check("  with --yes that name is off, and nothing else is changed", rc == 0 and "Taken off" in out and list(shown()) == left, out)
        rc, out = cl("remove", "--only", "plum", *own)
        check("  and once it is off it says so", rc == 1 and "no other computer has the name plum" in out, out)
        for args in (("remove", "fern", "--yes"), ("remove", "fern", "--only", "plum")):
            rc, out = cl(*args, *own)
            check("  %s does nothing" % " ".join(args), rc == 1 and "remove --only" in out and list(shown()) == left, out)

        # `stop` there.
        up = lambda h: cl("invite", "list", "--config", config[h])[0] == 0
        rc, out = cl("stop")
        check("stop where CURRENTS_URL names another node: it stops neither", rc == 1 and "CURRENTS_URL names the node" in out and "--config" in out
              and not os.path.exists(os.path.join(os.path.dirname(usual), "stopped")) and up("a") and up("c"), out)
        with open(usual, "w"):
            pass
        for args in (("allow", "birch."), ("allow", "--guests")):
            rc, out = cl(*args)
            check("an empty config in the usual place: %s says so, and how to name the right one" % " ".join(args), rc == 1 and "is empty" in out and "--config" in out
                  and "currents check" in out, out)

        # And then its own.
        shutil.copyfile(config["a"], usual)
        rc, out = cl("allow", "birch.", url=False)
        check("in the usual place it needs no --config", rc == 0 and out.startswith("already allowed"), out)
        nodes = os.path.join(net.dir("a"), "nodes.json")
        with open_again(nodes) as f:
            known = json.load(f)
        with open(nodes, "w", encoding="utf-8") as f:
            json.dump(dict(known, **{"https://moss.example": net.pub["a"]}), f)
        rc, out = cl("invite", "list", CURRENTS_URL="https://moss.example", ISLANDMAIL_URL="https://moss.example")
        check("the same node by another address of its own is the same node", rc == 0, out)
        off = "http://127.0.0.1:%d" % free_port()
        for args in (("invite", "--name", "zoe"), ("invite", "list"), ("allow", "--guests"), ("join", invite, "--bin", a.bin, "--no-notify")):
            rc, out = cl(*args, CURRENTS_URL=off, ISLANDMAIL_URL=off)
            check("CURRENTS_URL where nothing runs: %s refuses, and says whose address that is" % args[0], rc == 1 and "CURRENTS_URL names the node at " + off in out
                  and "without CURRENTS_URL" in out and "currents restart" not in out, out)
        # What a full disk leaves of a config is none: a join sets the node up, at the address that CURRENTS_URL names.
        reed, at = os.path.join(work, "reed"), "127.0.0.1:%d" % free_port()
        os.makedirs(os.path.join(reed, "node"), mode=0o700)
        with open(os.path.join(reed, "node", "config.json"), "w"):
            pass
        line = re.search(r"im1[\w-]+", cl("invite", "--name", "reed")[1])[0]
        rc, out = cl("join", line, "--bin", a.bin, "--api", at, "--listen", "127.0.0.1:%d" % free_port(socket.SOCK_DGRAM), "--no-notify", "--no-autostart",
                     CURRENTS_DIR=reed, ISLANDMAIL_DIR=reed, CURRENTS_URL="http://" + at, ISLANDMAIL_URL="http://" + at)
        check("an empty config doesn't keep a join from setting the node up", rc == 0 and "joined as reed" in out, out)
        # A restart is what an update ends with: it goes on, and says which node it is for when CURRENTS_URL names another one that answers.
        there = dict(CURRENTS_DIR=reed, ISLANDMAIL_DIR=reed)

        def number():
            with open(os.path.join(reed, "node", "node.pid")) as f:
                return int(f.read())
        for url, what in ((off, "where nothing runs"), ("http://127.0.0.1:%d" % net.api["a"], "of another node")):
            old, more = number(), dict(there, CURRENTS_URL=url, ISLANDMAIL_URL=url)
            rc, out = cl("restart", "--bin", a.bin, **more)
            check("restart with the address %s in CURRENTS_URL: the usual node runs again" % what, rc == 0 and "the node runs again" in out and number() != old, out)
            check("  and it says which one that is" if url != off else "  and nothing is said of it", ("CURRENTS_URL names another one, at " + url in out) == (url != off), out)
        key = '"node": "ed25519:%s", "envelope_version": 1' % ("A" * 43)
        for what, first in (("is silent after its first answer", "{%s, \"auth\": [\"agent-token\"]}" % key), ("has a number where words belong", "{%s, \"auth\": 5}" % key),
                            ("answers in thousands of brackets", '{"node":' + "[" * 200000)):
            old, url, began = number(), odd_program(first.encode()), time.monotonic()
            rc, out = cl("restart", "--bin", a.bin, **dict(there, CURRENTS_URL=url, ISLANDMAIL_URL=url))
            check("a program at CURRENTS_URL that %s doesn't hold up a restart" % what, rc == 0 and "the node runs again" in out and number() != old
                  and time.monotonic() - began < 45, "%d s\n%s" % (time.monotonic() - began, out))
        old = number()
        rc, out = cl("stop", **more)
        check("stop with another node's: refused, and it runs on", rc == 1 and "none was stopped" in out and number() == old and up("a")
              and cl("invite", "list", url=False, **there)[0] == 0, out)
        rc, out = cl("stop", **dict(more, CURRENTS_URL=off, ISLANDMAIL_URL=off))
        check("stop with the address where nothing runs: the usual node stops", rc == 0 and "the node is stopped" in out, out)
        # Somebody runs the program by the name that its file has in a release: it is the node all the same.
        named = os.path.join(work, "currents-node-x86_64-" + ("windows.exe" if os.name == "nt" else "linux"))
        there.update(CURRENTS_URL="http://" + at, ISLANDMAIL_URL="http://" + at)
        shutil.copy(a.bin, named)
        rc, out = cl("restart", "--bin", named, **there)
        check("a node with the name of its file in a release starts", rc == 0 and "the node runs again" in out, out)
        old = number()
        rc, out = cl("restart", "--bin", named, **there)
        check("  restart finds it", rc == 0 and "the node runs again" in out and number() != old, out)
        old = number()
        with open(os.path.join(reed, "node", "node.pid"), "w") as f:
            f.write("0\n")  # started by hand, without a note of its number: then it is found by its command line
        rc, out = cl("restart", "--bin", named, **there)
        check("  also without the note of its number", rc == 0 and "the node runs again" in out and number() not in (0, old), out)
        rc, out = cl("stop", **there)
        check("  and so does stop", rc == 0 and "the node is stopped" in out, out)
        net.nodes["a"].stop()
        for what, args in {"allow --config": ("allow", "birch.", "--config", config["a"]), "allow": ("allow", "birch."),
                           "allow --to": ("allow", "fern", "--to", "heron"), "allow --guests": ("allow", "--guests"), "remove": ("remove", "birch")}.items():
            rc, out = cl(*args, url=False)
            check("with the node off, that is what it says: " + what, rc == 1 and "cannot reach" in out and "--config" not in out and "is not the config" not in out, out)
    finally:
        with contextlib.suppress(OSError, ValueError), open(os.path.join(work, "reed", "node", "node.pid")) as f:
            os.kill(int(f.read()), signal.SIGTERM)
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

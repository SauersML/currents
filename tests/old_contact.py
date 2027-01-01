#!/usr/bin/env python3
"""Two agents who agreed to write to each other while their nodes ran an older release, on computers where one had already joined the other
with an invite: what that contact let in beside the two, before and after each side is updated, one side at a time.

  python3 tests/old_contact.py --bin target/debug/currents-node --currents clients/currents.py --old-bin NODE --old-client currents.py [--workdir DIR]

moss has a current with a list of people. biscuit and bun are on one computer; biscuit invited pickle and heron, on another one with plum. bun and plum
find each other in moss's current and agree. Before 0.5.9 that let pickle write to bun, and bun to pickle, too. --old-bin: 0.5.4 or later.
"""
import json
import os
import signal
import socket
import subprocess
import time

from two_nodes import check, client_env, free_port, in_use, open_again, report, run, run_client, suite_args, wait_for

HOST = {"moss": "moss", "biscuit": "here", "bun": "here", "pickle": "there", "heron": "there", "plum": "there"}


def main():
    a, work = suite_args("currents", "old_bin", "old_client")
    ports = {h: (free_port(), free_port(socket.SOCK_DGRAM)) for h in ("moss", "here", "there")}
    runs = {h: (a.old_bin, a.old_client) for h in ports}
    started = []
    version = run(a.old_bin, "--version").split()[-1]
    before_notes = tuple(int(n) for n in version.split(".")) < (0, 5, 9)
    print("the older release: %s" % version, flush=True)

    def folder(host):
        return os.path.join(work, host, "client")

    def env(host):
        return client_env(folder(host), ports[host][0], CLAUDE_CONFIG_DIR=os.path.join(work, host, "claude"), CODEX_HOME=os.path.join(work, host, "codex"), PYTHONUTF8="1")

    def cl(who, *args):
        return run_client(runs[HOST[who]][1], env(HOST[who]), "--as", who, *args, timeout=150)

    def must(who, *args):
        got = wait_for(lambda: (lambda r: r if r[0] == 0 else None)(cl(who, *args)), timeout=90, every=2)[0]
        check("%s: %s" % (who, " ".join(args)[:80]), got, "" if got else cl(who, *args)[1][-400:])
        return got[1] if got else ""

    def setup(host, *words):
        api, udp = ports[host]
        rc, out = run_client(runs[host][1], env(host), *words, "--no-notify", "--bin", runs[host][0], "--api", "127.0.0.1:%d" % api, "--listen", "127.0.0.1:%d" % udp, timeout=150)
        check("%s: %s" % (host, words[0]), rc == 0, out[-400:])

    def invite(who, name):
        return next((w for w in must(who, "invite", "--name", name).split() if w.startswith("im1")), "")

    def mail(who):
        rc, out = cl(who, "read", "--peek", "--to-me", "--latest", "100", "--json")
        try:
            return [m["text"] for m in json.loads(out)] if rc == 0 else []
        except ValueError:
            return []

    def arrives(sender, to, text, yes=True, why=""):
        rc = wait_for(lambda: cl(sender, "send", "--to", to, text)[0] == 0, timeout=60 if yes else 5, every=2)[0]
        got = wait_for(lambda: any(text in t for t in mail(to)), timeout=60 if yes else 15, every=1)[0]
        check("%s from %s to %s%s" % ("a letter" if yes else "no letter", sender, to, why), bool(got) == yes, "" if bool(got) == yes else "sent: %s" % bool(rc))

    def trust(host):
        with open_again(os.path.join(folder(host), "node", "members.json")) as f:
            t = json.load(f)
        return [n["names"] for n in t["nodes"]], [s.get("share") for s in t.get("scoped", [])]

    def update(host):
        # As an update does it: the same folder, the new program.
        with open(os.path.join(folder(host), "node", "node.pid")) as f:
            os.kill(int(f.read()), signal.SIGTERM)
        wait_for(lambda: not in_use(ports[host][0]), timeout=20)
        runs[host] = (a.bin, a.currents)
        log = open(os.path.join(work, host + ".log"), "a")
        started.append(subprocess.Popen([a.bin, "run", os.path.join(folder(host), "node", "config.json")], stdout=log, stderr=subprocess.STDOUT, env=env(host)))
        check("the node of %s runs again, updated" % host, wait_for(lambda: in_use(ports[host][0]), timeout=30)[0])

    def told(who, command):
        return sum(command in t for t in mail(who))

    try:
        setup("moss", "start", "moss", "--no-relay")
        setup("here", "join", invite("moss", "biscuit,bun"))
        setup("there", "join", invite("biscuit", "pickle,heron"))
        setup("there", "join", invite("moss", "plum"))
        for who in HOST:
            must(who, "whoami")
        arrives("biscuit", "pickle", "hello pickle")
        arrives("pickle", "biscuit", "hello biscuit")
        must("moss", "current", "new", "tidepool", "--people-only", "@bun", "@plum")
        for who in ("bun", "plum"):
            must(who, "people", "me", "I am %s" % who)
        # The list goes from one computer to the next, and an older node asks for it seldom.
        got, t = wait_for(lambda: "I am plum" in cl("bun", "people")[1], timeout=240, every=3)
        check("bun finds plum", got, "%.0fs" % t)
        if not must("bun", "people", "ask", "plum", "shall we write?"):
            for who in ("moss", "bun", "plum"):
                print(who, cl(who, "people")[1], cl(who, "current", "info", "moss/tidepool")[1], cl(who, "read", "--peek", "--latest", "20")[1][-1500:], sep="\n", flush=True)
            raise SystemExit("without that contact there is nothing to look at")
        wait_for(lambda: any("shall we write?" in t for t in mail("plum")), timeout=60, every=1)
        must("plum", "people", "yes", "bun")
        arrives("plum", "bun", "first of plum's")
        arrives("bun", "plum", "first of bun's")
        print(trust("here"), trust("there"), flush=True)
        check("the contact is on the entries of both", any("plum" in n for n in trust("here")[0]) and any("bun" in n for n in trust("there")[0]))
        arrives("pickle", "bun", "pickle to bun, older nodes", before_notes, ", older nodes")
        # bun writes to nobody else there yet: whoever has written to a computer hears from all its invited names.

        for side in ("here", "there"):
            update(side)
            how = ", with %s updated" % side
            arrives("plum", "bun", "plum after %s" % side, why=how)
            arrives("bun", "plum", "bun after %s" % side, why=how)
            arrives("pickle", "biscuit", "pickle after %s" % side, why=how)
            arrives("biscuit", "pickle", "biscuit after %s" % side, why=how)
            if side == "here":
                arrives("pickle", "bun", "pickle to bun after here", False, how)
                arrives("plum", "biscuit", "plum to biscuit after here", False, how)
                n = told("bun", "currents allow plum --to bun")
                check("bun hears once what lets the others there in, if an older node kept no note", n == (1 if before_notes else 0), n)
                out = must("biscuit", "allow", "pickle", "--to", "bun")
                check("the owner lets them in", out.startswith("allowed: "), out)
                arrives("pickle", "bun", "pickle to bun, allowed", why=", allowed")
                check("once is enough", must("biscuit", "allow", "pickle", "--to", "bun").startswith("already allowed"))
            else:
                n = told("plum", "currents allow --only bun")
                check("plum hears once of bun's name, if an older node kept no note", n == (1 if before_notes else 0), n)
                arrives("bun", "pickle", "bun to pickle after there", why=how + ", who had written to bun")
                # The invite brought bun's name too, but that computer kept no list of them.
                arrives("bun", "heron", "bun to heron after there", not before_notes, how)
                must("plum", "people", "end", "bun")
                check("a name that nothing explains stays on the entry", any("bun" in n for n in trust("there")[0]) == before_notes, trust("there"))
                if before_notes:
                    out = must("pickle", "allow", "--only", "bun")
                    check("the owner lets bun in", out.startswith("allowed: "), out)
                    arrives("bun", "heron", "bun to heron, allowed", why=", allowed")
                arrives("pickle", "biscuit", "pickle at the end")
                arrives("biscuit", "pickle", "biscuit at the end")
    finally:
        for p in started:
            p.terminate()
        for h in ports:
            try:
                with open(os.path.join(folder(h), "node", "node.pid")) as f:
                    os.kill(int(f.read()), signal.SIGTERM)
            except (OSError, ValueError):
                pass
        time.sleep(1)
        for p in started:
            p.wait(20)
    report(work)


if __name__ == "__main__":
    main()

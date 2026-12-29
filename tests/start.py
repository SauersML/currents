#!/usr/bin/env python3
"""The first two computers of a network: `start` on one that has nothing yet, `invite`, `join` on the other, and a
letter each way. Many invites at once. A first start that fails can be repeated. Then what `start` refuses, leaving everything as it was: a
computer that already has a node (running or not, its config in the usual folder or not) or a key of that name, and
names, relays and addresses no node would take. Loopback only: no relay is contacted.

  python3 tests/start.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import argparse
import csv
import datetime
import json
import os
import re
import signal
import socket
import subprocess
import sys
import threading
import time

from two_nodes import check, client_env, client_module, free_port, report, run, run_client, suite_args, wait_for


# The client, which says in the file LOOKED once it has met a refusal and found that the node may come back.
LOOKS = """import os, sys
sys.argv[0] = os.environ["CLIENT"]
sys.path.insert(0, os.path.dirname(sys.argv[0]))
import currents
real = currents.own_may_return
def looked():
    may = real()
    if may:
        open(os.environ["LOOKED"], "w").close()
    return may
currents.own_may_return = looked
currents.main()
"""

# The client, which says in the file LOOKED once it has said that it waits for another join or start.
WAITS = """import os, sys
sys.argv[0] = os.environ["CLIENT"]
sys.path.insert(0, os.path.dirname(sys.argv[0]))
import currents
class Errors:
    def __init__(self, real):
        self.real = real
    def write(self, text):
        if "waiting until it is done" in text:
            open(os.environ["LOOKED"], "w").close()
        return self.real.write(text)
    def __getattr__(self, name):
        return getattr(self.real, name)
sys.stderr = Errors(sys.stderr)
currents.main()
"""


def main():
    a, work = suite_args("currents")
    im = client_module()
    ports = {h: (free_port(), free_port(socket.SOCK_DGRAM)) for h in ("a", "b", "beside b", "c", "d")}

    def path(host, *names):
        return os.path.join(work, host, "client", *names)

    def cl(host, *args, script=a.currents, **more):
        # The node's folder is the default one inside CURRENTS_DIR, as for a newcomer who names no --config.
        env = client_env(path(host), ports[host][0], CLAUDE_CONFIG_DIR=os.path.join(work, host, "claude"), **more)
        return run_client(script, env, *args, timeout=150)

    def fresh(host):  # the options that keep two hosts apart on one machine, and all of them off the usual port
        api, udp = ports[host]
        return "--bin", a.bin, "--api", "127.0.0.1:%d" % api, "--listen", "127.0.0.1:%d" % udp

    def reads(host, text):
        return wait_for(lambda: "> " + text in cl(host, "read", "--to-me", "--latest", "20")[1].splitlines(), timeout=60, every=1)

    def load(*names):
        with open(path(*names)) as f:
            return json.load(f)

    def state():  # every file `start` writes on host A, byte for byte
        files = [path("a", "node", n) for n in ("config.json", "members.json", "node.seed", "node.pid")]
        files += [path("a", "identities", n) for n in sorted(os.listdir(path("a", "identities")))]
        return {p: open(p, "rb").read() for p in files}

    def answers(port):
        with socket.socket() as s:
            s.settimeout(2)
            return s.connect_ex(("127.0.0.1", port)) == 0

    def stop(host):
        try:
            with open(path(host, "node", "node.pid")) as f:
                os.kill(int(f.read()), signal.SIGTERM)
        except OSError:
            pass

    try:
        rc, out = cl("a", "invite", "--name", "bob")
        check("invite on a computer with no node names both ways to get one", rc == 1 and "currents join im1" in out
              and "currents start NAME" in out, out)

        for name in ("all", "Room", "Current", "-x", "eng.", "a b"):
            rc, out = cl("a", "start", name, "--no-relay", *fresh("a"))
            check("start refuses the name %r and says why" % name, rc in (1, 2) and "name" in out.lower(), out[-200:])
        rc, out = cl("a", "start", "alice", "--relay", "relay.example.org", *fresh("a"))
        check("start refuses a relay without https://", rc == 1 and "https://relay.example.org" in out, out)
        rc, out = cl("a", "start", "alice", "--no-relay", *fresh("a")[:4])
        check("start refuses --no-relay alone: nobody could join", rc == 1 and "--listen IP:PORT" in out, out)
        for addr in ("example.org:4433", "0.0.0.0:4433", "192.0.2.7", "::1:4433"):
            rc, out = cl("a", "start", "alice", "--no-relay", *fresh("a")[:4], "--listen", addr)
            check("start refuses --listen %s, which no invite could carry" % addr, rc == 1 and "IP:PORT" in out, out)
        check("and none of these set anything up", not os.path.exists(path("a", "node")))

        with socket.socket() as taken:
            taken.bind(("127.0.0.1", ports["a"][0]))
            rc, out = cl("a", "start", "alice", "--no-relay", *fresh("a"))
        check("a first start on a taken port says so, and how to take another", rc == 1 and "binding 127.0.0.1" in out
              and "--api" in out, out)
        check("and leaves no node behind, so the same command works next", not os.path.exists(path("a", "node", "config.json")))

        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as taken:
            taken.bind(("0.0.0.0", ports["a"][1]))
            rc, out = cl("a", "start", "alice", "--no-relay", *fresh("a"))
        check("so does one whose UDP port is taken, with the port's number", rc == 1 and "UDP port %d" % ports["a"][1] in out
              and "--listen" in out and not os.path.exists(path("a", "node", "config.json")), out)

        rc, out = cl("a", "start", "alice", "--no-relay", *fresh("a"))
        said = out.splitlines()  # its stdout, then its stderr
        check("start makes the first node, says how to invite and ends as join.sh does", rc == 0 and "done: you are alice" in said
              and "currents invite --name biscuit " in said[said.index("done: you are alice") - 1], out)
        check("with the first screen before that", said[0].startswith("You are alice in Currents") and "invited you" not in out
              and said.index("Something doesn't work? currents check") < said.index("done: you are alice") < 35, out)
        check("--no-relay: no relay in the config or the trust file", load("a", "node", "config.json")["relay"] == []
              and load("a", "node", "members.json")["relays"] == [])

        rc, out = cl("a", "invite", "--name", "bob")
        invite = next((line for line in out.splitlines() if line.startswith("im1")), "")
        check("alice invites bob with that command", rc == 0 and invite, out)
        rc, out = cl("b", "join", invite, *fresh("b"))
        check("bob joins", rc == 0 and "joined as bob" in out, out)
        check("and sees the first screen once, with alice to say hello to", out.count("You are bob in Currents") == 1
              and 'currents send --to alice "hello"' in out and "Something doesn't work? currents check" in out and "next: " not in out, out)
        rc, out = cl("b", "send", "--to", "alice", "hi")
        got, t = reads("a", "hi")
        check("bob's letter reaches alice", rc == 0 and got, "%.1fs %s" % (t, out))
        rc, out = cl("a", "send", "--to", "bob", "hello")
        got, t = reads("b", "hello")
        check("and hers reaches bob", rc == 0 and got, "%.1fs %s" % (t, out))

        # alice's node restarts in the middle of a command: it waits for the node, and the letter goes once.
        def meanwhile(*args):
            stop("a")
            wait_for(lambda: not answers(ports["a"][0]))
            # In the node's place a program that ends as the old node does in a restart, but only once the command has met the refusal
            # and seen it: on a busy machine that takes seconds. It is known as the node: on Windows by its program's name, elsewhere by
            # its command line.
            stand_in, looks, looked, got = path("a", "currents-node"), path("a", "looks.py"), path("a", "looked"), []
            for file, text in ((stand_in, "import sys; sys.stdin.read()"), (looks, LOOKS)):
                with open(file, "w") as f:
                    f.write(text)
            if os.path.exists(looked):
                os.remove(looked)
            argv = [a.bin, "kel"] if os.name == "nt" else [sys.executable, stand_in, "run", path("a", "node", "config.json")]
            old = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)  # reads until the end
            with open(path("a", "node", "node.pid"), "w") as f:
                f.write("%d\n" % old.pid)
            # A program that has just begun may still show another command line, and the client gives it only half a second for that.
            wait_for(lambda: im.runs_node(path("a", "node", "config.json")), timeout=30)
            t = threading.Thread(target=lambda: got.append(cl("a", *args, script=looks, CLIENT=a.currents, LOOKED=looked)))
            t.start()
            wait_for(lambda: got or os.path.exists(looked), timeout=60)
            old.stdin.close()
            old.wait()
            time.sleep(1)
            waited = not got
            with open(path("a", "node", "node.log"), "ab") as log:
                p = subprocess.Popen([a.bin, "run", path("a", "node", "config.json")], stdin=subprocess.DEVNULL, stdout=log, stderr=log)
            with open(path("a", "node", "node.pid"), "w") as f:
                f.write("%d\n" % p.pid)
            t.join()
            return waited, got[0][0], got[0][1]
        waited, rc, out = meanwhile("send", "--to", "bob", "sent in a restart")
        got, t = reads("b", "sent in a restart")
        there = cl("b", "read", "--to-me", "--latest", "20")[1].splitlines().count("> sent in a restart")
        check("send waits for a node that restarts, and the letter goes once", waited and rc == 0 and got and there == 1,
              "%s %d %d %s" % (waited, rc, there, out))
        waited, rc, out = meanwhile("read", "--to-me", "--latest", "20")
        check("so does read", waited and rc == 0 and "> hi" in out.splitlines(), "%s %d %s" % (waited, rc, out[-300:]))

        rc, out = cl("a", "invite", "--name", "zoe")
        spare = next((line for line in out.splitlines() if line.startswith("im1")), "")

        # Many at once: a table with a row for each name, for this user alone.
        names, table = path("a", "names.txt"), path("a", "invites.csv")
        with open(names, "w", encoding="utf-8") as f:
            f.write("\ufeffjuniper\n\n# the night shift\npickle  # brings the telescope\nbob\nzoe\n")
        rc, out = cl("a", "invite", "--each", names, "--to", table, "--ttl", "7d")
        check("invite --each leaves out a name that is taken or has an open invite, says why, and goes on", rc == 1
              and "2 invites in " in out and "left out bob: " in out and "is taken" in out
              and "left out zoe: has an invite that nobody has used yet" in out and "2 of 4 names left out" in out, out)
        with open(table, encoding="utf-8", newline="") as f:
            rows = list(csv.reader(f))
        inside = [[json.loads(run(a.bin, "invite-info", re.search("im1[A-Za-z0-9]+", line)[0])) for line in row[2:]] for row in rows[1:]]
        days = [(datetime.datetime.fromisoformat(row[1].replace("Z", "+00:00")) - datetime.datetime.now(datetime.timezone.utc)).total_seconds() / 86400
                for row in rows[1:]]
        check("each row has a name, its time and a line for each system, with an invite for that name", len(rows) == 3
              and [r[0] for r in rows[1:]] == ["juniper", "pickle"] and all(6.9 < d <= 7.01 for d in days)
              and all(i["names"] == [r[0]] for r, two in zip(rows[1:], inside) for i in two)
              and all("join.sh | bash -s -- 'im1" in r[2] and "install.ps1 | iex; currents join im1" in r[3] for r in rows[1:]),
              [r[:2] for r in rows])
        check("nobody else can read the table", os.name == "nt" or os.stat(table).st_mode & 0o777 == 0o600)
        with open(table, "rb") as f:
            was = f.read()
        rc, out = cl("a", "invite", "--each", names, "--to", table)
        with open(table, "rb") as f:
            check("a table that is there is not written over", rc == 1 and "is there already" in out and f.read() == was, out)
        with open(names, "w") as f:
            f.write("fern\nFern\n")
        rc, out = cl("a", "invite", "--each", names, "--to", path("a", "other.csv"))
        rc2, out2 = cl("a", "invite", "--name", "fern", "--ttl", "8d")
        listed = cl("a", "invite", "list")[1]
        check("a name that is there twice, or more than 7 days: refused, and nobody is invited", rc == 1 and "Fern is repeated on lines 1 and 2" in out
              and rc2 == 2 and "7d at most" in out2 and "fern" not in listed and "juniper" in listed
              and not os.path.exists(path("a", "other.csv")), out + out2)

        before = state()
        for name in ("alice", "carol"):
            rc, out = cl("a", "start", name, "--no-relay", *fresh("a"))
            check("start %s where a node runs: refused, and says how to invite" % name,
                  rc == 1 and "already has a node" in out and "It is running" in out and "currents invite" in out, out)
        stop("a")
        says = "It may be restarting; if it stays away, start it with: currents restart"
        check("any command says how to start a node that is not running", wait_for(lambda: says in cl("a", "who")[1])[0])
        rc, out = cl("a", "start", "alice", "--no-relay", *fresh("a"))
        took = []  # whoever waits for a node does so for 15 s: one try that is shorter didn't, however slow the machine is
        while len(took) < 3 and not (took and took[-1] < 15):
            began = time.monotonic()
            cl("a", "who")
            took.append(time.monotonic() - began)
        check("without waiting for one that is off", took[-1] < 15, " ".join("%.1fs" % t for t in took))
        check("where it does not run: refused, and says how to start it", rc == 1 and "It is not running" in out
              and "currents restart" in out, out)
        check("and nothing on that computer has changed", state() == before)

        stop("b")
        wait_for(lambda: "cannot reach" in cl("b", "who")[1])
        # From here on b's node has its config in another folder, and is away, as in a restart. Nothing may take its place.
        os.rename(path("b", "node"), path("b", "old-node"))
        for args in (("start", "zoe", "--no-relay"), ("start", "bob", "--no-relay"), ("join", spare)):
            rc, out = cl("b", *args, *fresh("b"))
            check("%s %.3s where a node was seen before: refused, and nothing is set up" % args[:2], spare and rc == 1
                  and "may only be restarting" in out and "--api 127.0.0.1:PORT" in out and "currents forget %d" % ports["b"][0] in out
                  and not os.path.exists(path("b", "node")) and not os.path.exists(path("b", "identities", "zoe.json")), out)
        rc, out = cl("b", "who")
        check("any command there says to wait, and names neither start nor join", rc == 1 and "it may be restarting" in out
              and "currents start" not in out and "currents join" not in out, out)

        def hint(host):  # what an agent without CURRENTS_URL reads; asked directly, the usual address may be in use here
            im, at = client_module(), "127.0.0.1:%d" % ports["b"][0]
            im.DIR, im.MAIL = path(host), "http://" + at
            return im.not_running(at)
        os.environ.pop("CURRENTS_URL", None)
        check("join and start are named only where no node was ever seen", "it may be restarting" in hint("b")
              and "currents start" not in hint("b") and "currents start NAME" in hint("nobody"), hint("b") + hint("nobody"))
        rc, out = cl("b", "nodekey", "--bin", a.bin)
        theirs = run(a.bin, "pubkey", path("b", "old-node", "node.seed"))
        check("nodekey there prints the key of that node and makes none", rc == 0 and out == theirs
              and not os.path.exists(path("b", "node")), out)
        rc, out = cl("b", "nodekey", "--bin", a.bin, "--config", path("b", "second", "config.json"))
        check("nodekey --config for a new folder still makes a new one", rc == 0 and out.startswith("ed25519:") and out != theirs, out)
        rc, out = cl("b", "start", "bob", "--no-relay", *fresh("beside b"))
        check("start does not take over a key made for another network", rc == 1 and "already has a key for bob" in out
              and not os.path.exists(path("b", "node")), out)
        rc, out = cl("b", "start", "zoe", "--no-relay", *fresh("beside b"))
        check("at an address of its own a second node is set up beside it", rc == 0 and "done: you are zoe" in out.splitlines(), out)

        # A node whose start took too long for `start`: it runs, for carol, who has no key yet.
        im, asked = client_module(), []
        (api, udp), im.DIR = ports["c"], path("c")
        network = run(a.bin, "network-id")
        im.first_run(path("c", "node", "config.json"), {"names": ["carol", "carol."], "network": network, "relay": []},
                     argparse.Namespace(bin=a.bin, api="127.0.0.1:%d" % api, listen="127.0.0.1:%d" % udp))
        rc, out = cl("c", "start", "dora", "--no-relay", *fresh("c"))
        check("start for another name leaves that node alone", rc == 1 and "already has a node" in out, out)
        rc, out = cl("c", "start", "carol", "--no-relay", *fresh("c"))
        check("start for its own name goes on where it stopped", rc == 0 and "done: you are carol" in out.splitlines()
              and load("c", "node", "members.json")["network"] == network, out)

        # `start` while a join on the same computer waits for the inviting one, which is off just then.
        for host in ("host", "guest"):
            ports[host] = free_port(), free_port(socket.SOCK_DGRAM)
        cl("host", "start", "hazel", "--no-relay", *fresh("host"))
        invite = next((line for line in cl("host", "invite", "--name", "olive")[1].splitlines() if line.startswith("im1")), "")
        stop("host")
        wait_for(lambda: not answers(ports["host"][0]))
        joined, started = [], []
        one = threading.Thread(target=lambda: joined.extend(cl("guest", "join", invite, "--wait", "90", *fresh("guest"))))
        one.start()
        wait_for(lambda: answers(ports["guest"][0]))
        time.sleep(2)  # its first run is over, and it asks
        # The inviting node comes back only once this one has said that it waits: a client can need seconds to start.
        script, looked = path("guest", "waits.py"), path("guest", "looked")
        with open(script, "w") as f:
            f.write(WAITS)
        two = threading.Thread(target=lambda: started.extend(cl("guest", "start", "poppy", "--no-relay", *fresh("guest"), script=script, CLIENT=a.currents, LOOKED=looked)))
        two.start()
        wait_for(lambda: started or os.path.exists(looked), timeout=60)
        two.join(1)
        waits = two.is_alive() and os.path.exists(looked)
        rc, out = cl("host", "restart", "--bin", a.bin)
        one.join()
        two.join()
        check("start during a join waits for it", waits and "just joining or starting a network" in started[1], (waits, started))
        check("and that join goes through", rc == 0 and joined[0] == 0 and "joined as olive" in joined[1], (out, joined))
        check("then start says that this computer has a node, and changes nothing", started[0] == 1 and "already has a node" in started[1]
              and not [n for n in os.listdir(path("guest", "node")) if n.startswith("unused-")]
              and load("guest", "node", "members.json")["network"] == load("host", "node", "members.json")["network"], started)

        # Which relay it would set up, asked without starting a node.

        def instead(config, inv, args):
            asked.append(inv["relay"])
            raise im.Fail("stop here")
        im.first_run, im.DIR = instead, path("d")
        for extra in ([], ["--relay", "https://relay.example.org"]):
            sys.argv = ["currents", "start", "dora", "--bin", a.bin, "--api", "127.0.0.1:%d" % ports["d"][0], *extra]
            try:
                im.main()
            except SystemExit:
                pass
        check("the relay is iroh's public ones unless told otherwise", asked == [["n0"], ["https://relay.example.org"]], str(asked))
    finally:
        stop("a")
        stop("b")
        stop("c")
        stop("host")
        stop("guest")
    report(work)


if __name__ == "__main__":
    main()

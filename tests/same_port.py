#!/usr/bin/env python3
"""A node whose config names no UDP port has the one of last time again: after its program was killed, and after `currents restart`. Where
another program has that port by then, the node starts at another one and the letter still arrives. Two nodes on one computer that start at
the same time have their own again. Real nodes and the real client on loopback.

  python3 tests/same_port.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import alone  # noqa: F401 - first: a home folder of its own
import concurrent.futures
import json
import os
import re
import signal
import socket

from two_nodes import check, client_env, client_module, has_ended, free_port, report, run, run_client, suite_args, wait_for

SOON = 30  # seconds within which a letter is there, from a node that has just started


def main():
    a, work = suite_args("currents")
    im, api = client_module(), {}

    def folder(who, *names):
        return os.path.join(work, who, "client", *names)

    def go(who, *words, **more):
        home = os.path.join(work, who, "home")
        os.makedirs(home, exist_ok=True)
        port = api.setdefault(who, free_port())
        if words[0] in ("start", "join"):
            words += ("--bin", a.bin, "--api", "127.0.0.1:%d" % port, "--no-notify", "--no-autostart")
        return run_client(a.currents, client_env(folder(who), port, HOME=home, USERPROFILE=home, PYTHONUTF8="1", **more), *words, timeout=150)

    def kill(who):
        with open(folder(who, "node", "node.pid")) as f:
            pid = int(f.read())
        began = im.proc_start(pid)
        os.kill(pid, getattr(signal, "SIGKILL", signal.SIGTERM))
        return has_ended(im, pid, began, 30)

    def ports(who):
        """[IPv4, IPv6] as the node wrote them down, 0 for none."""
        rows = run(a.bin, "query", folder(who, "node", "config.json"), "SELECT v FROM settings WHERE k = 'udp_ports'").split("\n")
        return [int(p) for p in json.loads(rows[0])[0].split()] if rows[0] else [0, 0]

    def held(port):
        return im.udp_taken("", port)

    def letter(who, text):
        """Starts the node, or ends the one that runs and starts it anew, and sends. Whether moss has the letter soon."""
        rc, up = go(who, "restart", "--bin", a.bin)
        if rc:
            return False, up
        rc, out = go(who, "send", "--to", "moss", text)
        there, took = wait_for(lambda: go("moss", "read", "--to-me", "--peek", "--latest", "50")[1].count(text) == 1, timeout=SOON, every=.2)
        print("  %s: %s" % (text, "with moss after %.1f s" % took if there else "not with moss after %d s" % SOON))
        return rc == 0 and bool(there), up + "\n" + out

    taken = None
    try:
        rc, out = go("moss", "start", "moss", "--no-relay", "--listen", "127.0.0.1:%d" % free_port(socket.SOCK_DGRAM))
        check("moss, whose computer stays on", rc == 0, out)
        for who in ("reed", "kit"):
            rc, out = go("moss", "invite", "--name", who)
            code = re.search("im1[A-Za-z0-9]{20,}", out)
            rc, out = go(who, "join", code[0] if code else "")
            with open(folder(who, "node", "config.json")) as f:
                chosen = json.load(f)["iroh_port"]
            check("%s joins, on the same computer, and its config names no port" % who, rc == 0 and chosen == 0, (chosen, out))
        first = ports("reed")
        check("the port is written down, and the node has it", first and first[0] and held(first[0]), first)
        check("two nodes on one computer have two ports", ports("kit") and ports("kit")[0] != first[0], (first, ports("kit")))

        for n in range(3):
            gone = kill("reed")
            free = wait_for(lambda: not held(first[0]), timeout=30)[0]
            arrived, out = letter("reed", "after the program was killed, %d." % n)
            check("killed, and started again: the same ports, and the letter arrives", gone and free and arrived and ports("reed") == first
                  and held(first[0]), (gone, free, first, ports("reed"), out))
        arrived, out = letter("reed", "after a restart.")
        check("restart of a node that runs: the same ports", arrived and ports("reed") == first and held(first[0]), (first, ports("reed"), out))

        # Another program takes the port while the node is away.
        kill("reed")
        wait_for(lambda: not held(first[0]), timeout=30)
        taken = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        taken.bind(("", first[0]))
        rc, out = go("reed", "restart", "--bin", a.bin)
        quick = ["from another port, %d." % n for n in range(3)]   # in quick succession, right after the start
        with concurrent.futures.ThreadPoolExecutor(3) as pool:
            sent = list(pool.map(lambda text: go("reed", "send", "--to", "moss", text), quick))
        got, took = wait_for(lambda: all(go("moss", "read", "--to-me", "--peek", "--latest", "50")[1].count(t) == 1 for t in quick), timeout=SOON, every=.2)
        print("  three from another port: %s" % ("with moss after %.1f s" % took if got else "not all with moss after %d s" % SOON))
        arrived, out = rc == 0 and got and not any(r for r, _ in sent), "%s %s" % (out, sent)
        now = ports("reed")
        check("another program has the port: the node runs at another one, and three letters at once arrive", arrived and now and now[0] not in (0, first[0]) and held(now[0]), (first, now, out))
        taken.close()
        taken = None
        kill("reed")
        wait_for(lambda: not held(now[0]), timeout=30)
        arrived, out = letter("reed", "at the new port.")
        check("  from then on it keeps that one", arrived and ports("reed") == now, (now, ports("reed"), out))

        # Both killed, and started at the same time.
        had = [ports(who) for who in ("reed", "kit")]
        for n in range(3):
            for who in ("reed", "kit"):
                kill(who)
            free = wait_for(lambda: not any(held(p[0]) for p in had), timeout=30)[0]
            with concurrent.futures.ThreadPoolExecutor(2) as pool:
                got = list(pool.map(lambda who: letter(who, "both at once, %s, %d." % (who, n)), ("reed", "kit")))
            at = [ports(who) for who in ("reed", "kit")]
            check("two nodes of one computer start at once: each has its own ports again, and both letters arrive", free and all(ok for ok, _ in got)
                  and at == had and all(p[0] for p in at), (free, had, at, [out for _, out in got]))
    finally:
        if taken:
            taken.close()
        for who in api:
            go(who, "stop")
        report(work)


if __name__ == "__main__":
    main()

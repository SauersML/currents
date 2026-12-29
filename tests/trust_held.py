#!/usr/bin/env python3
"""The trust file while others have it open: twelve computers join, and meanwhile the owner there runs `allow` and `remove`, and
another program reads the file again and again. Windows then refuses to open or to replace it for a moment. Every join and every
command goes through, and the file holds what all of them did.

  python3 tests/trust_held.py --bin target/debug/currents-node --currents clients/currents.py [--count N] [--workdir DIR]
"""
import json
import os
import re
import signal
import socket
import threading
import time
from concurrent.futures import ThreadPoolExecutor

from two_nodes import check, client_env, free_port, report, run_client, suite_args


def main():
    a, work = suite_args("currents", count=12)
    early, late = ["early%d" % i for i in range(4)], ["late%d" % i for i in range(a.count)]
    hosts = ["hub"] + early + late
    ports = {h: (free_port(), free_port(socket.SOCK_DGRAM)) for h in hosts}

    def path(host, *names):
        return os.path.join(work, host, *names)

    def cl(host, *args):
        return run_client(a.currents, client_env(path(host), ports[host][0], CLAUDE_CONFIG_DIR=path(host, "claude")), *args, timeout=200)

    def fresh(host):
        api, udp = ports[host]
        return "--bin", a.bin, "--api", "127.0.0.1:%d" % api, "--listen", "127.0.0.1:%d" % udp, "--no-notify"

    def join(host):
        return cl(host, "join", invites[host], *fresh(host))

    trust, stop, held = path("hub", "node", "members.json"), threading.Event(), [0]

    def reader():
        while not stop.is_set():
            try:
                with open(trust, "rb") as f:
                    f.read()
                    time.sleep(0.01)
                held[0] += 1
            except PermissionError:
                pass
            time.sleep(0.005)

    try:
        rc, out = cl("hub", "start", "fern", "--no-relay", *fresh("hub"))
        if not check("the first computer", rc == 0, out[-400:]):
            return report(work)
        invites = {}
        for h in early + late:
            rc, out = cl("hub", "invite", "--name", h)
            invites[h] = (re.search(r"im1[\w-]+", out) or [""])[0]
        if not check("an invite for each", all(invites.values()), out[-300:]):
            return report(work)
        got = [join(h) for h in early]
        if not check("four are in before", all(rc == 0 for rc, _ in got), str([o[-300:] for rc, o in got if rc])):
            return report(work)
        threads = [threading.Thread(target=reader, daemon=True) for _ in range(2)]
        for t in threads:
            t.start()
        with ThreadPoolExecutor(a.count) as pool:
            joins = [pool.submit(join, h) for h in late]
            said = [cl("hub", *c) for c in (("allow", "early0."), ("remove", "early2"), ("allow", "early1."), ("remove", "early3"))]
            got = [j.result() for j in joins]
        stop.set()
        for t in threads:
            t.join()
        bad = [(h, o[-400:]) for h, (rc, o) in zip(late, got) if rc or "joined as " + h not in o]
        check("%d joins while the file is read, allowed in and removed from" % a.count, not bad, "%d failed; the file was held %d times. %s" % (len(bad), held[0], bad[:2]))
        bad = [o[-400:] for rc, o in said if rc]
        check("and every allow and remove went through", not bad, str(bad[:2]))
        with open(trust, encoding="utf-8") as f:
            now = json.load(f)
        names = {n["names"][0]: n["names"] for n in now["nodes"]}
        right = {"fern", *early[:2], *late}
        check("the trust file holds all of it", set(names) == right and all(h + "." in names[h] for h in early[:2]),
              "missing: %s; still there: %s; %s" % (sorted(right - set(names)), sorted(set(names) - right), {h: names.get(h) for h in early[:2]}))
    finally:
        stop.set()
        for h in hosts:
            try:
                with open(path(h, "node", "node.pid")) as f:
                    os.kill(int(f.read()), signal.SIGTERM)
            except (OSError, ValueError):
                pass
    report(work)


if __name__ == "__main__":
    main()

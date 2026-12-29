#!/usr/bin/env python3
"""Fifty computers join with their invites at the same moment, with real nodes and the real client, and every one gets in.
Each has tried once before, while the inviting node was off, so that all fifty nodes are up when the moment comes: this
also shows that the same command can be run again after a failed try, and once more after it worked.

  python3 tests/join_many.py --bin target/debug/currents-node --currents clients/currents.py [--count N] [--workdir DIR]

JOIN_BIN and JOIN_CLIENT: another build and client for those who join (an older release).
"""
import alone  # noqa: F401 - first: a home folder of its own
import csv
import json
import os
import re
import signal
import socket
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor

from two_nodes import Network, check, free_port, report, suite_args, wait_for


def reserve_descriptors(count):
    # This one process holds two port reservations per host, both ends of
    # stdout and stderr pipes, and a temporary pair of exec error descriptors.
    if os.name != "posix":
        return
    import resource
    soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    need = 8 * count + 64
    if soft == resource.RLIM_INFINITY or soft >= need:
        return
    if hard != resource.RLIM_INFINITY and hard < need:
        raise SystemExit("join_many: allow %d open files for %d hosts or reduce --count" % (need, count))
    resource.setrlimit(resource.RLIMIT_NOFILE, (need, hard))


def main():
    a, work = suite_args("currents", count=50)
    reserve_descriptors(a.count)
    join_bin, join_client = os.environ.get("JOIN_BIN", a.bin), os.environ.get("JOIN_CLIENT", a.currents)
    names = ["agent%d" % i for i in range(a.count)]
    ports = {n: (free_port(socket.SOCK_DGRAM), free_port()) for n in names}
    net = Network(a.bin, work, {"hub": ["fern"]}, 3, a.currents)
    folder = {n: os.path.join(work, n) for n in names}

    def join(name, wait):
        udp, api = ports[name]
        env = dict(os.environ, CURRENTS_DIR=folder[name], CURRENTS_URL="http://127.0.0.1:%d" % api)
        began = time.time()
        p = subprocess.run([sys.executable, join_client, "join", invites[name], "--config", os.path.join(folder[name], "node", "config.json"),
                            "--bin", join_bin, "--api", "127.0.0.1:%d" % api, "--listen", "127.0.0.1:%d" % udp, "--wait", str(wait),
                            "--no-notify"], env=env, capture_output=True, text=True, timeout=400)
        return p.returncode, p.stdout.strip(), p.stderr.strip(), time.time() - began

    try:
        if not net.start():
            return report(work)
        net.agent("hub", "fern")
        with open(os.path.join(work, "names.txt"), "w") as f:
            f.write("\n".join(names))
        table = os.path.join(work, "invites.csv")
        rc, out = net.client("hub", "invite", "--each", os.path.join(work, "names.txt"), "--to", table, "--config", os.path.join(work, "hub.json"))
        check("an invite for each of %d" % a.count, rc == 0, out[-300:])
        with open(table, newline="") as f:
            invites = {r["name"]: re.search("im1\\w+", r["macOS or Linux"])[0] for r in csv.DictReader(f)}
        net.nodes["hub"].stop()

        with ThreadPoolExecutor(6) as pool:
            first = list(pool.map(lambda n: join(n, 1), names))
        check("while the inviting node is off, each gets a reply line", all(rc == 0 and out.startswith("imr1") for rc, out, _, _ in first),
              next((out + err for rc, out, err, _ in first if rc or not out.startswith("imr1")), "")[-400:])
        if not check("the inviting node is back", net.nodes["hub"].start()):
            return report(work)

        gate = threading.Barrier(a.count, timeout=60)

        def at_once(name):
            gate.wait()
            return join(name, 60)

        with ThreadPoolExecutor(a.count) as pool:
            got = list(pool.map(at_once, names))
        bad = [(n, (out + err)[-300:]) for n, (rc, out, err, _) in zip(names, got) if rc or not out.startswith("joined as " + n)]
        took = sorted(t for _, _, _, t in got)
        check("%d joins at the same moment: every one gets in" % a.count, not bad,
              "%d failed; seconds: first %.1f, middle %.1f, p95 %.1f, last %.1f %s"
              % (len(bad), took[0], took[len(took) // 2], took[(95 * len(took) - 1) // 100], took[-1], bad[:2]))
        with open(os.path.join(work, "trust-hub.json")) as f:
            trusted = sorted(n["names"][0] for n in json.load(f)["nodes"])
        check("and the inviting node trusts each for its own name", trusted == sorted(names + ["fern"]), "%d nodes" % len(trusted))
        rc, out, err, _ = join(names[0], 60)
        with open(os.path.join(work, "trust-hub.json")) as f:
            after = sorted(n["names"][0] for n in json.load(f)["nodes"])
        check("the same command once more says so and changes nothing",
              rc == 0 and out.startswith("already joined as %s; nothing was changed" % names[0]) and after == trusted, (out + err)[-300:])

        def refused():
            with open(os.path.join(work, "hub.log"), encoding="utf-8", errors="replace") as f:
                return f.read().count("local trust file refused")

        check("the inviting node calls none of its own changes to the trust file refused", refused() == 0, "%d times" % refused())
        with open(os.path.join(work, "trust-hub.json")) as f:
            older = dict(json.load(f), seq=1)
        with open(os.path.join(work, "trust-hub.json"), "w") as f:
            json.dump(older, f)
        check("an older trust file put in its place is refused, and the log says so", wait_for(refused)[0])
    finally:
        net.stop()
        for n in names:
            try:
                with open(os.path.join(folder[n], "node", "node.pid")) as f:
                    os.kill(int(f.read()), signal.SIGTERM)
            except (OSError, ValueError):
                pass
    report(work)


if __name__ == "__main__":
    main()

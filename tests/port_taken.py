#!/usr/bin/env python3
"""`currents restart` where nothing else starts the node, and another program answers on its port from the moment on in which the old node
is gone. Free again soon, the node runs; taken for good, the command says by whom. Any other reason to stop is said at once.

  python3 tests/port_taken.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import alone  # noqa: F401 - first: a home folder of its own
import os
import re
import socket
import threading
import time

from two_nodes import check, client_env, free_port, report, run_client, suite_args, wait_for

WINDOWS = os.name == "nt"


class StandIn:
    """Takes the port as soon as the node lets go of it, and answers there for SECS seconds."""
    def __init__(self, port, secs):
        self.port, self.secs, self.since, self.over = port, secs, None, False
        looks = threading.Event()
        self.thread = threading.Thread(target=self.run, args=(looks,), daemon=True)
        self.thread.start()
        looks.wait()

    def run(self, looks):
        while not self.over:
            s = socket.socket()
            # On Windows REUSEADDR would take the port from the node that has it.
            s.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE if WINDOWS else socket.SO_REUSEADDR, 1)
            try:
                s.bind(("127.0.0.1", self.port))
                s.listen(50)
                break
            except OSError:
                s.close()
                looks.set()
                time.sleep(.0005)
        self.since = time.monotonic()
        looks.set()
        s.settimeout(.05)
        while time.monotonic() < self.since + self.secs and not self.over:
            try:
                s.accept()[0].close()
            except OSError:
                pass
        s.close()

    def end(self):
        self.over = True
        self.thread.join()


def main():
    a, work = suite_args("currents")
    api, udp = free_port(), free_port(socket.SOCK_DGRAM)
    folder, home = os.path.join(work, "client"), os.path.join(work, "home")
    os.makedirs(home)
    env = client_env(folder, api, HOME=home, USERPROFILE=home, PYTHONUTF8="1")

    def cl(*args):
        began = time.monotonic()
        rc, out = run_client(a.currents, env, *args, timeout=150)
        return rc, out, time.monotonic() - began

    def runs():
        return cl("--as", "alice", "whoami")[0] == 0

    try:
        rc, out, _ = cl("start", "alice", "--no-relay", "--no-notify", "--bin", a.bin, "--api", "127.0.0.1:%d" % api, "--listen", "127.0.0.1:%d" % udp)
        check("the node runs", rc == 0, out)
        for secs in (.5, 3):
            other = StandIn(api, secs)
            rc, out, took = cl("restart", "--bin", a.bin)
            check("another program has the port for %s s: restart tries again, and the node runs" % secs, other.since and rc == 0 and "the node runs again" in out and runs(), (rc, out, took))
            other.end()
            if rc:
                cl("restart", "--bin", a.bin)
            says = re.search(r"^currents: port %d is taken by .+\. Trying again, for up to 15 seconds$" % api, out, re.M)
            check("  and it says what it waits for only if that takes longer", bool(says) == (secs > 2) or WINDOWS and secs > 2, out)

        # For good. Another command meanwhile waits and starts no second node.
        other, second = StandIn(api, 600), []
        def restart_too():
            wait_for(lambda: other.since, timeout=60, every=.05)
            time.sleep(1)
            second.append((time.monotonic(), cl("restart", "--bin", a.bin), time.monotonic()))
        t = threading.Thread(target=restart_too)
        t.start()
        rc, out, took = cl("restart", "--bin", a.bin)
        ended = time.monotonic()
        check("the port stays taken: after some 15 s it ends, and says why and what to do", rc == 1 and 12 < took < 35 and out.count("Trying again") == 1
              and re.search(r"currents: the node stopped at start: binding 127\.0\.0\.1:%d: port %d is taken by .+\"api_listen\" in .+ Run this again when that is solved" % (api, api), out),
              (rc, took, out))
        t.join(1)
        check("  a second restart waits for the first", not second, second)
        other.end()
        t.join()
        check("  and then starts the node", second and second[0][1][0] == 0 and second[0][2] >= ended and runs(), second)

        # Another reason.
        trust = os.path.join(folder, "node", "members.json")
        with open(trust, "rb") as f:
            was = f.read()
        with open(trust, "wb") as f:
            f.write(was.replace(b'"seq"', b'"sEq"'))
        rc, out, took = cl("restart", "--bin", a.bin)
        check("a trust file that isn't valid is said at once", rc == 1 and "stopped at start" in out and "Trying again" not in out and (took < 10 or WINDOWS), (rc, took, out))
        with open(trust, "wb") as f:
            f.write(was)
        rc, out, _ = cl("restart", "--bin", a.bin)
        check("  and mended, the node runs", rc == 0 and runs(), out)
    finally:
        cl("stop")
    report(work)


if __name__ == "__main__":
    main()

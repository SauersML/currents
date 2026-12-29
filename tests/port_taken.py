#!/usr/bin/env python3
"""`currents restart` where nothing else starts the node, and another program answers on its port from the moment on in which the old node
is gone. Free again soon, the node runs; taken for good, the command says by whom. Any other reason to stop is said at once.

  python3 tests/port_taken.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import alone  # noqa: F401 - first: a home folder of its own
import os
import re
import socket
import subprocess
import sys
import threading
import time

from two_nodes import check, client_env, free_port, report, run_client, suite_args, wait_for

WINDOWS = os.name == "nt"


class StandIn:
    """Takes the port as soon as the node lets go of it, and answers there until end(). When that is goes by what
    has happened, never by the clock: a slow computer needs seconds for what a fast one does at once."""
    def __init__(self, port):
        self.port, self.since, self.over = port, None, False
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
        while not self.over:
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

    class Restart:
        """`currents restart`, and what it has said so far."""
        def __init__(self):
            self.began, self.took, self.said = time.monotonic(), None, []
            self.p = subprocess.Popen([sys.executable, a.currents, "restart", "--bin", a.bin], env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            self.thread = threading.Thread(target=self.read, daemon=True)
            self.thread.start()

        def read(self):
            for line in self.p.stdout:
                self.said.append(line.decode("utf-8", "replace"))
            self.p.wait()
            self.took = time.monotonic() - self.began

        def text(self):
            return "".join(self.said)

        def end(self):
            self.thread.join(150)
            return self.p.returncode, self.text(), self.took

    def runs():
        return cl("--as", "alice", "whoami")[0] == 0

    def refused():
        # How many nodes have ended because the port was taken.
        with open(os.path.join(folder, "node", "node.log"), encoding="utf-8", errors="replace") as f:
            return len(re.findall(r"^Error: binding .* is taken by ", f.read(), re.M))

    try:
        rc, out, _ = cl("start", "alice", "--no-relay", "--no-notify", "--bin", a.bin, "--api", "127.0.0.1:%d" % api, "--listen", "127.0.0.1:%d" % udp)
        check("the node runs", rc == 0, out)
        says = re.compile(r"^currents: port %d is taken by .+\. Trying again, for up to 15 seconds\r?$" % api, re.M)
        for what, enough in (("until the new node has ended for it", lambda r, was: refused() > was), ("until restart says so", lambda r, was: "Trying again" in r.text())):
            other, was = StandIn(api), refused()
            r = Restart()
            seen = wait_for(lambda: enough(r, was) or r.took is not None, timeout=60, every=.02)[0] and enough(r, was)
            other.end()
            rc, out, took = r.end()
            check("another program has the port %s: restart tries again, and the node runs" % what, seen and other.since and refused() > was and rc == 0 and "the node runs again" in out and runs(),
                  (seen, refused() - was, rc, out, took))
            if rc:
                cl("restart", "--bin", a.bin)
        check("  it says by whom the port is taken, and for how long it tries", len(says.findall(out)) == 1, out)

        # For good. Another command meanwhile waits and starts no second node.
        other = StandIn(api)
        r = Restart()
        wait_for(lambda: "Trying again" in r.text() or r.took is not None, timeout=60, every=.02)
        second = Restart()
        rc, out, took = r.end()
        check("the port stays taken: after some 15 s it ends, and says why and what to do", rc == 1 and took > 12 and len(says.findall(out)) == 1
              and re.search(r"currents: the node stopped at start: binding 127\.0\.0\.1:%d: port %d is taken by .+\"api_listen\" in .+ Run this again when that is solved" % (api, api), out),
              (rc, took, out))
        other.end()
        rc, out, _ = second.end()
        check("  a second restart waited for the first, and then starts the node", rc == 0 and out.split() == "the node runs again".split() and runs(), (rc, out))

        # Another reason.
        trust = os.path.join(folder, "node", "members.json")
        with open(trust, "rb") as f:
            was = f.read()
        with open(trust, "wb") as f:
            f.write(was.replace(b'"seq"', b'"sEq"'))
        rc, out, took = cl("restart", "--bin", a.bin)
        check("a trust file that isn't valid is said, and not taken for the port", rc == 1 and "stopped at start" in out and "Trying again" not in out, (rc, took, out))
        with open(trust, "wb") as f:
            f.write(was)
        rc, out, _ = cl("restart", "--bin", a.bin)
        check("  and mended, the node runs", rc == 0 and runs(), out)
    finally:
        cl("stop")
    report(work)


if __name__ == "__main__":
    main()

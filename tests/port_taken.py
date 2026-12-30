#!/usr/bin/env python3
"""`currents restart` where nothing else starts the node, and another program answers on its port from the moment on in which the old node
is gone. Free again soon, the node runs; taken for good, the command says by whom. Any other reason to stop is said at once. And where the
other program is a node too, neither `restart` nor a command that starts the node takes it for this computer's.

  python3 tests/port_taken.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import alone  # noqa: F401 - first: a home folder of its own
import json
import os
import re
import shlex
import signal
import socket
import subprocess
import sys
import threading
import time

from two_nodes import check, client_env, client_module, free_port, report, run_client, suite_args, wait_for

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


FIRST_THEIRS = """import os, socket, subprocess, sys, time
node, config, note, port = %r, %r, %r, %d
if sys.argv[1] == "run" and not os.path.exists(note):
    ended = subprocess.run([node, *sys.argv[1:]]).returncode if os.path.exists(note + "-after") else None
    p = subprocess.Popen([node, "run", config], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    with open(note, "w") as f:
        f.write(str(p.pid))
    while p.poll() is None and socket.socket().connect_ex(("127.0.0.1", port)):
        time.sleep(.05)
    if ended is not None:
        sys.exit(ended)
os.execv(node, [node, *sys.argv[1:]])
"""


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
            check("  the line about it comes only if the second try fails too", "Trying again" not in out or refused() - was > 1, (refused() - was, out))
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
        check("  a second restart waited for the first, and then starts the node", rc == 0 and out.strip().splitlines()[0].strip() == "the node runs again" and runs(), (rc, out))

        # Another reason.
        trust = os.path.join(folder, "node", "members.json")
        with open(trust, "rb") as f:
            was = f.read()
        with open(trust, "wb") as f:
            f.write(was.replace(b'"seq"', b'"sEq"'))
        rc, out, took = cl("restart", "--bin", a.bin)
        check("a trust file that isn't valid is said, and not taken for the port", rc == 1 and "stopped at start" in out and "Trying again" not in out, (rc, took, out))

        # One that ends without a word, as after a crash: how it ended is said, and not the reason of the one before, which still stands in the
        # log. Python stands in for it, which finds no file "run" and ends with 2.
        im = client_module()
        try:
            im.start_node(sys.executable, os.path.join(folder, "node", "config.json"))
            said = "it started"
        except im.NodeStopped as e:
            said = str(e)
        check("a node that gives no reason: its exit code is said, and no older reason", said.startswith("it gave no reason (exit code 2); the last in its log: ")
              and "sEq" not in said, said)
        if not WINDOWS:
            silent = os.path.join(work, "silent-node")
            for how, words in (("kill -9 $$", "it gave no reason (signal 9)"), ("exit 101", "it gave no reason (exit code 101)"),
                               # What the system says of a program that it can't run, and an internal error, whose second line says what it was.
                               ("echo 'libc.so.6: version GLIBC_9 not found'; exit 1", "it gave no reason (exit code 1); the last in its log: libc.so.6: version GLIBC_9 not found"),
                               ("printf 'ERROR internal error, please report it: panicked at a.rs:1:2:\\nout of bounds\\n'; exit 101",
                                "internal error, please report it: panicked at a.rs:1:2: out of bounds (exit code 101)")):
                with open(silent, "w") as f:
                    f.write("#!/bin/sh\n[ \"$1\" = run ] || exec %s \"$@\"\n%s\n" % (shlex.quote(a.bin), how))
                os.chmod(silent, 0o755)
                rc, out, _ = cl("restart", "--bin", silent)
                check("  restart says it, too: %s" % words, rc == 1 and "the node stopped at start: %s. Run this again" % words in out, (rc, out))
        with open(trust, "wb") as f:
            f.write(was)
        rc, out, _ = cl("restart", "--bin", a.bin)
        check("  and mended, the node runs", rc == 0 and runs(), out)

        # The other program is the node of somebody else's home here, and answers as nodes do. A script that `restart` takes for the node
        # program begins it first: that is the moment in between. Not on Windows, where a script can't stand in for a program.
        if not WINDOWS:
            theirs = os.path.join(work, "theirs")
            os.makedirs(os.path.join(theirs, "home"))
            their_port = free_port()
            their_env = client_env(os.path.join(theirs, "client"), their_port, HOME=os.path.join(theirs, "home"), PYTHONUTF8="1")
            rc, out = run_client(a.currents, their_env, "start", "bob", "--no-relay", "--no-notify", "--bin", a.bin, "--api", "127.0.0.1:%d" % their_port,
                                 "--listen", "127.0.0.1:%d" % free_port(socket.SOCK_DGRAM), timeout=150)
            check("another home has a node", rc == 0, out)
            run_client(a.currents, their_env, "stop", timeout=150)
            config = os.path.join(theirs, "client", "node", "config.json")
            with open(config) as f:
                c = json.load(f)
            c["api_listen"] = "127.0.0.1:%d" % api
            with open(config, "w") as f:
                json.dump(c, f)
            note, first = os.path.join(theirs, "pid"), os.path.join(work, "currents-node")
            with open(first, "w") as f:
                f.write("#!/bin/sh\nexec %s - \"$@\" <<'END'\n" % shlex.quote(sys.executable) + FIRST_THEIRS % (a.bin, config, note, api) + "END\n")
            os.chmod(first, 0o755)

            def free():
                with socket.socket() as s:
                    return s.connect_ex(("127.0.0.1", api)) != 0

            def end_theirs():
                if os.path.exists(note):
                    with open(note) as f:
                        os.kill(int(f.read()), signal.SIGTERM)
                    os.unlink(note)
                    wait_for(free, timeout=30)
            whose = r"end the other node that answers at 127\.0\.0\.1:%d%s, or give .*\"api_listen\" in .*The key there is ed25519:\S{12}, this computer's node has ed25519:\S{12} and doesn't run"
            try:
                rc, out, took = cl("restart", "--bin", first)
                check("another home's node took the port: restart says what to do and whose node answers, and not that this one runs",
                      rc == 1 and "runs again" not in out and re.search(whose % (api, r" \(process \d+\)"), out), (rc, took, out))
                rc, out, took = cl("restart", "--bin", a.bin)
                check("  and so does the next one, which changes nothing", rc == 1 and re.search(whose % (api, ""), out) and "Nothing was changed" in out, (rc, took, out))
            finally:
                end_theirs()
            rc, out, _ = cl("restart", "--bin", a.bin)
            check("  the other one has ended: this one runs", rc == 0 and runs(), out)

            # This one ends for another reason, and then theirs takes the port: both are said. (With the port taken first, the node says only that.)
            with open(note + "-after", "w"):
                pass
            with open(trust, "wb") as f:
                f.write(was.replace(b'"seq"', b'"sEq"'))
            try:
                rc, out, took = cl("restart", "--bin", first)
                check("theirs answers and the trust file isn't valid: restart says both", rc == 1 and "the trust file" in out and "is not valid" in out
                      and re.search(whose % (api, ""), out), (rc, took, out))
            finally:
                end_theirs()
                os.unlink(note + "-after")
                with open(trust, "wb") as f:
                    f.write(was)
            rc, out, _ = cl("restart", "--bin", a.bin)
            check("  both mended, this one runs", rc == 0 and runs(), out)

            # Its key with so much space before it that this client, which reads the first 200 characters, finds none; the node does.
            with open(os.path.join(folder, "node", "config.json")) as f:
                seed = os.path.join(folder, "node", json.load(f)["node_key_file"])
            with open(seed) as f:
                key = f.read()
            with open(seed, "w") as f:
                f.write(" " * 200 + key)
            rc, out, _ = cl("restart", "--bin", a.bin)
            with open(seed, "w") as f:
                f.write(key)
            check("its own key can't be read: restart says that it could not be compared", rc == 0 and "the node runs again" in out and "could not be compared" in out, (rc, out))

            # A command that finds the node gone starts it, and theirs takes the port in between.
            with open(os.path.join(folder, "node", "node.pid")) as f:
                os.kill(int(f.read().split()[0]), signal.SIGKILL)
            wait_for(free, timeout=30)
            tool = dict(env, CURRENTS_TOOLS="1", PATH=work + os.pathsep + env["PATH"])
            send = ("--as", "alice", "send", "--to", "alice", "a kettle")
            try:
                rc, out = run_client(a.currents, tool, *send, timeout=150)
                check("a command starts the node and theirs takes the port: it doesn't say that it started this one", rc == 1 and "started this computer's node" not in out
                      and ("is taken by" in out or "says its key is" in out), (rc, out))
                rc, out = run_client(a.currents, tool, *send, timeout=150)
                check("  nor does the next one send anything to theirs, and it says what to do", rc == 1 and "says its key is" in out
                      and "End the other node that answers there, or give this computer's node a port of its own" in out, (rc, out))
            finally:
                end_theirs()
            rc, out = run_client(a.currents, dict(tool, PATH=os.path.dirname(a.bin) + os.pathsep + env["PATH"]), *send, timeout=150)
            check("  the other one has ended: the next command starts this one, and sends", rc == 0 and "started this computer's node" in out, (rc, out))
    finally:
        cl("stop")
    report(work)


if __name__ == "__main__":
    main()

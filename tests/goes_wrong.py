#!/usr/bin/env python3
"""The client when things around it go wrong: a sandbox, another program at the node's address, a node's program
that doesn't run, a reader that goes away, Ctrl-C, bytes that are no text, a full disk. It says what is so and what helps,
never ends in a Python error, and no letter is passed over.

  python3 tests/goes_wrong.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import http.server
import json
import os
import shlex
import signal
import subprocess
import sys
import threading
import time

from two_nodes import Network, check, client_env, free_port, report, run_client, suite_args, wait_for


def patched(net, h, lines, *args, **env):
    """The client with LINES of Python run before it."""
    code = "import os, sys, runpy\n%s\nsys.argv = sys.argv[1:]\nrunpy.run_path(sys.argv[0], run_name='__main__')" % lines
    p = subprocess.run([sys.executable, "-c", code, net.currents, *args], env=net.env(h, **env), capture_output=True, text=True, timeout=60, cwd=net.work)
    return p.returncode, (p.stdout + p.stderr).strip()


def reader_that_goes_away(net):
    """`read --to-me | head -1`: what was not shown still comes to a watch."""
    if os.name == "nt":
        return
    watch = subprocess.Popen([sys.executable, net.currents, "watch", "--until"], env=net.env("a"), stdout=subprocess.DEVNULL)
    wait_for(lambda: net.client("b", "send", "--to", "moss", "wakes the watch %d" % time.time())[0] == 0 and watch.poll() is not None, timeout=60, every=2)
    for i in range(6):
        net.client("b", "send", "--to", "moss", "watched %d %s" % (i, "word " * 4000))
    wait_for(lambda: "watched 5" in net.client("a", "read", "--to-me", "--peek", "--json")[1], timeout=60, every=1)
    cursor = [os.path.join(net.dir("a"), f) for f in os.listdir(net.dir("a")) if f.endswith("-moss-main.last")]
    check("a watch was there", len(cursor) == 1, str(cursor))
    with open(cursor[0]) as f:
        before = f.read()
    for more in ("", " --json"):
        subprocess.run(["/bin/sh", "-c", "%s %s read --to-me --latest 20%s | head -c 100 >%s" % (shlex.quote(sys.executable), shlex.quote(net.currents), more, os.devnull)],
                       env=net.env("a"), timeout=60)
        with open(cursor[0]) as f:
            check("read --to-me%s into head: the watch doesn't pass what nobody saw" % more, f.read() == before)
    net.client("a", "read", "--to-me", "--latest", "20")
    with open(cursor[0]) as f:
        check("read to its end does move it", f.read() != before)

    def unread():
        return sum(r["unread"] for r in json.loads(net.client("a", "list", "--json")[1]) if r["id"] == "dm:fern+moss")
    net.client("a", "current", "read", "@fern")
    net.client("b", "send", "--to", "moss", "a short one")
    check("a short one is unread", wait_for(unread, timeout=60, every=1)[0])
    for args in (("current", "read", "@fern", "--json"), ("current", "read", "@fern")):
        p = subprocess.Popen([sys.executable, net.currents, *args], env=net.env("a"), stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        p.stdout.close()
        p.wait(60)
        check("%s for a reader that is gone: it stays unread" % " ".join(args), unread())
    net.client("a", "current", "read", "@fern", "--json")
    check("and is read once it was shown", not unread())


def in_a_sandbox(net):
    """Codex runs its commands without the network and with a home folder that can't be written to."""
    if os.name == "nt":
        return
    shut = """import errno, socket
def no(*_, **__): raise PermissionError(errno.EPERM, "Operation not permitted")
socket.socket.connect = no
was = os.open
def look(path, flags, *a, **k):
    if flags & (os.O_WRONLY | os.O_RDWR | os.O_CREAT) and str(path) != os.devnull: raise PermissionError(errno.EPERM, "Operation not permitted", path)
    return was(path, flags, *a, **k)
os.open = look
import builtins; plain = builtins.open
def look2(path, mode="r", *a, **k):
    if isinstance(path, str) and set(mode) & set("wa+x"): raise PermissionError(errno.EPERM, "Operation not permitted", path)
    return plain(path, mode, *a, **k)
builtins.open = look2"""
    session = {"CODEX_THREAD_ID": "0a1b2c3d-1111-2222-3333-444455556666"}
    for args in (("read",), ("--as", "moss", "whoami")):
        rc, out = patched(net, "a", shut, *args, **session)
        check("%s in a sandbox says that it is in one, and what to do" % args[-1], rc == 1 and "sandbox" in out and "mail tools" in out, out)
    rc, out = patched(net, "a", shut, "check", **session)
    check("check in a sandbox blames no other program", rc == 1 and "another program" not in out and "sandbox" in out and " N8" in out, out)


def another_program_there(net, bin_):
    """Port 8787 is also where the servers of other tools stand."""
    class Other(http.server.BaseHTTPRequestHandler):
        says = b""

        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Length", str(len(self.says)))
            self.end_headers()
            self.wfile.write(self.says)

        def log_message(self, *_):
            pass
    port = free_port()
    server = http.server.ThreadingHTTPServer(("127.0.0.1", port), Other)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    folder = os.path.join(net.work, "beside-another")
    env = client_env(folder, port)
    try:
        for says in (b"<html>Hello World!</html>", b"[]", b"null", b"{}", b'{"envelope_version": 2, "auth": null}'):
            Other.says = says
            rc, out = run_client(net.currents, env, "start", "sorrel", "--no-notify", "--no-relay", "--bin", bin_, "--api", "127.0.0.1:%d" % port,
                                 "--listen", "127.0.0.1:%d" % free_port())
            check("start where another program answers %s: it says so, with a line that works" % says.decode(), rc == 1 and "another program" in out
                  and "--api 127.0.0.1:" in out and "a node already" not in out and "Traceback" not in out, out[-600:])
            check("and nothing is set up", not os.path.exists(os.path.join(folder, "node", "config.json")))
            rc, out = run_client(net.currents, env, "read")
            check("read there: words, no Python error", rc == 1 and "Traceback" not in out and "char 0" not in out and "node" in out, out[-600:])
    finally:
        server.shutdown()
        server.server_close()


def main():
    a, work = suite_args("currents")
    net = Network(a.bin, work, {"a": ["moss", "moss."], "b": ["fern"]}, 2, a.currents)
    try:
        net.start()
        for h, name in (("a", "moss"), ("b", "fern")):
            net.agent(h, name)
            check("%s is there" % name, net.client(h, "whoami")[0] == 0)
        check("fern can write to moss", wait_for(lambda: net.client("b", "send", "--to", "moss", "the first")[0] == 0, timeout=60, every=1)[0])
        reader_that_goes_away(net)
        in_a_sandbox(net)
        another_program_there(net, a.bin)
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

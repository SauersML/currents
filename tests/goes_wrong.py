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
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time

from two_nodes import Network, check, client_env, client_module, free_port, has_ended, report, req, run_client, suite_args, wait_for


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
        check("%s in a sandbox says that it is in one, and what to do" % args[-1], rc == 1 and "sandbox" in out and "mail tools" in out
              and "outside the sandbox" not in out and "asks its user" not in out, out)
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


def own_node_that_is_silent(net, bin_):
    """This computer's node, set up with --config elsewhere, is so slow that it doesn't answer: it is no other program."""
    if os.name == "nt":
        return
    port, folder = free_port(), os.path.join(net.work, "silent")
    env, config = client_env(os.path.join(folder, "client"), port), os.path.join(folder, "elsewhere", "config.json")
    os.makedirs(os.path.dirname(config))
    words = ("--no-notify", "--no-relay", "--bin", bin_, "--api", "127.0.0.1:%d" % port, "--listen", "127.0.0.1:%d" % free_port(socket.SOCK_DGRAM))
    rc, out = run_client(net.currents, env, "start", "sorrel", *words, "--config", config)
    check("a node with its config elsewhere", rc == 0, out[-600:])
    if rc:
        return
    with open(os.path.join(folder, "elsewhere", "node.pid")) as f:
        pid = int(f.read())
    im = client_module()
    began = im.proc_start(pid)
    try:
        run_client(net.currents, env, "whoami")
        os.kill(pid, signal.SIGSTOP)
        rc, out = run_client(net.currents, env, "start", "wren", *words)
        check("start beside our own node that is silent: it may come back, and nothing is set up", rc == 1 and "has had a node" in out
              and "another program" not in out and not os.path.exists(os.path.join(folder, "client", "node", "config.json")), out[-600:])
    finally:
        os.kill(pid, signal.SIGCONT)
        os.kill(pid, signal.SIGTERM)
    check("the node has ended", began and has_ended(im, pid, began))  # not by a command: that one waits half a minute for it to come back
    class Other(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b"<html>Hello World!</html>")

        def log_message(self, *_):
            pass
    server = http.server.ThreadingHTTPServer(("127.0.0.1", port), Other)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        rc, out = run_client(net.currents, env, "start", "wren", *words)
        check("another program that answers in its place is still called that", rc == 1 and "another program" in out, out[-600:])
    finally:
        server.shutdown()
        server.server_close()


def program_that_does_not_run(net):
    """A currents-node for another system, or with a C library that is too old here."""
    if os.name == "nt":
        return
    folder = os.path.join(net.work, "no-program")
    os.makedirs(folder)
    env = client_env(os.path.join(folder, "client"), free_port())
    for how, body in (("says why", "echo 'currents-node: libc.so.6: version GLIBC_2.39 not found' >&2; exit 1"), ("is ended by the system", "kill -9 $$")):
        exe = os.path.join(folder, "currents-node")
        with open(exe, "w") as f:
            f.write("#!/bin/sh\n%s\n" % body)
        os.chmod(exe, 0o755)
        api = ("--no-notify", "--api", "127.0.0.1:%d" % free_port())
        for args in (("start", "sorrel", *api, "--bin", exe), ("join", "im1abc", *api, "--bin", exe), ("nodekey", "--bin", exe)):
            rc, out = run_client(net.currents, env, *args)
            check("%s with a node's program that %s" % (args[0], how), rc == 1 and "Traceback" not in out and "currents-node doesn't run here" in out
                  and "Copy the whole invite" not in out and (how != "says why" or "GLIBC_2.39" in out), out[-500:])
    rc, out = run_client(net.currents, env, "join", "im1abc", *api, "--bin", net.nodes["a"].bin)
    check("an invite that is none is still called so", rc == 1 and "Copy the whole invite" in out, out)


def ctrl_c(net):
    """While the program still loads, and while the node is started again."""
    if os.name == "nt":
        return
    signal.signal(signal.SIGINT, signal.default_int_handler)  # a job in the background may have it left out, and what it starts would, too
    slow = "import time\nclass Slow:\n    def find_spec(self, name, *_):\n        if name == 'uuid': print('loading', flush=True); time.sleep(20)\nsys.meta_path.insert(0, Slow())"
    p = subprocess.Popen([sys.executable, "-c", "import sys, runpy\n%s\nsys.argv = sys.argv[1:]\nrunpy.run_path(sys.argv[0], run_name='__main__')" % slow, net.currents, "whoami"],
                         env=net.env("a"), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    p.stdout.readline()
    p.send_signal(signal.SIGINT)
    said = p.communicate(timeout=30)[1]
    check("Ctrl-C while it loads: no Python error", p.returncode in (130, -signal.SIGINT) and not said, "%s %s" % (p.returncode, said[-300:]))
    rc, out = patched(net, "a", "import time\nwas = time.sleep\ndef stop(*_): raise KeyboardInterrupt\ntime.sleep = stop", "wait", "--timeout", "5")
    check("Ctrl-C later says nothing", rc in (3, 130) and "Traceback" not in out, "%s %s" % (rc, out))
    config, empty = os.path.join(net.work, "a.json"), os.path.join(net.work, "empty")
    os.makedirs(empty)
    rc, out = net.client("a", "restart", "--config", config, PATH=empty + ":/bin:/usr/bin")
    check("a restart that finds no program to start stops nothing", rc == 1 and "not on PATH" in out and net.client("a", "whoami")[0] == 0, out)
    rc, out = patched(net, "a", "was = os.kill\ndef stop(*a): was(*a); raise KeyboardInterrupt\nos.kill = stop", "restart", "--config", config, "--bin", net.nodes["a"].bin)
    check("Ctrl-C in a restart: that the node may be off, and what starts it", rc == 130 and "restart --config " in out, "%s %s" % (rc, out))
    net.nodes["a"].stop()
    net.start("a")


def bytes_that_are_no_text(net):
    if os.name == "nt":
        return
    def cl(*args):
        p = subprocess.run([os.fsencode(x) for x in (sys.executable, net.currents)] + [x if isinstance(x, bytes) else x.encode() for x in args],
                           env=net.env("a"), capture_output=True, timeout=60)
        return p.returncode, (p.stdout + p.stderr).decode("utf-8", "replace")
    rc, out = cl("send", "--to", b"f\xffrn", "x")
    check("a name with a byte that is no text is refused in words", rc == 1 and "nobody named" in out and "Traceback" not in out and "object repr" not in out, out[-400:])
    rc, out = cl("send", "--to", "moss", b"caf\xe9")
    check("a letter in another encoding: nothing goes out, and it says why", rc == 1 and "UTF-8" in out and "nothing was sent" in out, out)
    rc, out = cl("send", "--to", "moss", "caf\u00e9 \\ud83c \U0001f389")
    check("a letter that only writes such a sign down goes out", rc == 0, out)


def full_disk(net):
    full = "import shutil, collections\nshutil.disk_usage = lambda p: collections.namedtuple('u', 'total used free')(10**9, 10**9, 4096)"
    refuse = "\nimport urllib.request, urllib.error, io\nwas = urllib.request.OpenerDirector.open\ndef no(self, req, *a, **k):\n    if '/api/node' in req.full_url: return was(self, req, *a, **k)\n" \
             "    raise urllib.error.HTTPError(req.full_url, 500, 'Internal Server Error', {}, io.BytesIO(b'{\"error\": \"server error\"}'))\nurllib.request.OpenerDirector.open = no"
    rc, out = patched(net, "a", full + refuse, "whoami")
    check("a node that fails on a full disk: it's the disk", rc == 1 and "disk is full" in out, out)
    rc, out = patched(net, "a", refuse, "whoami")
    check("one that fails with room on the disk: not the disk", rc == 1 and "server error" in out and "disk" not in out, out)


def no_room_for_the_client(net):
    """The client's own small notes find no room: reading works all the same, and what a person decides is not lost in silence."""
    no = "real = os.fsync\ndef fsync(fd): raise OSError(28, 'No space left on device')\nos.fsync = fsync"
    net.client("b", "send", "--to", "moss", "for a full disk")
    wait_for(lambda: "for a full disk" in net.client("a", "read", "--peek", "--latest", "5")[1], timeout=60, every=1)
    session = {"CURRENTS_SESSION": "codex:0b0e7c5e-1111-4222-8333-444455556666"}
    rc, out = patched(net, "a", no, "--as", "moss", "read", "--latest", "5", **session)
    check("with no room for its notes, read shows the letters", rc == 0 and "for a full disk" in out and "Traceback" not in out, out[-600:])
    check("and says once that nothing could be noted", out.count("disk is full") == 1, out[-600:])
    rc, out = patched(net, "a", no, "name", "tests", **session)
    check("a name that somebody chooses isn't lost in silence", rc == 1 and "disk is full" in out, out[-400:])


def no_room_for_the_node(net):
    """The node may write no more, though the disk has room, as with a quota: reading goes on, and what doesn't is said."""
    if not sys.platform.startswith("linux"):
        return  # elsewhere nobody can take the room of a program that runs
    import resource
    node = net.nodes["a"]
    log = os.path.join(net.work, "a.log")

    def said(words):
        with open(log, encoding="utf-8", errors="replace") as f:
            return f.read().count(words)
    hard = resource.prlimit(node.proc.pid, resource.RLIMIT_FSIZE)[1]
    net.client("b", "send", "--to", "moss", "before it was full")
    wait_for(lambda: "before it was full" in net.client("a", "read", "--peek", "--latest", "5")[1], timeout=60, every=1)
    resource.prlimit(node.proc.pid, resource.RLIMIT_FSIZE, (0, hard))
    try:
        rc, out = net.client("a", "read", "--peek", "--latest", "5")
        check("a node that can write nothing: the letters can be read", rc == 0 and "before it was full" in out, out[-600:])
        rc, out = net.client("a", "read", "--to-me")
        check("also without --peek", rc == 0 and "before it was full" in out, out[-600:])
        once = net.token("a")
        got = [req("GET", net.api["a"], "/api/messages?latest=1", token=once)[0] for _ in range(2)]
        check("a token still works only once", got == [200, 401], got)
        for i in range(5):
            rc, out = net.client("a", "send", "--to", "fern", "while it is full %d" % i)
        check("a letter isn't sent, and it says why and what then", rc == 1 and "disk is full" in out and "was not sent" in out and "server error" not in out, out[-600:])
        rc, out = net.client("a", "check")
        check("check names it, though the disk has room", rc == 1 and "can write nothing" in out and "D3" in out, out[-1500:])
        rc, out = net.client("b", "send", "--to", "moss", "from elsewhere while it was full")
        check("another computer can send to it meanwhile", rc == 0, out)
        time.sleep(5)  # long enough for the letter to be offered to the node that can't keep it
        rc, out = net.client("a", "read", "--peek", "--latest", "20")
        check("that letter isn't shown before it can be kept", rc == 0 and "from elsewhere" not in out, out[-600:])
        write = net.token("a")
        st, r = req("POST", net.api["a"], "/api/messages", write, {"to": "fern", "text": "with one token"})
        check("what writes is refused before its token counts", st == 507 and "was not sent" in str(r), (st, r))
        check("the node runs", node.proc.poll() is None)
    finally:
        resource.prlimit(node.proc.pid, resource.RLIMIT_FSIZE, (hard, hard))
    rc, out = wait_for(lambda: (lambda r: r if r[0] == 0 else None)(net.client("a", "send", "--to", "fern", "with room again")), timeout=30, every=1)[0] or (1, "")
    check("with room again a letter goes out, without a restart", rc == 0, out)
    check("and arrives", wait_for(lambda: "with room again" in net.client("b", "read", "--peek", "--latest", "5")[1], timeout=60, every=1)[0])
    came = wait_for(lambda: net.client("a", "read", "--peek", "--latest", "20")[1].count("from elsewhere while it was full"), timeout=120, every=1)[0]
    check("the letter that came from another computer while it was full arrives by itself, once", came == 1, came)
    check("check has nothing to say of it any more", wait_for(lambda: "can write nothing" not in net.client("a", "check")[1], timeout=30, every=3)[0])
    st, r = req("POST", net.api["a"], "/api/messages", write, {"to": "fern", "text": "with one token"})
    check("so the very same request goes through now", st == 201, (st, r))
    check("the used token stays used", req("GET", net.api["a"], "/api/messages?latest=1", token=once)[0] == 401)
    check("the log says it once, not for each try", said("nothing more can be written") <= 1 and said("there is room again") == 1 and said("disk I/O error") + said("is full") <= 2,
          (said("nothing more can be written"), said("there is room again"), said("disk I/O error"), said("is full")))
    with open(log, encoding="utf-8", errors="replace") as f:
        print("the log's end:\n" + f.read()[-2500:])


def taken_away(net, limited):
    """The folder of a node that waits for room is taken away: that is no full disk, so it starts anew instead of waiting for ever."""
    import resource
    lone = Network(net.nodes["a"].bin, os.path.join(net.work, "lone"), {"c": ["reed"]}, 2, net.currents)
    node, config = lone.nodes["c"], os.path.join(lone.work, "c.json")
    with open(config, "w") as f:
        json.dump(node.cfg, f)
    said = []
    node.proc = subprocess.Popen([node.bin, "run", config], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, preexec_fn=limited)
    threading.Thread(target=lambda: said.extend(iter(node.proc.stdout.readline, b"")), daemon=True).start()
    try:
        waits = wait_for(lambda: b"starts by itself" in b"".join(said) or node.proc.poll() is not None, timeout=30, every=0.2)[0]
        check("a node without a store finds no room, and waits", waits and node.proc.poll() is None, b"".join(said)[-1500:])
        if node.proc.poll() is None:
            shutil.rmtree(node.cfg["data_dir"])
            hard = resource.prlimit(node.proc.pid, resource.RLIMIT_FSIZE)[1]
            resource.prlimit(node.proc.pid, resource.RLIMIT_FSIZE, (hard, hard))
            check("its folder is gone meanwhile: with room it starts all the same", wait_for(node._up, timeout=40, every=0.5)[0], b"".join(said)[-1500:])
    finally:
        node.stop()


def start_without_room(net):
    """A node is started while nothing can be written: it is said, nothing is stopped or lost for it, and it starts once there is room."""
    if os.name == "nt":
        return
    import resource
    node, config = net.nodes["a"], os.path.join(net.work, "a.json")

    def limited(size=0):
        resource.setrlimit(resource.RLIMIT_FSIZE, (size, resource.getrlimit(resource.RLIMIT_FSIZE)[1]))

    def restart(size=0):
        p = subprocess.run([sys.executable, net.currents, "restart", "--config", config, "--bin", node.bin], env=net.env("a"), cwd=net.work,
                           stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=120, preexec_fn=lambda: limited(size))
        return p.returncode, p.stdout.decode(errors="replace")
    net.client("b", "send", "--to", "moss", "before the start")
    wait_for(lambda: "before the start" in net.client("a", "read", "--peek", "--latest", "5")[1], timeout=60, every=1)
    rc, out = restart()
    check("restart without room: it says so", rc == 1 and "disk is full" in out and "Traceback" not in out, out[-800:])
    check("and the node that runs is left, and read", node.proc.poll() is None and "before the start" in net.client("a", "read", "--peek", "--latest", "5")[1])
    rc, out = restart(512 << 10)
    check("restart with less room than a node may need: the one that runs is left, too", rc == 1 and "disk is full" in out and node.proc.poll() is None, out[-800:])
    if not node._up():  # so that the rest is looked at all the same
        node.stop()
        node.start()
    once = net.token("a")
    check("a token is used", req("GET", net.api["a"], "/api/messages?latest=1", token=once)[0] == 200)
    node.stop()
    rc, out = restart()
    check("restart of one that is off: it says so, too", rc == 1 and "disk is full" in out and "Traceback" not in out, out[-800:])
    if not sys.platform.startswith("linux"):
        check("node a starts again", node.start())
        return  # elsewhere nobody can give the room back to a program that runs
    taken_away(net, limited)
    said, note = [], os.path.join(node.cfg["data_dir"], "waits-for-room")
    # Room for a small file, and not for a start.
    node.proc = subprocess.Popen([node.bin, "run", config], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, preexec_fn=lambda: limited(16 << 10))
    threading.Thread(target=lambda: said.extend(iter(node.proc.stdout.readline, b"")), daemon=True).start()
    words = lambda: b"".join(said).decode(errors="replace")
    wait_for(lambda: "starts by itself" in words() or node.proc.poll() is not None, timeout=30, every=0.2)
    check("a node that finds no room says what is wrong and what helps", "the disk is full" in words() and "Make some room" in words() and "tries at once" in words() and "currents restart" in words(), words()[-1500:])
    check("and doesn't blame the log beside its store, which has the newest letters", "aside" not in words(), words()[-1500:])
    left = ""
    if os.path.exists(note):
        with open(note) as f:
            left = f.read()
    check("it leaves word in its folder that it waits, for the client", left.split()[:1] == [str(node.proc.pid)], left)
    enough = int((left.split() + ["0"] * 3)[2])
    check("and how much room is enough: for the log beside its store, and some more", enough >= (1 << 20) and "%d MB are enough" % -(-enough // 10 ** 6) in words(), (left, words()[-900:]))
    time.sleep(12)  # it has looked for room once by then
    check("it waits, says it once, and answers nobody", node.proc.poll() is None and words().count("can't start") == 1 and not node._up(), words()[-1500:])
    if node.proc.poll() is None:
        hard = resource.prlimit(node.proc.pid, resource.RLIMIT_FSIZE)[1]
        resource.prlimit(node.proc.pid, resource.RLIMIT_FSIZE, (hard, hard))
    check("with room it starts by itself", wait_for(node._up, timeout=40, every=0.5)[0], words()[-1500:])
    check("and its word that it waits is gone", not os.path.exists(note))
    if not node._up():
        node.stop()
        node.start()
    rc, out = net.client("a", "read", "--peek", "--latest", "5")
    check("the letters are there", rc == 0 and "before the start" in out, out[-600:])
    check("the token that was used before counts no more", req("GET", net.api["a"], "/api/messages?latest=1", token=once)[0] == 401)
    rc, out = net.client("a", "send", "--to", "fern", "after the start")
    check("and a letter goes out", rc == 0, out)


def no_key_yet(net):
    rc, out = run_client(net.currents, client_env(os.path.join(net.work, "nobody"), free_port()), "identity", "show")
    check("identity show before there is any: no agent called None", rc == 1 and "None" not in out and "currents whoami" in out, out)
    whole, asked = (run_client(net.currents, client_env(os.path.join(net.work, "nobody"), free_port()), w) for w in ("--help", "help"))
    check("currents help, as docs/harnesses.md has it, is currents --help", asked == whole and whole[0] == 0, asked[1])


def restart_without_a_program(net):
    """A restart whose program can't run here: it says why, and the node that runs goes on; also where launchd or systemd runs it."""
    if os.name == "nt":
        return
    config, folder = os.path.join(net.work, "a.json"), os.path.join(net.work, "no-restart")
    home, stubs, calls = os.path.join(folder, "home"), os.path.join(folder, "stubs"), os.path.join(folder, "calls")
    broken = os.path.join(folder, "currents-node")
    mac = sys.platform == "darwin"
    services = os.path.join(home, *(("Library", "LaunchAgents") if mac else (".config", "systemd", "user")))
    for d in (stubs, services):
        os.makedirs(d)

    def program(path, data):
        with open(path, "wb") as f:
            f.write(data)
        os.chmod(path, 0o755)
    for name in ("launchctl", "systemctl"):
        program(os.path.join(stubs, name), b'#!/bin/sh\necho "$*" >> %s\n' % shlex.quote(calls).encode())
    node = net.nodes["a"].proc.pid if hasattr(net.nodes["a"], "proc") else None

    def runs_on():
        return net.client("a", "whoami")[0] == 0 and (node is None or net.nodes["a"].proc.poll() is None)
    kinds = ((b"\x7fELF\x02\x01\x01\x00 of another processor", "for another processor"),
             (b"#!/bin/sh\necho 'Error: this system is too old' >&2\nexit 1\n", "that says why not"))
    for data, kind in kinds:
        program(broken, data)
        env = {"HOME": home, "PATH": stubs + ":/usr/bin:/bin:/usr/sbin:/sbin"}
        rc, out = net.client("a", "restart", "--config", config, "--bin", broken, **env)
        check("restart with a program %s: words, and the node goes on" % kind, rc == 1 and "doesn't run here" in out and runs_on(), out)
        service = os.path.join(services, "org.example.goes-wrong" + (".plist" if mac else ".service"))
        with open(service, "w") as f:
            f.write("<array><string>%s</string><string>run</string><string>%s</string></array>" % (broken, config) if mac
                    else "[Service]\nExecStart=%s run %s\n" % (broken, config))
        rc, out = net.client("a", "restart", "--config", config, **env)
        did = open(calls).read() if os.path.exists(calls) else ""
        check("the same where the system runs it", rc == 1 and "doesn't run here" in out and runs_on()
              and not any(w in did for w in ("kickstart", "bootstrap", "restart")), out + did)
        # Started through another program: the node's is among its words.
        line = "%s run %s" % (broken, config)
        for by, words in (("env", ["/usr/bin/env", broken, "run", config]), ("nice", ["/usr/bin/nice", "-n", "5", broken, "run", config]), ("a shell", ["/bin/sh", "-c", line])):
            with open(service, "w") as f:
                f.write("<array>%s</array>" % "".join("<string>%s</string>" % x for x in words) if mac
                        else "[Service]\nExecStart=%s\n" % " ".join('"%s"' % x for x in words))
            if os.path.exists(calls):
                os.unlink(calls)
            rc, out = net.client("a", "restart", "--config", config, **env)
            did = open(calls).read() if os.path.exists(calls) else ""
            check("the same where the system starts it through %s" % by, rc == 1 and "doesn't run here" in out and runs_on()
                  and not any(w in did for w in ("kickstart", "bootstrap", "restart")), out + did)
        os.unlink(service)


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
        own_node_that_is_silent(net, a.bin)
        program_that_does_not_run(net)
        ctrl_c(net)
        bytes_that_are_no_text(net)
        full_disk(net)
        no_room_for_the_client(net)
        no_room_for_the_node(net)
        start_without_room(net)
        no_key_yet(net)
        restart_without_a_program(net)
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

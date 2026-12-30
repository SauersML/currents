#!/usr/bin/env python3
"""The disk fills up between a waiter's claim of a letter and the moment in which it has to give it back: the session was closed, or it
didn't take the letter. The next waiter still finds it, and brings it once.

  python3 tests/no_room.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import alone  # noqa: F401 - first: a home folder of its own
import json
import os
import queue
import socket
import subprocess
import sys
import threading
import time

from two_nodes import check, client_env, client_module, free_port, report, run_client, suite_args, wait_for

# The client, for which no new file finds room if its name begins as the file CURRENTS_TEST_FULL says ("" is every file). "all": nor can a
# file that is there be written over, as where the file system puts each change into new room.
CLIENT = """import errno, importlib.util, os, sys
spec = importlib.util.spec_from_file_location("currents", sys.argv[1])
im = importlib.util.module_from_spec(spec)
spec.loader.exec_module(im)
real = im.write_private
def now():
    try:
        with open(os.environ["CURRENTS_TEST_FULL"]) as f:
            return f.read()
    except FileNotFoundError:
        return None
def write_private(path, *args, **more):
    full = now()
    if full is not None and (full == "all" or os.path.basename(path).startswith(full)):
        raise OSError(errno.ENOSPC, "No space left on device", path)
    return real(path, *args, **more)
def write(*args, real=os.write):
    if now() == "all":
        raise OSError(errno.ENOSPC, "No space left on device")
    return real(*args)
im.write_private, os.write = write_private, write
sys.argv = sys.argv[1:]
im.main()
"""


def main():
    a, work = suite_args("currents")
    api, udp = free_port(), free_port(socket.SOCK_DGRAM)
    folder, home, full = os.path.join(work, "client"), os.path.join(work, "home"), os.path.join(work, "full")
    os.makedirs(home)
    env = client_env(folder, api, HOME=home, USERPROFILE=home, PYTHONUTF8="1", CURRENTS_TEST_FULL=full)
    im = client_module()
    im.DIR, im.MAIL = folder, env["CURRENTS_URL"]
    running = []

    def cl(*args, input=None, **more):
        return run_client(a.currents, dict(env, **more), *args, timeout=120, input=input)

    def fills_up(names=""):
        with open(full + ".new", "w") as f:
            f.write(names)
        os.replace(full + ".new", full)

    def letter(to, text):
        rc, out = cl("--as", "alice.fern", "send", "--to", to, "-", input=text)
        if rc:
            check("a letter to %s goes out" % to, False, out)

    def start(name, *args, event=None, **more):
        p = subprocess.Popen([sys.executable, "-c", CLIENT, a.currents, "--as", name, *args], env=dict(env, **more), stdin=subprocess.PIPE,
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        running.append(p)
        if event is not None:
            p.stdin.write(json.dumps(event).encode())
            p.stdin.close()
            p.stdin = None
        return p

    def cursor(name):
        found = [n for n in os.listdir(folder) if n.startswith("watch-") and "-%s-notify" % name in n and n.endswith(".last")]
        return im.read_cursor(os.path.join(folder, found[0])) if found else 0

    def moved_past(name):
        # Another waiter of NAME claims a later letter.
        with open(os.path.join(folder, "identities", name + ".json")) as f:
            ident = json.load(f)
        return wait_for(lambda: im.notify_claim(ident, im.start_cursor(ident, "notify")[0])[0], timeout=20)[0]

    def ready(name):
        cl("--as", name, "whoami")
        with open(os.path.join(folder, "identities", name + ".json")) as f:
            ident = json.load(f)
        wait_for(lambda: im.api(ident, "GET", "/api/messages?to_me=1")["messages"], timeout=20)  # the node's first letter
        cl("--as", name, "read", "--to-me")  # read, so it isn't new to its program
        im.start_cursor(ident, "notify")

    class Bridge:
        """A program that runs `notify bridge`, as Pi's extension and OpenCode's plugin do."""
        def __init__(self, name, *args):
            self.p, self.heard = start(name, "notify", "bridge", *args), queue.Queue()
            threading.Thread(target=lambda: [self.heard.put(json.loads(line)) for line in self.p.stdout], daemon=True).start()

        def say(self, **event):
            self.p.stdin.write((json.dumps(event) + "\n").encode())
            self.p.stdin.flush()

        def next(self, kind, timeout=30):
            until = time.time() + timeout
            while time.time() < until:
                try:
                    m = self.heard.get(timeout=max(.01, until - time.time()))
                except queue.Empty:
                    break
                if m["type"] == kind:
                    return m
            return {}

        def end(self):
            self.p.stdin.close()
            self.p.wait(30)

    def once(what, heard, text, nack=False):
        mail = heard.next("mail", 75)
        check(what, text in mail.get("text", ""), mail)
        if mail:
            heard.say(type="ack", batch=mail["batch"], **({"session": mail["session"]} if "session" in mail else {}))
            check("once", not heard.next("mail", 6))

    try:
        rc, out = cl("start", "alice", "--no-relay", "--bin", a.bin, "--api", "127.0.0.1:%d" % api, "--listen", "127.0.0.1:%d" % udp)
        check("the node runs", rc == 0, out)
        for n in ("fern", "claude", "pi", "code", "agy"):
            ready("alice." + n)

        # Claude Code: its window is closed in the seconds between the claim and the wake.
        me, event = "alice.claude", {"hook_event_name": "SessionStart", "session_id": "0b0e7c5e-1111-4222-8333-444455556666"}

        def window():
            p = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(600)"])
            running.append(p)
            return p
        letter(me, "a hoarse bittern")
        before, w = cursor(me), window()
        hook = start(me, "notify", "hook", event=event, CLAUDE_PID=str(w.pid))
        claimed = wait_for(lambda: cursor(me) > before, timeout=30, every=.05)[0]
        fills_up()
        w.kill()
        w.wait()
        said = hook.communicate(timeout=60)[1].decode()
        check("Claude Code's window is closed after the claim, on a full disk: nobody is woken", claimed and "bittern" not in said, (claimed, said))
        os.unlink(full)
        w = window()
        hook = start(me, "notify", "hook", event=event, CLAUDE_PID=str(w.pid))
        try:
            said = hook.communicate(timeout=40)[1].decode()
        except subprocess.TimeoutExpired:
            hook.kill()
            said = ""
        check("the next window gets the letter", hook.returncode == 2 and "a hoarse bittern" in said, (hook.returncode, said))
        hook = start(me, "notify", "hook", event=event, CLAUDE_PID=str(w.pid))
        time.sleep(8)
        check("once", hook.poll() is None, hook.poll())
        w.kill()

        # Pi: the session doesn't take the letter, or ends.
        pi = Bridge("alice.pi")
        pi.next("state")
        letter("alice.pi", "a second bittern")
        mail = pi.next("mail")
        fills_up()
        pi.say(type="nack", batch=mail.get("batch"))
        time.sleep(2)
        os.unlink(full)
        once("Pi didn't take a letter, on a full disk: it comes again", pi, "a second bittern")
        letter("alice.pi", "a drum in the reeds")
        mail = pi.next("mail")
        fills_up("all")
        pi.say(type="nack", batch=mail.get("batch"))
        time.sleep(2)
        os.unlink(full)
        once("Pi didn't take a letter, on a disk that takes nothing at all: it comes again", pi, "a drum in the reeds")
        letter("alice.pi", "a third bittern")
        mail = pi.next("mail")
        fills_up()
        pi.end()
        os.unlink(full)
        pi = Bridge("alice.pi")
        once("Pi ended with a letter open, on a full disk: the next one gets it", pi, "a third bittern")
        pi.end()

        # OpenCode: the session is closed; and no room for the note of what is out.
        code, sid = Bridge("alice.code", "--sessions", "opencode"), "ses_0123456789abcdef"
        code.say(type="open", session=sid, take=True, front=True, dir=work)
        code.next("state")
        letter("alice.code", "a fourth bittern")
        mail = code.next("mail")
        check("OpenCode's plugin gets a letter", "a fourth bittern" in mail.get("text", ""), mail)
        fills_up()
        code.say(type="close", session=sid)
        time.sleep(3)
        os.unlink(full)
        code.say(type="open", session=sid, take=True, front=True, dir=work)
        once("its session was closed with a letter open, on a full disk: opened again it gets it", code, "a fourth bittern")
        for what, how in (("on a disk that takes nothing at all", "a kettle on the moor"), ("after another waiter had claimed a later letter", "a lantern on the moor")):
            letter("alice.code", how)
            mail = code.next("mail")
            check("OpenCode's plugin gets another letter", how in mail.get("text", ""), mail)
            if "disk" in what:
                fills_up("all")
            else:
                letter("alice.code", "later than the lantern")
                check("a later letter is claimed by another", moved_past("alice.code"))
            code.say(type="close", session=sid)
            time.sleep(3)
            if os.path.exists(full):
                os.unlink(full)
            code.say(type="open", session=sid + "b", take=True, front=True, dir=work)
            code.say(type="open", session=sid, take=True, front=True, dir=work)
            once("its session was closed %s: the letter comes" % what, code, how)
        fills_up("out-")
        letter("alice.code", "a fifth bittern")
        time.sleep(6)
        early = code.next("mail", 1)
        os.unlink(full)
        if early:
            code.say(type="nack", session=sid, batch=early["batch"])
        once("no room for the note that a letter is out: it comes when there is", code, "a fifth bittern")
        code.end()

        # Antigravity: no room for the mark that keeps a turn from going on for ever.
        def agy(kind, **more):
            p = start("alice.agy", "notify", "hook", "--harness", "antigravity", event=dict({"hookEventName": kind, "conversationId": "c-1", "terminationReason": "NO_TOOL_CALL"}, **more))
            out, err = p.communicate(timeout=60)
            return (out + err).decode()
        letter("alice.agy", "a sixth bittern")
        fills_up("ag-stop-")
        said = agy("Stop")
        os.unlink(full)
        later = agy("Stop") if "bittern" not in said else ""
        check("Antigravity: a turn ends on a full disk, and the letter comes then or with the next", (said + later).count("a sixth bittern") == 1, (said, later))
        check("once", "bittern" not in agy("PreInvocation"))
    finally:
        for p in running:
            if p.poll() is None:
                p.kill()
                p.wait()
        cl("stop")
    report(work)


if __name__ == "__main__":
    main()

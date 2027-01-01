#!/usr/bin/env python3
"""The waiters of Codex threads where there is no unix socket, as for everybody on Windows: a letter wakes a thread by `codex queue`,
and the next window starts the waiter that went down with the last one. A real node, the real client and real waiters; Codex is a
stand-in, which npm's codex.cmd starts on Windows, and notes what it was asked to queue. On other systems the client is told that
there are no unix sockets, so it goes the same way there.

- A waiter that is still beginning: the thread hears that, no second one is started, and a letter from that time wakes it once.
- A waiter that was killed: it is said that none runs, the next call starts one, and no letter is lost or comes twice.
- The job that looks after the waiters starts one where none runs.
- A new window of Codex, before its agent has used a tool: it starts a waiter where none runs or begins, and only there.
- `notify off`: nothing starts one.

That a real Codex takes a window's waiter down with it, and that the next window is woken, codex_wakes.py plays.

  python3 tests/queue_waiters.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import alone  # noqa: F401 - first: a home folder of its own
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys

from names import Tools
from two_nodes import check, client_env, client_module, free_port, report, run_client, suite_args, wait_for

THREAD = "01a25dcd-a1e5-75c1-a484-ed97acb445f4"
CODEX = """import json, os, sys
if sys.argv[1:2] != ["queue"]:
    sys.exit(2)
with open(%r, "a", encoding="utf-8") as f:
    f.write(json.dumps(sys.argv[1:]) + "\\n")
"""
# What is put into this test's copy of the client: who starts a waiter notes that, so each start counts before the call or the window that
# did it is through, however long the new process takes to come. A waiter notes its number and since when it runs, as Windows soon gives the
# number of one that has ended to another process, and stays at its beginning while the file HOLD is there. A new window notes when it is
# through with the waiters.
PUSH = "def cmd_notify_push(a):\n"
HELD = PUSH + """    with open(%r, "a") as f:
        f.write("%%d %%s\\n" %% (os.getpid(), proc_start(os.getpid())))
    while os.path.exists(%r):
        time.sleep(0.05)
"""
START = "def start_push(name):\n"
COUNTED = START + """    with open(%r, "a") as f:
        f.write("started\\n")
"""
ANEW = "def queue_waiters_anew():\n"
NOTED = ANEW + """    waiters_anew()
    with open(%r, "a") as f:
        f.write("looked\\n")


def waiters_anew():
"""


def main():
    a, work = suite_args("currents")
    api, udp = free_port(), free_port(socket.SOCK_DGRAM)
    folder, home, bin_, copy = (os.path.join(work, x) for x in ("client", "home", "bin", "copy"))
    asked, begun, hold, looked, started = (os.path.join(work, x) for x in ("asked", "begun", "hold", "looked", "started"))
    os.makedirs(bin_)
    os.makedirs(os.path.join(work, "codex"))
    fake = os.path.join(bin_, "fake_codex.py")
    with open(fake, "w", encoding="utf-8") as f:
        f.write(CODEX % asked)
    if os.name == "nt":
        with open(os.path.join(bin_, "codex.cmd"), "w", newline="") as f:   # as npm's: agy_program.py has the same
            f.write('@ECHO off\r\nSETLOCAL\r\nIF EXIST "%s" (\r\n  "%s" "%%~dp0fake_codex.py" %%*\r\n) ELSE (\r\n  EXIT /b 9\r\n)\r\n' % (sys.executable, sys.executable))
    else:
        with open(os.path.join(bin_, "codex"), "w") as f:
            f.write('#!/bin/sh\nexec "%s" "%s" "$@"\n' % (sys.executable, fake))
        os.chmod(os.path.join(bin_, "codex"), 0o755)

    shutil.copytree(os.path.dirname(os.path.abspath(a.currents)), copy, ignore=shutil.ignore_patterns("__pycache__"))
    client = os.path.join(copy, "currents.py")
    with open(client, encoding="utf-8") as f:
        script = f.read()
    check("the client's waiter and its new window are where this test looks on", all(script.count(x) == 1 for x in (PUSH, START, ANEW)))
    script = script.replace(PUSH, HELD % (begun, hold)).replace(START, COUNTED % started).replace(ANEW, NOTED % looked)
    if hasattr(socket, "AF_UNIX"):
        before = "\nVERSION = "
        check("and the place to take the unix sockets away", script.count(before) == 1)
        script = script.replace(before, "\nimport socket as _s\ndel _s.AF_UNIX\n" + before.lstrip("\n"))
    with open(client, "w", encoding="utf-8", newline="\n") as f:
        f.write(script)

    env = client_env(folder, api, HOME=home, USERPROFILE=home, PYTHONUTF8="1", CODEX_HOME=os.path.join(work, "codex"))
    env["PATH"] = bin_ + os.pathsep + env["PATH"]
    os.makedirs(home)
    im = client_module()
    im.DIR = folder
    windows = []

    def cl(*args, **more):
        return run_client(client, env, *args, timeout=120, **more)

    def lines(path):
        try:
            with open(path, encoding="utf-8") as f:
                return f.read().splitlines()
        except FileNotFoundError:
            return []

    def starts():
        return len(lines(started))

    def running():
        """The waiters that have begun and run still: not a process of somebody else that has the number of one by now."""
        return [int(p) for p, since in (line.split(" ", 1) for line in lines(begun)) if im.proc_start(int(p)) == since]

    def waiter():
        return im.waiter_pid("alice.work", "push")

    def noted():
        """The process that was started as the waiter, as the client wrote it down: in a venv on Windows that is the waiter's parent."""
        with im.open_held(os.path.join(folder, "notify.json")) as f:
            return json.load(f)["attached"]["alice.work"].get("begun") or {}

    def window():
        """Codex opens a window: it starts the mail tools and says hello, and no tool is used yet."""
        n = len(lines(looked))
        w = Tools(client, env, work, client="codex-mcp-client")
        windows.append(w)
        check("a new window looks after the waiters", wait_for(lambda: len(lines(looked)) > n, timeout=60)[0])
        return w

    def call(w, tool, **args):
        r = w.ask("tools/call", {"name": tool, "arguments": args, "_meta": {
            "threadId": THREAD, "x-codex-turn-metadata": {"thread_id": THREAD, "turn_trigger": "user"}}})
        return (r.get("content") or [{"text": str(r)}])[0]["text"]

    def status():
        rc, out = cl("notify", "status")
        return "\n".join(re.findall(r"^alice\.work, .*(?:\n    to do: .*)?", out, re.M)) or out

    def letter(text):
        rc, out = cl("--as", "alice.fern", "send", "--to", "alice.work", "-", input=text)
        check("a letter goes out: %s" % text, rc == 0, out)
        return out

    shown = {}

    def wakes(text):
        """How often the thread was woken for the letter TEXT: each wake names a batch, and that shows its letters."""
        for line in lines(asked):
            if line not in shown:
                said = json.loads(line)
                batch = re.search(r"batch ([0-9a-f]{16})", said[-1])
                if said[:4] != ["queue", "--thread", THREAD, "--message"] or not batch:
                    shown[line] = "not a wake of this thread: %s" % line
                    continue
                shown[line] = cl("--as", "alice.work", "read", "--batch", batch[1])[1]
        return sum(text in x for x in shown.values())

    def once(what, text):
        check("%s wakes the thread" % what, wait_for(lambda: wakes(text), timeout=90)[0], lines(asked)[-3:])

    def all_once():
        check("each letter woke it once", all(wakes(t) == 1 for t in letters), [(t, wakes(t)) for t in letters])

    def one_waiter(what, before, new):
        """BEFORE: how many had been started till then; NEW: how many come in this part."""
        check("%s: one waiter runs" % what, wait_for(lambda: waiter() and running() == [waiter()], timeout=im.WAITER_BEGINS)[0], (waiter(), running()))
        n = starts() - before
        check("%s: %s" % (what, "one was started" if new else "none was started"), n == new, n)

    def kill(pid=None):
        pid = pid or waiter()
        if pid is None:   # a check before this one was red for that
            return starts()
        try:
            os.kill(pid, getattr(signal, "SIGKILL", signal.SIGTERM))   # on Windows this ends it at once, too
        except OSError:   # it has just ended by itself; the check says whether one is left
            pass
        check("the waiter is killed", wait_for(lambda: not running() and not waiter())[0], (pid, running()))
        return starts()

    letters = ["a patient plover", "a second plover", "a lonely crake", "a merry crake", "a stubborn knot", "a clever knot", "a last godwit", "a shy dunlin"]
    try:
        rc, out = cl("start", "alice", "--no-relay", "--bin", a.bin, "--api", "127.0.0.1:%d" % api, "--listen", "127.0.0.1:%d" % udp)
        check("a node starts", rc == 0, out)

        # A slow computer: the waiter that a call starts takes its place long after that call has answered.
        with open(hold, "w"):
            pass
        w = window()
        said = [call(w, "set_name", name="work"), call(w, "whoami")]
        check("the thread hears that its waiter begins, not that none runs", all(
            "was started a moment ago and hasn't answered" in x and "isn't running" not in x for x in said), said)
        text = status()
        check("status says so, too", "was started a moment ago" in text and "isn't running" not in text, text)
        b = noted()
        check("its start is written down", b and im.proc_start(b["pid"]) == b["start"] and (os.name == "nt" or lines(begun) == ["%d %s" % (b["pid"], b["start"])]), (b, lines(begun)))
        text = letter(letters[0])
        check("who writes meanwhile isn't told that nothing wakes it", "doesn't wake" not in text, text)
        call(w, "whoami")
        window()
        check("neither a call nor a new window starts a second one", starts() == 1, starts())
        os.unlink(hold)
        once("the letter from that time", letters[0])
        one_waiter("once it has begun", 1, 0)
        text = call(w, "whoami")
        check("and the thread hears that new mail wakes it", "New mail starts a turn" in text, text)
        letter(letters[1])
        once("the next one", letters[1])
        so_far = [wakes(t) for t in letters[:2]]
        check("each once", so_far == [1, 1], so_far)

        # Killed.
        n = kill()
        text = status()
        check("with the waiter killed status says that none runs", "isn't running" in text and "moment ago" not in text, text)
        letter(letters[2])
        text = call(w, "whoami")
        one_waiter("the next call", n, 1)
        once("the letter that came while none ran", letters[2])
        letter(letters[3])
        once("and the next one", letters[3])

        # The window goes, and its waiter with it. The next window starts one before anybody has used a tool there.
        n = starts()
        window()
        one_waiter("a new window beside a waiter that runs", n, 0)
        n = kill(noted().get("pid"))
        letter(letters[4])
        window()
        one_waiter("a new window where none runs", n, 1)
        once("the letter that came without a window", letters[4])
        n = kill()
        with open(hold, "w"):
            pass
        window()
        check("a new window starts one that begins slowly", wait_for(lambda: starts() == n + 1)[0], starts() - n)
        letter(letters[5])
        window()
        os.unlink(hold)
        one_waiter("the window after that", n, 1)
        once("the letter from between the windows", letters[5])
        check("and no further one came", starts() == n + 1, starts() - n)

        # One that ends while it begins: the next window starts another at once, and doesn't wait till the first would count as hung.
        kill()
        with open(hold, "w"):
            pass
        window()
        wait_for(running)
        n = kill((running() or [None])[0])
        letter(letters[7])
        window()
        check("one that ended while it began: the next window starts another", wait_for(lambda: starts() == n + 1, timeout=30)[0], starts() - n)
        os.unlink(hold)
        one_waiter("after one that ended while it began", n, 1)
        once("the letter from that time", letters[7])

        # The job that looks after the waiters, which Windows starts at login: it needs two looks, 10 s apart.
        n = kill()
        letter(letters[6])
        keep = subprocess.Popen([sys.executable, client, "notify", "keep"], env=env, stdin=subprocess.DEVNULL)
        try:
            one_waiter("the job where none runs", n, 1)
            once("the letter from before the job", letters[6])
        finally:
            keep.kill()
            keep.wait()
        all_once()

        rc, out = cl("--as", "alice.work", "notify", "off")
        check("waking is turned off", rc == 0 and wait_for(lambda: not running(), timeout=30)[0], (out, running()))
        n = starts()
        window()
        check("then a new window starts none", starts() == n and not waiter(), starts() - n)
        check("and status says that it is off", "turned off" in status(), status())

        # By hand, without --queue: with no unix socket here it goes by the queue all the same, and says nothing of a server to start.
        n = starts()
        rc, out = cl("--as", "alice.work", "notify", "attach", "codex", THREAD)
        check("attached by hand, without --queue", rc == 0 and "attached alice.work to codex" in out and "app-server" not in out, out)
        one_waiter("attached by hand", n, 1)
        letter("an early heron")
        once("attached by hand: the next letter", "an early heron")
    finally:
        if os.path.exists(hold):
            os.unlink(hold)
        for w in windows:
            try:
                w.end()
            except Exception as e:  # noqa: BLE001 - the rest is to end, too
                print("a window didn't end: %s" % e, flush=True)
        cl("--as", "alice.work", "notify", "off")   # if a check fell before that
        cl("stop")
    check("turned off, no waiter stays", wait_for(lambda: not running(), timeout=30)[0], running())
    report(work)


if __name__ == "__main__":
    main()

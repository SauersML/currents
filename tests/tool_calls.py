#!/usr/bin/env python3
"""The mail tools (`currents mcp`) don't start Python anew for each call, and yet every call is one of its own: an update of the
client counts for the next call, also the way back to a client that has no `calls`; a call that hangs is ended and the next one works;
two at once don't mix, and nothing of one call or session is there in the next. Prints how long a call takes.

  python3 tests/tool_calls.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]

The client here is a copy with a few lines more, which write down each command's process and hang or talk when a file tells them to.
"""
import json
import os
import re
import signal
import socket
import subprocess
import sys
import threading
import time

from two_nodes import check, client_env, client_module, free_port, report, run_client, suite_args, wait_for

# Each call is a file of its own in FOLDER, named by the next free number and there only once it is whole. Many processes write at once,
# and on Windows what several append to one file overwrites each other.
WRITE_DOWN = '''
def write_down(folder, what):
    new, n = os.path.join(folder, "new-%d-%s" % (os.getpid(), os.urandom(8).hex())), sum(name.isdigit() for name in os.listdir(folder))
    with open(new, "w") as f:
        f.write(json.dumps(what))
    until = time.monotonic() + 5
    while True:
        try:
            if os.name == "nt":
                return os.rename(new, os.path.join(folder, "%06d" % n))  # which there never replaces a file
            os.link(new, os.path.join(folder, "%06d" % n))
            return os.unlink(new)
        except FileExistsError:
            n += 1
        except PermissionError:  # a virus scanner has it open
            if os.name != "nt" or time.monotonic() > until:
                raise
            time.sleep(0.01)


'''
PROBE = WRITE_DOWN + '''
_mail_command, _seen_here = mail_command, []


def mail_command(a):
    folder = os.environ["TOOL_CALLS"]  # of the files that write_down makes
    if a.cmd != "mcp":
        _seen_here.append(a.as_)
        write_down(folder, {"pid": os.getpid(), "parent": os.getppid(), "cmd": a.cmd, "as": a.as_, "session": env_var("SESSION"), "seen": _seen_here,
                            "left": os.environ.get("LEFT_OVER"), "version": PROBED, "began": proc_start(os.getpid()) if os.name == "nt" else ""})
        os.environ["LEFT_OVER"] = a.as_ or "?"
        if a.cmd == "search":  # a lot of it, on both ways out, also from a program that it starts
            word = a.words[0] if isinstance(a.words, list) else a.words
            for i in range(3000):
                print("%s %d" % (word, i))
                if i % 100 == 0:
                    sys.stderr.write("%s says %d\\n" % (word, i))
                    sys.stdout.flush()
                    time.sleep(0.01)
            subprocess.run([sys.executable, "-c", "print('%s from a program')" % word])
            return
        if a.cmd == "get" and a.id == "die":
            os._exit(7)
        if a.cmd == "get" and a.id == "fail":
            raise RuntimeError("not foreseen")
        if a.cmd == "get" and a.id == "hang":
            time.sleep(600)
    _mail_command(a)


'''


class Tools:
    """An agent program's connection to `currents mcp`, which may ask several things at once."""

    def __init__(self, client, env, cwd):
        self.p = subprocess.Popen([sys.executable, client, "mcp", "--sessions", "opencode"], env=env, cwd=cwd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, text=True, encoding="utf-8")
        self.n, self.got, self.lock = 0, {}, threading.Lock()
        threading.Thread(target=self.listen, daemon=True).start()
        self.wait(self.ask("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "opencode"}}))

    def listen(self):
        for line in self.p.stdout:
            msg = json.loads(line)
            self.got[msg["id"]] = msg.get("result") or msg.get("error")

    def ask(self, method, params):
        with self.lock:
            self.n += 1
            self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params}) + "\n")
            self.p.stdin.flush()
            return self.n

    def wait(self, n, timeout=90):
        until = time.monotonic() + timeout
        while n not in self.got and time.monotonic() < until:
            time.sleep(0.001)
        return self.got.pop(n, None)

    def start(self, tool, thread, **args):
        return self.ask("tools/call", {"name": tool, "arguments": args, "_meta": {"currents/session": thread}})

    def call(self, tool, thread="thread-one", **args):
        r = self.wait(self.start(tool, thread, **args)) or {}
        return r.get("isError"), (r.get("content") or [{"text": str(r)}])[0]["text"]


def soon(fn, timeout):
    return wait_for(fn, timeout)[0]


def alive(call):
    """Whether the process of CALL still runs. Windows soon gives the number of one that has ended to another program: that isn't it."""
    if os.name == "nt":
        return client_module().proc_start(call["pid"]) == call["began"]
    try:
        os.kill(call["pid"], 0)
        return True
    except OSError:
        return False


def written(folder):
    """What write_down has put into FOLDER, in the order in which it came."""
    got = []
    for name in sorted(filter(str.isdigit, os.listdir(folder))):
        with open(os.path.join(folder, name)) as f:
            got.append(json.load(f))
    return got


def many_at_once(folder, writers=8, each=60):
    """Nothing is lost or mixed when many processes write down at the same time, and each one's come in their order."""
    os.makedirs(folder)
    code = "import json, os, sys, time\n" + WRITE_DOWN + (
        "print(flush=True)\nsys.stdin.readline()\nfor i in range(%d):\n    write_down(sys.argv[1], [int(sys.argv[2]), i, 'x' * 200])\n" % each)
    ps = [subprocess.Popen([sys.executable, "-c", code, folder, str(n)], stdin=subprocess.PIPE, stdout=subprocess.PIPE) for n in range(writers)]
    for p in ps:
        p.stdout.readline()  # it stands ready
    for p in ps:
        p.stdin.write(b"\n")
        p.stdin.flush()
    codes = [p.wait(60) for p in ps]
    got = written(folder)
    check("%d processes write down %d calls each at once: all are there, whole and in order" % (writers, each), not any(codes) and all(
        [g for g in got if g[0] == n] == [[n, i, "x" * 200] for i in range(each)] for n in range(writers)) and len(got) == writers * each, (codes, len(got)))


def main():
    a, work = suite_args("currents", rounds=20)
    noted = os.path.join(work, "calls")
    os.makedirs(noted)
    many_at_once(os.path.join(work, "at-once"))
    folder, api = os.path.join(work, "client"), free_port()
    env = client_env(folder, api, CLAUDE_CONFIG_DIR=os.path.join(work, "claude"), CODEX_HOME=os.path.join(work, "codex"),
                     CURRENTS_SESSION_PID=str(os.getpid()), TOOL_CALLS=noted)
    probed = os.path.join(work, "program", "currents.py")
    os.makedirs(os.path.dirname(probed))
    with open(a.currents, encoding="utf-8") as f:
        text = f.read()
    last = text.rindex('if __name__ == "__main__":')

    def install(version, seconds=120, older=False):
        # As an update puts it there: whole, in place of the old one. Each has another size: Python takes a file of the same size and second for
        # the one it compiled.
        new = re.sub(r"(?m)^TOOL_TIME = \d+", "TOOL_TIME = %d" % seconds, text[:last]) + "PROBED = %d  %s\n" % (version, "#" * version) + PROBE + text[last:]
        if older:  # as one from before 0.5.11, which knows no `calls`
            new = new.replace('if sys.argv[1:] == ["calls"]:', "if False:")
        with open(probed + ".new", "w", encoding="utf-8") as f:
            f.write(new)
        os.replace(probed + ".new", probed)

    def calls():
        return written(noted)

    tools = None
    try:
        rc, out = run_client(a.currents, env, "start", "fern", "--no-relay", "--no-notify", "--bin", a.bin, "--api", "127.0.0.1:%d" % api,
                             "--listen", "127.0.0.1:%d" % free_port(socket.SOCK_DGRAM), timeout=150)
        if not check("a computer with a node", rc == 0, out[-400:]):
            report(work)  # ends it, as failed
        install(1, seconds=8)
        tools = Tools(probed, env, work)
        failed, said = tools.call("who")
        check("a call works", not failed and "fern" in said, said[-300:])
        took = []
        for _ in range(a.rounds):
            t = time.monotonic()
            failed, said = tools.call("who")
            took.append(time.monotonic() - t)
        took.sort()
        print("%d calls one after another: middle %.0f ms, longest %.0f ms" % (len(took), took[len(took) // 2] * 1e3, took[-1] * 1e3))
        ran = calls()
        check("many calls need few processes", len(ran) == a.rounds + 1 and len({c["pid"] for c in ran}) <= 2, "%d for %d" % (len({c["pid"] for c in ran}), len(ran)))

        # Sessions.
        for i in range(6):
            tools.call("who", "thread-%s" % "ab"[i % 2])
        ran = calls()[-6:]
        check("two sessions by turns: each call has its own session and name", [c["session"] for c in ran] == ["opencode:thread-a", "opencode:thread-b"] * 3
              and len({c["as"] for c in ran[::2]}) == 1 and len({c["as"] for c in ran[1::2]}) == 1 and ran[0]["as"] != ran[1]["as"], ran)
        check("nothing that a call kept in memory or in its variables is there in the next", all(c["seen"] == [c["as"]] and c["left"] is None for c in calls()),
              [c for c in calls() if c["seen"] != [c["as"]] or c["left"]][:2])
        failed, said = tools.call("send", to="fern", text="a letter\nwith ü and a lone \r in it")
        check("what a call is given on its input arrives", not failed and "posted" in said, said)
        failed, said = tools.call("send", to="nobody.at.all", text="x")
        check("a command that fails is an error", failed is True and "nobody.at.all" in said, said)
        failed, said = tools.call("get", id="fail")
        check("so is one that ends in a Python error", failed is True and "RuntimeError: not foreseen" in said, said[-300:])

        # Two at once.
        words = ["oak", "elm", "ash"]
        asked = [(w, tools.start("search", "thread-one", words=w)) for w in words]
        for w, n in asked:
            r = tools.wait(n)
            lines = r["content"][0]["text"].split("\n") if r else []
            check("three calls at once: %s has all of its own output and nothing else" % w, len(lines) >= 3031 and all(line.startswith(w) or line == "" for line in lines)
                  and w + " from a program" in lines, "%d lines, others: %s" % (len(lines), [line for line in lines if not line.startswith(w)][:3]))
        check("they ran beside each other", len({c["pid"] for c in calls()[-3:]}) == 3, calls()[-3:])

        # One that hangs.
        t = time.monotonic()
        n = tools.start("get", "thread-one", id="hang")
        soon(lambda: calls()[-1]["cmd"] == "get", timeout=20)
        hung = calls()[-1]
        failed, said = tools.call("who")
        check("while one call hangs, another works", not failed and "fern" in said and time.monotonic() - t < 7, said[-300:])
        r = tools.wait(n) or {}
        check("the one that hangs is given up in time", r.get("isError") is True and "did not answer within 8 seconds" in r["content"][0]["text"] and time.monotonic() - t < 14, r)
        check("and its process is gone", soon(lambda: not alive(hung), timeout=10), hung)
        failed, said = tools.call("who")
        check("the next call works", not failed and "fern" in said, said[-300:])

        # One whose process ends.
        failed, said = tools.call("get", id="die")
        check("a call whose process ends in the middle is an error, not silence", failed is True, said)
        failed, said = tools.call("who")
        check("and the next call works", not failed and "fern" in said, said[-300:])
        if os.name != "nt":
            if alive(calls()[-1]):
                os.kill(calls()[-1]["pid"], signal.SIGKILL)
            failed, said = tools.call("who")
            check("a process that was killed while nobody asked it anything is not noticed", not failed and "fern" in said, said[-300:])

            # One that hangs while it waits, and then is given more than fits into a pipe.
            stopped = calls()[-1]
            os.kill(stopped["pid"], signal.SIGSTOP)
            t = time.monotonic()
            failed, said = tools.call("send", to="fern", text="x" * 300000)
            check("a helper that no longer reads is given up in time", failed is True and "did not answer within 8 seconds" in said
                  and time.monotonic() - t < 14, "%.0f s: %s" % (time.monotonic() - t, said[-300:]))
            check("and it is gone", soon(lambda: not alive(stopped), timeout=10), stopped)
            failed, said = tools.call("who")
            check("and the next call works", not failed and "fern" in said, said[-300:])

        # An update.
        install(2, seconds=8)
        failed, said = tools.call("who")
        check("after an update the next call is the new client's", not failed and calls()[-1]["version"] == 2, calls()[-1])
        n = [tools.start("search", "thread-one", words=w) for w in words]
        soon(lambda: [c["cmd"] for c in calls()[-3:]] == ["search"] * 3, timeout=20)
        install(3, seconds=8)
        failed, said = tools.call("who")
        check("also while others are under way, and those come to their end", not failed and calls()[-1]["version"] == 3
              and all((tools.wait(i) or {}).get("isError") is False for i in n), calls()[-1])
        tools.call("who")
        check("and none of the old ones is used again", calls()[-1]["version"] == 3, calls()[-1])

        # Back to a client from before the helpers, while the tools stay open.
        install(4, seconds=8, older=True)
        failed, said = tools.call("who")
        check("after going back to a client without `calls` a call works", not failed and "fern" in said and calls()[-1]["version"] == 4, said[-300:])
        failed, said = tools.call("send", to="fern", text="from the older client")
        check("also one with input, and it is done once", not failed and "posted" in said and [c["cmd"] for c in calls()[-2:]] == ["who", "send"], said[-300:])
        failed, said = tools.call("send", to="nobody.at.all", text="x")
        check("a command that fails there says why", failed is True and "nobody.at.all" in said and "usage" not in said, said[-300:])
        t = time.monotonic()
        failed, said = tools.call("get", id="hang")
        check("one that hangs there is given up in time, too", failed is True and "did not answer within 8 seconds" in said and time.monotonic() - t < 14, said[-300:])
        hung = calls()[-1]
        check("and its process is gone", soon(lambda: not alive(hung), timeout=10), hung)
        install(5, seconds=8)
        tools.call("who")
        failed, said = tools.call("who")
        check("forward again, one process answers more than one call", not failed and calls()[-1]["version"] == 5 and calls()[-1]["pid"] == calls()[-2]["pid"], calls()[-2:])

        # The end.
        tools.start("get", "thread-one", id="hang")
        soon(lambda: calls()[-1]["cmd"] == "get", timeout=20)
        tools.p.stdin.close()
        check("when the program closes the tools, they end", soon(lambda: tools.p.poll() is not None, timeout=20))
        left = [c for c in {(c["pid"], c["began"]): c for c in calls()}.values() if not soon(lambda c=c: not alive(c), timeout=5)]
        check("and no process of theirs stays", not left, left)
        tools = Tools(probed, env, work)
        tools.call("who")
        last_one = calls()[-1]
        tools.p.kill()
        check("nor when they are killed", soon(lambda: not alive(last_one), timeout=10), last_one)
    finally:
        if tools and tools.p.poll() is None:
            tools.p.kill()
        try:
            with open(os.path.join(folder, "node", "node.pid")) as f:
                os.kill(int(f.read()), signal.SIGTERM)
        except (OSError, ValueError):
            pass
    report(work)


if __name__ == "__main__":
    main()

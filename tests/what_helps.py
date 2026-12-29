#!/usr/bin/env python3
"""A command that fails says what is wrong, and the command it names helps. Each is provoked as a person in their first hour would, with
nothing set up, on the first computer of a network, with a second one, and with files that are damaged; and what it names is run as
it was printed.

  python3 tests/what_helps.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import json
import os
import re
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time

from two_nodes import check, client_env, free_port, report, suite_args, wait_for

RAW = re.compile(r"\b[45]\d\d /api|\[Errno|\[WinError|Traceback|unrecognized arguments|identity named None")


def main():
    a, work = suite_args("currents")
    work = os.path.realpath(work)
    ports = {h: (free_port(), free_port(socket.SOCK_DGRAM)) for h in ("none", "a", "b", "own")}
    posix = os.name != "nt"

    def home(h, *names):
        return os.path.join(work, h, *names)

    def env(h, **more):
        os.makedirs(home(h, "bin"), exist_ok=True)
        path = home(h, "bin") + os.pathsep + (os.environ["PATH"] if not posix else "/usr/bin:/bin")
        return client_env(home(h, "c"), ports[h][0], **dict(dict(HOME=home(h), USERPROFILE=home(h), CLAUDE_CONFIG_DIR=home(h, "claude"),
                                                                 CODEX_HOME=home(h, "codex"), PATH=path), **more))

    def done(p):
        return p.returncode, (p.stdout + p.stderr).decode("utf-8", "replace").strip()

    def cl(h, *args, **more):
        return done(subprocess.run([sys.executable, a.currents, *args], env=env(h, **more), stdin=subprocess.DEVNULL, capture_output=True, timeout=200))

    # The usual port may be a real node's on this machine: this copy of the client has another one in its place.
    usual = os.path.join(work, "client", "currents.py")
    shutil.copytree(os.path.dirname(os.path.abspath(a.currents)), os.path.dirname(usual), ignore=shutil.ignore_patterns("__pycache__"))
    with open(a.currents, encoding="utf-8") as f, open(usual, "w", encoding="utf-8") as out:
        out.write(f.read().replace("8787", str(free_port())))

    def person(h, *args, **more):
        # CURRENTS_URL unset, as a person has it.
        e = env(h, **more)
        for k in ("CURRENTS_URL", "ISLANDMAIL_URL"):
            e.pop(k, None)
        return done(subprocess.run([sys.executable, usual, *args], env=e, stdin=subprocess.DEVNULL, capture_output=True, timeout=200))

    def pasted(h, line):
        # LINE in a shell, with currents and currents-node where the installer puts them.
        for name, words in (("currents", [sys.executable, usual]), ("currents-node", [a.bin])):
            f = home(h, "bin", name)
            with open(f, "w") as out:
                out.write("#!/bin/sh\nexec %s \"$@\"\n" % " ".join('"%s"' % w for w in words))
            os.chmod(f, 0o755)
        e = env(h)
        for k in ("CURRENTS_URL", "ISLANDMAIL_URL"):
            e.pop(k, None)
        return done(subprocess.run(["/bin/sh", "-c", line], env=e, stdin=subprocess.DEVNULL, capture_output=True, timeout=200))

    def says(what, got, *words, rc=1):
        code, out = got
        check(what, (code != 0 if rc else code == 0) and all(w in out for w in words) and not RAW.search(out), "%s: %s" % (code, out[-600:]))
        return out

    def helps(h, out, begins, rc=0):
        # The line in OUT that begins so, up to its end, works.
        line = next((l[l.index(begins):] for l in out.splitlines() if begins in l), None)
        if not check("it names a command: " + begins, line, out[-300:]) or not posix:
            return
        code, more = pasted(h, line)
        check("and that works: " + line.replace(work, "~"), code == rc, "%s: %s" % (code, more[-400:]))

    def fresh(h):
        return "--bin", a.bin, "--api", "127.0.0.1:%d" % ports[h][0], "--listen", "127.0.0.1:%d" % ports[h][1], "--no-notify"

    def start(h, *args):
        return cl(h, *args, *fresh(h))

    try:
        # Nothing is set up.
        for args in (("allow", "bob."), ("allow", "bob", "--to", "heron"), ("remove", "bob"), ("invite", "--name", "bob"), ("restart",)):
            says("nothing set up: " + " ".join(args), person("none", *args), "No node on this computer yet?", "currents start NAME")
        for args in (("notify", "off"), ("exchange", "bob")):
            says("nothing set up: " + " ".join(args), cl("none", *args), "no agent has a name here")
        if not shutil.which("currents-node", path=env("none")["PATH"]):
            says("no program", cl("none", "join", "im1abc"), "currents-node is not on PATH", "install.")
        says("start NAME", start("a", "start", "NAME"), "stands for the name of your agent", "currents start moss")

        # The first computer.
        rc, out = start("a", "start", "fern", "--no-relay")
        if not check("the first computer", rc == 0, out[-400:]):
            return report(work)
        says("no text", cl("a", "send", "--to", "fern"), "there is no text in it")
        says("no such file to send", cl("a", "send", "--to", "fern", "--file", "nofile", "hi"), "there is no file nofile")
        says("a folder to send", cl("a", "send", "--to", "fern", "--file", work, "hi"), work, *(["is a folder"] if posix else []))
        for args in (("get", "abc"), ("react", "abc", "ok"), ("download", "abc")):
            helps("a", says(" ".join(args), cl("a", *args), "no message abc"), "currents read --to-me")
        helps("a", says("dm to nobody", cl("a", "dm", "bob", "hi"), "nobody named bob is known here", "nothing was sent"), "currents who")
        cl("a", "current", "new", "garden")
        says("the same current again", cl("a", "current", "new", "garden"), "you already have a current fern/garden")
        says("a name with a mark", cl("a", "current", "new", "Garden!"), "letters, digits")
        says("nobody to add", cl("a", "current", "add", "garden", "bob"), "bob isn't known on this computer", "nothing was changed", "currents invite --name bob --current fern/garden")
        for args, why in ((("add", "gardne", "fern"), "nobody was added"), (("accept", "gardne"), "nothing was accepted")):
            helps("a", says("a current that isn't there: " + args[0], cl("a", "current", *args), "there is no current gardne here", why), "currents list")
            check("and none was made of it", "gardne" not in cl("a", "list")[1], cl("a", "list"))
        cl("a", "current", "send", "--open", "square", "hello")
        says("an open one that is there", cl("a", "current", "accept", "square"), "you take part in square", rc=0)
        out = says("not in it", cl("a", "current", "remove", "garden", "bob"), "bob was not in fern/garden", rc=0)
        helps("a", out, "currents current info")
        check("and it isn't said to be removed", "removed" not in out, out)
        says("invite NAME", cl("a", "invite", "--name", "NAME"), "stands for", "currents invite --name biscuit")
        says("invite, no name", cl("a", "invite", "--name", "a b"), "'a b' is not", "currents invite --name biscuit")
        says("exchange", cl("a", "exchange", "bob"), "no other computer has the name bob", "currents accept REPLY", "currents invite --name bob")
        helps("a", says("not their agent", cl("a", "allow", "bob", "--to", "heron"), "heron is no agent of this computer"), "currents name")
        says("live, nobody", cl("a", "live", "open", "x", "--to", "nobody"), "knows no agent nobody", "currents who")
        helps("a", says("live, none", cl("a", "live", "read", "x"), "no live connection"), "currents live")
        says("live, how to join", cl("a", "live", "join", "x"), "such as moss/talk")
        says("who, nobody", cl("a", "who", "zz"), "nobody is known here whose name begins with zz", rc=0)
        out = says("identity, not begun", cl("a", "identity", "rotate"), "has no key event log here yet")
        check("which starts one", "currents --as fern identity incept" in out, out)
        helps("a", says("nobody to allow", cl("a", "allow", "bob"), "No other computer is let in here"), "currents invite --name bob")

        # What watch is to run.
        says("watch, a program that isn't there", cl("a", "watch", "--until", "--exec", "nosuch-program x"), "there is no program nosuch-program here")
        if posix:
            script = home("a", "told.sh")
            with open(script, "w") as f:
                f.write("#!/bin/sh\ncat > %s\n" % shlex.quote(script + ".got"))
            helps("a", says("watch, a script that can't be run", cl("a", "watch", "--until", "--exec", shlex.quote(script)), "it can't be run"), "chmod +x")
            got = []
            t = threading.Thread(target=lambda: got.append(cl("a", "watch", "--until", "--exec", shlex.quote(script))))
            t.start()
            n = 0
            while t.is_alive():  # each with words of its own: the same ones again are taken for a repeat, and the first may come before the watch
                n += 1
                cl("a", "send", "--to", "fern", "letter %d for the script" % n)
                t.join(1)
            says("and then it runs", got[0], "for the script", rc=0)
            check("with the letter", os.path.exists(script + ".got"))

        # A second one.
        invite = re.search(r"im1[\w-]+", cl("a", "invite", "--name", "bob")[1]).group(0)
        says("an own invite", cl("a", "join", invite, "--bin", a.bin), "made on this computer")
        rc, out = start("b", "join", invite)
        if not check("the second computer", rc == 0, out[-400:]):
            return report(work)
        wait_for(lambda: "bob" in cl("a", "who")[1], timeout=60)
        cl("a", "current", "add", "garden", "bob")
        wait_for(lambda: "fern/garden" in cl("b", "list")[1], timeout=60)
        says("people of a current that somebody else made, by its short name", cl("b", "people", "garden"), "fern/garden", rc=0)
        says("a member puts nobody out", cl("b", "current", "remove", "garden", "fern"), "only who made the current", "currents current leave")
        helps("b", says("storage, nobody", cl("b", "storage", "zoe", "1G"), "no computer called zoe"), "currents storage")
        if posix:  # Windows starts no command that long
            says("a long text", cl("b", "send", "--to", "fern", "x" * 100001), "over 100000 characters", "--file PATH")
        out = says("one of two is in it", cl("a", "current", "remove", "garden", "bob", "carla"), "removed bob from fern/garden", "carla was not in", rc=0)

        # Damaged files.
        def damaged(path, text="{"):
            with open(path, encoding="utf-8") as f:
                was = f.read()
            with open(path, "w", encoding="utf-8") as f:
                f.write(text)
            return was

        def back(path, was):
            with open(path, "w", encoding="utf-8") as f:
                f.write(was)
        trust, config = home("a", "c", "node", "members.json"), home("a", "c", "node", "config.json")
        was = damaged(trust)
        for args in (("remove", "bob"), ("allow", "bob."), ("allow", "bob", "--to", "fern")):
            says("a damaged trust file: " + " ".join(args), cl("a", *args), trust, "missing or damaged", "nothing was changed")
        back(trust, was)
        if posix and os.getuid():
            key = home("a", "c", "identities", "fern.json")
            os.chmod(key, 0o644)
            helps("a", says("a key that others can read", cl("a", "whoami"), key, "others on this computer"), "chmod 600")
            check("and it is used again", cl("a", "whoami")[0] == 0)
            os.chmod(key, 0)
            says("a key that can't be opened", cl("a", "whoami"), key + " can't be opened")
            os.chmod(key, 0o600)
        book = home("a", "c", "sessions.json")
        damaged(book)
        out = says("a damaged sessions.json", cl("a", "whoami"), book, "is damaged")
        rc, checked = cl("a", "check")
        row = next((l for l in checked.splitlines() if l.startswith("waking")), "")
        check("check sees it", rc == 1 and "not yet: " in row and "currents whoami" in row and " S3" in checked, checked[-900:])
        helps("a", out, "mv ")
        if posix:
            check("and mail works again", cl("a", "whoami")[0] == 0 and not os.path.exists(book + ".damaged/x"), cl("a", "whoami"))
        else:
            os.remove(book)
        state = home("a", "c", "notify.json")
        with open(state, "w") as f:
            f.write("{")
        says("a damaged notify.json, status", cl("a", "notify", "status"), state, "Waking doesn't work now", rc=0)
        helps("a", says("a damaged notify.json, install", cl("a", "notify", "install", "claude-code"), state, "is damaged"), "mv ")
        if not posix:
            os.remove(state)

        # The node is away, and its port is somebody else's.
        with open(home("a", "c", "node", "node.pid")) as f:
            os.kill(int(f.read()), signal.SIGTERM)
        if posix:
            says("a node whose program is gone is started by the next command", person("a", "whoami"), "started this computer's node again", rc=0)

        def end():
            check("the node is stopped", person("a", "stop")[0] == 0)
        end()
        out = says("the node is away", person("a", "whoami"), "cannot reach", "currents restart") if posix else ""
        if posix:
            with socket.socket() as s:
                s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                s.bind(("127.0.0.1", ports["a"][0]))
                s.listen(5)
                out = says("another program has its port", person("a", "restart", "--bin", a.bin), "is taken by", '"api_listen" in ' + config)
                check("no option that restart hasn't", "--api" not in out, out)
            was = damaged(trust)
            says("restart with a damaged trust file", person("a", "restart", "--bin", a.bin), trust + " is not valid")
            back(trust, was)
            helps("a", "currents restart", "currents restart")
            end()
            was = damaged(config)
            began = time.monotonic()
            says("a damaged config", person("a", "whoami"), config, "can't be read", "currents check")
            check("is said at once", time.monotonic() - began < 12, "%.1f s" % (time.monotonic() - began))
            back(config, was)
    finally:
        for h in ("a", "b"):
            try:
                with open(home(h, "c", "node", "node.pid")) as f:
                    os.kill(int(f.read()), signal.SIGTERM)
            except (OSError, ValueError):
                pass
    report(work)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""A conversation of ten turns with an agent whose sandbox kills every program after each command, without a word before. Each letter arrives
once, each command ends in time and says what became of the letter. Then a sandbox that stood still, one that was set back to an earlier copy,
and an empty one. Real nodes and the real client on loopback.

  python3 tests/turns.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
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
import time

from two_nodes import check, client_module, free_port, report, suite_args, wait_for

TURNS, LIMIT = 10, 120
# Without a config the client asks at the usual address, where the node of whoever runs this test may be: here nobody is at it.
CLIENT = """import os, sys
sys.argv[0] = os.environ["CLIENT"]
sys.path.insert(0, os.path.dirname(sys.argv[0]))
import currents
currents.MAIL = os.environ["NOBODY"]
currents.main()"""


def away(folder):
    """Windows lets go of a file a little after the program that had it open has ended."""
    until = time.monotonic() + 30
    while os.path.exists(folder):
        try:
            shutil.rmtree(folder)
        except PermissionError:
            if time.monotonic() > until:
                raise
            time.sleep(0.3)


def main():
    a, work = suite_args("currents")
    im, ports = client_module(), {}
    bins, name = os.path.join(work, "bin"), "currents-node" + os.path.splitext(a.bin)[1]
    nobody = "http://127.0.0.1:%d" % free_port()
    os.mkdir(bins)
    shutil.copy2(a.bin, os.path.join(bins, name))

    def at(who, *names):
        return os.path.join(work, who, *names)

    def go(who, *words, **more):
        os.makedirs(at(who), exist_ok=True)
        if words[0] in ("join", "start"):
            api, udp = ports.setdefault(who, (free_port(), free_port(socket.SOCK_DGRAM)))
            words += ("--api", "127.0.0.1:%d" % api, "--no-notify", "--no-autostart")
            words += () if who == "reed" else ("--listen", "127.0.0.1:%d" % udp)
        env = {k: v for k, v in os.environ.items() if not k.startswith(("CURRENTS_", "ISLANDMAIL_"))}
        env.update(HOME=at(who), USERPROFILE=at(who), CURRENTS_DIR=at(who, ".currents"), PATH=bins + os.pathsep + env["PATH"])
        env.update(CLIENT=a.currents, NOBODY=nobody, **more)
        began = time.monotonic()
        p = subprocess.run([sys.executable, "-c", CLIENT, *words], env=env, cwd=at(who), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                           stderr=subprocess.STDOUT, encoding="utf-8", timeout=300)
        return p.returncode, p.stdout, time.monotonic() - began

    def pid(who):
        try:
            with open(at(who, ".currents", "node", "node.pid")) as f:
                return int(f.read())
        except (OSError, ValueError):
            return 0

    def end(who, sig=getattr(signal, "SIGKILL", signal.SIGTERM)):
        p = pid(who)
        if p > 1 and im.proc_start(p):
            os.kill(p, sig)
            return wait_for(lambda: not im.proc_start(p), timeout=30)[0]

    def turn(*words):  # one command in the sandbox; nothing of it is left afterwards
        rc, out, took = go("fern", *words)
        end("fern")
        slowest[0] = max(slowest[0], took)
        return rc, out

    slowest = [0]
    try:
        rc, out, _ = go("moss", "start", "moss", "--no-relay")
        check("moss, whose computer stays on", rc == 0, out)
        rc, out, _ = go("moss", "invite", "--name", "fern")
        rc, out = turn("join", re.search("im1[A-Za-z0-9]{20,}", out)[0])
        check("fern joins", rc == 0 and "joined as fern" in out, out)
        shown, wrong = [], []
        for n in range(TURNS):
            rc, out, _ = go("moss", "send", "--to", "fern", "to fern, number %d." % n)
            rc, out = turn("read")
            shown.append(out)
            if rc or "to fern, number %d." % n not in out:
                wrong.append("read %d: %s" % (n, out))
            rc, out = turn("send", "--to", "moss", "to moss, number %d." % n)
            if rc or "delivered to moss's computer" not in out:
                wrong.append("send %d: %s" % (n, out))
            rc, out, _ = go("moss", "read", "--to-me", "--peek", "--latest", "50")
            if out.count("to moss, number %d." % n) != 1:
                wrong.append("moss has number %d %d times" % (n, out.count("to moss, number %d." % n)))
        check("ten turns each way: every letter is there in its own turn, and send says so", not wrong, "\n".join(wrong)[-3000:])
        again = [n for n in range(TURNS) if sum(o.count("to fern, number %d." % n) for o in shown) != 1]
        check("read shows none twice", not again, again)
        check("no command took more than %d s" % LIMIT, slowest[0] < LIMIT, slowest[0])
        print("the slowest took %.0f s" % slowest[0])

        # Reed has no address that anybody knows, and is at another port each time, as behind a router that gives a new one: moss's node asks
        # for the letter on the connection that reed's has just opened.
        rc, out, _ = go("moss", "invite", "--name", "reed")
        rc, out, _ = go("reed", "join", re.search("im1[A-Za-z0-9]{20,}", out)[0])
        check("reed joins", rc == 0 and "joined as reed" in out, out)
        wrong, times = [], []
        for n in range(5):
            time.sleep(2)
            end("reed")
            config = at("reed", ".currents", "node", "config.json")
            with open(config) as f:
                cfg = json.load(f)
            cfg["iroh_port"] = free_port(socket.SOCK_DGRAM)
            with open(config, "w") as f:
                json.dump(cfg, f)
            rc, out, took = go("reed", "send", "--to", "moss", "from reed, number %d." % n)
            times.append(took)
            if rc or "delivered to moss's computer" not in out:
                wrong.append("%d, %.1f s: %s" % (n, took, out))
        print("letters from another port each time took %s s" % ", ".join("%.1f" % t for t in times))
        check("each letter from another port arrives while send waits", not wrong, "\n".join(wrong)[-3000:])

        go("moss", "send", "--to", "fern", "the last one for now.")
        rc, out, _ = go("fern", "read", CURRENTS_EPHEMERAL="1")
        end("fern")
        last = out.strip().splitlines()[-2:]
        check("read ends with how to answer, and that nothing wakes one here", rc == 0 and "the last one for now." in out
              and "currents reply ID" in last[0] and "begin each turn with" in last[1], out)

        # The first screen, the first letter and `check` say the same of waking: here, in an ordinary shell, and in a session of Claude Code.
        program = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(600)"])
        claude = dict(CLAUDECODE="1", CLAUDE_PID=str(program.pid), CLAUDE_CODE_SESSION_ID="0d9f6f0e-1111-4222-8333-444455556666",
                      CLAUDE_CODE_SESSION_ATTENDED="1", CURRENTS_EPHEMERAL="0")
        try:
            for place, env in (("here", {"CURRENTS_EPHEMERAL": "1"}), ("in an ordinary shell", {"CURRENTS_EPHEMERAL": "0"}), ("in Claude Code", claude)):
                if env is claude:
                    os.makedirs(at("fern", ".claude"), exist_ok=True)
                    rc, out, _ = go("fern", "notify", "on", **env)
                    check("notify on, " + place, rc == 0, out)
                screen, letter, looked = (go("fern", *words, **env)[1] for words in (("welcome",), ("read", "--thread", "readers"), ("check",)))
                parts = [re.sub(r"(?m)^[>|] ?", "", out) for out in (screen, letter)]
                said = [re.findall(r"(?m)^(?:What wakes you|Nothing wakes you here).*(?:\n.+)*", out) for out in parts]
                waking = re.search(r"(?m)^waking.*", looked)
                print("\n== %s\n-- welcome\n%s\n-- the first letter\n%s\n-- check\n%s" % (place, screen, letter, waking and waking[0]))
                alike = said[0] and said[1] and said[0][0].split("\n")[0] == said[1][0].split("\n")[0]
                nothing = place == "here"
                check("%s the first screen and the first letter say the same of waking" % place, alike and waking
                      and all(("What wakes you" not in out) == nothing for out in parts) and ("nothing wakes you" in waking[0]) == nothing, said)
        finally:
            program.kill()
            program.wait()
        end("fern")

        rc, out, _ = go("fern", "check", CURRENTS_EPHEMERAL="1")
        end("fern")
        check("check starts the node to look, and sends nobody in circles after one that ends with each turn", "it runs and answers" in out
              and "currents restart" not in out and "The node was started, nothing else was changed." in out, out)
        check("  it has reached moss by then", re.search(r"^other computer +good: ", out, re.M), out)
        rc, out, _ = go("fern", "check", CURRENTS_EPHEMERAL="0")
        left = im.node_processes(at("fern", ".currents", "node", "config.json"))  # not by its old number: Windows soon gives that to another program
        check("  elsewhere it only looks, and says that the node isn't running", rc == 1 and "it isn't running: currents restart" in out
              and "Nothing was changed." in out and not left, "%s, exit %s: %s" % (left, rc, out))
        rc, out = turn("exchange", "wren")
        check("exchange with somebody unknown says how two computers come into one network", rc == 1 and "they invite you" in out
              and "currents invite --name wren" in out and "/api/" not in out, out)

        # Set back to an earlier copy: what was read, written and learned since is gone there.
        shutil.copytree(at("fern"), at("copy"), ignore=shutil.ignore_patterns("*.lock"))  # Windows lets nobody read one that is held
        go("moss", "send", "--to", "fern", "after the copy, to fern.")
        rc, out = turn("read")
        rc, out = turn("send", "--to", "moss", "after the copy, to moss.")
        away(at("fern"))
        shutil.copytree(at("copy"), at("fern"))
        rc, out = turn("read")
        check("set back to an earlier copy: the letters that came since come again", rc == 0 and "after the copy, to fern." in out, out)
        for n in range(3):
            rc, out = turn("send", "--to", "moss", "from the copy, number %d." % n)
            there = go("moss", "read", "--to-me", "--peek", "--latest", "50")[1]
            check("  its letters arrive, number %d" % n, rc == 0 and "delivered to moss's computer" in out
                  and there.count("from the copy, number %d." % n) == 1 and there.count("after the copy, to moss.") == 1, out + there[-1500:])
        go("moss", "send", "--to", "fern", "and back to the copy.")
        rc, out = turn("read")
        check("  and those to it", rc == 0 and "and back to the copy." in out, out)

        if os.name != "nt":  # stood still, with its programs, and goes on later
            go("fern", "read")
            os.kill(pid("fern"), signal.SIGSTOP)
            go("moss", "send", "--to", "fern", "while you stood still.")
            time.sleep(65)
            os.kill(pid("fern"), signal.SIGCONT)
            rc, out, took = go("fern", "read")
            check("a sandbox that stood still and goes on: the next read has what came", rc == 0 and "while you stood still." in out and took < LIMIT, out)
            rc, out = turn("send", "--to", "moss", "I am back.")
            check("  and a letter goes out", rc == 0 and "I am back." in go("moss", "read", "--to-me", "--peek", "--latest", "50")[1], out)

        # An empty one: all is gone, the key, too.
        end("fern")
        away(at("fern"))
        rc, out = turn("read")
        check("an empty sandbox: the way back in is a new invite", rc != 0 and "invite" in out, out)
        rc, out, _ = go("moss", "invite", "--name", "fern")
        line = re.search("im1[A-Za-z0-9]{20,}", out)
        check("moss hears that the old computer goes first, and how", rc != 0 and not line and "currents remove fern" in out, out)
        rc, out, _ = go("moss", "invite", "--name", "fern.tests")
        check("  for a name under it, too: that computer's own name", rc != 0 and "currents remove fern" in out and "remove fern.tests" not in out, out)
        rc, out, _ = go("moss", "invite", "--name", "moss.tests")
        check("  and nobody is told to put out their own computer", rc != 0 and "moss.tests" in out and "currents remove" not in out, out)
        rc, out, _ = go("moss", "remove", "fern")
        rc, out, _ = go("moss", "invite", "--name", "fern")
        line = re.search("im1[A-Za-z0-9]{20,}", out)
        check("  then the same name can be invited again", rc == 0 and line, out)
        if line:
            rc, out = turn("join", line[0])
            check("  it joins under that name", rc == 0 and "joined as fern" in out, out)
            rc, out = turn("send", "--to", "moss", "with a new key.")
            check("  and writes", rc == 0 and "with a new key." in go("moss", "read", "--to-me", "--peek", "--latest", "50")[1], out)
            go("moss", "send", "--to", "fern", "to the new one.")
            rc, out = turn("read")
            check("  and reads", rc == 0 and "to the new one." in out, out)
    finally:
        for who in ports:
            end(who, signal.SIGTERM)
    report(work)


if __name__ == "__main__":
    main()

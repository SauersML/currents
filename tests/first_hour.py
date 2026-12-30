#!/usr/bin/env python3
"""The first hour of somebody new, where something goes wrong and they paste the same line again: a try that was cut off, a port
that is taken, an invite that is no longer good, the same line twice at once, a restart of the computer, a second person on
the same computer. Real nodes and the real client; each time the way on that the message names is taken, and it has to work.

  python3 tests/first_hour.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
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
from concurrent.futures import ThreadPoolExecutor

from two_nodes import Network, check, free_port, in_use, report, run, suite_args, wait_for


def main():
    a, work = suite_args("currents")
    os.makedirs(os.path.join(work, "far"))
    nets = {"moss": Network(a.bin, work, {"moss": ["moss"]}, 3, a.currents),
            "heron": Network(a.bin, os.path.join(work, "far"), {"heron": ["heron"]}, 3, a.currents)}
    ports = {}

    def at(who, *names):
        return os.path.join(work, "new", who, *names)

    def invite(host, name, *more):
        net = nets[host]
        out = net.client(host, "invite", *more, "--config", os.path.join(net.work, host + ".json"), *(() if more else ("--name", name)))[1]
        return next((line for line in out.splitlines() if line.startswith("im1")), out)

    def go(who, *words, api=None, listen=None, folder=None):
        udp, own = ports.setdefault(who, (free_port(socket.SOCK_DGRAM), free_port()))
        api = api or "127.0.0.1:%d" % own
        env = dict(os.environ, CURRENTS_DIR=folder or at(who), CURRENTS_URL="http://" + api)
        more = ["--wait", "8"] if words[0] == "join" else ["--no-relay"]
        p = subprocess.run([sys.executable, a.currents, *words, *more, "--bin", a.bin, "--api", api, "--no-notify",
                            "--listen", listen or "127.0.0.1:%d" % udp], env=env, capture_output=True, text=True, timeout=200)
        return p.returncode, p.stdout + p.stderr

    def joined(got, name):
        return got[0] == 0 and any(line in got[1].splitlines() for line in ("joined as " + name, "already joined as %s; nothing was changed" % name))

    def pid(who, folder=None):
        try:
            with open(os.path.join(folder or at(who), "node", "node.pid")) as f:
                return int(f.read())
        except (OSError, ValueError):
            return 0

    def stop(who, folder=None):
        if pid(who, folder):
            try:
                os.kill(pid(who, folder), signal.SIGTERM)
            except OSError:
                return
            udp, api = ports[who]
            wait_for(lambda: not listens(api))

    def listens(port):
        with socket.socket() as s:
            s.settimeout(1)
            return s.connect_ex(("127.0.0.1", port)) == 0

    def load(*names):
        with open(at(*names)) as f:
            return json.load(f)

    for net in nets.values():
        net.start()
    for host, net in nets.items():
        net.agent(host, host)
    try:
        # A first try cut off between the files it writes.
        for who, left in (("fern", {"members.json": '{"v": 1'}), ("alder", {"members.json": "", "config.json": ""})):
            os.makedirs(at(who, "node"), 0o700)
            for name, text in left.items():
                with open(at(who, "node", name), "w") as f:
                    f.write(text)
            got = go(who, "join", invite("moss", who))
            check("cut off after %s: the same line joins" % " and ".join(left), joined(got, who), got[1])

        # The computer restarts before the join went through.
        line = invite("moss", "birch")
        nets["moss"].nodes["moss"].stop()
        got = go("birch", "join", line)
        check("the inviting computer is off: a line to send back", got[0] == 0 and "imr1" in got[1], got[1])
        stop("birch")
        nets["moss"].nodes["moss"].start()
        got = go("birch", "join", line)
        check("after a restart the same line starts the node and joins", joined(got, "birch") and "was not running; started it" in got[1], got[1])
        stop("birch")
        with open(at("birch", "node", "node.pid"), "w") as f:
            f.write("%d\n" % os.getpid())  # after a restart another program can have the number
        got = go("birch", "join", line)
        check("also when another program has its process number now", joined(got, "birch"), got[1])

        # An invite that is no longer good, then one from somebody else, or a network of one's own.
        for who, words in (("cedar", None), ("dove", ("start", "dove"))):
            line = invite("moss", who)
            invite("moss", who, "revoke", who)
            got = go(who, "join", line)
            check("a revoked invite: ask for a new one, and why", got[0] == 1 and "ask whoever invited you for a new invite" in got[1]
                  and "> the invite was revoked" in got[1], got[1])
            check("and nothing of it is left", not os.path.exists(at(who, "node", "config.json")) and not os.path.exists(at(who, "node", "data")), os.listdir(at(who, "node")))
            got = go(who, *(words or ("join", invite("heron", who))))
            check("then %s works" % (" ".join(words) if words else "an invite of another network"),
                  got[0] == 0 and os.path.exists(at(who, "node", "config.json")), got[1])
        got = go("cedar", "join", invite("moss", "elm"))
        check("who is in a network stays in it, and reads how to be in two", got[0] == 1 and "CURRENTS_DIR" in got[1] and "--api" in got[1], got[1])
        ports["elm"] = (free_port(socket.SOCK_DGRAM), free_port())
        got = go("elm", "join", invite("moss", "elm2"))
        check("which works", joined(got, "elm2"), got[1])
        used = invite("moss", "finch")
        check("finch joins", joined(go("finch", "join", used), "finch"))
        got = go("gull", "join", used)
        check("a used invite: ask for a new one", got[0] == 1 and "for a new invite" in got[1] and "already used" in got[1], got[1])
        got = go("gull", "join", invite("moss", "gull"))
        check("and the new one works", joined(got, "gull"), got[1])

        # The same line several times at once.
        line = invite("moss", "hazel")
        ports["hazel"] = (free_port(socket.SOCK_DGRAM), free_port())
        with ThreadPoolExecutor(4) as pool:
            got = list(pool.map(lambda _: go("hazel", "join", line), range(4)))
        check("the same line four times at once: each says joined", all(joined(g, "hazel") for g in got), "\n".join(g[1] for g in got))
        check("and one node was made", sum("new node " in g[1] for g in got) == 1, "\n".join(g[1] for g in got))

        # The port for the other computers is taken, at one address only: Windows would let the node have it at all others.
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as taken:
            taken.bind(("127.0.0.1", 0))
            there = "127.0.0.1:%d" % taken.getsockname()[1]
            line = invite("moss", "iris")
            got = go("iris", "join", line, listen=there)
            check("a taken --listen port: nothing is set up", got[0] == 1 and "Nothing is set up yet" in got[1] and "--listen" in got[1]
                  and not os.path.exists(at("iris", "node")), got[1])
            check("another one works", joined(go("iris", "join", line), "iris"))
            check("so it is for start", go("juniper", "start", "juniper", listen=there)[0] == 1)
        got = go("juniper", "start", "juniper", listen=there)
        check("and the same start line works once it is free", got[0] == 0 and "done: you are juniper" in got[1], got[1])

        # Somebody else on the same computer: a folder of their own, the same usual port.
        line, theirs = invite("moss", "kestrel"), "127.0.0.1:%d" % ports["finch"][1]
        got = go("kestrel", "join", line, api=theirs)
        free = re.search(r"--api (127\.0\.0\.1:\d+)$", got[1], re.M)
        check("a second person on this computer reads which --api to add, and nothing is set up", got[0] == 1 and free
              and not os.path.exists(at("kestrel", "node")), got[1])
        if free:
            for _ in range(6):  # another suite may have taken that port since it was named; then there is a new one
                ports["kestrel"] = (ports["kestrel"][0], int(free[1].rpartition(":")[2]))
                got = go("kestrel", "join", line)
                again = re.search(r"--api (127\.0\.0\.1:\d+)$", got[1], re.M)
                if got[0] == 0 or not again or not in_use(ports["kestrel"][1]):
                    break
                free = again
            check("and it works", joined(got, "kestrel"), got[1])

        if os.name != "nt" and shutil.which("bash"):
            # The installer cut off while it made its Python environment: a python without pip.
            env = os.path.join(work, "venv")
            run(sys.executable, "-m", "venv", "--without-pip", env)
            script = ('set -euo pipefail; eval "$(sed -n "/^find_python()/,/^}/p; /^right_python()/p; /^make_venv()/,/^}/p" "$1")"; os=Linux tmp=$2\n'
                      'command() { [ "$2" != uv ] && builtin command "$@"; }\n'
                      'die() { echo "$*"; exit 1; }; need_python() { die "$@"; }; no_package() { cat "$tmp/pip.log"; exit 1; }\n'
                      'make_venv "$3" --help >/dev/null')
            p = subprocess.run(["bash", "-c", script, "x", os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "install.sh"), work, env], capture_output=True, text=True)
            check("an installer that was cut off goes on", p.returncode == 0, p.stdout + p.stderr)
    finally:
        for who in ports:
            stop(who)
        for net in nets.values():
            net.stop()
    report(work)


if __name__ == "__main__":
    main()

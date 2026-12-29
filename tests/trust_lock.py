#!/usr/bin/env python3
"""The client and the node change the trust file in the same moment: a computer joins while `currents remove` stands between its last look
at that file and the replace. Whoever is told "joined" is in it afterwards and is let in, and whoever was removed is out. With
real nodes; a stand-in for os.replace makes that moment as long as is needed, once shorter and once longer than a node waits.

  python3 tests/trust_lock.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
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


def as_client(client, trust, seconds, *args):
    # The client's own program, which takes SECONDS to replace TRUST the first time.
    import importlib.util
    spec = importlib.util.spec_from_file_location("currents", client)
    im = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(im)
    real, left = os.replace, [1]

    def replace(old, new):
        if os.path.realpath(new) == trust and left[0]:
            left[0] = 0
            with open(trust + ".now", "w"):
                pass
            time.sleep(float(seconds))
        real(old, new)
    im.os.replace = replace
    sys.argv = [client, *args]
    im.main()


def main():
    from two_nodes import check, client_env, free_port, report, run_client, suite_args, wait_for
    a, work = suite_args("currents")
    ports = {}

    def cl(who, *args):
        ports.setdefault(who, (free_port(), free_port(socket.SOCK_DGRAM)))
        fresh = ("--no-notify", "--bin", a.bin, "--api", "127.0.0.1:%d" % ports[who][0], "--listen", "127.0.0.1:%d" % ports[who][1]) \
            if args[0] in ("start", "join") else ()
        folder = os.path.join(work, who)
        return run_client(a.currents, client_env(folder, ports[who][0], CLAUDE_CONFIG_DIR=os.path.join(folder, "claude")), *args, *fresh, timeout=200)
    trust = os.path.join(os.path.realpath(work), "hub", "node", "members.json")

    def names():
        with open(trust, encoding="utf-8") as f:
            return {n["name"]: n["names"] for n in json.load(f)["nodes"]}

    try:
        rc, out = cl("hub", "start", "fern", "--no-relay")
        if not check("the first computer", rc == 0, out[-400:]):
            return report(work)

        def invite(name):
            return re.search(r"im1[\w-]{50,}", cl("hub", "invite", "--name", name)[1])[0]
        for i, seconds in enumerate((0.6, 3)):
            guest, old, got = "guest%d" % i, "old%d" % i, {}
            rc, out = cl(old, "join", invite(old))
            check("%s is in" % old, rc == 0 and old in names(), out[-300:])
            line = invite(guest)
            env = client_env(os.path.join(work, "hub"), ports["hub"][0], CLAUDE_CONFIG_DIR=os.path.join(work, "hub", "claude"))
            if os.path.exists(trust + ".now"):
                os.unlink(trust + ".now")
            p = subprocess.Popen([sys.executable, os.path.abspath(__file__), "--as-client", a.currents, trust, str(seconds), "remove", old],
                                 env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8")
            check("remove is about to replace the file", wait_for(lambda: os.path.exists(trust + ".now"), timeout=30, every=0.01)[0])
            t = threading.Thread(target=lambda: got.update(join=cl(guest, "join", line)))
            t.start()
            said = p.communicate(timeout=120)[0]
            t.join()
            there = names()
            check("remove took %.1f s in between: whoever was told that they joined is in" % seconds, got["join"][0] == 0 and "joined as " + guest in got["join"][1]
                  and guest in there, "%s; %s" % (there, got["join"][1][-300:]))
            check("and whoever was removed is out", p.returncode == 0 and old not in there, "%s; %s" % (there, said[-300:]))
            check("and letters go", wait_for(lambda: "posted" in cl(guest, "--as", guest, "send", "--to", "fern", "hello")[1], timeout=30)[0]
                  and wait_for(lambda: "untrusted mail from " + guest in cl("hub", "read", "--to-me", "--peek")[1], timeout=30)[0])
    finally:
        for who in ports:
            try:
                with open(os.path.join(work, who, "node", "node.pid")) as f:
                    os.kill(int(f.read()), signal.SIGTERM)
            except (OSError, ValueError):
                pass
    report(work)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--as-client"]:
        as_client(*sys.argv[2:])
    else:
        import alone  # noqa: F401 - a home folder of its own
        main()

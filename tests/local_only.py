#!/usr/bin/env python3
"""Currents on one computer alone, `start NAME --no-relay --listen 127.0.0.1:PORT`: the node listens at that address and nowhere else,
also once an invite has opened its network; the invite says that nobody on another computer can use it; `check` asks nothing outside
unless told to; the note of the node's process is right after a restart by hand; the installer speaks of its own nodes only.

  python3 tests/local_only.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time
import http.server

from check import GitHub, ROOT, WRAPPER
from two_nodes import check, client_env, client_module, has_ended, free_port, report, suite_args, wait_for


def udp_of(pid, port):
    """The addresses at which PID has UDP port PORT open; None where that can't be seen."""
    if sys.platform == "linux":
        out = set()
        for table in ("/proc/net/udp", "/proc/net/udp6"):
            for line in open(table).read().splitlines()[1:] if os.path.exists(table) else ():
                at = line.split()[1].rpartition(":")
                if int(at[2], 16) == port:
                    out.add("127.0.0.1" if at[0] == "0100007F" else at[0])
        return out
    if shutil.which("lsof"):
        said = subprocess.run(["lsof", "-nP", "-a", "-p", str(pid), "-iUDP"], capture_output=True, text=True).stdout
        return {m[1] for m in re.finditer(r"UDP (\S+):%d\b" % port, said)}
    return None


def main():
    a, work = suite_args("currents")
    im = client_module()
    GitHub.newest = im.VERSION
    web = http.server.ThreadingHTTPServer(("127.0.0.1", 0), GitHub)
    threading.Thread(target=web.serve_forever, daemon=True).start()
    wrapper, bins = os.path.join(work, "client.py"), os.path.join(work, "bin")
    with open(wrapper, "w") as f:
        f.write(WRAPPER)
    os.makedirs(bins)
    node = os.path.join(bins, "currents-node" + (".exe" if os.name == "nt" else ""))
    shutil.copy2(a.bin, node)
    ports = {h: (free_port(), free_port(socket.SOCK_DGRAM)) for h in ("a", "b", "c")}

    def path(host, *names):
        return os.path.join(work, host, *names)

    def env(host):
        os.makedirs(path(host, "home"), exist_ok=True)
        e = client_env(path(host, "mail"), ports[host][0], HOME=path(host, "home"), USERPROFILE=path(host, "home"), CLIENT=a.currents,
                       GITHUB="http://127.0.0.1:%d/latest" % web.server_port, SIGNALS=os.path.join(work, "signals"),
                       PATH=bins + os.pathsep + os.environ["PATH"], CLAUDE_CONFIG_DIR=path(host, "home", ".claude"))
        for n in ("CURRENTS_URL", "ISLANDMAIL_URL"):
            del e[n]
        return e

    def cl(host, *args):
        p = subprocess.run([sys.executable, wrapper, *args], env=env(host), capture_output=True, encoding="utf-8", timeout=200, cwd=work)
        return p.returncode, (p.stdout + p.stderr).strip()

    def fresh(host, program=node):
        return "--no-notify", "--bin", program, "--api", "127.0.0.1:%d" % ports[host][0], "--listen", "127.0.0.1:%d" % ports[host][1]

    def noted(host):
        try:
            with open(path(host, "mail", "node", "node.pid")) as f:
                return int(f.read())
        except (OSError, ValueError):
            return 0

    def stop(pid):
        began = im.proc_start(pid)
        try:
            if pid > 0:
                os.kill(pid, signal.SIGTERM)
        except OSError:
            return
        has_ended(im, pid, began)

    config, by_hand = path("a", "mail", "node", "config.json"), None
    try:
        rc, out = cl("a", "start", "alice", "--no-relay", *fresh("a"))
        check("start on one computer alone", rc == 0, out)
        with open(config) as f:
            check("its config keeps the address it was given", json.load(f).get("iroh_ip") == "127.0.0.1")
        wait_for(lambda: "note from Currents on this computer" in cl("a", "read", "--thread", "readers")[1], timeout=30, every=1)
        rc, out = cl("a", "read", "--thread", "readers")
        check("a notice of the node says that it is from Currents on this computer", "note from Currents on this computer to alice" in out and "islandmail" not in out, out)
        sent = im.sender_line({"from": "islandmail", "sub": "agent:islandmail"}), im.sender_line({"from": "bob", "sub": "node:bob"})
        check("and nobody else is called that", not any("on this computer" in s for s in sent), str(sent))
        rc, out = cl("a", "invite", "--name", "bob")
        invite = re.search("im1[A-Za-z0-9]{20,}", out)[0]
        at, _ = wait_for(lambda: udp_of(noted("a"), ports["a"][1]), timeout=20)
        check("with an invite out the node listens at 127.0.0.1 alone", at in (None, {"127.0.0.1"}), str(at))
        check("the invite says that nobody elsewhere can use it", "Nobody on another computer can use this invite" in out, out)
        rc, out = cl("b", "join", invite, *fresh("b"))
        check("another home on this computer joins with it", rc == 0 and "joined as bob" in out, out)

        # Nothing outside is asked, unless somebody says so.
        GitHub.asked.clear()
        rc, out = cl("a", "check")
        check("check asks nothing outside where no relay is used", not GitHub.asked and rc == 0, "%d asked\n%s" % (len(GitHub.asked), out))
        check("and says so, with the command that asks", out.count("currents check --web") == 2 and "WRONG" not in out, out)
        rc, out = cl("a", "check", "--web")
        check("check --web asks", len(GitHub.asked) == 1 and "the newest" in out and "good: right" in out, out)
        with open(config) as f:
            cfg = json.load(f)
        with open(config, "w") as f:
            json.dump(dict(cfg, relay=["n0"]), f)
        rc, out = cl("a", "check")
        check("with a relay it asks as before", len(GitHub.asked) == 2 and "good: right" in out, out)
        with open(config, "w") as f:
            json.dump(cfg, f)

        # Ended and started again by hand.
        was = noted("a")
        stop(was)
        with open(path("a", "mail", "node", "node.log"), "ab") as log:
            by_hand = subprocess.Popen([node, "run", config], stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env("a"))
        # It notes itself once it answers. No command is given before that: one that finds no node starts one itself, and of two that
        # start at once either can be the one that stays.
        wait_for(lambda: noted("a") == by_hand.pid or by_hand.poll() is not None, timeout=60)
        up = cl("a", "whoami")[0] == 0
        check("the note of its process is the one that runs now", up and noted("a") == by_hand.pid != was, "%s, %s" % (noted("a"), by_hand.pid))
        second = subprocess.run([node, "run", config], capture_output=True, text=True, env=env("a"), timeout=60)
        check("a second one, which can't run, leaves the note alone", second.returncode != 0 and noted("a") == by_hand.pid, second.stderr[-300:])

        if os.name != "nt" and shutil.which("bash") and shutil.which("pgrep"):
            # The end of install.sh, for programs in BIN_DIR: whose nodes it speaks of.
            other = os.path.join(work, "elsewhere", "currents-node")
            os.makedirs(os.path.dirname(other))
            shutil.copy2(a.bin, other)
            rc, out = cl("c", "start", "carol", "--no-relay", *fresh("c", other))
            check("a node of another installation runs, too", rc == 0, out)
            script = ('set -euo pipefail; BIN_DIR=$2 REPO=x run=currents; say() { echo "$*"; }\n'
                      'eval "$(sed -n "/^own_nodes()/,/^}/p" "$1")"; eval "$(sed -n "/^me=/,\\$p" "$1")"')

            def end_of_install(folder):
                p = subprocess.run(["bash", "-c", script, "x", os.path.join(ROOT, "install.sh"), folder], capture_output=True, text=True, env=env("a"))
                return p.stdout + p.stderr
            empty = os.path.join(work, "nobody")
            os.makedirs(empty)
            out = end_of_install(empty)
            check("the installer says the next step though nodes of others run", "currents start NAME" in out and "nodes running" not in out
                  and "restart" not in out.lower(), out)
            os.remove(node)  # as an upgrade does: the node goes on with a program that is no longer there by that name
            shutil.copy2(a.bin, node)
            out = end_of_install(bins)
            check("and counts those it is for", "You have 2 nodes running" in out, out)
            out = end_of_install(os.path.dirname(other))
            check("the only one of its own: how to restart that one", "kill %d;" % noted("c") in out and "nodes running" not in out, out)
    finally:
        if by_hand:
            by_hand.terminate()
            by_hand.wait(20)
        for h in ("b", "c"):
            stop(noted(h))
        if not by_hand:
            stop(noted("a"))
        web.shutdown()
    report(work)


if __name__ == "__main__":
    main()

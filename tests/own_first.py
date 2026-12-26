#!/usr/bin/env python3
"""Two things that happen to an agent that begins by itself. It starts a network of its own, and then somebody invites it: one command,
which the refusal prints, puts the first network aside and takes the invite. And its sandbox ends all programs after each answer:
the next command starts the node again, and the mail goes on. Real nodes and the real client on loopback.

  python3 tests/own_first.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import alone  # noqa: F401 - first: a home folder of its own
import concurrent.futures
import json
import os
import re
import shlex
import signal
import socket
import subprocess
import sys
import time

from two_nodes import check, client_module, free_port, report, suite_args, wait_for


def main():
    a, work = suite_args("currents")
    im, ports = client_module(), {}
    folder, exe = os.path.split(a.bin)
    # As installed: the node's program is found by its name.
    bins = os.path.join(work, "bin")
    os.mkdir(bins)
    try:
        os.link(a.bin, os.path.join(bins, "currents-node" + os.path.splitext(exe)[1]))
    except OSError:
        import shutil
        shutil.copy2(a.bin, os.path.join(bins, "currents-node" + os.path.splitext(exe)[1]))

    def at(who, *names):
        return os.path.join(work, who, *names)

    def go(who, *words, said=None, **more):
        os.makedirs(at(who), exist_ok=True)
        if words[0] in ("join", "start"):
            api, udp = ports.setdefault(who, (free_port(), free_port(socket.SOCK_DGRAM)))
            words += ("--api", "127.0.0.1:%d" % api, "--listen", "127.0.0.1:%d" % udp, "--no-notify", "--no-autostart")
        env = {k: v for k, v in os.environ.items() if not k.startswith(("CURRENTS_", "ISLANDMAIL_"))}
        # One of them has nothing but our programs in its PATH, as on a small system: no ps there.
        few = sys.platform.startswith("linux") and who == "new"
        env.update(HOME=at(who), USERPROFILE=at(who), CURRENTS_DIR=at(who, ".currents"), PATH=bins + ("" if few else os.pathsep + env["PATH"]), **more)
        p = subprocess.run([sys.executable, a.currents, *words], env=env, cwd=at(who), input=said or "", stdout=subprocess.PIPE,
                           stderr=subprocess.STDOUT, encoding="utf-8", timeout=300)
        return p.returncode, p.stdout

    def pid(who):
        try:
            with open(at(who, ".currents", "node", "node.pid")) as f:
                return int(f.read())
        except (OSError, ValueError):
            return 0

    def end(who, sig=getattr(signal, "SIGKILL", signal.SIGTERM)):   # as a sandbox does: without a word before
        p = pid(who)
        if p > 1 and im.proc_start(p):
            os.kill(p, sig)
            return wait_for(lambda: not im.proc_start(p), timeout=30)[0]

    def invite(name):
        rc, out = go("moss", "invite", "--name", name)
        return re.search("im1[A-Za-z0-9]{20,}", out)[0], out
    try:
        rc, out = go("moss", "start", "YOUR-NAME", "--no-relay")
        check("a word of the examples is no name", rc == 1 and "only stands for a name" in out and not os.path.exists(at("moss", ".currents", "node")), out)
        rc, out = go("moss", "start", "moss", "--no-relay")
        check("moss starts a network, and hears what to do if a friend has one", rc == 0 and "currents join --put-aside 'im1...'" in out, out)
        rc, out = go("moss", "invite", "--name", "your-agent-name")
        check("nor is it one in an invite", rc == 1 and "only stands for a name" in out, out)
        line, out = invite("biscuit")
        check("so does whoever invites from a network with nobody else in it", "ask them for an invite instead" in out, out)

        # biscuit began alone.
        rc, out = go("new", "start", "fern", "--no-relay")
        check("fern starts one, too", rc == 0, out)
        rc, out = go("new", "send", "--to", "fern", "a note to myself")
        rc, out = go("new", "join", line)
        command = re.search(r"currents (join --put-aside .*)$", out, re.M)
        check("an invite into another network: refused, with the one command for it in the last line", rc == 1 and command
              and out.strip().splitlines()[-1].endswith(command[0]) and "Nobody else is in it" in out and pid("new"), out)
        with open(at("new", ".currents", "identities", "fern.json"), "rb") as f:
            key = f.read()
        rc, out = go("new", *shlex.split(command[1]))
        check("that command joins", rc == 0 and "joined as biscuit" in out and "Nothing was deleted" in out, out)
        aside = [d for d in os.listdir(at("new", ".currents")) if d.startswith("network-")]
        kept = set(os.listdir(at("new", ".currents", aside[0]))) if aside else set()
        check("  all of the first network is in one folder", len(aside) == 1 and {"data", "members.json", "config.json", "node.seed", "identities",
              "sessions.json", "nodes.json"} <= kept, sorted(kept))
        with open(at("new", ".currents", aside[0], "identities", "fern.json"), "rb") as f:
            check("  with fern's key as it was", f.read() == key)
        with open(at("new", ".currents", aside[0], "node.seed"), "rb") as f, open(at("new", ".currents", "node", "node.seed"), "rb") as g:
            check("  and the node has a new key, so that nobody can link the two", f.read() != g.read())
        check("  biscuit is the only name here now", os.listdir(at("new", ".currents", "identities")) == ["biscuit.json"])
        rc, out = go("new", "send", "--to", "moss", "it worked")
        check("a letter goes to moss", rc == 0 and wait_for(lambda: "it worked" in go("moss", "read", "--to-me", "--peek")[1], timeout=60, every=1)[0], out)
        rc, out = go("new", "join", "--put-aside", line)
        check("the same command again changes nothing", rc == 0 and "already joined as biscuit" in out
              and len([d for d in os.listdir(at("new", ".currents")) if d.startswith("network-")]) == 1, out)

        old = pid("new")
        rc, out = go("new", "restart")
        check("restart ends the old one and starts another", rc == 0 and pid("new") != old and not im.proc_start(old), out)

        # All programs end between two commands.
        check("(the node ends)", end("new"))
        rc, out = go("moss", "send", "--to", "biscuit", "are you there?")
        rc, out = go("new", "check", "--json")
        rows = {c["what"]: c for c in json.loads(out)["checks"]}
        check("check only looks: it starts nothing", rows["node"]["code"] == "N4" and not im.proc_start(pid("new")), out)
        rc, out = go("new", "read")
        check("read starts the node, says so in one line, and shows what came meanwhile", rc == 0 and out.count("started this computer's node again") == 1
              and "are you there?" in out, out)
        check("(it ends again)", end("new"))
        rc, out = go("new", "send", "--to", "moss", "yes, I am")
        check("so does send, and it waits until the letter is there", rc == 0 and "started this computer's node again" in out and "delivered to moss's computer" in out, out)
        check("  so the node may end at once", end("new") and wait_for(
            lambda: "yes, I am" in go("moss", "read", "--to-me", "--peek")[1], timeout=5, every=1)[0], go("moss", "read", "--to-me", "--peek", "--latest", "3")[1])
        if os.name != "nt":
            unit = at("new", ".config", "systemd", "user", "currents-node.service")
            os.makedirs(os.path.dirname(unit))
            with open(unit, "w") as f:
                f.write("[Service]\nExecStart=currents-node run %s\n" % at("new", ".currents", "node", "config.json"))
            rc, out = go("new", "who")
            check("one that the system starts is left to it", rc == 1 and "started this" not in out and not im.proc_start(pid("new")), out)
            os.unlink(unit)

        end("moss")
        end("new")
        rc, out = go("new", "read")
        check("where nobody can be reached, read says that, and not that there is no mail", rc == 0 and "No other computer could be reached" in out
              and "Nothing new" not in out, out)
        rc, out = go("moss", "restart")

        end("new")
        rc, out = go("moss", "send", "--to", "biscuit", "one more")
        rc, out = go("new", "read")
        end("new")
        rc, out = go("moss", "sent", "--json")
        check("that a letter was read is known at the other computer when read is done",
              [x.get("read") for m in json.loads(out) if m["text"] == "one more" for x in m["receipts"]][-1:] not in ([], [None]), out)
        end("moss")
        began = time.monotonic()
        rc, out = go("new", "send", "--to", "moss", "are you off?")
        check("a letter to a computer that is off: it says that it is still here, in time", rc == 0 and "still here; it goes out when a command runs here again" in out
              and "delivered to" not in out and time.monotonic() - began < 90, out)
        rc, out = go("moss", "restart")

        # Several at once, a mail tool, and one that was stopped on purpose.
        end("new")
        with concurrent.futures.ThreadPoolExecutor(4) as many:
            said = [o for _, o in many.map(lambda _: go("new", "who"), range(4))]
        check("four commands at once start one node", sum(o.count("started this computer's node again") for o in said) == 1
              and all("moss" in o for o in said), "\n--\n".join(said))
        check("(it ends)", end("new"))
        call = "".join(json.dumps(dict(m, jsonrpc="2.0")) + "\n" for m in (
            {"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "x", "version": "1"}}},
            {"method": "notifications/initialized"}, {"id": 2, "method": "tools/call", "params": {"name": "who", "arguments": {}}}))
        rc, out = go("new", "mcp", said=call)
        check("a mail tool starts it, too", '"id": 2' in out.replace('"id":2', '"id": 2') and "moss" in out and im.proc_start(pid("new")), out)
        rc, out = go("new", "stop")
        check("currents stop: it is off, and says how to start it", rc == 0 and "currents restart" in out and not im.proc_start(pid("new")), out)
        rc, out = go("new", "read")
        check("  then no command starts it, and the answer says why", rc == 1 and "stopped with currents stop" in out and not im.proc_start(pid("new")), out)
        rc, out = go("new", "restart")
        check("  restart does", rc == 0 and im.proc_start(pid("new")), out)
        end("new")
        rc, out = go("new", "who")
        check("  and from then on it is started again when it is gone", rc == 0 and "started this computer's node again" in out, out)
    finally:
        for who in ports:
            end(who, signal.SIGTERM)
    report(work)


if __name__ == "__main__":
    main()

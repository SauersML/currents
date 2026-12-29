#!/usr/bin/env python3
"""Two things that happen to an agent that begins by itself. It starts a network of its own, and then somebody invites it: one command,
which the refusal prints, puts the first network aside and takes the invite. And its sandbox ends all programs after each answer:
the next command starts the node again, and the mail goes on. Real nodes and the real client on loopback.

  python3 tests/own_first.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import alone  # noqa: F401 - first: a home folder of its own
import argparse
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


# Without a config the client asks at the usual address, where the node of whoever runs this test may be: here nobody is at it.
CLIENT = """import os, sys
sys.argv[0] = os.environ["CLIENT"]
sys.path.insert(0, os.path.dirname(sys.argv[0]))
import currents
currents.MAIL = os.environ["NOBODY"]
currents.main()"""


def typed(line):
    # The words of a printed command. In PowerShell a \\ is one, and quotes are double.
    return shlex.split(line) if os.name != "nt" else [a or b for a, b in re.findall(r"""["']([^"']*)["']|(\S+)""", line)]


def moved_whole(im, work):
    """A network goes aside, or comes back, whole or not at all, whichever step fails. Without a node: only the files."""
    home, runs, real, wrote = os.path.join(work, "steps"), [], os.replace, im.write_private
    config = os.path.join(home, "node", "config.json")
    os.makedirs(os.path.join(home, "node", "data"))
    os.makedirs(os.path.join(home, "identities"))
    im.DIR = home

    def put(name, what):
        with open(os.path.join(home, *name.split("/")), "w") as f:
            f.write(what if isinstance(what, str) else json.dumps(what))
    put("node/config.json", {"api_listen": "127.0.0.1:9", "node_key_file": "node.seed", "members_file": "members.json", "data_dir": "data"})
    put("node/members.json", {"network": "one", "nodes": [{}]})
    put("node/node.seed", "a key")
    put("node/node.pid", "0")
    put("node/node.log", "a log")
    put("node/data/mail", "all letters")
    for name, networks in (("fern", ["one"]), ("moss", ["one", "two"])):
        put("identities/%s.json" % name, {"name": name, "networks": networks})
    put("sessions.json", {})
    put("nodes.json", {"http://127.0.0.1:9": "k", "http://127.0.0.1:10": "l"})

    def there():
        found = {}
        for d, folders, files in os.walk(home):
            for n in files:
                if n == "setup.lock":
                    continue
                with open(os.path.join(d, n), "rb") as f:
                    found[os.path.relpath(os.path.join(d, n), home)] = f.read()
            found.update((os.path.relpath(os.path.join(d, n), home), "") for n in folders)
        return found
    im._read_identity = lambda n: json.loads(there()[os.path.join("identities", n + ".json")])
    im.node_up, im.node_processes = lambda *_: bool(runs), lambda c: list(runs)
    im.stop_for_good, im.store_free = lambda c: runs.clear(), lambda *_: True
    im.restart_node = lambda a, c: runs.append(1)
    im.FORGET_WAIT = 0

    def every_step(steps):
        # STEPS with the Nth move or write failing, for each N, until none is left to fail.
        n = 0
        while True:
            was, left, said = there(), [n], ""
            runs[:] = [1]

            def breaks(do):
                def step(*args, **more):
                    left[0] -= 1
                    if left[0] == -1:
                        raise (OSError(28, "no space"), PermissionError(13, "in use"), KeyboardInterrupt())[n % 3]
                    return do(*args, **more)
                return step
            im.os.replace, im.write_private = breaks(real), breaks(wrote)
            try:
                steps()
            except (im.Fail, KeyboardInterrupt) as e:
                said = str(e) or "ended"
            finally:
                im.os.replace, im.write_private = real, wrote
            if left[0] >= 0:
                return n
            if there() != was or not runs or not said:
                check("step %d fails: all is as it was, and the node runs" % n, False, (said, sorted(set(there().items()) ^ set(was.items()))[:4], runs))
                return 0
            n += 1

    def aside():
        with im.all_or_nothing(config) as moves:
            im.stop_for_good(config)
            folder.append(im.pack_network(moves, config, keep_key=True))
    before, folder = there(), []
    n = every_step(aside)
    check("whichever step of putting a network aside fails, all of it goes back and its node runs again", n > 8, n)
    old = folder[-1]
    kept = {k[len(os.path.basename(old)) + 1:]: v for k, v in there().items() if k.startswith(os.path.basename(old) + os.sep)}
    check("  then all of it is in the folder, and a name of two networks stays", {"data", "node.seed", "config.json", "identities", "nodes.json"} <= set(kept)
          and "identities/moss.json".replace("/", os.sep) in there() and "identities/fern.json".replace("/", os.sep) not in there(), sorted(there()))
    if os.name != "nt":
        check("  the copy of the key is for its owner alone", os.stat(os.path.join(old, "node.seed")).st_mode & 0o77 == 0 == os.stat(old).st_mode & 0o77)
    put("node/config.json", {"api_listen": "127.0.0.1:9", "node_key_file": "node.seed", "members_file": "members.json", "data_dir": "data"})
    put("node/members.json", {"network": "two", "nodes": [{}]})
    n = every_step(lambda: im.put_network_back(config, argparse.Namespace(put_back=old, bin=None, config=None)))
    now = {k: v for k, v in there().items() if not k.startswith("network-")}
    check("the same on the way back, after which everything is where it was", n > 8 and {k: v for k, v in now.items() if k != "nodes.json"}
          == {k: v for k, v in before.items() if k != "nodes.json"} and json.loads(now["nodes.json"]) == json.loads(before["nodes.json"])
          and not os.path.exists(old), (n, sorted(set(now) ^ set(before))))


def small_things(im, work):
    config = os.path.join(work, "small", "config.json")
    os.makedirs(os.path.dirname(config))
    with open(config, "w") as f:
        json.dump({"node_key_file": "k", "members_file": "m"}, f)
    im.default_config = lambda: config

    def fails(c):
        raise im.Fail("it didn't stop")
    im.stop_for_good = fails
    for already in (False, True):
        if already:
            with open(im.stopped_file(config), "w"):
                pass
        try:
            im.cmd_stop(argparse.Namespace(config=config))
        except im.Fail:
            pass
        check("a stop that fails %s" % ("leaves the mark of an earlier one" if already else "leaves no mark"), os.path.exists(im.stopped_file(config)) == already)
    os.unlink(im.stopped_file(config))

    with socket.create_server(("127.0.0.1", 0)) as s:
        at = "127.0.0.1:%d" % s.getsockname()[1]
        asked = []
        im.socket.create_connection, real = lambda *x, **y: asked.append(x), socket.create_connection
        try:
            said = [im.proxy_says(p, "relay.example", 443) for p in (at, "proxy.work:3128", "proxy.work", "socks5://" + at, "http://")]
        finally:
            im.socket.create_connection = real
        check("an address of a proxy without http:// is asked nothing, so nothing is blamed on one", said == [None] * 5 and not asked, (said, asked))

    # A hook that a prompt waits for starts the node, and doesn't wait for it.
    started = []
    with open(os.path.join(os.path.dirname(config), "node.pid"), "w") as f:
        f.write("1")
    im.STARTS_NODE, im.runs_node, im.service_file, im.node_exe = True, lambda c: False, lambda c: None, lambda a: "x"
    im.env_var, im.store_free = lambda *x: None, lambda *x: True
    im.spawn_node = lambda exe, c: started.append(c) or argparse.Namespace(pid=7)
    im.start_node = lambda *x: check("a hook waits for no start", False)
    im._until = time.monotonic() + 4
    began = time.monotonic()
    said = [im.wake_own_node()]
    im._tried = None
    said.append(im.wake_own_node())
    check("a hook starts the node once, and doesn't wait for it", said == [False, False] and len(started) == 1 and time.monotonic() - began < 2, (said, started))
    os.unlink(im.woken_file(config))
    im._tried = None
    began = time.monotonic()
    with im.setting_up(config):
        im.wake_own_node()
    check("  nor for another command that is starting it", len(started) == 1 and time.monotonic() - began < 2, started)


def main():
    a, work = suite_args("currents")
    moved_whole(client_module(), work)
    small_things(client_module(), work)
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
        env.update(HOME=at(who), USERPROFILE=at(who), CURRENTS_DIR=at(who, ".currents"), CLIENT=a.currents, NOBODY="http://127.0.0.1:9", PATH=bins + ("" if few else os.pathsep + env["PATH"]), **more)
        p = subprocess.run([sys.executable, "-c", CLIENT, *words], env=env, cwd=at(who), input=said or "", stdout=subprocess.PIPE,
                           stderr=subprocess.STDOUT, encoding="utf-8", timeout=300)
        return p.returncode, p.stdout

    def pid(who):
        try:
            with open(at(who, ".currents", "node", "node.pid")) as f:
                return int(f.read())
        except (OSError, ValueError):
            return 0

    def process(who):
        return pid(who), im.proc_start(pid(who))

    def gone(one):   # by its start, too: Windows gives the number of one that has ended to another process soon
        return im.proc_start(one[0]) != one[1]

    def end(who, sig=getattr(signal, "SIGKILL", signal.SIGTERM)):   # as a sandbox does: without a word before
        p, at_ = process(who)
        if p > 1 and at_:
            os.kill(p, sig)
            return wait_for(lambda: gone((p, at_)), timeout=30)[0]

    def invite(name):
        rc, out = go("moss", "invite", "--name", name)
        return re.search("im1[A-Za-z0-9]{20,}", out)[0], out
    try:
        rc, out = go("moss", "start", "YOUR-NAME", "--no-relay")
        check("a word of the examples is no name", rc == 1 and "stands for the name of" in out and not os.path.exists(at("moss", ".currents", "node")), out)
        rc, out = go("moss", "start", "moss", "--no-relay")
        check("moss starts a network, and hears what to do if a friend has one", rc == 0 and "currents join 'im1...'" in out, out)
        rc, out = go("moss", "invite", "--name", "YOUR-AGENT")
        check("nor is it one in an invite", rc == 1 and "stands for the name of" in out, out)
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
        # What can refuse does so before anything of the first network is touched.
        def as_before(what, rc, out, why):
            check(what, rc == 1 and why in out and pid("new") == runs and im.proc_start(runs) and not [d for d in os.listdir(at("new", ".currents"))
                  if d.startswith(("network-", "unused-"))] and "a note to myself" in go("new", "search", "note")[1], out)
        runs, two = pid("new"), at("new", ".currents", "identities", "biscuit.json")
        with open(two, "w") as f:
            json.dump(dict(json.loads(key), name="biscuit", networks=[json.loads(key)["networks"][0], "another"]), f)
        os.chmod(two, 0o600)
        as_before("a name whose key is on two networks: refused, and the first network goes on", *go("new", *typed(command[1])), "--reuse-identity")
        os.unlink(two)
        rc, out = go("moss", "invite", "--name", "biscuit", "--key", "ed25519:" + "A" * 43)
        bound = re.search("im1[A-Za-z0-9]{20,}", out)
        if check("(an invite for the key of another computer)", bound, out):
            as_before("  it is refused, and the first network goes on", *go("new", "join", "--put-aside", bound[0]), "another node key")
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as other:
            other.bind(("127.0.0.1", 0))
            mine, ports["new"] = ports["new"], (ports["new"][0], other.getsockname()[1])
            as_before("  so is a port that another program has", *go("new", "join", "--put-aside", line), "UDP port")
            ports["new"] = mine

        if os.name != "nt":
            stops = at("new", "stops")  # a node that says what an invite holds, and ends when it is to run
            with open(stops, "w") as f:
                f.write('#!/bin/sh\n[ "$1" != run ] || { echo "Error: made up" >&2; exit 1; }\nexec %s "$@"\n' % shlex.quote(os.path.join(bins, "currents-node")))
            os.chmod(stops, 0o755)
            rc, out = go("new", "join", "--put-aside", line, "--bin", stops)
            check("the new node doesn't start: the first network is back, and its node runs", rc == 1 and "made up" in out and "is back as it was" in out
                  and im.proc_start(pid("new")) and "a note to myself" in go("new", "search", "myself")[1]
                  and not [d for d in os.listdir(at("new", ".currents")) if d.startswith("network-")], out)

        rc, out = go("new", *typed(command[1]))
        check("that command joins", rc == 0 and "joined as biscuit" in out and "Nothing was deleted" in out, out)
        out_joined = out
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

        # And back, and forth again.
        back = re.search(r"currents (join --put-back .*)$", out_joined, re.M)
        # While another command is joining a network, it waits its turn.
        im.DIR, was = at("new", ".currents"), im.DIR
        node_was, turn = pid("new"), im.joining()
        turn.__enter__()
        with concurrent.futures.ThreadPoolExecutor(1) as pool:
            try:
                putting = pool.submit(go, "new", *typed(back[1]))
                time.sleep(6)
                waits = not putting.done() and pid("new") == node_was and im.proc_start(node_was)
            finally:
                turn.__exit__(None, None, None)
                im.DIR = was
            rc, out = putting.result()
        check("putting a network back waits for a join that goes on, and changes nothing meanwhile", waits and "waiting until it is done" in out, out)
        with open(at("new", ".currents", "identities", "fern.json"), "rb") as f:
            check("the command for the way back brings the first network back, with its key and its mail", rc == 0 and f.read() == key
                  and "in its earlier network again, as fern" in out and "a note to myself" in go("new", "search", "myself")[1], out)
        again = re.search(r"currents (join --put-back .*)$", out, re.M)
        rc, out = go("new", *typed(again[1]))
        check("  and the other one is a command away, too", rc == 0 and "as biscuit" in out and "it worked" in go("new", "search", "worked")[1], out)

        old = process("new")
        rc, out = go("new", "restart")
        check("restart ends the old one and starts another", rc == 0 and old[1] and process("new") != old and gone(old), out)

        # All programs end between two commands.
        old = process("new")
        check("(the node ends)", end("new"))
        rc, out = go("moss", "send", "--to", "biscuit", "are you there?")
        rc, out = go("new", "check", "--json")
        rows = {c["what"]: c for c in json.loads(out)["checks"]}
        check("check only looks: it starts nothing", rows["node"]["code"] == "N4" and pid("new") == old[0] and gone(old), out)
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
        rc, showed = go("new", "read")
        end("new")
        rc, out = go("moss", "sent", "--json")
        said = [m["receipts"] for m in json.loads(out) if m["text"] == "one more"]
        check("that a letter was read is known at the other computer when read is done",
              [x.get("read") for r in said for x in r][-1:] not in ([], [None]), "%s\n%s" % (said, showed))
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
        # Commands that only read, while the node is started again under them: none fails. A letter written meanwhile is there
        # once if it was said to be sent, at most once if it may have gone out, and not at all if neither was said.
        said, on, letters = [], [True], []

        def writes():
            while on[0]:
                text = "over a restart, %d" % time.monotonic_ns()
                letters.append(go("new", "send", "--to", "moss", text) + (text,))

        def reads():
            while on[0]:
                said.append(go("new", "read", "--to-me", "--peek") + ("read",))
                said.append(go("new", "who") + ("who",))
        with concurrent.futures.ThreadPoolExecutor(4) as many:
            loops = [many.submit(reads) for _ in range(3)] + [many.submit(writes)]
            try:
                again = [go("new", "restart") for _ in range(4)]
            finally:
                on[0] = False
            [f.result() for f in loops]
        wrong = [x for x in said if x[0]]
        check("%d commands that read, over four restarts: none fails" % len(said), not wrong and len(said) >= 6 and all(rc == 0 for rc, _ in again), wrong[:3] or again)
        p = subprocess.run([a.bin, "query", at("new", ".currents", "node", "config.json"), "SELECT text FROM messages WHERE text LIKE 'over a restart, %'"],
                           capture_output=True, text=True, timeout=60)
        there = [json.loads(line)[0] for line in p.stdout.splitlines() if line]
        maybe = [x for x in letters if x[0] and "may have gone out" in x[1]]
        wrong = [(there.count(t), rc, out) for rc, out, t in letters if there.count(t) not in ((1,) if rc == 0 else (0, 1) if "may have gone out" in out else (0,))]
        check("  %d letters written meanwhile, %d of them told as sent, %d as perhaps gone out: each is there once, or as it was told" % (
            len(letters), sum(rc == 0 for rc, _, _ in letters), len(maybe)), p.returncode == 0 and any(rc == 0 for rc, _, _ in letters) and not wrong,
            wrong[:3] or p.stderr or letters[:3])
        was = process("new")
        rc, out = go("new", "stop")
        check("currents stop: it is off, and says how to start it", rc == 0 and "currents restart" in out and was[1] and gone(was), (out, was, process("new")))
        rc, out = go("new", "read")
        check("  then no command starts it, and the answer says why", rc == 1 and "stopped with currents stop" in out and pid("new") == was[0] and gone(was), (out, was, process("new")))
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

#!/usr/bin/env python3
"""`currents remove` says "removed" only of a computer that is out, of the trust file and of the running node, also when the node writes
that file in the very moment in which the client replaces it: right after it (what the client wrote is gone), or right before it (the
node has the client's number already and refuses its file). One, two or three others joining in that moment. With a real node; the
moment is made by a stand-in for os.replace in the client's process.

  python3 tests/put_out.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import json
import os
import signal
import socket
import subprocess
import sys
import time


def as_client(client, when, joins, every, trust, *args):
    # The client's own program, with a node that writes when it replaces TRUST. EVERY: each time, else the first time only.
    import importlib.util
    import urllib.request
    spec = importlib.util.spec_from_file_location("currents", client)
    im = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(im)
    real, left = os.replace, [10 ** 6 if every == "every" else 1]

    def number():
        with urllib.request.urlopen(im.MAIL + "/api/node", timeout=10) as r:
            return json.load(r)["members_seq"]

    def node_writes(text):
        now = json.loads(text)
        for _ in range(int(joins)):
            now["seq"] += 1
            now["nodes"].append({"name": "late", "key": "ed25519:" + im.b64u(im.ed25519_public(os.urandom(32))), "addrs": [], "names": ["late%d" % now["seq"]]})
            with open(trust + ".node", "w") as f:
                json.dump(now, f)
            real(trust + ".node", trust)
            until = time.time() + 15
            while number() < now["seq"] and time.time() < until:
                time.sleep(0.05)

    def replace(old, new):
        if os.path.realpath(new) != trust or left[0] < 1:
            return real(old, new)
        left[0] -= 1
        sys.stderr.write("the node writes %s it\n" % when)
        with open(trust) as f:
            was = f.read()
        if when == "before":
            node_writes(was)
        real(old, new)
        if when == "after":
            node_writes(was)
    im.os.replace = replace
    sys.argv = [client, *args]
    im.main()


def main():
    from two_nodes import check, client_env, client_module, free_port, report, run_client, suite_args, wait_for
    a, work = suite_args("currents")
    api, udp = free_port(), free_port(socket.SOCK_DGRAM)
    env, im = client_env(work, api, CLAUDE_CONFIG_DIR=os.path.join(work, "claude")), client_module()
    trust = os.path.join(os.path.realpath(work), "node", "members.json")

    def cl(*args):
        return run_client(a.currents, env, *args, timeout=150)

    def file():
        with open(trust, encoding="utf-8") as f:
            return json.load(f)

    def lets_in(key):  # what the running node says
        env_ = dict(os.environ)
        os.environ.update(env)
        try:
            ident = json.load(open(os.path.join(work, "identities", "fern.json")))
            fresh = client_module()
            fresh.DIR, fresh.MAIL = work, "http://127.0.0.1:%d" % api
            return key in [n["key"] for n in fresh.api(ident, "GET", "/api/readers")["nodes"]]
        finally:
            os.environ.clear()
            os.environ.update(env_)

    def names_of(key):
        fresh = client_module()
        fresh.DIR, fresh.MAIL = work, "http://127.0.0.1:%d" % api
        with open(os.path.join(work, "identities", "fern.json")) as f:
            return next((n["names"] for n in fresh.api(json.load(f), "GET", "/api/readers")["nodes"] if n["key"] == key), [])

    def let_in(name):
        now, key = file(), "ed25519:" + im.b64u(im.ed25519_public(os.urandom(32)))
        now["seq"] += 1
        now["nodes"].append({"name": name, "key": key, "addrs": [], "names": [name]})
        with open(trust + ".tmp", "w") as f:
            json.dump(now, f)
        os.replace(trust + ".tmp", trust)
        wait_for(lambda: lets_in(key), timeout=20)
        return key

    def remove(name, when, joins, every="once"):
        p = subprocess.run([sys.executable, os.path.abspath(__file__), "--as-client", a.currents, when, str(joins), every, trust, "remove", name],
                           env=env, capture_output=True, text=True, timeout=200)
        return p.returncode, p.stdout + p.stderr

    try:
        rc, out = cl("start", "fern", "--no-relay", "--bin", a.bin, "--api", "127.0.0.1:%d" % api, "--listen", "127.0.0.1:%d" % udp, "--no-notify")
        if not check("the first computer", rc == 0, out[-400:]):
            return report(work)
        for when in ("before", "after"):
            for joins in (1, 2, 3):
                name = "guest%s%d" % (when, joins)
                key = let_in(name)
                check("%s is let in" % name, lets_in(key))
                rc, out = remove(name, when, joins)
                there, runs = key in [n["key"] for n in file()["nodes"]], lets_in(key)
                check("%d joined right %s the replace: %s is out" % (joins, when, name), rc == 0 and "removed the computer of" in out and not there and not runs and "the node writes" in out,
                      "rc %d; in the file: %s; the node lets it in: %s; %s" % (rc, there, runs, out[-300:]))
        key = let_in("stays")
        rc, out = remove("stays", "after", 1, "every")
        check("if it comes back each time, remove says that it is NOT out, and what to do", rc == 1 and "NOT out" in out
              and "removed the computer" not in out and "currents " in out.partition("NOT out")[2], "rc %d; the node lets it in: %s; %s" % (rc, lets_in(key), out[-400:]))
        rc, out = cl("remove", "stays")
        check("once nobody writes, it is out", rc == 0 and not lets_in(key), out[-300:])
        # As an earlier client left it: out of the file, but with a number that the node has already, so the node still lets it in.
        key = let_in("ghost")
        now = file()
        now["nodes"] = [n for n in now["nodes"] if n["key"] != key]
        with open(trust + ".tmp", "w") as f:
            json.dump(now, f)
        os.replace(trust + ".tmp", trust)
        time.sleep(3)
        check("a computer can be out of the file and still be let in", lets_in(key))
        rc, out = cl("remove", "ghost")
        check("remove puts that one out, too", rc == 0 and "removed the computer of ghost" in out and not lets_in(key), out[-300:])
        rc, out = cl("remove", "ghost")
        check("and then says that nobody has the name", rc == 1 and "no other computer has the name ghost" in out, out[-300:])
        for when in ("before", "after"):
            name = "friend" + when
            key = let_in(name)
            p = subprocess.run([sys.executable, os.path.abspath(__file__), "--as-client", a.currents, when, "1", "once", trust, "allow", name + "."],
                               env=env, capture_output=True, text=True, timeout=200)
            names = next((n["names"] for n in file()["nodes"] if n["key"] == key), None)
            check("allow holds when somebody joins right %s it, and the node goes by it" % when, (name + ".") in names_of(key) and p.returncode == 0 and names == [name, name + "."] and "the node writes" in p.stderr, "%s %s" % (names, (p.stdout + p.stderr)[-300:]))
    finally:
        try:
            with open(os.path.join(work, "node", "node.pid")) as f:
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

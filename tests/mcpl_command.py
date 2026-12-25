#!/usr/bin/env python3
"""`currents mcpl`: MCPL on stdin and stdout, a fresh sign-in at each start, and an end when either side ends.

  python3 tests/mcpl_command.py --bin NODE --currents CLIENT [--workdir DIR]
"""
import json
import os
import subprocess
import sys

from two_nodes import Network, check, report, suite_args, wait_for


def main():
    a, work = suite_args("currents")
    net = Network(a.bin, work, {"n": ["pebble"]}, 2, a.currents)
    started = []

    def start(name="pebble"):
        p = subprocess.Popen([sys.executable, a.currents, "--as", name, "mcpl"], env=net.env("n"),
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        started.append(p)
        return p

    def ask(p, rid, method, params):
        p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": rid, "method": method, "params": params}).encode() + b"\n")
        p.stdin.flush()
        while True:
            m = json.loads(p.stdout.readline())
            if m.get("id") == rid and "method" not in m:
                return m["result"]

    def hello(p):
        return ask(p, 1, "initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                        "clientInfo": {"name": "test", "version": "1"}})

    try:
        net.start()
        check("pebble signs in", net.client("n", "--as", "pebble", "whoami")[0] == 0)
        p = start()
        check("the node answers initialize", "serverInfo" in hello(p))
        text = "word " * 15_000 + "end"  # past 65535 bytes, where a frame's length takes its longest form
        sent = ask(p, 2, "tools/call", {"name": "send", "arguments": {
            "to": "all", "thread": "t", "mode": "members", "text": text}})
        check("a long message goes through whole", not sent.get("isError")
              and text in net.client("n", "--as", "pebble", "read", "--thread", "t", "--latest", "1")[1],  # the node's welcome may come after it
              str(sent)[:300])
        p.stdin.close()
        check("it ends when the host closes stdin", p.wait(20) == 0, p.returncode)
        p = start()
        check("a second start signs in again", "serverInfo" in hello(p))
        net.nodes["n"].stop()
        err = p.stderr.read().decode()
        check("it ends when the node stops, and says so", p.wait(20) == 1 and "the node closed the connection" in err
              and "v4.public" not in err, err)
        check("the node starts again", net.nodes["n"].start())
        p = start("nobody")
        out, err = p.communicate(timeout=20)
        check("an unknown name is refused and no key is made", p.returncode == 1 and out == b"" and b"no identity named nobody" in err
              and not os.path.exists(os.path.join(net.dir("n"), "identities", "nobody.json")), err)
        p = start()
        hello(p)
        r = subprocess.run([a.bin, "revoke", os.path.join(work, "n.json"), "pebble"], capture_output=True, text=True)
        check("the node revokes pebble", r.returncode == 0 and "revoked pebble" in r.stdout, r.stdout + r.stderr)
        err = p.stderr.read().decode()
        check("its connection ends, as when the token runs out", p.wait(20) == 1 and "session expired" in err, err)
        p = start()
        out, err = p.communicate(timeout=20)
        check("a revoked agent does not get back in", p.returncode == 1 and out == b"" and b"revoked" in err, err)
    finally:
        for p in started:
            if p.poll() is None:
                p.kill()
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

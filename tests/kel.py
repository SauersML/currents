#!/usr/bin/env python3
"""Key event logs across three nodes (docs/identity-rotation.md). alice at a incepts a log from her certified key, with
b and c as witnesses (a rotation needs both receipts). She rotates while c is down: the rotation waits; c comes back,
catches up by sync and receipts it, and every node moves to the new key. Mail she then writes with the new key reaches
bob at b; her old key's tokens are refused at once. A kill of the new key, sent to b, stops it at a too.

  python3 tests/kel.py --bin target/debug/islandmail-node --islandmail clients/islandmail.py [--workdir DIR]
"""
import json
import os
import subprocess
import time

from two_nodes import Network, check, report, req, suite_args, wait_for, write_private_json


def main():
    a, work = suite_args("islandmail")
    hosts = {"a": "alice", "b": "bob", "c": "carol"}
    net = Network(a.bin, work, {h: [name] for h, name in hosts.items()}, 2, a.islandmail)

    def cl(h, *args):
        return net.client(h, *args, timeout=120)

    def kel(request):
        p = subprocess.run([a.bin, "kel"], input=json.dumps(request), capture_output=True, text=True, check=True)
        return json.loads(p.stdout)

    def submit(h, *objects):
        return req("POST", net.api[h], "/api/kel", body={"objects": list(objects)})

    def state(h):
        code, body = req("GET", net.api[h], "/api/kel?name=alice")
        return body if code == 200 else None

    def at_sn(sn, among=hosts):
        return lambda: all((state(h) or {}).get("sn") == sn for h in among)

    ident_path = net.ident("a", "alice")
    try:
        net.start()
        for h in hosts:
            check("%s is certified at %s" % (hosts[h], h), cl(h, "whoami")[0] == 0)
        with open(ident_path) as f:
            ident = json.load(f)
        k0 = ident["seed"]
        r1, k1, r2 = os.urandom(32).hex(), os.urandom(32).hex(), os.urandom(32).hex()
        commit1, commit2 = kel({"op": "key", "seed": r1}), kel({"op": "key", "seed": r2})

        icp = kel({"op": "incept", "seed": k0, "network": net.id, "name": "alice", "sub": ident["sub"], "next": commit1["commitment"],
                   "witnesses": [net.pub["b"], net.pub["c"]]})
        code, out = submit("a", icp["event"])
        check("a takes alice's inception", code == 200 and out["results"] == ["new"], out)
        ok, took = wait_for(at_sn(0), timeout=30)
        check("every node holds alice's log", ok, "%.1fs" % took)
        check("the log names its witnesses", sorted(state("b")["witnesses"]) == sorted([net.pub["b"], net.pub["c"]]) and state("b")["tr"] == 2)

        # A second inception for alice (another rotation key) is refused everywhere.
        other = kel({"op": "incept", "seed": k0, "network": net.id, "name": "alice", "sub": ident["sub"], "next": commit2["commitment"]})
        code, out = submit("b", other["event"])
        check("a second log for alice is refused", code == 200 and out["results"][0].startswith("refused"), out)

        net.nodes["c"].stop()
        rot = kel({"op": "rotate", "head": icp["event"], "seed": k1, "prior_seed": k0, "reveal": commit1["key"],
                   "next": commit2["commitment"], "witnesses": [net.pub["b"], net.pub["c"]]})
        rot = kel({"op": "sign-rotation", "event": rot["event"], "seed": r1})
        # The node at a holds the new key from now on (a pending rotation in alice's identity file).
        ident["pending"] = {"seed": k1}
        write_private_json(ident_path, ident)
        time.sleep(3)
        code, out = submit("a", rot["event"])
        check("a takes the rotation", code == 200 and out["results"] == ["new"], out)
        time.sleep(6)
        check("with one witness down the rotation waits (one receipt of two)", (state("a") or {}).get("sn") == 0
              and (state("b") or {}).get("sn") == 0, (state("a") or {}).get("sn"))
        old_token = net.token("a", "alice")
        check("the old key still signs meanwhile", req("GET", net.api["a"], "/api/me", token=old_token)[0] == 200)

        check("node c starts again", net.nodes["c"].start())
        ok, took = wait_for(at_sn(1), timeout=60, every=0.5)
        check("c catches up by sync, receipts, and every node moves to sn 1", ok, "%.1fs" % took)
        s = state("b")
        check("the log's signing key is the new one", s and s["signing"] == kel({"op": "key", "seed": k1})["key"], s and s["signing"])

        old_token = net.token("a", "alice")
        check("a token by the old key is refused at once", req("GET", net.api["a"], "/api/me", token=old_token)[0] in (401, 403))
        # The agent's client now uses the new key.
        ident["seed"] = k1
        ident["id"] = kel({"op": "key", "seed": k1})["key"]
        del ident["pending"]
        write_private_json(ident_path, ident)
        rc, out = cl("a", "send", "--to", "bob", "after the rotation")
        check("alice writes with the new key", rc == 0, out[-300:])

        def bob_got():
            rc, out = cl("b", "read", "--json", "--latest", "10")
            return rc == 0 and any(m.get("text") == "after the rotation" and m.get("from") == "alice" for m in json.loads(out))
        ok, took = wait_for(bob_got, timeout=40, every=0.5)
        check("bob at b reads it (the new key verified there)", ok, "%.1fs" % took)

        # A kill of the new key, sent to b, stops it at a too.
        kill = kel({"op": "kill", "event": rot["event"], "seed": k1})
        code, out = submit("b", kill["kill"])
        check("b takes the kill", code == 200 and out["results"] == ["new"], out)

        def killed_at_a():
            t = net.token("a", "alice")
            return req("GET", net.api["a"], "/api/me", token=t)[0] in (401, 403)
        ok, took = wait_for(killed_at_a, timeout=30, every=0.5)
        check("the killed key is refused at a", ok, "%.1fs" % took)
        check("a's log shows the kill", any(e.get("killed") for e in (state("a") or {}).get("eras", [])))
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

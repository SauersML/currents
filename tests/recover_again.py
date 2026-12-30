#!/usr/bin/env python3
"""A second recovery of a log with three witnesses (docs/identity-rotation.md): a, b and c, for the agents of d. A witness
vouches for one recovery, and two of them are enough.

- a vouches for gina's first and goes off before anybody hears it. She makes another with --replace, b and c vouch for that,
  and a comes back: it is the second everywhere.
- a alone vouched for hugo's first, and d has heard so. When the time for more is over he makes another.

  python3 tests/recover_again.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import json
import os
import time

from two_nodes import Network, check, report, req, suite_args, wait_for, write_private_json


def main():
    a, work = suite_args("currents")
    net = Network(a.bin, work, {"a": ["ann"], "b": ["ben"], "c": ["cat"], "d": ["gina", "hugo"]}, 2, a.currents)
    for h in net.nodes:
        os.makedirs(os.path.join(net.dir(h), "node"))
        write_private_json(os.path.join(net.dir(h), "node", "config.json"), net.nodes[h].cfg)
    os.makedirs(os.path.join(work, "offhost"))

    def cl(h, *args):
        return net.client(h, *args, timeout=120, PATH=os.path.dirname(a.bin) + os.pathsep + os.environ["PATH"])

    def log(h, name):
        code, body = req("GET", net.api[h], "/api/kel?name=" + name)
        return body if code == 200 else {}

    def key(name, n):
        return os.path.join(work, "offhost", "%s%d.json" % (name, n))

    def event(name, n):
        return os.path.join(work, "%s%d.event" % (name, n))

    def recover(name, n, *more):
        return cl("d", "--as", name, "identity", "recover", "--out", event(name, n), "--next-out", key(name, n), *more)

    def vouch(h, name, n):
        return cl(h, "identity", "vouch", event(name, n), "--config", os.path.join(net.dir(h), "node", "config.json"))

    def file(name):
        with open(net.ident("d", name)) as f:
            return json.load(f)

    def older(name):
        # As if the recovery had been made eleven minutes ago.
        i = file(name)
        i["pending"]["made"] = int(time.time()) - 660
        write_private_json(net.ident("d", name), i)

    def reached(name):
        """Whom d counts as a possible witness: who has just come back is one only after d has reached that node itself."""
        nodes = req("GET", net.api["d"], "/api/readers", token=net.token("d", name))[1].get("nodes", [])
        return {h for h in "abc" for n in nodes if n["key"] == net.pub[h] and n["witness"]}

    def begin(name):
        check("%s is certified" % name, cl("d", "--as", name, "whoami")[0] == 0)
        there, secs = wait_for(lambda: reached(name) == set("abc"), timeout=60)
        check("d has reached all three", there, sorted(reached(name)) if not there else "%.0f s" % secs)
        rc, out = cl("d", "--as", name, "identity", "incept", "--next-out", key(name, 0))
        check("%s begins a log with three witnesses, of whom two can recover it" % name,
              rc == 0 and len(log("d", name).get("witnesses", [])) == 3 and log("d", name)["tv"] == 2, out)
        check("nothing is said of two witnesses", "only two" not in out, out)
        check("they have it", wait_for(lambda: all(log(h, name) for h in "abc"), timeout=60)[0])
        os.rename(net.ident("d", name), os.path.join(work, name + ".lost"))
        rc, out = recover(name, 1)
        check("without the file a recovery is built", rc == 0, out)

    def second_stands(name):
        for h in "bc":
            rc, out = vouch(h, name, 2)
            check("%s's operator vouches for the second" % h, rc == 0, out)
        check("it is on its way", wait_for(lambda: log("d", name).get("pending_recovery"), timeout=60)[0], log("d", name))
    try:
        net.start()
        begin("gina")
        for h in "bcd":
            net.nodes[h].stop()
        rc, out = vouch("a", "gina", 1)
        check("a's operator vouches for the first", rc == 0, out)
        net.nodes["a"].stop()
        net.start("b", "c", "d")
        older("gina")
        made = file("gina")
        rc, out = recover("gina", 2)
        check("while a can't be asked nothing is changed", rc != 0 and net.pub["a"] in out and "--replace" in out and file("gina") == made, out)
        rc, out = recover("gina", 2, "--replace")
        check("--replace names a, says what comes of its word, and makes the second", rc == 0 and "%s can't be asked" % net.pub["a"] in out
              and "still never takes effect" in out and file("gina")["id"] != made["id"], out)
        second_stands("gina")
        at = log("d", "gina")["pending_recovery"]
        net.start("a")
        first = len(log("a", "gina")["objects"])
        check("a is back, with its word for the first", first >= 3, first)
        same = lambda: all(log(h, "gina").get("pending_recovery") == at and len(log(h, "gina")["objects"]) == 6 for h in net.nodes)
        check("every node has all of it, and the second is the one on its way", wait_for(same, timeout=60)[0],
              [(h, log(h, "gina").get("pending_recovery"), len(log(h, "gina").get("objects", []))) for h in net.nodes])
        check("no log is dead", all(log(h, "gina")["status"] == "live" for h in net.nodes))
        rc, out = vouch("a", "gina", 2)
        check("a vouches for no second", rc != 0 and "vouched another" in out, out)

        begin("hugo")
        rc, out = vouch("a", "hugo", 1)
        check("a's operator vouches for the first of hugo", rc == 0, out)
        check("d hears it", wait_for(lambda: len(log("d", "hugo")["objects"]) == 3, timeout=60)[0])
        rc, out = recover("hugo", 2)
        check("no second while others can vouch", rc != 0 and "1 of the 2 witnesses it needs have vouched" in out, out)
        older("hugo")
        rc, out = recover("hugo", 2)
        check("one when the time for more is over", rc == 0, out)
        second_stands("hugo")
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

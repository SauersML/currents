#!/usr/bin/env python3
"""Two computers that know each other but can't meet: no address of each other, and no relay in common. `send` and `sent` say
so, and what helps; what helps is done, and the letter arrives. Real nodes on loopback; the relays are addresses where nobody answers.

  python3 tests/no_way.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import json
import os

from two_nodes import Network, check, free_port, report, suite_args, wait_for


def main():
    a, work = suite_args("currents")
    relays = {h: "http://127.0.0.1:%d" % free_port() for h in "mo"}
    net = Network(a.bin, work, {"m": ["moss"], "o": ["fern"]}, 3, a.currents, cfg={h: {"relay": [r]} for h, r in relays.items()})

    def without_addresses(h, seq):
        path = net.trust(h, "mo", seq=seq)
        with open(path) as f:
            body = json.load(f)
        for n in body["nodes"]:
            n["addrs"] = []
        with open(path + ".tmp", "w") as f:
            json.dump(body, f)
        os.replace(path + ".tmp", path)

    try:
        net.start()
        for h, n in (("m", "moss"), ("o", "fern")):
            check("%s has a key" % n, net.client(h, "--as", n, "whoami")[0] == 0)
        check("they meet at their addresses", wait_for(lambda: "fern" in net.client("m", "who")[1] and "moss" in net.client("o", "who")[1], timeout=90, every=1)[0])
        rc, out = net.client("m", "send", "--to", "fern", "one")
        check("a letter that can arrive has no such note", rc == 0 and "no way" not in out, out)
        check("it arrives", wait_for(lambda: "one" in net.client("o", "read", "--to-me", "--peek")[1], timeout=60, every=1)[0])

        for h in "mo":
            net.nodes[h].stop()
            without_addresses(h, 2)
        net.start()

        def noted():
            rc, out = net.client("m", "send", "--to", "fern", "two")
            return out if rc == 0 and "no way" in out else None
        out = wait_for(noted, timeout=120, every=3)[0] or ""
        check("send says that the letter waits, why, and what helps", "note: the letter to fern waits here: " in out and "this one uses " + relays["m"] in out
              and "theirs " + relays["o"] in out and 'add "%s" to the list "relay"' % relays["o"] in out and "currents restart" in out, out)
        rc, out = net.client("m", "sent")
        check("so does sent", rc == 0 and "fern: waits here: " in out and relays["o"] in out, out)

        # With a relay in common nobody can tell from here: the other one may be off.
        net.nodes["m"].stop()
        net.nodes["m"].cfg["relay"] = [relays["m"], relays["o"]]
        net.start("m")
        check("with a relay in common it isn't said", wait_for(lambda: "not delivered yet" in net.client("m", "sent")[1], timeout=60, every=1)[0]
              and "no way" not in net.client("m", "sent")[1], net.client("m", "sent")[1])
        for h in "mo":
            net.trust(h, "mo", seq=3)
        check("once they have a way, the letter arrives", wait_for(lambda: "two" in net.client("o", "read", "--to-me", "--peek")[1], timeout=120, every=2)[0])
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

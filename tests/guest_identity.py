#!/usr/bin/env python3
"""An identity on a computer that joined by invite (docs/identity-rotation.md): fern's node g is a guest at a and b, which trust
each other in full. They are the witnesses of fern's log. Each gives g its receipt for fern's rotation, so that it stands, and
g hears nothing of the log of alice at a. Their vouches for a recovery of fern's log come to g as well. A computer that g has not reached is no witness.

  python3 tests/guest_identity.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import os

from two_nodes import Network, check, report, req, suite_args, wait_for, write_private_json


def main():
    a, work = suite_args("currents")
    hosts = {"a": ["alice"], "b": ["bob"], "g": ["fern"]}
    net = Network(a.bin, work, hosts, 2, a.currents)
    for h in ("a", "b"):
        net.trust(h, hosts, scoped=["g"])
    for h in hosts:
        os.makedirs(os.path.join(net.dir(h), "node"))
        write_private_json(os.path.join(net.dir(h), "node", "config.json"), net.nodes[h].cfg)

    def cl(h, *args):
        return net.client(h, *args, timeout=120, PATH=os.path.dirname(a.bin) + os.pathsep + os.environ["PATH"])

    def state(h, name):
        code, body = req("GET", net.api[h], "/api/kel?name=" + name)
        return body if code == 200 else {}

    def key(n):
        return os.path.join(work, "offhost", n + ".json")

    def witnesses():
        return {n["key"] for n in req("GET", net.api["g"], "/api/readers", token=net.token("g"))[1]["nodes"] if n["witness"]}
    try:
        net.start("a", "g")
        for h in ("a", "g"):
            check("%s has its agent" % h, cl(h, "whoami")[0] == 0)
        check("g hears that a gives a guest its receipts", wait_for(lambda: witnesses() == {net.pub["a"]}, timeout=40)[0], witnesses())
        rc, out = cl("g", "identity", "incept", "--no-rotation-key", "--witness", net.pub["a"], "--witness", net.pub["b"])
        check("b, never reached, is refused as a witness", rc != 0 and "hasn't reached" in out and not state("g", "fern"), out)
        net.start("b")
        check("b has its agent", cl("b", "whoami")[0] == 0)
        both = {net.pub["a"], net.pub["b"]}
        check("g hears from b, too", wait_for(lambda: witnesses() == both, timeout=60)[0], witnesses())

        rc, out = cl("g", "identity", "incept", "--next-out", key("f1"))
        check("fern begins a log, with a and b as witnesses", rc == 0 and set(state("g", "fern").get("witnesses", [])) == both, out)
        rc, out = cl("a", "identity", "incept", "--next-out", key("a1"), "--no-witnesses")
        check("alice begins one", rc == 0, out)
        check("a and b have fern's", wait_for(lambda: state("a", "fern") and state("b", "fern"), timeout=60)[0])
        rc, out = cl("g", "identity", "rotate", "--rotation-key", key("f1"), "--next-out", key("f2"), "--wait", "90")
        check("fern rotates, and it stands with the receipts of a and b", rc == 0 and "rotated to" in out, out)
        now = state("g", "fern")
        check("in every place", wait_for(lambda: all(state(h, "fern").get("signing_id") == now.get("signing_id") for h in hosts), timeout=60)[0])
        rc, out = cl("g", "identity", "rotate", "--compromised", "--rotation-key", key("f2"), "--next-out", key("f3"), "--wait", "90")
        check("after a theft she gets out as well", rc == 0 and "rotated to" in out, out)
        check("g knows nothing of alice's log", state("a", "alice") and not state("g", "alice"), state("g", "alice"))

        # fern's file is lost with both keys. Each witness's word comes to g from that witness, with the recovery.
        os.rename(net.ident("g", "fern"), os.path.join(work, "fern.lost"))
        made = os.path.join(work, "fern.event")
        rc, out = cl("g", "--as", "fern", "identity", "recover", "--out", made, "--next-out", key("f4"))
        check("without her file fern builds a recovery", rc == 0 and "too old" not in out, out)

        def vouch(h):
            return cl(h, "identity", "vouch", made, "--config", os.path.join(net.dir(h), "node", "config.json"))

        def held():
            return len(state("g", "fern")["objects"])
        before = held()
        rc, out = vouch("a")
        check("a's operator vouches", rc == 0, out)
        check("g has the vouch and the recovery", wait_for(lambda: held() == before + 2, timeout=60)[0], (before, held()))
        rc, out = cl("g", "--as", "fern", "identity", "recover", "--out", made + "2", "--next-out", key("f5"))
        check("a second is refused, with how far the first is", rc != 0 and "1 of the 2 witnesses it needs have vouched" in out, out)
        rc, out = vouch("b")
        check("b's does", rc == 0, out)
        check("the recovery is on its way at g as at a", wait_for(lambda: state("g", "fern").get("pending_recovery")
              and state("g", "fern")["pending_recovery"] == state("a", "fern").get("pending_recovery"), timeout=60)[0], state("g", "fern"))
        check("g still knows nothing of alice's log", state("a", "alice") and not state("g", "alice"), state("g", "alice"))
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

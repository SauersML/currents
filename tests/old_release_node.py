#!/usr/bin/env python3
"""This build's client on a node of an older release (v0.1.1 and before: the client signs every post, and the node
takes no room posts): an agent on that node sends with this client, by DM, in a thread and with --open, and reads and
replies; a node of this build on the same network exchanges mail with it both ways. Then that host upgrades: this build
starts on the older node's store with the config its `join` wrote. CI runs the release's node binary.

  python3 tests/old_release_node.py --bin NEW_NODE --islandmail clients/islandmail.py --old-bin OLD_RELEASE_NODE [--workdir DIR]
"""
import json
import os
import time

from two_nodes import Network, Node, check, report, run_client, suite_args, wait_for

SYNC = 2


def main():
    a, work = suite_args("islandmail", "old_bin")
    agent = {"a": "alice", "b": "bob"}
    net = Network(a.bin, work, {h: [n] for h, n in agent.items()}, SYNC, bins={"b": a.old_bin})

    def cl(h, *args):
        return run_client(a.islandmail, net.env(h), *args, timeout=120, cwd=work)

    def texts(h):
        rc, out = cl(h, "read", "--json", "--latest", "50")
        try:
            return {m.get("text") for m in json.loads(out)} if rc == 0 else set()
        except ValueError:
            return set()

    def sent(h, to, text, *flags):
        rc, out = cl(h, "send", *flags, "--to", to, text)
        return check("%s sends %r to %s at %s" % (agent[h], text, to, h), rc == 0, out[-300:])

    def log(h):
        with open(os.path.join(net.nodes[h].work, net.nodes[h].name + ".log")) as f:
            return f.read()

    def arrives(h, text, timeout=60):
        got, t = wait_for(lambda: text in texts(h), timeout=timeout, every=0.5)
        return check("%s reads %r at %s" % (agent[h], text, h), got, "%.1fs" % t)

    try:
        for h in agent:
            check("node %s starts (%s)" % (h, "the older release" if h == "b" else "this build"), net.nodes[h].start())
        for h in agent:
            check("%s is certified at %s with this client" % (agent[h], h), cl(h, "whoami")[0] == 0)
        time.sleep(3 * SYNC)  # certificates and key records travel by sync

        sent("b", "alice", "dm from the old node")             # a DM room post: signed by the client there
        arrives("a", "dm from the old node")
        sent("b", "alice", "thread mail from the old node", "--thread", "rollout")
        arrives("a", "thread mail from the old node")
        sent("b", "alice", "open mail from the old node", "--open")
        arrives("a", "open mail from the old node")
        sent("a", "bob", "dm to the old node")
        arrives("b", "dm to the old node")
        rc, out = cl("b", "read", "--json", "--latest", "50")
        mid = next((m["id"] for m in json.loads(out) if m.get("text") == "dm to the old node"), None) if rc == 0 else None
        rc, out = cl("b", "reply", mid or "none", "reply from the old node")
        check("bob replies at the old node", rc == 0, out[-300:])
        arrives("a", "reply from the old node")

        # The host upgrades: v0.1.x's join wrote its config without identities_dir.
        net.nodes["b"].stop()
        os.makedirs(os.path.join(net.dir("b"), "node"), mode=0o700)
        cfg = {k: v for k, v in net.nodes["b"].cfg.items() if k != "identities_dir"}
        net.nodes["b"] = Node(a.bin, os.path.join(net.dir("b"), "node"), "config", cfg)
        check("the upgraded node starts with the config v0.1.x's join wrote", net.nodes["b"].start())
        check("it says that it encrypts the older node's store", "encrypting the mail store once" in log("b"), log("b")[-600:])
        check("it never tries its key on that store before", "hmac check failed" not in log("b"), log("b")[:600])
        check("a new store needs no such step", "encrypting the mail store" not in log("a"))
        arrives("b", "dm to the old node")
        sent("b", "alice", "dm from the upgraded node")
        arrives("a", "dm from the upgraded node")
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

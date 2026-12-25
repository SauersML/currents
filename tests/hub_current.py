#!/usr/bin/env python3
"""A current across nodes that trust only a hub, every key a throwaway made here.

  python3 tests/hub_current.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]

Hosts: "hub" (names alice) trusts "north" (names n.) and "south" (names s.); north and south each trust only the hub.
alice makes a private current with n.bob and s.carol; her client vouches for their keys and home nodes. Checks: mail in
the current goes both ways between north and south (through the hub); an envelope north cannot take (carol's mail to
alice alone) is logged once, not on every sync; after alice removes carol, a post carol's node wrote without knowing
of the removal reaches the hub but north refuses it.
"""
import json
import os
import re
import time

from two_nodes import Network, check, report, suite_args, wait_for

SYNC = 2


def main():
    a, work = suite_args("currents")
    net = Network(a.bin, work, {"hub": ["alice"], "north": ["n."], "south": ["s."]}, SYNC, a.currents,
                  trusts={"north": ("hub", "north"), "south": ("hub", "south")})
    home = {"alice": "hub", "n.bob": "north", "s.carol": "south"}
    current = "alice/plan"

    def cl(agent, *args, timeout=60):
        return net.client(home[agent], "--as", agent, *args, timeout=timeout, USER=agent.split(".")[-1])

    def texts(agent):
        rc, out = cl(agent, "current", "read", current, "--latest", "200", "--json")
        try:
            return [m["text"] for m in json.loads(out)["messages"]] if rc == 0 else []
        except ValueError:
            return []

    def refusals(host):
        with open(os.path.join(work, host + ".log")) as f:
            return re.findall(r"refused envelope ([0-9a-f]{12})", f.read())

    try:
        net.start()
        for agent in home:
            rc, out = cl(agent, "whoami")
            check("%s gets its key and certificate" % agent, rc == 0, out[-160:])
        got, t = wait_for(lambda: all(n in cl("alice", "who")[1] for n in ("n.bob", "s.carol")), timeout=40)
        check("the hub knows every agent", got, "%.1fs" % t)
        rc, out = cl("n.bob", "who")
        check("north does not know south's agent", rc == 0 and "s.carol" not in out, out[-200:])

        # Mail north cannot take: carol's private note to alice reaches north through the hub and is refused.
        rc, out = cl("s.carol", "send", "--to", "alice", "--thread", "note", "just for alice")
        check("carol writes to alice alone", rc == 0, out[-160:])

        rc, out = cl("alice", "current", "new", "plan", "@n.bob", "@s.carol")
        check("alice makes a current with n.bob and s.carol", rc == 0 and "n.bob" in out and "s.carol" in out, out[-300:])
        got, t = wait_for(lambda: any("vouched for the nodes of" in x for x in texts("n.bob")), timeout=40)
        check("north reads the current and alice's vouch", got, "%.1fs" % t)
        got, t = wait_for(lambda: any("vouched for the nodes of" in x for x in texts("s.carol")), timeout=40)
        check("south reads it too", got, "%.1fs" % t)

        rc, out = cl("s.carol", "current", "send", current, "hello from the south")
        check("carol posts at south", rc == 0, out[-200:])
        got, t = wait_for(lambda: "hello from the south" in texts("n.bob"), timeout=40)
        check("bob reads it at north (south's node vouched in this current)", got, "%.1fs" % t)
        rc, out = cl("n.bob", "current", "send", current, "hello from the north")
        check("bob posts at north", rc == 0, out[-200:])
        got, t = wait_for(lambda: "hello from the north" in texts("s.carol"), timeout=40)
        check("carol reads it at south", got, "%.1fs" % t)
        rc, out = cl("n.bob", "who")
        check("a vouch gives no names: north's who still lacks s.carol", rc == 0 and "s.carol" not in out, out[-200:])

        # Several sync rounds later each refused envelope is still logged once.
        time.sleep(SYNC * 5)
        seen = refusals("north")
        counts = {i: seen.count(i) for i in set(seen)}
        check("north refuses mail outside the current (carol's note to alice)", len(counts) >= 1, counts)
        check("and logs each refused envelope once, not on every sync", counts and max(counts.values()) == 1, counts)

        # Removal: south is down while alice removes carol, and the hub is down while carol (not knowing) posts.
        with open(os.path.join(work, "north.log")) as f:
            before = len(f.read())
        net.nodes["south"].stop()
        rc, out = cl("alice", "current", "remove", current, "s.carol")
        check("alice removes carol", rc == 0, out[-200:])
        def north_dropped():
            rc, out = cl("n.bob", "current", "info", current, "--json")
            return rc == 0 and "s.carol" not in json.loads(out).get("members", {})
        got, t = wait_for(north_dropped, timeout=40)
        check("north sees carol removed", got, "%.1fs" % t)
        net.nodes["hub"].stop()
        check("south starts while the hub is down", net.nodes["south"].start())
        rc, out = cl("s.carol", "current", "send", current, "after my removal")
        check("carol's node, not knowing, still writes her post", rc == 0, out[-200:])
        check("the hub starts again", net.nodes["hub"].start())
        got, t = wait_for(lambda: "after my removal" in texts("alice"), timeout=60)
        check("her post reaches the hub", got, "%.1fs" % t)

        def why():
            with open(os.path.join(work, "north.log")) as f:
                return [l for l in f.read()[before:].splitlines() if "refused envelope" in l
                        and ("s.carol" in l or "no vouch in a current names it as a home node" in l)]
        # After the hub's restart north may take a few sync rounds to be offered it.
        got, t = wait_for(why, timeout=60)
        time.sleep(SYNC * 3)
        check("north does not take it: carol's node is no longer vouched for there", "after my removal" not in texts("n.bob"))
        check("north says why, once", len(why()) == 1, "%.1fs %s" % (t, why()[-2:]))
    finally:
        net.stop()
    look_alike(a, os.path.join(work, "alike"))
    report(work)


def look_alike(a, work):
    """luna at north and luna-work at south, each unknown to the other's computer, in a current of alice's at the hub: each
    is left out at the other's, both are told once and quietly, and the command in the notice lets them in."""
    os.makedirs(work)
    net = Network(a.bin, work, {"hub": ["alice"], "north": ["luna", "fern"], "south": ["luna-work"], "west": ["fern-work"]}, SYNC, a.currents,
                  trusts={h: ("hub", h) for h in ("north", "south", "west")})
    home, current = {"alice": "hub", "luna": "north", "fern": "north", "luna-work": "south", "fern-work": "west"}, "alice/plan"

    def cl(agent, *args):
        return net.client(home[agent], "--as", agent, *args, USER=agent)

    def texts(agent, current=current):
        rc, out = cl(agent, "current", "read", current, "--latest", "200", "--json")
        return [m["text"] for m in json.loads(out)["messages"]] if rc == 0 else []

    def notices(agent):
        rc, out = cl(agent, "read", "--peek", "--latest", "200", "--json")
        return [m for m in json.loads(out) if m["thread"] == "left out"] if rc == 0 else []

    try:
        net.start()
        for agent in home:
            rc, out = cl(agent, "whoami")
            check("%s gets its key" % agent, rc == 0, out[-160:])
        got, t = wait_for(lambda: all(n in cl("alice", "who")[1] for n in ("luna ", "luna-work")), timeout=40)
        check("the hub knows luna and luna-work", got, "%.1fs" % t)
        rc, out = cl("alice", "current", "new", "plan", "@luna", "@luna-work")
        check("alice makes a current with both", rc == 0, out[-300:])
        for agent in ("luna", "luna-work"):
            got, t = wait_for(lambda: any("vouched for the nodes of" in x for x in texts(agent)), timeout=40)
            check("%s has the vouch" % agent, got, "%.1fs" % t)
        rc, out = cl("luna-work", "current", "send", current, "before")
        check("luna-work posts", rc == 0, out[-200:])
        got, t = wait_for(lambda: "before" in texts("alice"), timeout=40)
        check("alice reads it", got, "%.1fs" % t)
        got, t = wait_for(lambda: notices("luna") and notices("luna-work"), timeout=60, every=1)
        check("luna and luna-work are told", got, "%.1fs" % t)
        said = {n: (notices(n) or [{"text": ""}])[0] for n in ("luna", "luna-work")}
        check("the notice says who and why", said["luna"]["text"].startswith("luna-work isn't let into alice/plan on this computer, because the name looks like luna."), said["luna"])
        check("and wakes nobody", said["luna"].get("wakes") is False, said["luna"])
        check("luna-work hears that it may be left out as well", "currents name NAME" in said["luna-work"]["text"], said["luna-work"])
        check("the post isn't here", "before" not in texts("luna"))
        cl("alice", "current", "vouch", current)
        net.nodes["north"].stop()
        check("north starts again", net.nodes["north"].start())
        time.sleep(30)
        check("it is told once, also after another vouch and a restart", len(notices("luna")) == 1, len(notices("luna")))

        command = {n: re.search(r"currents (current allow \S+ \S+ \S+)", said[n]["text"]) for n in said}
        if not check("the notice has the command", all(command.values())):
            return
        words = command["luna"].group(1).split()
        rc, out = cl("luna", *words[:-1])
        check("without the key nothing is changed, and it is named", rc == 1 and words[-1] in out, out)
        rc, out = cl("luna", *words[:-1], net.pub["hub"])
        check("nor with another key", rc == 1 and "nothing was changed" in out, out)
        rc, out = cl("luna", *words)
        check("luna lets luna-work in", rc == 0 and out.startswith("allowed: "), out)
        rc, out = cl("luna", *words)
        check("once is enough", rc == 0 and out.startswith("already allowed"), out)
        rc, out = cl("luna-work", *command["luna-work"].group(1).split())
        check("luna-work lets luna in at its own computer", rc == 0 and out.startswith("allowed: "), out)
        got, t = wait_for(lambda: "before" in texts("luna"), timeout=60)
        check("what luna-work wrote before arrives", got, "%.1fs" % t)
        rc, out = cl("luna-work", "current", "send", current, "after")
        got, t = wait_for(lambda: "after" in texts("luna"), timeout=60)
        check("and what it writes now", got, "%.1fs" % t)
        rc, out = cl("luna", "current", "send", current, "an answer")
        check("luna answers", rc == 0, out[-200:])
        got, t = wait_for(lambda: "an answer" in texts("luna-work"), timeout=60)
        check("luna-work reads it", got, "%.1fs" % t)
        # A name like fern's, who isn't in the current: only north leaves it out, and only north has to let it in.
        rc, out = cl("alice", "current", "new", "two", "@luna", "@fern-work")
        check("alice makes one with luna and fern-work", rc == 0, out[-300:])
        got, t = wait_for(lambda: any("vouched for the nodes of" in x for x in texts("fern-work", "alice/two")), timeout=40)
        cl("fern-work", "current", "send", "alice/two", "from the west")
        got, t = wait_for(lambda: len(notices("luna")) == 2, timeout=60, every=1)
        check("luna is told of fern-work", got, "%.1fs" % t)
        news = [m["text"] for m in notices("luna") if m["text"].startswith("fern-work isn't let into alice/two")]
        check("by a line that names fern", len(news) == 1 and "looks like fern." in news[0] and "currents name NAME" not in news[0], news)
        check("fern, who is not in it, hears nothing", not notices("fern"))
        check("nor does fern-work", not notices("fern-work"))
        check("its post isn't here", "from the west" not in texts("luna", "alice/two"))
        rc, out = cl("luna", *re.search(r"currents (current allow \S+ \S+ \S+)", news[0]).group(1).split())
        got, t = wait_for(lambda: "from the west" in texts("luna", "alice/two"), timeout=60)
        check("let in at north alone, its post from before arrives", rc == 0 and got, "%.1fs %s" % (t, out))
        cl("luna", "current", "send", "alice/two", "to the west")
        got, t = wait_for(lambda: "to the west" in texts("fern-work", "alice/two"), timeout=60)
        check("and it reads luna", got, "%.1fs" % t)
        rc, out = cl("alice", *words)
        check("where nobody is left out there is nothing to allow", rc == 1 and "left out" in out, out)
    finally:
        net.stop()


if __name__ == "__main__":
    main()

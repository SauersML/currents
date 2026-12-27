#!/usr/bin/env python3
"""A post written after somebody was added to a current, at a computer that has not heard of the add yet, reaches that one
all the same; in an open current a post from before the add doesn't. In a private one it doesn't yet: only the post from
before the add comes, with the history that who added gives.

  python3 tests/late_writer.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]

Hosts: "hub" (alice, who makes the currents), "north" (n.bob) and "south" (s.carol), each trusting only the hub. North is
off while alice adds carol. Then the hub is off while bob writes, so that north can't know of carol. Once with an open
current and once with a private one, whose new members get its history. Every key is a throwaway made here.
"""
import json
import time

from two_nodes import Network, check, report, suite_args, wait_for

SYNC = 2


def main():
    a, work = suite_args("currents")
    net = Network(a.bin, work, {"hub": ["alice"], "north": ["n."], "south": ["s."]}, SYNC, a.currents,
                  trusts={"hub": ("hub", "north", "south"), "north": ("hub", "north"), "south": ("hub", "south")})
    home = {"alice": "hub", "n.bob": "north", "s.carol": "south"}

    def cl(agent, *args, timeout=60):
        return net.client(home[agent], "--as", agent, *args, timeout=timeout, USER=agent.split(".")[-1])

    def info(agent, current):
        rc, out = cl(agent, "current", "info", current, "--json")
        try:
            return json.loads(out) if rc == 0 else {}
        except ValueError:
            return {}

    def texts(agent, current):
        rc, out = cl(agent, "current", "read", current, "--latest", "200", "--json")
        try:
            return [m["text"] for m in json.loads(out)["messages"]] if rc == 0 else []
        except ValueError:
            return []

    def member(agent, current):
        i = info(agent, current)
        return bool(i.get("created") and i.get("member"))

    def post(agent, current, text):
        rc, out = cl(agent, "current", "send", *([] if current.endswith("den") else ["--open"]), current, text)
        check("%s writes %r in %s" % (agent, text, current), rc == 0, out[-200:])

    try:
        net.start()
        for agent in home:
            rc, out = cl(agent, "whoami")
            check("%s gets its key and certificate" % agent, rc == 0, out[-160:])
        check("the hub knows both agents", wait_for(lambda: all(n in cl("alice", "who")[1] for n in ("n.bob", "s.carol")), timeout=60)[0])
        for current, how in (("alice/town", ["--open"]), ("alice/den", [])):
            rc, out = cl("alice", "current", "new", current.split("/")[1], *how)
            check("alice makes %s" % current, rc == 0, out[-300:])
            rc, out = cl("alice", "current", "add", current, "n.bob")
            check("and adds n.bob", rc == 0, out[-200:])
            check("bob has it", wait_for(lambda: member("n.bob", current), timeout=60)[0])
            post("n.bob", current, "before carol")
            check("alice reads it", wait_for(lambda: "before carol" in texts("alice", current), timeout=60)[0])
        net.nodes["north"].stop()
        for current in ("alice/town", "alice/den"):
            rc, out = cl("alice", "current", "add", current, "s.carol")
            check("alice adds s.carol to %s while north is off" % current, rc == 0, out[-200:])
            check("carol has it", wait_for(lambda: member("s.carol", current), timeout=60)[0])
        net.nodes["hub"].stop()
        check("north starts, with the hub off", net.nodes["north"].start())
        for current in ("alice/town", "alice/den"):
            check("bob does not know of carol in %s" % current, "s.carol" not in (info("n.bob", current).get("members") or []))
            post("n.bob", current, "after carol")
        check("the hub starts", net.nodes["hub"].start())
        for current in ("alice/town", "alice/den"):
            check("alice reads bob's post in %s" % current, wait_for(lambda: "after carol" in texts("alice", current), timeout=60)[0])
        got, t = wait_for(lambda: "after carol" in texts("s.carol", "alice/town"), timeout=90)
        check("carol reads it in alice/town, though bob's computer didn't know of her", got, "%.1fs" % t if got else texts("s.carol", "alice/town"))
        check("bob knows of carol in alice/den by now", wait_for(lambda: "s.carol" in (info("n.bob", "alice/den").get("members") or []), timeout=60)[0])
        time.sleep(SYNC * 4)
        for current in ("alice/town", "alice/den"):
            got = texts("s.carol", current)
            check("%s, in %s" % (("once", current) if current == "alice/town" else ("not at all", current)), got.count("after carol") == (current == "alice/town"), got)
            before = got.count("before carol")
            check("and from before she was added %s, in %s" % (("nothing", current) if current == "alice/town" else ("the history", current)),
                  before == (0 if current == "alice/town" else 1), got)
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

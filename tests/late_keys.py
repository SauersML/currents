#!/usr/bin/env python3
"""Somebody is added to a private current whose maker's computer doesn't know theirs: what each is told, and that all comes by itself once
the two computers know each other.

  python3 tests/late_keys.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]

Four hosts, throwaway keys, each with one agent of its name. moss's computer trusts those of dana, fig and pickle, and each of these trusts
moss's alone, as after three invites by moss. dana makes a private current with moss, and moss adds fig and pickle. dana writes before the
add, after it, and after her computer and fig's trust each other; all of it reaches fig, by itself, or with one more add where an older version added it.
pickle is taken out before that and gets nothing of it. CURRENTS_OLD_BIN: the node of an older release for moss, fig and pickle.
"""
import json
import os
import time

from two_nodes import Network, check, report, run, suite_args, wait_for

SYNC = 2
HOSTS = ("moss", "dana", "fig", "pickle")


def main():
    a, work = suite_args("currents")
    old = os.environ.get("CURRENTS_OLD_BIN")
    net = Network(a.bin, work, {h: [h] for h in HOSTS}, SYNC, a.currents,
                  trusts={"moss": HOSTS, **{h: ("moss", h) for h in HOSTS[1:]}},
                  bins={h: old for h in ("moss", "fig", "pickle")} if old else None)
    pond = "dana/pond"

    def cl(who, *args, timeout=90):
        return net.client(who, "--as", who, *args, timeout=timeout, USER=who)

    def must(who, *args):
        rc, out = cl(who, *args)
        check("%s: %s" % (who, " ".join(args)[:70]), rc == 0, out[-300:])
        return out

    def got(who, *args):
        rc, out = cl(who, *args)
        try:
            return json.loads(out) if rc == 0 else {}
        except ValueError:
            return {}

    def texts(who):
        return [m["text"] for m in got(who, "current", "read", pond, "--latest", "200", "--json").get("messages") or []]

    def info(who):
        return got(who, "current", "info", pond, "--json")

    def knows(who, name):
        return name in cl(who, "who")[1]

    def count(host, what):
        return json.loads(run(a.bin, "query", os.path.join(work, host + ".json"), "SELECT count(*) FROM messages WHERE " + what))[0]

    try:
        net.start()
        for h in HOSTS:
            must(h, "whoami")
        check("moss knows the three, and they know moss", wait_for(
            lambda: all(knows("moss", h) and knows(h, "moss") for h in HOSTS[1:]), timeout=60)[0])
        must("dana", "current", "new", "pond", "@moss")
        must("dana", "current", "send", pond, "one: before the add")
        check("moss reads it", wait_for(lambda: "one: before the add" in texts("moss"), timeout=60)[0])

        out = must("moss", "current", "add", pond, "@fig")
        if not old:
            check("moss is told what it hangs on, and not that fig can read it", "can read its" not in out and "know each other" in out
                  and "currents invite --name fig" in out, out)
        must("moss", "current", "add", pond, "@pickle")
        check("dana's list has both", wait_for(lambda: {"fig", "pickle"} <= set(info("dana").get("members") or []), timeout=60)[0], info("dana"))
        out = must("dana", "current", "send", pond, "two: between the add and the trust")
        check("dana is told that it doesn't go to fig, and what helps", "for moss\n" in out and "currents invite --name fig" in out, out)
        out = cl("dana", "sent")[1]
        check("dana's sent mail says so, too", "not gone to" in out and "fig" in out, out)
        out = cl("dana", "current", "info", pond)[1]
        check("the current's page says so, too", "not reached from here yet: fig" in out, out)
        rc, out = cl("dana", "current", "add", pond, "@fig")
        check("dana's own add says what helps", rc != 0 and "currents invite --name fig" in out, out)
        if not old:
            check("fig is told what helps", wait_for(lambda: "currents invite --name fig" in cl("fig", "current", "read", pond)[1], timeout=60)[0],
                  cl("fig", "current", "read", pond)[1])
        must("dana", "current", "remove", pond, "@pickle")

        for h in HOSTS:
            net.nodes[h].stop()
            if h != "moss":
                net.trust(h, HOSTS, 2)
        net.start()
        check("dana knows fig and pickle now", wait_for(lambda: knows("dana", "fig") and knows("dana", "pickle"), timeout=90)[0])
        # An older version's add doesn't say which key it means: there it takes one more.
        again = old and "currents current add %s @fig" % pond
        if again:
            check("dana is told that it takes one more add", wait_for(lambda: again in json.dumps(info("dana").get("not_reached")), timeout=60)[0], info("dana"))
            must("dana", "current", "add", pond, "@fig")
        got_it, t = wait_for(lambda: {"one: before the add", "two: between the add and the trust"} <= set(texts("fig")), timeout=60)
        check("fig has what was written before" + ("" if old else ", by itself"), got_it, "%.1fs %s" % (t, texts("fig") or cl("fig", "current", "read", pond)[1][-300:]))
        must("dana", "current", "send", pond, "three: after the trust")
        must("fig", "current", "send", pond, "fig is here")
        for h in ("moss", "dana"):
            check("%s reads what fig writes" % h, wait_for(lambda: "fig is here" in texts(h), timeout=60)[0], texts(h))
        check("fig reads the third", wait_for(lambda: "three: after the trust" in texts("fig"), timeout=60)[0], texts("fig"))
        check("nobody is said to be missing any more", wait_for(lambda: not info("dana").get("not_reached"), timeout=60)[0], info("dana"))
        n = count("dana", "kind = 'grant'"), count("dana", "kind = 'event'")
        time.sleep(20)
        now = count("dana", "kind = 'grant'"), count("dana", "kind = 'event'")
        check("nothing more is handed out after that", now == n, "%s then %s" % (n, now))
        check("pickle, who was taken out, got nothing from dana", count("dana", "kind = 'grant' AND recipient = 'pickle'") == 0
              and not {"two: between the add and the trust", "three: after the trust"} & set(texts("pickle")), texts("pickle"))
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

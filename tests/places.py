#!/usr/bin/env python3
"""The places of a current that somebody else made: how many of its own agents one computer brings in.

  python3 tests/places.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]

Three hosts, throwaway keys. moss makes the currents. dana is a guest of moss: her computer trusts moss's in full, and moss's trusts hers for
her names only. fern is on a second computer of moss's owner: the two trust each other in full. dana and fern each bring in 12 sessions of
their own. fern's all go in. Of dana's only 8 do, or, where her node is of an older release (CURRENTS_OLD_BIN), all 12, and moss is told
once, quietly, and takes them out with one command; they stay out.
With CURRENTS_OLD_BIN also: moss's computer goes back to that release and forward again. No letter is lost, and no unread notice.
"""
import json
import os

from two_nodes import Network, check, report, run, suite_args, wait_for

SYNC = 2
MANY = 12


def main():
    a, work = suite_args("currents")
    old = os.environ.get("CURRENTS_OLD_BIN")
    names = {"moss": ["moss", "moss."], "dana": ["dana", "dana."], "fern": ["fern", "fern."]}
    net = Network(a.bin, work, names, SYNC, a.currents, trusts={"dana": ("moss", "dana"), "fern": ("moss", "fern")},
                  bins={"dana": old} if old else None)
    net.trust("moss", list(names), scoped=("dana",), change=lambda b: b["scoped"][0].update(share=["moss"]))
    sessions = {h: ["%s.s%02d" % (h, i) for i in range(MANY)] for h in ("dana", "fern")}
    for h in names:
        for n in [h] + sessions.get(h, []) + (["moss.b"] if h == "moss" else []):
            net.agent(h, n)

    def cl(who, *args):
        return net.client(who.split(".")[0], "--as", who, *args, timeout=90, USER=who)

    def must(who, *args):
        rc, out = cl(who, *args)
        check("%s: %s" % (who, " ".join(args)[:80]), rc == 0, out[-400:])
        return out

    def got(who, *args):
        rc, out = cl(who, *args)
        try:
            return json.loads(out) if rc == 0 else {}
        except ValueError:
            return {}

    def members(who, current):
        return set(got(who, "current", "info", current, "--json").get("members") or [])

    def column(host, sql):
        return [json.loads(x)[0] for x in run(a.bin, "query", os.path.join(work, host + ".json"), sql).splitlines()]

    def brought():  # what moss was told of it, and whether it wakes
        return column("moss", "SELECT json_array(text, meta) FROM messages WHERE thread = 'guests' AND readers = ',moss,' AND text LIKE '%computer has brought%'")

    def at(names):
        return ["@" + n for n in names]

    def play_places():
        for h in ("dana", "fern"):
            must("moss", "current", "new", "tea-" + h, "@" + h)
            tea = "moss/tea-" + h
            check("%s is in %s" % (h, tea), wait_for(lambda: h in members(h, tea), timeout=60)[0])
            mine = sessions[h]
            if h == "fern" or old:
                must(h, "current", "add", tea, *at(mine))
                there = set(mine)
            else:
                rc, out = cl(h, "current", "add", tea, *at(mine))
                check("dana is told why nobody was added, and who can add them", rc != 0 and "nobody was added" in out and "moss can add them" in out
                      and "synced" not in out, out)
                must(h, "current", "add", tea, *at(mine[:8]))
                rc, out = cl(h, "current", "add", tea, "@" + mine[8])
                check("the ninth isn't added", rc != 0 and "at most 8" in out, out)
                there = set(mine[:8])
            check("moss sees %d of %s's in there" % (len(there), h), wait_for(lambda: members("moss", tea) == there | {"moss", h}, timeout=60)[0], members("moss", tea))
        if not old:
            must("moss", "current", "add", "moss/tea-dana", *at(sessions["dana"][8:]))
            check("moss adds the other four", wait_for(lambda: set(sessions["dana"]) <= members("dana", "moss/tea-dana"), timeout=60)[0])
            wait_for(lambda: False, timeout=5 * SYNC)
            check("moss is told of nothing", brought() == [], brought())
            return
        tea = "moss/tea-dana"
        check("moss is told", wait_for(brought, timeout=60)[0])
        wait_for(lambda: False, timeout=5 * SYNC)
        told = [json.loads(t) for t in brought()]
        check("once, quietly, of dana's computer and not of fern's", len(told) == 1 and told[0][0].startswith("dana's computer has brought 12 names into " + tea)
              and json.loads(told[0][1])["ext"]["quiet"] is True, told)
        say = "current remove %s --of dana" % tea
        check("with the command", say in told[0][0], told)
        out = must("moss", *say.split())
        check("which first shows whom, dana too", "would remove 13 from" in out and "dana too" in out and all(n in out for n in sessions["dana"]), out)
        check("and has removed nobody", len(members("moss", tea)) == 14, members("moss", tea))
        rc, out = cl("moss", "current", "remove", "moss/tea-fern", "--of", "fern")
        check("of a computer of one's own it takes out nobody", rc != 0 and "computer of your own" in out, out)
        must("moss", *say.split(), "--yes")
        check("moss is alone there", members("moss", tea) == {"moss"}, members("moss", tea))
        check("dana's computer knows it", wait_for(lambda: "dana" not in members("dana", tea), timeout=60)[0], members("dana", tea))
        rc, out = cl("dana", "current", "add", tea, *at(sessions["dana"][:2]))
        check("dana can't bring them back", rc != 0, out)
        net.nodes["dana"].stop()
        check("dana's node starts again", net.nodes["dana"].start())
        wait_for(lambda: False, timeout=5 * SYNC)
        check("they stay out", members("moss", tea) == {"moss"}, members("moss", tea))
        check("moss heard of it once", len(brought()) == 1, brought())

    def play_back():
        # moss.b reads none of its mail, so all its notices stay unread.
        pond, mine = "moss.b/pond", sessions["fern"]
        # A release before 0.5.6 has no notice_about: its notices stand in messages alone.
        unread = ("SELECT m.text FROM messages m WHERE m.thread = 'readers' AND m.readers = ',moss.b,' AND m.text LIKE 'Who can read your mail grew%' "
                  "AND NOT EXISTS (SELECT 1 FROM notice_about a WHERE a.id = m.id AND a.told != 0)")

        def restart(bin_, what):
            net.nodes["moss"].stop()
            net.nodes["moss"].bin = bin_
            check("moss's node starts, %s" % what, net.nodes["moss"].start())

        def says(n):
            return any("- %s " % n in t for t in column("moss", unread))

        def add(n):
            must("fern", "current", "add", pond, "@" + n)
            check("moss.b is told of %s" % n, wait_for(lambda: says(n), timeout=60)[0], column("moss", unread))
        must("moss.b", "current", "new", "pond", "@fern")
        check("fern is in the pond", wait_for(lambda: "fern" in members("fern", pond), timeout=60)[0])
        add(mine[0])
        add(mine[1])
        check("both in one notice", len(column("moss", unread)) == 1, column("moss", unread))
        must("fern", "current", "send", pond, "one")
        all_ids = "SELECT env_id FROM messages"
        check("moss.b's computer has fern's letter", wait_for(lambda: "one" in column("moss", "SELECT text FROM messages WHERE thread = 'moss.b/pond'"), timeout=60)[0])
        before = set(column("moss", all_ids))
        restart(old, "the older release")
        check("nothing is lost there", before <= set(column("moss", all_ids)))
        check("the notice, too", says(mine[0]) and says(mine[1]))
        add(mine[2])
        must("fern", "current", "send", pond, "two")
        check("fern's next letter comes", wait_for(lambda: "two" in column("moss", "SELECT text FROM messages WHERE thread = 'moss.b/pond'"), timeout=60)[0])
        before |= set(column("moss", all_ids))
        restart(a.bin, "this build again")
        check("nothing is lost here", before <= set(column("moss", all_ids)))
        add(mine[3])
        check("the unread notices tell of all four", all(says(n) for n in mine[:4]), column("moss", unread))
        check("moss.b reads both letters", {"one", "two"} <= {m["text"] for m in got("moss.b", "current", "read", pond, "--json").get("messages") or []})

    try:
        net.start()
        for h in names:
            must(h, "whoami")
        check("moss knows all the sessions", wait_for(lambda: all(n in cl("moss", "who")[1] for h in sessions for n in sessions[h]), timeout=90)[0], cl("moss", "who")[1][-600:])
        play_places()
        if old:
            play_back()
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

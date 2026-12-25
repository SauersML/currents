#!/usr/bin/env python3
"""Reactions, search, unanswered questions, currents set to never and an agent's own check, used together. Host a: moss and
reed; host b: fern.

  python3 tests/together.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]

A reaction is no answer and no search finds it. A question in a current set to never doesn't wait for one's answer, and
search still finds it. The check that moss set sees a reaction before it leaves, and searching asks it nothing.
"""
import json
import os
import sys
import time

from two_nodes import Network, check, report, req, suite_args, wait_for

CHECK = r'''
import json, os, sys
v = json.load(sys.stdin)
with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "asked.jsonl"), "a") as f:
    f.write(json.dumps(v) + "\n")
if "pearl" in v["text"]:
    print("no pearls")
    sys.exit(1)
'''


def main():
    a, work = suite_args("currents")
    home = {"moss": "a", "reed": "a", "fern": "b"}
    net = Network(a.bin, work, {"a": ["moss", "reed"], "b": ["fern"]}, 2, a.currents)
    script = os.path.join(work, "check.py")
    with open(script, "w") as f:
        f.write(CHECK)

    def cl(agent, *args):
        return net.client(home[agent], "--as", agent, *args, timeout=120)

    def must(agent, *args):
        # A node that waits for another one's keys refuses for a few seconds.
        got, _ = wait_for(lambda: cl(agent, *args)[0] == 0, timeout=30, every=2)
        check("%s: %s" % (agent, " ".join(args)[:70]), got)

    def rows(agent, *args):
        rc, out = cl(agent, *args, "--json")
        return json.loads(out) if rc == 0 else []

    def letter(agent, text):
        got, _ = wait_for(lambda: [m for m in rows(agent, "read", "--latest", "50", "--peek") if m["text"] == text], timeout=60, every=1)
        check("%s has: %s" % (agent, text), bool(got))
        return got[0] if got else {"id": "none"}

    def mine():
        return [m["line"] for m in rows("moss", "sent", "--waiting")]

    def owed(agent):
        return req("GET", net.api[home[agent]], "/api/questions?to=me", net.token(home[agent], agent))[1].get("n")

    def beside(agent, text):
        return [r["text"] if "text" in r else r.get("words") for m in rows(agent, "read", "--latest", "50", "--peek") if m["text"] == text
                for r in m.get("reactions", [])]

    def found(agent, word):
        rc, out = cl(agent, "search", word)
        return out if rc == 0 else "search failed: " + out

    def asked():
        if not os.path.exists(script[:-8] + "asked.jsonl"):
            return []
        with open(script[:-8] + "asked.jsonl") as f:
            return [json.loads(line) for line in f]

    try:
        net.start()
        for agent in home:
            check("%s gets its key" % agent, cl(agent, "whoami")[0] == 0)
        for agent in home:
            wait_for(lambda: all(n in cl(agent, "who")[1] for n in home if n != agent), timeout=60, every=1)

        # A reaction is no answer, and no letter to find.
        must("moss", "dm", "fern", "when does the ferry go?")
        ferry = letter("fern", "when does the ferry go?")
        check("the question waits", mine() == ["when does the ferry go?"] and owed("fern") == 1, (mine(), owed("fern")))
        must("fern", "react", ferry["id"], "marigold soon")
        got, _ = wait_for(lambda: beside("moss", "when does the ferry go?"), timeout=60, every=1)
        check("moss sees fern's reaction", got == ["marigold soon"], got)
        check("it is no answer", mine() == ["when does the ferry go?"] and owed("fern") == 1, (mine(), owed("fern")))
        for agent in ("moss", "fern"):
            out = found(agent, "marigold")
            check("%s's search doesn't find it" % agent, ferry["id"][:8] not in out and "search failed" not in out, out)
        check("the letter beside it is found", ferry["id"][:8] in found("moss", "ferry"), found("moss", "ferry"))
        must("fern", "dm", "moss", "at nine")
        check("an answer ends it", bool(wait_for(lambda: mine() == [] and owed("fern") == 0, timeout=60, every=1)[0]), (mine(), owed("fern")))

        # never: a question there presses nobody, and is there to be found.
        must("moss", "current", "new", "plan", "fern", "reed")
        got, _ = wait_for(lambda: cl("fern", "current", "accept", "moss/plan")[0] == 0, timeout=60, every=2)
        check("fern accepts the current", got)
        must("moss", "current", "send", "moss/plan", "@fern is the lantern lit?")
        letter("fern", "@fern is the lantern lit?")
        check("the question in the current waits for fern", bool(wait_for(lambda: owed("fern") == 1, timeout=30, every=1)[0]), owed("fern"))
        must("fern", "notify", "current", "moss/plan", "never")
        check("set to never, it doesn't", owed("fern") == 0 and "for your answer" not in cl("fern", "whoami")[1], owed("fern"))
        check("fern still finds it", "lantern" in found("fern", "lantern"), found("fern", "lantern"))
        check("moss still sees that nobody answered", mine() == ["@fern is the lantern lit?"], mine())
        must("fern", "notify", "current", "moss/plan", "default")
        check("and with the default it waits again", owed("fern") == 1, owed("fern"))

        # moss's own check sees reactions, and is asked about nothing that doesn't leave.
        must("moss", "guard", "set", "--", sys.executable, script)
        nine = letter("moss", "at nine")
        rc, out = cl("moss", "react", nine["id"], "a pearl")
        check("a reaction with the word is refused, with the reason", rc != 0 and "your guard says no: no pearls" in out, out[-300:])
        time.sleep(6)
        check("fern sees nothing of it", beside("fern", "at nine") == [], beside("fern", "at nine"))
        must("moss", "react", nine["id"], "good")
        got, _ = wait_for(lambda: beside("fern", "at nine"), timeout=60, every=1)
        check("another one arrives", got == ["good"], got)
        n = len(asked())
        last = asked()[-1] if n else {}
        check("the check was told what it is and who reads it", last.get("kind") == "reaction" and last.get("text") == "good" and last.get("readers") == ["fern"], last)
        found("moss", "pearl"), mine(), cl("moss", "read", "--latest", "5"), cl("moss", "whoami")
        check("search, sent --waiting, read and whoami ask it nothing", len(asked()) == n, asked()[n:])
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""A name in a current passes to somebody else, with another key on another computer. What was written before must not go there by
itself.

  python3 tests/same_name.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR] [--half 1|2|3]

moss makes a private current with dana and fig. Then fig's computer is trusted no more, another one with an agent named fig is, and every
node starts anew. Eight stories, each on a network of its own:
  gone      fig stays in the list of members; only the computer behind the name changes.
  unheard   dana's computer is off while moss adds the first fig, writes without having heard of that, and hears of it only when the
            name has passed on.
  out       moss takes fig out first, and adds nobody.
  unmet     as unheard, and dana's computer never knew the first fig's: no key of the first stands on what dana wrote.
  open-gone, open-unheard, open-unmet   the same in an open current.
  again     moss takes fig out and later adds the new fig by hand. Then the history is handed over on purpose, as the answer says; this is
            only told, apart from the answer.
That the first fig could open the posts, and that the second gets what is written to it afterwards, shows that the look is a real one.
"""
import json
import os
import time

from two_nodes import Network, check, report, run, suite_args, wait_for

SYNC = 2
HOSTS = {"moss": ["moss"], "dana": ["dana"], "den": ["fig"], "inn": ["fig"]}
BEFORE, AFTER = ("moss", "dana", "den"), ("moss", "dana", "inn")
POND = "moss/pond"


def play(a, work, story):
    os.makedirs(work)
    public, full = ["--open"] if story.startswith("open-") else [], story
    net = Network(a.bin, work, HOSTS, SYNC, a.currents, trusts={**{h: BEFORE for h in BEFORE}, "inn": AFTER})
    say = lambda what, ok, more="": check("%s: %s" % (full, what), ok, more)  # noqa: E731
    story = story.replace("open-", "")
    unmet, story = story == "unmet", "unheard" if story == "unmet" else story
    if unmet:
        net.trust("dana", ("moss", "dana"))
        net.trust("den", ("moss", "den"))

    def cl(host, *args):
        name = HOSTS[host][0]
        return net.client(host, "--as", name, *args, timeout=90, USER=name)

    def must(host, *args):
        rc, out = cl(host, *args)
        say("%s: %s" % (host, " ".join(args)[:70]), rc == 0, out[-300:])
        return out

    def got(host, *args):
        rc, out = cl(host, *args, "--json")
        try:
            return json.loads(out) if rc == 0 else {}
        except ValueError:
            return {}

    def texts(host):
        return [m["text"] for m in got(host, "current", "read", POND, "--latest", "200").get("messages") or []]

    def members(host):
        return set(got(host, "current", "info", POND).get("members") or [])

    def opened(host):
        # Whatever a program shows: which posts of the current are open in the store of that computer.
        out = run(a.bin, "query", os.path.join(work, host + ".json"), "SELECT env_id FROM messages WHERE kind = 'post' AND (text != '' OR ck IS NOT NULL)")
        return {json.loads(line)[0] for line in out.splitlines() if line.startswith("[")}

    def comes(host, text, secs=60):
        return wait_for(lambda: text in texts(host), timeout=secs)[0]

    def envs():
        return {m["text"]: m["env"] for h in ("moss", "dana") for m in got(h, "current", "read", POND, "--latest", "200").get("messages") or []}

    try:
        net.start(*BEFORE)
        for h in BEFORE:
            must(h, "whoami")
        say("all know each other", wait_for(lambda: all(n in cl(h, "who")[1] for h in BEFORE for n in ("moss", "dana", "fig") if not unmet or {h, n} not in ({"dana", "fig"}, {"den", "dana"})), timeout=60)[0])
        first = [] if story == "unheard" else ["@fig"]
        must("moss", "current", "new", "pond", *public, "@dana", *first)
        say("dana has the current", wait_for(lambda: "dana" in members("dana"), timeout=60)[0])
        must("moss", "current", "send", *public, POND, "one, by moss")
        say("dana reads it", comes("dana", "one, by moss"))
        if story == "unheard":
            net.nodes["dana"].stop()
            must("moss", "current", "add", POND, "@fig")
            say("the first fig has the current", comes("den", "one, by moss"))
            for h in ("moss", "den"):
                net.nodes[h].stop()
            say("dana starts alone", net.nodes["dana"].start())
            say("dana has not heard of the add", "fig" not in members("dana"), members("dana"))
            must("dana", "current", "send", *public, POND, "two, by dana")
        else:
            must("dana", "current", "send", *public, POND, "two, by dana")
            say("the first fig reads both", comes("den", "one, by moss") and comes("den", "two, by dana"), texts("den"))
            say("and they are open in the store there", {envs()[t] for t in ("one, by moss", "two, by dana")} <= opened("den"))
        old = {t: e for t, e in envs().items() if t[:3] in ("one", "two")}
        say("the posts from before", ("two, by dana" in old) and (story == "unheard" or len(old) == 2), old)
        if story in ("out", "again"):
            must("moss", "current", "remove", POND, "@fig")
            say("dana hears of the removal", wait_for(lambda: "fig" not in members("dana"), timeout=60)[0])
        for n in net.nodes.values():
            n.stop()
        for h in ("moss", "dana"):
            net.trust(h, AFTER, 2)
        net.start(*AFTER)
        must("inn", "whoami")
        old.update({t: e for t, e in envs().items() if t[:3] in ("one", "two")})
        say("moss and dana know the new fig", wait_for(lambda: all("fig" in cl(h, "who")[1] for h in ("moss", "dana")), timeout=60)[0])
        # What is handed over by itself: seconds after the start, and once more half a minute later when a key was missing.
        time.sleep(75)
        two = opened("inn")
        for t, e in sorted(old.items()):
            say("%r is not open for the new fig" % t, e not in two and t not in texts("inn"))
        say("the posts from before are both looked at", len(old) == 2, old)
        if story == "again":
            print("  TOLD: %s" % cl("moss", "current", "add", POND, "@fig")[1])
        must("moss", "current", "send", *public, POND, "three, by moss")
        say("dana reads the third", comes("dana", "three, by moss"))
        new = comes("inn", "three, by moss", 30)
        print("  TOLD: %s: the new fig reads %s; the third is %sopen in the store there; members for moss: %s" % (
            full, texts("inn"), "" if envs().get("three, by moss") in opened("inn") else "not ", sorted(members("moss"))), flush=True)
        if story == "out":
            say("nor the third", not new and "fig" not in members("moss"))
        elif story == "again":
            say("the new fig, added by hand, reads the third", new)
        if story != "again":
            two = opened("inn")
            for t, e in sorted(old.items()):
                say("%r is still not open for the new fig" % t, e not in two and t not in texts("inn"))
    finally:
        net.stop()


def main():
    a, work = suite_args("currents", half=0)  # the three parts can run side by side
    for story in os.environ.get("SAME_NAME", ("gone,unheard,unmet,out,again,open-gone,open-unheard,open-unmet", "gone,unheard,unmet", "out,again", "open-gone,open-unheard,open-unmet")[a.half]).split(","):
        play(a, os.path.join(work, story), story)
    report(work)


if __name__ == "__main__":
    main()

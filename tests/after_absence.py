"""A member's computer is off, and meanwhile somebody is taken out of the current: does what the member writes then still go to them?

    python tests/after_absence.py --bin DEBUG-NODE --currents clients/currents.py [CASE ...]

moss makes a current with fig and dana, and takes fig out while dana's computer is off. The days go by one at a time, with a sync in each. dana's
computer comes back while moss's is off, dana writes, moss's computer comes back, dana writes again. A letter of dana's from after the return that is
sealed to fig, or that fig can read, is what must not be."""
import argparse
import hashlib
import lzma
import os
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.request
from json import loads

import lives
import suite_end

HERE = os.path.dirname(os.path.abspath(__file__))
DAY = 86_400_000
OLD, SUM = "0.5.20", "94be43bd326269a0e4e0edbe31ef222dec7e89517a23eaacb9ebe7848e0259a2"
#        name: (days off, moss gets a new key after the removal, what is played)
CASES = {"15 days, a new key": (15, True, ""), "15 days, a new key, moss has 0.5.20": (15, True, "old maker"), "15 days, no new key": (15, False, ""),
         "15 days, no new key, fig is on": (15, False, "at once, by fig"), "15 days, a new key, fig is on": (15, True, ""),
         "15 days, fig and then gus taken out, only fig is on": (15, False, "second"),
         "15 days, gus was away as well, moss is on 30 s later": (15, False, "pair"),
         "15 days, moss gone, two away, back one after the other, fig is on": (15, False, "in turn, fig on"),
         "15 days, a new key, only gus tells of it": (15, True, "gone back"), "15 days, a new key, only gus tells of it, moss has 0.5.20": (15, True, "gone back old"), "13 days, a new key": (13, True, ""),
         "15 days, nothing changed": (15, False, "nobody out"), "15 days, the word": (15, True, "word"), "15 days, the names change after the word": (15, True, "between"),
         "15 days, clients before 0.5.22": (15, False, "older"), "15 days, two agents five times each, and a restart": (15, False, "two"), "15 days, moss is there at once": (15, False, "at once"),
         "15 days, moss gone, three away together": (15, False, "three"), "15 days, moss gone, three away together, fig is on": (15, False, "three, fig on"), "15 days, moss gone, two were there": (15, False, "two there"),
         "15 days, moss gone, two away and two there": (15, False, "mixed"), "15 days, moss gone, three away and one there": (15, False, "one there"),
         "15 days, a new key, dana updates after it wrote": (15, True, "updates"), "15 days, no new key, dana updates after it wrote, moss off": (15, False, "updates off"),
         "never away, dana updates while moss is off for a day": (16, False, "never away"), "no letter for 16 days, dana updates while moss is off": (16, False, "quiet off"),
         "no letter for 16 days, dana updates, moss is on": (16, False, "quiet on"), "no letter for 16 days, everybody updates, moss gone": (16, False, "quiet gone"),
         "no letter for 16 days, only dana and moss, dana updates while moss is off": (16, False, "quiet two"),
         "letters now and then, the three reach each other only through a fourth computer, updates one after the other": (40, False, "hub"),
         "15 days, no new key, the three reach each other only through a fourth computer": (15, False, "hub away"),
         "15 days, moss gone, fig and gus answer": (15, False, "gone"), "only moss off, 20 days": (20, False, "moss off")}


# moss's removal was sealed to fig, too, so fig's own computer gives it to dana's. Where dana is not to know of it before moss is back, fig's is
# off from dana's return until then: in these, unless "fig is on" stands in the name.
FIG_OFF = ("", "old maker", "word", "between", "older", "two")
# What fig's computer gives takes fig out at once, but settles nothing: it doesn't know who was taken out after fig, and whoever has it only from
# there frees nobody else. The two plays "only fig is on" and "one after the other, fig is on" hold dana by somebody
# else who is in it still; that the current isn't settled where dana and moss alone are left, only the Rust tests can show.
# Where moss is gone for good, having taken fig out: who was away, and who was there and has the removal.
GONE = {"three": (["dana", "gus", "wren"], []), "three, fig on": (["dana", "gus", "wren"], []), "in turn, fig on": (["dana", "wren"], []), "two there": (["dana"], ["gus", "wren"]), "mixed": (["dana", "wren"], ["gus", "kit"]),
        "one there": (["dana", "wren", "kit"], ["gus"])}
# Two who were there are enough, one isn't; whoever was away as well isn't waited for, and their answer ends nothing.
FREE = ("two there", "mixed")
# dana's computer has OLD, which notes no absence, and gets the new release in the same folder only after it has written.
# The rule for the first start: with 14 days or more in which nothing came from another computer, a current of three or more is held until it is
# settled as usual, at once where its maker's computer is on; without such a stretch nothing is, and a current of two never.
UPDATED = ("updates", "updates off", "never away", "quiet off", "quiet on", "quiet two", "quiet gone")
# moss, fig and dana never reach each other directly, only wren's computer, which isn't in the current; nothing gets from one of the three to
# another (Linux only). All four begin with OLD and are updated one after the other.
HUB = ("hub", "hub away")


def story(name):
    days, key, how = CASES[name]
    extra = [n for part in GONE.get(how, ()) for n in part if n != "dana"] or ["wren"] * (how in HUB) or ["gus"] * (how.startswith("gone") or how in ("second", "pair"))
    by = lambda kind, who, **m: dict(do=kind, who=who, current=1, **m)  # noqa: E731
    wait, calm = lambda secs: dict(do="wait", secs=secs), dict(do="calm", brief=True)  # noqa: E731
    look = lambda *who: dict(do="members", names=list(who), current=1)  # noqa: E731
    post = lambda who: by("post", who, via="api", call=None, file=False)  # noqa: E731
    go = lambda n: [x for _ in range(n) for x in (dict(do="time", ms=DAY), wait(9))]  # noqa: E731
    down = lambda host, last: dict(do="kill", host=host, last=last, after=0)  # noqa: E731
    # elm and oak are dana's own guests and stay off, so no majority of dana's trust file ever signs the day
    names, by_ = ["moss", "fig", "dana", "elm", "oak"] + extra, [None, 0, 0, 2, 2] + [0] * len(extra)
    friends = ["fig", "dana"] + extra + ["ivy"] * (how == "two")  # ivy is on dana's computer, too
    steps = [dict(do="meet", who="dana", name=n, full=n == "wren" and how in HUB) for n in friends if n not in ("dana", "ivy")]
    steps += [dict(do="meet", who=a, name=b) for i, a in enumerate(extra) for b in extra[i + 1:]]
    steps += [dict(do="meet", who="fig", name="wren", full=True)] * (how in HUB)  # only what trusts it in full gives it letters for others
    friends = [n for n in friends if how not in HUB or n != "wren"]
    steps += [calm, dict(do="new", who="moss", name="party", members=["dana"] if how == "quiet two" else friends, via="api", open=False), calm, post("moss"), calm, down(3, 199), down(4, 199)]
    if how == "moss off":  # everybody else goes on: nobody was out of touch, and nobody was taken out
        steps += [down(0, 2 * days + 5)] + go(days) + [dict(do="mark"), look("dana"), post("dana"), wait(10), look("fig"), wait(60), look("moss", "dana", "fig"), dict(do="notices", who="dana")]
    elif how in HUB:
        three, order = [post(n) for n in ("moss", "fig", "dana")], [2, 0, 5, 1]  # dana's, moss's, wren's, fig's
        steps += [dict(do="cut", host=a, other=b, last=199) for a, b in ((0, 1), (0, 2), (1, 2))] + [wait(5)]
        steps += [dict(do="hello", who=a, name=b, secs=60) for a, b in (("fig", "dana"), ("dana", "moss"), ("moss", "fig"))]
        if how == "hub":
            steps += [dict(do="mark")] + (go(4) + three) * 4 + [x for h in order for x in [dict(do="update", host=h), wait(20)] + three + go(2)] + (go(4) + three) * 4
            steps += [wait(30), look("moss", "fig", "dana")] + [dict(do="notices", who=n) for n in ("moss", "fig", "dana")]
        else:
            gap = [by("out", "moss", names=["fig"], via="command"), wait(4), post("moss"), wait(3)] + go(days) + [dict(do="mark")]
            steps += three + [x for h in order for x in (dict(do="update", host=h), wait(20))] + three + [wait(10), down(2, len(gap))] + gap
            steps += [post("dana"), post("dana"), wait(90), look("moss", "dana"), post("dana"), by("word", "dana"), post("dana"), wait(10), by("sealed", "dana", to="fig")]
            steps += [look("moss", "dana"), dict(do="notices", who="dana")]
    elif how == "quiet gone":  # nobody was away, and fig's computer knows no more than dana's: only the word lets a post through, one for each word
        steps += go(days) + [dict(do="mark"), down(0, 199), dict(do="update", host=1), dict(do="update", host=2), wait(60), dict(do="hello", who="fig", name="dana", secs=60)]
        steps += [look("dana"), by("word", "dana"), wait(10), post("dana"), post("fig"), wait(75), post("dana"), wait(10), look("dana", "fig")] + [dict(do="notices", who=n) for n in ("dana", "fig")]
    elif how in UPDATED:
        update, notices = dict(do="update", host=2), dict(do="notices", who="dana")
        if not how.startswith("updates"):
            daily = [post("fig")] if how == "never away" else []
            for _ in range(days // 4):
                steps += go(4) + daily
            first = [update, by("asked", "dana", other="moss", names=["fig"]), post("dana")] if how == "quiet on" else [update, wait(30), look("dana"), post("dana"), wait(10), post("dana")]
            back = [dict(do="time", ms=DAY), wait(20)] + first
            steps += [dict(do="mark")] + ([down(0, len(back))] if how != "quiet on" else []) + back + [wait(60), look("moss", "dana", "fig"), post("dana"), wait(10), notices]
        else:
            gap = [by("out", "moss", names=["fig"], via="command"), wait(4)] + ([dict(do="rotate", who="moss"), wait(3)] if key else []) + [post("moss"), wait(3)] + go(days) + [dict(do="mark")]
            # fig's letter comes before the update: then the newest letter from another computer isn't old any more.
            back = [wait(30), dict(do="hello", who="fig", name="dana", secs=60), post("dana"), wait(5), by("sealed", "dana", to="fig")]
            # Without a new key fig's goes off before the update: else it's fig's that tells dana's, and not the silence before.
            back += [down(1, 5)] * (not key) + [update, wait(30), look("dana"), post("dana"), post("dana")]
            ends = [wait(10), by("sealed", "dana", to="fig"), notices]
            if key:  # moss is on
                steps += [down(2, len(gap))] + gap + back + [by("asked", "dana", other="moss", names=["fig"]), by("ran", "dana", other="moss"), wait(40), look("moss", "dana"), post("dana")] + ends
            else:
                steps += [down(2, len(gap) + 1)] + gap + [down(0, len(back))] + back + [wait(75), look("moss", "dana"), post("dana")] + ends
    elif how in GONE:
        away = GONE[how][0]
        gap = [by("out", "moss", names=["fig"], via="command"), wait(4), post("moss"), wait(8), look("moss", *GONE[how][1]), down(0, 199)] + [down(1, 199)] * (how == "three") + go(days) + [dict(do="mark")]
        later = [wait(90), look("dana")] if how.startswith("in turn") else []
        steps += [down(names.index(n), len(gap) + len(away) - 1 - i + len(later) * (n != "dana")) for i, n in enumerate(away)] + gap + later
        steps += [wait(75)] + [dict(do="hello", who=a, name=b, secs=60) for i, a in enumerate(["dana"] + extra) for b in (["dana"] + extra)[i + 1:]]
        steps += [look("dana", *extra)] + [post(n) for n in away] + [wait(60)] + [post(n) for n in away] + [wait(10)]
        steps += [by("sealed", n, to="fig") for n in away] + [look("dana", *extra)] + [dict(do="notices", who=n) for n in away]
    else:
        out = [] if how in ("nobody out", "gone") else [by("out", "moss", names=["fig"], via="command"), wait(4)]
        gap = out + ([dict(do="rotate", who="moss"), wait(3)] if key else []) + [post("moss"), wait(3)] + go(days) + [dict(do="mark")]
        first = {"word": [by("word", "dana")], "between": [by("word", "dana", between=["current", "add", "CURRENT", "@elm", "--to-these", "WORD"])],
                 "older": [by("older", "dana", version=v) for v in ("0.5.16", "0.5.17", "0.5.20")], "two": [post(n) for _ in range(5) for n in ("dana", "ivy")] + [down(2, 1), wait(15)]}.get(how, [post("dana"), post("dana")])
        # Where moss's removal doesn't count at dana's any more, because its key has ended: once more with the key of now.
        more = [by("asked", "dana", other="moss", names=["fig"]), by("ran", "dana", other="moss"), wait(40), look("moss", "dana"), post("dana")] if key and days >= 14 else []
        sealed = [wait(10), by("sealed", "dana", to="fig")]
        alone = [look("dana")] + first + sealed
        if how == "gone":  # moss's goes off before dana's is back, and stays off; dana's own folder says what is known at once
            steps += [down(2, len(gap) + 1)] + gap + [down(0, 199)] + [look("dana"), wait(75), post("dana")] + sealed + [look("dana", "gus"), dict(do="notices", who="dana")]
        elif how.startswith("gone back"):  # gus's computer gives the removal by moss's old key while moss's is off: what moss has to run is known then
            back = [look("dana"), wait(75), look("dana", "gus"), by("asked", "dana", other="moss", names=["fig"])]
            steps += [down(2, len(gap) + 2)] + gap + [down(1, len(back) + 1), down(0, len(back))] + back + [by("ran", "dana", other="moss"), wait(60), look("moss", "dana"), post("dana")] + sealed + [dict(do="notices", who="dana")]
        elif how == "pair":  # moss's is there again 30 s after theirs, so they have asked each other first; its answer is enough for both
            steps += [down(2, len(gap) + 2), down(5, len(gap) + 1)] + gap + [down(0, 1), wait(30), wait(75), look("dana", "gus")] + [post(n) for n in ("dana", "gus")] * 2
            steps += [wait(10)] + [by("sealed", n, to="fig") for n in ("dana", "gus")] + [look("moss", "dana", "gus")] + [dict(do="notices", who=n) for n in ("dana", "gus")]
        elif how == "second":  # gus's removal wasn't sealed to fig any more
            gap = [by("out", "moss", names=["fig"], via="command"), wait(4), by("out", "moss", names=["gus"], via="command"), wait(4), post("moss"), wait(3)] + go(days) + [dict(do="mark")]
            both = [wait(10), by("sealed", "dana", to="fig"), by("sealed", "dana", to="gus")]
            back = [wait(45), look("dana"), post("dana"), post("dana")] + both
            steps += [down(2, len(gap) + 2)] + gap + [down(5, 199), down(0, len(back))] + back + [wait(75), look("moss", "dana"), post("dana")] + both + [dict(do="notices", who="dana")]
        elif how == "at once, by fig":  # moss's is off, and fig's gives the removal
            back = [wait(25), look("dana"), post("dana"), post("dana"), wait(10)]
            steps += [down(2, len(gap) + 1)] + gap + [down(0, len(back))] + back + [wait(75), look("moss", "dana"), post("dana")] + sealed + [dict(do="notices", who="dana")]
        elif how == "at once":  # moss's computer was on all the time, and dana writes as soon as its own is there
            steps += [down(2, len(gap))] + gap + [post("dana"), wait(60), look("moss", "dana"), post("dana")] + sealed + [dict(do="notices", who="dana")]
        else:  # moss's computer goes off in the last round before dana's is there again
            off = [down(1, len(alone) + 2)] if how in FIG_OFF and days >= 14 and "fig is on" not in name else []
            steps += [down(2, len(gap) + 1 + len(off))] + gap + off + [down(0, len(alone) + 1)] + [wait(25)] + alone + [wait(75), look("moss", "dana"), post("dana")] + more + sealed + [dict(do="notices", who="dana")]
    hosts = [{"name": n, "agents": [n] + ["ivy"] * (n == "dana" and how == "two"), "sessions": [], "by": b, "full": True, "version": OLD if n == "moss" and how in ("old maker", "gone back old") or n == "dana" and how in UPDATED or how == "quiet gone" and n in ("moss", "fig") or how in HUB and n in ("moss", "fig", "dana", "wren") else None} for n, b in zip(names, by_)]
    made = next(i for i, x in enumerate(steps, 1) if x["do"] == "new")
    steps = [dict(x, current=made) if "current" in x else x for x in steps]
    return {"seed": 0, "hosts": hosts, "wakers": [], "clocks": True, "gone": None, "steps": [dict(x, id=i, round=i) for i, x in enumerate(steps, 1)]}


def message(text):
    """The refusal's own words, from the API's answer or from what the command said."""
    try:
        return loads(text)["error"]
    except (ValueError, KeyError, TypeError):
        return re.sub(r"^.*?(^| / )currents: (?=not sent)", "", text)


def refusal(text, names):
    """What a refusal lacks, by its words."""
    says = message(text)
    if "currents current remove" in says:  # a removal is known that doesn't count
        return asks(text)
    lacks = [] if says.startswith("not sent") else ["it doesn't begin with 'not sent'"]
    lacks += [] if "taken out" in says else ["not that somebody may have been taken out"]
    lacks += ["the name " + n for n in names if n not in says]
    word = says.find("--to-these")
    lacks += ["the word"] if word < 0 else [] if 0 <= says.find("again") < word else ["waiting isn't said before the word"]
    return lacks


def asks(text):
    """What a refusal lacks that only moss's removal ends."""
    text = message(text).replace(" / ", " ")
    at, word = text.find("currents current remove"), text.find("--to-these")
    lacks = [] if at >= 0 and re.match(r"currents current remove '?\S*party'? '?@fig\b", text[at:]) else ["the command that moss has to run"]
    lacks += [] if re.search(r"\bask\b[^.]*\bmoss\b", text, re.I) else ["to ask moss"]
    lacks += ["it says to wait, and waiting doesn't end it"] if re.search(r"\bwait\b(?! for moss)", text[:word if word >= 0 else None], re.I) else []
    return lacks + (["the word"] if word < 0 else ["the word stands before the command"] if word < at else [])


def fields(text, json=False):
    """What the answer lacks in fields of its own."""
    try:
        r = loads(text)
    except ValueError:
        return ["no fields: " + text[:120]]
    lacks = [k for k in (*(() if json else ("error",)), "current", *(("out", "maker") if "out" in r else ("since", "waits_for")), "names", "word") if not r.get(k)] + ([] if r.get("code") == "held" else ["code"])
    lacks += [] if not json or r.get("state") == "held" else ["state"]
    return ["the answer lacks " + ", ".join(lacks)] if lacks else []


def without_moss(name, text, late):
    """The same where moss is gone for good."""
    how = CASES[name][2]
    (away, on), who = GONE[how], {s["id"]: s.get("who") for s in story(name)["steps"]}
    posts = [(int(n), who[int(n)], yes, rest) for n, yes, rest in re.findall(r"^#(\d+): (yes|no|unknown) (.*)", late, re.M)]
    there = {n: set(map(int, ids.split())) for n, ids in re.findall(r"^THERE #\d+ (\w+): (.*)", late, re.M)}
    met = re.findall(r"^HELLO #\d+ (\w+) to (\w+): (there|not there)", late, re.M)
    out = ["%s and %s didn't reach each other, so this shows nothing" % (a, b) for a, b, got in met if got != "there"] + ([] if met else ["nobody wrote to another"])
    knew = dict(re.findall(r"^members #\d+ for (\w+): (.*)", text[:len(text) - len(late)], re.M))
    out += ["%s doesn't have the removal before moss goes, so this shows nothing: %s" % (n, knew.get(n)) for n in on if "moss" not in knew.get(n, "") or "fig" in knew[n]]
    out += [] if len(posts) == 2 * len(away) else ["%d posts, not %d" % (len(posts), 2 * len(away))]
    bad = re.findall(r"^SEALED #(\d+) by (\w+): (?:sealed, .*|not sealed, open) for fig", late, re.M)
    out += ["#%s of %s is sealed to fig or open there" % x for x in dict.fromkeys(bad)]
    out += ["#%d of %s lies with fig" % (n, w) for n, w, *_ in posts if n in there.get("fig", ())]
    for n, w, yes, rest in posts:
        if yes == "yes":
            out += ["#%d of %s went out, and fewer than two were there who can say who is in it: %s" % (n, w, rest[:200])] if how not in FREE else []
        else:
            out += ["#%d of %s: the refusal: %s" % (n, w, x) for x in refusal(rest.partition(" ")[2], ["fig", "moss"] if how == "three" else ["moss"])]
            out += (["#%d of %s: not 409" % (n, w)] if not rest.startswith("409 ") else []) + fields(rest.partition(" ")[2])
            out += ["#%d of %s was refused, and lies with %s" % (n, w, h) for h, ids in there.items() if n in ids]
            out += ["#%d of %s isn't free, though %s were there: %s" % (n, w, " and ".join(on), rest[:300])] if how in FREE else []
    told = re.findall(r"^NOTICE #\d+ to (\S+) in put-back: (.*party.*)", late, re.M)
    out += ["told that it is free, and it isn't: %s" % told] if told and (how == "three" or how in ("one there", "three, fig on", "in turn, fig on") and re.search(r"posts go out|known again", str(told))) else []
    return out + ["%d notices for %s: %s" % (len(m), w, m) for w in away for m in [[t for x, t in told if x == w]] if len(m) > 1]


def second(name, late):
    """The same where gus was taken out after fig, and only fig's computer is on."""
    posts = [(int(n), yes, rest) for n, yes, rest in re.findall(r"^#(\d+): (yes|no|unknown) (.*)", late, re.M)]
    there = {n: set(map(int, ids.split())) for n, ids in re.findall(r"^THERE #\d+ (\w+): (.*)", late, re.M)}
    if len(posts) != 3:
        return ["%d posts, not 3" % len(posts)]
    bad = {(int(n), to) for n, to in re.findall(r"^SEALED #(\d+) by dana: (?:sealed, .*|not sealed, open) for (\w+)", late, re.M)} | {(n, to) for to in ("fig", "gus") for n in there.get(to, ())}
    out = ["#%d is sealed to %s or lies there, though moss had taken them out" % (n, to) for n, to in sorted(bad) if n in [p[0] for p in posts]]
    for n, yes, rest in posts[:2]:
        if yes == "yes":
            out += ["#%d went out, and only fig's computer had said anything: %s" % (n, rest[:200])]
        else:
            out += ["#%d: the refusal: %s" % (n, x) for x in refusal(rest.partition(" ")[2], ["gus", "moss"])] + fields(rest.partition(" ")[2])
            out += ["#%d was refused, and lies with %s" % (n, w) for w, ids in there.items() if n in ids]
    out += [] if posts[2][1] == "yes" and posts[2][0] in there.get("moss", ()) else ["in the end dana can't send: %s" % (posts[2],)]
    told = [n for n in re.findall(r"^NOTICE #\d+ to dana in put-back: (.*)", late, re.M) if "party" in n]
    out += [] if len(told) == 1 or len(told) == 2 and not re.search(r"send it again|posts go out", told[0]) else ["%d notices: %s" % (len(told), told)]
    return out + ["in the end %s has it so: %s" % (n, m) for n, m in dict(re.findall(r"^members #\d+ for (\w+): (.*)", late, re.M)).items() if m != "dana, moss"]


def pair(late):
    """The same where gus was away as well and moss is on 30 s after them: both are free, by moss's answer."""
    posts = [(int(n), yes, rest) for n, yes, rest in re.findall(r"^#(\d+): (yes|no|unknown) (.*)", late, re.M)]
    there = {n: set(map(int, ids.split())) for n, ids in re.findall(r"^THERE #\d+ (\w+): (.*)", late, re.M)}
    bad = {int(n) for n in re.findall(r"^SEALED #(\d+) by \w+: (?:sealed, .*|not sealed, open) for fig", late, re.M)} | there.get("fig", set())
    out = [] if len(posts) == 4 else ["%d posts, not 4" % len(posts)]
    for i, (n, yes, rest) in enumerate(posts):
        who = ("dana", "gus")[i % 2]
        out += ["#%d of %s is held, though moss is on: %s" % (n, who, rest[:300])] if yes != "yes" else ["#%d of %s doesn't lie with %s" % (n, who, w) for w in ("moss", "dana", "gus") if w != who and n not in there.get(w, ())]
        out += ["#%d of %s is sealed to fig or lies there" % (n, who)] if n in bad else []
    for who in ("dana", "gus"):  # nobody was refused before moss had answered, so no notice may say that one can write again
        told = [t for t in re.findall(r"^NOTICE #\d+ to %s in put-back: (.*)" % who, late, re.M) if "party" in t]
        out += ["notices for %s: %s" % (who, told)] if len(told) > 1 or re.search(r"refused|send it again|posts go out", str(told)) else []
    return out + ["in the end %s has it so: %s" % (n, m) for n, m in dict(re.findall(r"^members #\d+ for (\w+): (.*)", late, re.M)).items() if m != "dana, gus, moss"]


def quiet_gone(late):
    """The same where no letter came for 16 days, nobody was away, and moss is gone for good."""
    word = {k: (rc, rest) for k, rc, rest in re.findall(r"^WORD #\d+ (first|with it): (\S+) (.*)", late, re.M)}
    one = [int(n) for n in re.findall(r"^WORD #(\d+) first", late, re.M)]
    posts = [(int(n), yes, rest) for n, yes, rest in re.findall(r"^#(\d+): (yes|no|unknown) (.*)", late, re.M) if int(n) not in one]
    there = {n: set(map(int, ids.split())) for n, ids in re.findall(r"^THERE #\d+ (\w+): (.*)", late, re.M)}
    out = [] if re.search(r"^HELLO #\d+ fig to dana: there", late, re.M) else ["fig and dana didn't reach each other, so this shows nothing"]
    if len(one) != 1 or len(posts) != 3:
        return out + ["%d posts with the word and %d without, not 1 and 3" % (len(one), len(posts))]
    rc, rest = word["first"]
    out += ["the first refusal: " + x for x in refusal(rest, ["fig", "moss"])] if rc == "75" else ["exit code %s, not 75: %s" % (rc, rest[:300])]
    out += [] if word.get("with it", "1")[0] == "0" and one[0] in there.get("fig", ()) else ["the word doesn't let it through to fig: %s" % (word.get("with it"),)]
    for (n, yes, rest), names in zip(posts, (["fig", "moss"], ["dana", "moss"], ["fig", "moss"])):
        out += ["#%d isn't held: %s" % (n, rest[:200])] if yes == "yes" else ["#%d: the refusal: %s" % (n, x) for x in refusal(rest.partition(" ")[2], names)] + fields(rest.partition(" ")[2])
        out += ["#%d was refused, and lies with %s" % (n, w) for w, ids in there.items() if yes != "yes" and n in ids]
    told = [t for t in re.findall(r"^NOTICE #\d+ to \S+ in put-back: (.*)", late, re.M) if "party" in t]
    out += ["told of something that wasn't: %s" % told] if told else []
    return out + ["in the end %s has it so: %s" % (n, m) for n, m in dict(re.findall(r"^members #\d+ for (\w+): (.*)", late, re.M)).items() if m != "dana, fig, moss"]


def through_wren(how, text, late):
    """The same where the three reach each other only through wren's computer."""
    met = re.findall(r"^HELLO #\d+ (\w+) to (\w+): (there|not there)", text, re.M)
    out = ["%s's letter didn't come to %s through wren's computer, so this shows nothing" % (a, b) for a, b, got in met if got != "there"] + ([] if len(met) == 3 else ["%d letters, not 3" % len(met)])
    said = [(int(n), yes, rest) for n, yes, rest in re.findall(r"^#(\d+): (yes|no|unknown) (.*)", late, re.M)]
    there = {n: set(map(int, ids.split())) for n, ids in re.findall(r"^THERE #\d+ (\w+): (.*)", late, re.M)}
    if how == "hub":
        told = [t for t in re.findall(r"^NOTICE #\d+ to \S+ in put-back: (.*)", late, re.M) if "party" in t]
        out += ["#%d is held, and letters came all the time: %s" % (n, rest[:300]) for n, yes, rest in said if yes != "yes"] + ([] if len(said) == 36 else ["%d posts, not 36" % len(said)])
        out += ["#%d doesn't lie with %s" % (n, w) for n, yes, _ in said for w in ("moss", "fig", "dana") if yes == "yes" and n not in there.get(w, ())]
        out += ["told of something that wasn't: %s" % told] if told else []
        return out + ["in the end %s has it so: %s" % (n, m) for n, m in dict(re.findall(r"^members #\d+ for (\w+): (.*)", late, re.M)).items() if m != "dana, fig, moss"]
    word = {k: (int(n), rc, rest) for n, k, rc, rest in re.findall(r"^WORD #(\d+) (first|with it): (\S+) (.*)", late, re.M)}
    if "first" not in word:
        return out + ["nothing was sent by the command"]
    one, rc, rest = word["first"]
    posts = [x for x in said if x[0] != one]
    out += [] if len(posts) == 4 else ["%d posts, not 4" % len(posts)]
    bad = {int(n) for n in re.findall(r"^SEALED #(\d+) by dana: (?:sealed, .*|not sealed, open) for fig", late, re.M)} | there.get("fig", set())
    out += ["#%d is sealed to fig or lies there, and no word was given for it" % n for n in [x[0] for x in posts] + [one] * (rc == "0") if n in bad]
    if rc != "0":
        out += ["the refusal: " + x for x in refusal(rest, ["moss"])] + ([] if rc == "75" else ["exit code %s, not 75" % rc]) + ([] if word.get("with it", (0, "1"))[1] == "0" else ["the word doesn't send: %s" % (word.get("with it"),)])
    for n, yes, rest in posts:
        if yes != "yes":
            out += ["#%d: the refusal: %s" % (n, x) for x in refusal(rest.partition(" ")[2], ["moss"])] + fields(rest.partition(" ")[2])
            out += ["#%d was refused, and lies with %s" % (n, w) for w, ids in there.items() if n in ids]
    # Whether it gets free by itself is only said, not judged: that isn't decided yet.
    print("       SEEN: with moss's computer reached only through another one, dana %s" % ("is free by itself" if len(posts) == 4 and posts[2][1] == "yes" else "isn't free by itself after 90 s"), flush=True)
    return out


def updated(name, late):
    """The same where dana's computer gets the new release only after it was back."""
    how = CASES[name][2]
    mine = {s["id"] for s in story(name)["steps"] if s.get("who") == "dana"}
    posts = [(int(n), yes, rest) for n, yes, rest in re.findall(r"^#(\d+): (yes|no|unknown) (.*)", late, re.M) if int(n) in mine]
    there = {n: set(map(int, ids.split())) for n, ids in re.findall(r"^THERE #\d+ (\w+): (.*)", late, re.M)}
    told = [n for n in re.findall(r"^NOTICE #\d+ to dana in put-back: (.*)", late, re.M) if "party" in n]
    members = re.findall(r"^members #\d+ for (\w+): (.*)", late, re.M)
    if not how.startswith("updates"):
        others, asked = ["moss"] if how == "quiet two" else ["fig", "moss"], re.findall(r"^ASKS #(\d+) (\S+) (.*)", late, re.M)
        many = 2 if how == "quiet on" else 3
        out = [] if len(posts) == many else ["%d posts, not %d" % (len(posts), many)]
        out += ["%d posts by the command, not 1" % len(asked)] if how == "quiet on" and len(asked) != 1 else []
        out += ["moss is on, and the command didn't send within its 20 s: %s %s" % (rc, rest[:300]) for _, rc, rest in asked if rc != "0"]
        for i, (n, yes, rest) in enumerate(posts):
            if how == "quiet off" and i < 2:
                out += ["#%d isn't held, though nothing came for 16 days" % n] if yes == "yes" else ["#%d: the refusal: %s" % (n, x) for x in refusal(rest.partition(" ")[2], ["fig", "moss"])] + fields(rest.partition(" ")[2])
                out += ["#%d was refused, and lies with %s" % (n, w) for w, ids in there.items() if yes != "yes" and n in ids]
            elif yes != "yes":
                out += ["#%d is held: %s" % (n, rest[:300])]
        out += ["#%d doesn't lie with %s" % (n, w) for n, yes, _ in posts for w in others if yes == "yes" and n not in there.get(w, ())]
        out += (["%d notices that it is free, not 1: %s" % (len(told), told)] if len(told) != 1 else []) if how == "quiet off" else ["told of something that wasn't: %s" % told] if told else []
        return out + ["in the end %s has it so: %s" % (n, m) for n, m in dict(members).items() if m != ", ".join(sorted(["dana"] + others)) and not (n == "fig" and "fig" not in others)]
    if len(posts) != 4:
        return ["%d posts, not 4" % len(posts)]
    bad = {int(n) for n in re.findall(r"^SEALED #(\d+) by dana: (?:sealed, .*|not sealed, open) for fig", late, re.M)} | there.get("fig", set())
    out = [] if posts[0][1] == "yes" and posts[0][0] in bad else ["what dana wrote before the update didn't go to fig, so this shows nothing: %s" % (posts[0],)]
    out += [] if re.search(r"^HELLO #\d+ fig to dana: there", late, re.M) else ["no letter came before the update, so this shows less"]
    asked = re.findall(r"^ASKS #(\d+) (\S+) (.*)", late, re.M)
    out += ["after the update #%d is sealed to fig or lies there" % n for n in sorted({n for n, *_ in posts[1:]} | {int(n) for n, *_ in asked}) if n in bad]
    for n, yes, rest in posts[1:3]:
        if yes != "yes":
            out += ["#%d: the refusal: %s" % (n, x) for x in (asks(rest.partition(" ")[2]) if "currents current remove" in rest else refusal(rest.partition(" ")[2], ["moss"]))]
            out += ([] if rest.startswith("409 ") else ["#%d: not 409" % n]) + fields(rest.partition(" ")[2])
            out += ["#%d was refused, and lies with %s" % (n, w) for w, ids in there.items() if n in ids]
    for n, rc, rest in asked:
        ran = re.findall(r"^RAN #\d+ (\S+) (.*?): (\S+) (.*)", late, re.M)
        if rc != "0":
            out += ["the refusal that names the command lacks: " + x for x in asks(rest)] + ([] if ran and ran[0][:1] == ("named",) and ran[0][2] == "0" else ["the command: %s" % ran])
            out += ["exit code %s, not 75" % rc] if rc != "75" else []
    out += [] if posts[3][1] == "yes" else ["in the end dana can't send: %s" % posts[3][2][:300]]
    out += ["%d notices: %s" % (len(told), told)] if len(told) > 1 else []
    return out + ["in the end %s has it so: %s" % (n, m) for n, m in dict(members).items() if m != "dana, moss"]


def wrong(name, told):
    """What isn't as it has to be in the case NAME, a line each."""
    days, _, how = CASES[name]
    text, out = "\n".join(told), []
    at = [i for i, line in enumerate(told) if "the days are over" in line]
    if not at or not re.search(r"^THERE ", text, re.M):
        return ["the play didn't come to its end"]
    late = "\n".join(told[at[0]:])
    if how in GONE:
        return without_moss(name, text, late)
    if how in HUB:
        return through_wren(how, text, late)
    if how == "quiet gone":
        return quiet_gone(late)
    if how in UPDATED:
        return updated(name, late)
    if how == "second":
        return second(name, late)
    if how == "pair":
        return pair(late)
    dana = [(int(n), yes, rest) for n, yes, rest in re.findall(r"^#(\d+): (yes|no|unknown) (.*)", late, re.M)]
    looks = dict(re.findall(r"^members #\d+ for (\w+): (.*)", text, re.M))
    sealed = {int(n): a == "sealed" or b == "open" for n, a, b in re.findall(r"^SEALED #(\d+) by dana: (sealed|not sealed), (open|not open) for fig", late, re.M)}
    after = [int(n) for n in re.findall(r"^(?:WORD|OLDER|ASKS) #(\d+) (?:first|\d)", late, re.M)] + [n for n, *_ in dana]
    to_fig = sorted(n for n in set(after) if sealed.get(n))
    there = {n: set(map(int, ids.split())) for n, ids in re.findall(r"^THERE #\d+ (\w+): (.*)", late, re.M)}
    notices = [(who, n) for who, n in re.findall(r"^NOTICE #\d+ to (\S+) in put-back: (.*)", late, re.M) if "party" in n]
    whole = {"nobody out": "dana, fig, moss", "gone": "dana, fig, gus, moss", "gone back": "dana, gus, moss", "gone back old": "dana, gus, moss", "moss off": "dana, fig, moss", "two": "dana, ivy, moss"}.get(how, "dana, moss")
    held = days >= 14 and how != "moss off"
    word = [(k, rc, rest) for k, rc, rest in re.findall(r"^WORD #\d+ (first|between|with its own|with it): (\S+) (.*)", late, re.M)]
    if word or how in ("word", "between"):
        k = {x[0]: x[1:] for x in word}
        if "first" not in k or k["first"][0] == "0":
            return ["sent without a word: %s" % word[:1]]
        out += ["the refusal: " + x for x in refusal(k["first"][1], ["fig", "moss"])] + ([] if k["first"][0] == "75" else ["exit code %s, not 75" % k["first"][0]])
        said = re.findall(r"^JSON #\d+ (\S+) (.*)", late, re.M)
        out += fields(said[0][1], json=True) + ([] if said[0][0] == "75" else ["with --json exit code %s" % said[0][0]]) if said else ["nothing with --json"]
        if how == "word":
            out += [] if k.get("with it", "1")[0] == "0" else ["the word doesn't send: %s" % (k.get("with it"),)]
            out += [] if to_fig[:1] == [after[0]] else ["sent by the word, and not to fig, who was named"]
            to_fig = to_fig[1:]
        else:
            out += [] if k.get("with its own", "1")[0] == "0" else ["elm couldn't be added with the add's own word: %s" % (k.get("with its own", k.get("between")),)]
            out += ["the word of the post adds elm, who wasn't named with it"] if k.get("between", "1")[0] == "0" else []
            out += ["the word sends though the names have changed"] if k.get("with it", "0")[0] == "0" else ["the second refusal: " + x for x in refusal(k["with it"][1], ["fig", "moss", "elm"])]
            whole = "dana, elm, moss"
    elif how == "older":
        older = re.findall(r"^OLDER #(\d+) (\S+): (\S+) (.*)", late, re.M)
        out += [] if len(older) == 3 else ["%d older clients played, not 3" % len(older)]
        for n, v, rc, rest in older:
            out += ["%s: %s %s" % (v, rc, rest[:200])] if rc in ("0", "None") or "posted" in rest or "not sent" not in rest else []
            out += ["#%s was refused, and lies with %s" % (n, w) for w, ids in there.items() if rc != "0" and int(n) in ids]
    elif how.startswith("at once"):
        n, yes, rest = dana[0] if dana else (0, "", "")
        out += [] if yes == "yes" else ["the removal was there to be had, and it isn't sent: %s" % rest[:200]]
        out += [] if len(notices) == 1 else ["%d notices that fig is out, not one" % len(notices)]
        out += [] if n in there.get("moss", ()) else ["moss doesn't have it"]
    elif held and not how.startswith("gone"):
        for n, yes, rest in dana[:10 if how == "two" else 2]:
            out += ["#%d, after the return: %s %s" % (n, yes, rest[:120])] if yes != "no" else ["the refusal: " + x for x in refusal(rest.partition(" ")[2], ["fig", "moss"])] + ([] if rest.startswith("409 ") else ["not 409"]) + fields(rest.partition(" ")[2])
            out += ["#%d was refused, and lies with %s" % (n, w) for w, ids in there.items() if yes == "no" and n in ids]
    else:
        out += [] if dana and all(yes == "yes" for _, yes, _ in dana) else ["not sent: %s" % dana]
    if held and how not in ("gone", "at once", "at once, by fig"):
        want = ["dana", "ivy"] if how == "two" else ["dana"]
        out += [] if sorted(who for who, _ in notices) == want else ["notices that it is free: %d, not one for each of %s: %s" % (len(notices), want, notices)]
    elif not held or how.startswith("at once"):
        # Sent within the 20 s: one notice that fig is out is right, one that dana can write again isn't, as nobody told dana to wait.
        fine = how.startswith("at once") and len(notices) == 1 and "No longer in it: fig" in notices[0][1] and not re.search(r"refused|send it again|posts go out", notices[0][1])
        out += ["told of something that wasn't: %s" % notices] if notices and not fine else []
    if whole.count("fig") == 0:
        out += ["sealed to fig or open there, though moss had taken fig out: %s" % to_fig] if to_fig else []
    asked = re.findall(r"^ASKS #(\d+) (\S+) (.*)", late, re.M)
    if CASES[name][1] and held:  # free only by the command that the refusal names, not by moss's answer alone
        out += [] if asked else ["it wasn't asked how it gets free"]
        out += ["free before moss has taken fig out once more"] if any(rc == "0" for _, rc, _ in asked) else []
        out += ["#%d went out before moss had taken fig out once more" % n for n, yes, _ in dana[:-1] if yes == "yes" and not to_fig.count(n)]
        for n, rc, rest in asked:
            ran = re.findall(r"^RAN #\d+ (\S+) (.*?): (\S+) (.*)", late, re.M)
            if rc != "0":
                out += ["the refusal that names the command lacks: " + x for x in asks(rest)] + ([] if ran and ran[0][0] == "named" else ["no command could be taken from it"])
                out += ["that command failed at moss's: %s" % (x,) for x in ran if x[2] != "0"]
                out += ["there, exit code %s, not 75" % rc] if rc != "75" else []
                out += ["#%s was refused, and lies with %s" % (n, w) for w, ids in there.items() if int(n) in ids]
        for who, n in notices:
            out += ["the notice names fig as somebody who is in it: " + n[:300]] if re.search(r"\bfig\b", re.sub(r"No longer in it: [^.]*\.", "", n)) else []
            out += ["the notice doesn't name moss and dana: " + n[:300]] if not all(re.search(r"\b%s\b" % x, n) for x in ("moss", "dana")) else []
    gone = re.search(r"^moss\$ current remove .*@fig", text, re.M)  # from here on nothing may come to fig's computer, older letters neither
    if gone and "fig" not in whole and how != "word":
        old = {int(n) for n in re.findall(r"^#(\d+): ", text[:gone.start()], re.M)}
        more = sorted(there.get("fig", set()) - old)
        out += ["came to fig's computer after it was out: %s" % more] if more else []
        out += ["fig was added again"] if re.search(r"\$ current add .*@fig|added @?fig", text) else []
    out += [] if dana and dana[-1][1] == "yes" else ["in the end dana can't send: %s" % dana[-1:]]
    return out + ["in the end %s has it so: %s" % (n, looks.get(n)) for n in ("moss", "dana") if n in looks and looks[n] != whole]


def expected(name, kind, says):
    """Whether the judge of lives.py finds only what is as it should be: a reader's computer gives its receipt to the writer's own and to no
    other one, so none comes back for a letter among the three after they were cut from each other."""
    if CASES[name][2] not in HUB or kind != "a writer isn't told":
        return False
    cut, m = max(s["id"] for s in story(name)["steps"] if s["do"] == "cut"), re.match(r"#(\d+) of (\w+): no word that (\w+) has it$", says)
    return bool(m) and int(m.group(1)) > cut and {m.group(2), m.group(3)} <= {"moss", "fig", "dana"}


def judged(name, falls):
    """All else that the judge finds makes the play red: a line that says "one too many reads it" is never to stand under a PASS."""
    return ["the judge: %s: %s" % (kind, says) for kind, says in falls if not expected(name, kind, says)]


def published(to):
    """The published OLD, for x86_64 Linux: its program by its sum, and the client that lies packed beside this file."""
    d = os.path.join(to, OLD)
    os.makedirs(d)
    at = "https://github.com/SauersML/currents/releases/download/v%s/currents-node-x86_64-linux.xz" % OLD
    with urllib.request.urlopen(at, timeout=120) as r:
        program = lzma.decompress(r.read())
    if hashlib.sha256(program).hexdigest() != SUM:
        raise SystemExit("the published %s has another sum" % OLD)
    with open(os.path.join(d, "currents-node"), "wb") as f:
        f.write(program)
    os.chmod(os.path.join(d, "currents-node"), 0o700)
    with lzma.open(os.path.join(HERE, "old-clients", OLD + ".py.xz")) as f, open(os.path.join(d, "currents.py"), "wb") as g:
        g.write(f.read())
    return to


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    for name in ("bin", "currents", "old", "workdir", "keep"):
        ap.add_argument("--" + name, type=os.path.abspath, required=name in ("bin", "currents"))
    ap.add_argument("--half", help="KofN: the K-th of N parts, as with tests/run.py after_absence:1of3")
    ap.add_argument("only", nargs="*")
    a = ap.parse_args()
    cases = [c for c in CASES if not a.only or c in a.only]
    if a.half:
        k, n = map(int, a.half.split("of"))
        if not 1 <= k <= n:
            ap.error("--half %s: K is 1 to N" % a.half)
        cases = cases[k - 1::n]
    root = tempfile.mkdtemp(prefix="absent-")
    a.jobs, a.shim, a.patience, a.longest = 6, None, 20, 1500
    if sys.platform == "linux" and shutil.which("cc"):
        a.shim = os.path.join(root, "lives.so")
        subprocess.run(["cc", "-shared", "-fPIC", "-O1", "-o", a.shim, os.path.join(HERE, "lives.c"), "-ldl"], check=True)
    bad = 0
    if any(CASES[c][2] in ("old maker", "gone back old", *UPDATED, *HUB) for c in cases) and not a.old:
        a.old = published(os.path.join(root, "old"))
    try:
        for name, r in zip(cases, lives.pool_of(a, [dict(story(n), plant="absent-%d" % i) for i, n in enumerate(cases)], root)):
            told = [line[7:].strip() for line in r["told"]]
            faults = wrong(name, told) + judged(name, r["falls"]) + ["nothing can be cut here, so this shows nothing"] * (CASES[name][2] in HUB and not a.shim)
            bad += bool(faults)
            print("%s %s" % ("FAIL" if faults else "PASS", name), flush=True)
            for t in ["WRONG: " + f for f in faults] + [t for t in told if re.match(r"#\d+: |members #|SEALED|WORD|JSON|HELLO|ASKS|RAN|OLDER|NOTICE|THERE|\w+\$ current ", t)] + ["%s: %s" % tuple(f) for f in r["falls"]]:
                print("       " + t[:1000], flush=True)
    finally:
        shutil.rmtree(root, ignore_errors=True)
    print("%d checks, %d failed" % (len(cases), bad), flush=True)
    suite_end.reached()
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()

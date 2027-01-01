#!/usr/bin/env python3
"""A removal answers "done" only if from then on nothing is sealed to the one removed, whatever the clock of the computer
said before; otherwise it answers with an error. The stories are played by tests/lives.py with real nodes:

    python tests/removed.py --bin target/debug/currents-node --currents clients/currents.py [--old DIR]

The clock is 2 minutes, 20 minutes or 15 days ahead while moss makes a private current with fig and dana (or adds fig to
it). It is put right, the node restarts or doesn't, moss posts, takes fig out, and moss and dana post. Also: a second
removal, a new key for fig or for moss in between, and with --old DIR (DIR/VERSION/currents-node and currents.py) an older
release on either side; what a creator's older release does is only told, as it can't be changed any more.

Whom a post is for is read in the stores: it was sealed to none of fig's keys, and it isn't open on fig's computer though it
is on the others'. The post from before the removal has to be open for fig, or the look into the stores shows nothing. A current that was made while the clock was far ahead
comes to the others only when its date is near: that is counted for itself, and is wrong only if moss was told that a post
reaches dana. Time then goes on until dana can post in it."""
import argparse
import itertools
import os
import re
import shutil
import subprocess
import sys
import tempfile

import lives

HERE = os.path.dirname(os.path.abspath(__file__))
OLD = "0.5.8"


def story(ahead, restart, creator=None, member=None, then=None, added=False, alone=False):
    hosts = [{"name": n, "agents": [n], "sessions": [], "by": None if n == "moss" else 0, "full": True, "version": v} for n, v in (("moss", creator), ("fig", member), ("dana", None))]
    clock = lambda ms: dict(do="clock", host=0, ms=ms, last=None)  # noqa: E731
    out, calm = dict(do="out", who="moss", current=None, names=["fig"], via="api"), dict(do="calm", brief=True)
    post = lambda who: dict(do="post", who=who, current=None, via="api", call=None, file=False)  # noqa: E731
    new = dict(do="new", who="moss", name="party", members=["dana"] if added else ["fig", "dana"], via="api", open=False)
    steps = ([new, calm, clock(ahead), dict(do="add", who="moss", current=None, names=["fig"], via="api")] if added else [clock(ahead), new]) + [calm, clock(0)]
    steps += [dict(do="kill", host=0, last=0, after=0)] if restart else []
    steps += [post("moss"), out] + {None: [], "again": [out], "fig": [dict(do="rotate", who="fig")], "moss": [dict(do="rotate", who="moss")]}[then] + [post("moss"), calm, post("dana"), post("moss")]
    known = lambda secs: dict(do="known", who="dana", current=None, secs=secs)  # noqa: E731
    if alone:  # nobody is removed: only whether the others get a current made while the clock was ahead
        steps = [clock(ahead), new, calm, clock(0), post("moss")]
    if alone:
        steps += [known(20), post("dana")]
    else:
        steps.insert(len(steps) - 2, known(20))
    if not added and ahead >= 600_000:  # until its date is less than 10 minutes away no other computer takes the current in
        steps += [dict(do="time", ms=ahead), known(90), post("dana"), post("moss")]
    made = steps.index(new) + 1
    return {"seed": 0, "hosts": hosts, "wakers": [], "clocks": True, "gone": None if alone else "fig",
            "steps": [dict(s, id=i, round=i, **({"current": made} if "current" in s else {})) for i, s in enumerate(steps, 1)]}


def done_with(a, plant, red):
    """The logs of a story are kept if it is red by what this file asks, whatever the judge of tests/lives.py found in it."""
    if a.keep and not red:
        shutil.rmtree(os.path.join(a.keep, plant + "-x"), ignore_errors=True)


def again(late, pear, old):
    """moss made the current and took fig out with an older release, updates, and takes fig out once more. LATE: moss's
    clock was 20 minutes ahead when it made the current ("made") or added fig ("added"). PEAR, whom fig added, on fig's computer: moss knew of it
    before the first removal ("known"), it came between the two ("between") or after both ("after")."""
    names = ["moss", "fig", "dana"]  # pear is on fig's computer
    hosts = [{"name": n, "agents": [n] + ["pear"] * (n == "fig" and bool(pear)), "sessions": [], "by": None if n == "moss" else 0, "full": True, "version": OLD if n == "moss" or old else None} for n in names]
    clock = lambda ms: dict(do="clock", host=0, ms=ms, last=None)  # noqa: E731
    post = lambda who: dict(do="post", who=who, current=None, via="api", call=None, file=False)  # noqa: E731
    calm, look = dict(do="calm", brief=True), dict(do="members", names=["moss", "dana"], current=None)
    new = dict(do="new", who="moss", name="party", members=["dana"] if late == "added" else ["fig", "dana"], via="api", open=False)
    cuts = [dict(do="cut", host=1, other=i, last=None) for i in range(len(names)) if i != 1] if pear in ("between", "after") else []
    adds = [dict(do="add", who="fig", current=None, names=["pear"], via="api")] if pear else []
    out = dict(do="out", who="moss", current=None, names=["fig"], via="command")
    steps = [clock(1_200_000), new, calm, clock(0)] if late == "made" else [new, calm]
    if late == "added":
        steps += [clock(1_200_000), dict(do="add", who="moss", current=None, names=["fig"], via="api"), calm, clock(0), dict(do="time", ms=1_200_000), calm]  # a node offers what it dated ahead only once its date has come
    if pear:  # fig adds: only once its computer knows the current. "calm" doesn't wait for a computer that doesn't know it yet.
        steps += [dict(do="known", who="fig", current=None, secs=90)]
    steps += [post("moss")] + ([calm] if late != "made" else []) + (cuts + adds if cuts else adds + [calm] * bool(adds))
    steps += [dict(out), post("moss")] + ([calm] if pear != "after" else []) + [look, dict(do="update", host=0), dict(out, second=True), look, post("moss")]
    steps += ([dict(do="time", ms=1_200_000)] if late else []) + [calm, dict(do="known", who="dana", current=None, secs=90), post("dana"), post("moss"), calm, look]
    made, second = steps.index(new) + 1, next(i for i, x in enumerate(steps, 1) if x.get("second"))
    return {"seed": 0, "hosts": hosts, "wakers": [], "clocks": True, "gone": "fig", "from": second, "aside": "pear" if pear else None,
            "steps": [dict(x, id=i, round=i, **({"current": made} if "current" in x else {})) for i, x in enumerate(steps, 1)]}


def new_key(what, version):
    """moss gets a new key, `identity show` names a change of a current, and moss does it again by the command that stands there: "taken" a removal,
    "added" an add, "made" a new current in place of the first, "late" a removal, with fern added afterwards."""
    names = ("moss", "fig", "dana") + (("fern",) if what == "late" else ())
    hosts = [{"name": n, "agents": [n], "sessions": [], "by": None if n == "moss" else 0, "full": True, "version": None if n == "moss" else version} for n in names]
    clock, by = lambda ms: dict(do="clock", host=0, ms=ms, last=None), lambda kind, who, **m: dict(do=kind, who=who, current=None, **m)  # noqa: E731
    calm, show, wait = dict(do="calm", brief=True), dict(do="show", who="moss"), lambda secs: dict(do="wait", secs=secs)  # noqa: E731
    post, change = lambda who: by("post", who, via="api", call=None, file=False), lambda kind, n: by(kind, "moss", names=[n], via="command")  # noqa: E731
    look = dict(do="members", names=[n for n in names if n != "fig" or what in ("added", "made")], current=None)
    new = dict(do="new", who="moss", name="party", members=["dana"] if what == "added" else ["fig", "dana"], via="api", open=False)
    key = [dict(do="rotate", who="moss"), wait(5), calm, show]  # its certificate reaches the others within some seconds
    first = None
    if what == "made":
        first = dict(new, name="pond")
        steps = [clock(1_200_000), new, clock(0), *key, first, by("known", "dana", secs=60), by("known", "fig", secs=60), dict(by("leave", "moss", via="command"), current=2)]
    elif what == "late":
        steps = [new, calm, post("moss"), calm, dict(do="build", who="moss"), wait(2), change("out", "fig"), dict(do="time", ms=180_000), dict(do="stand", who="moss"), wait(5),
                 calm, change("add", "fern"), calm, look, show, dict(change("out", "fig"), second=True)]
    else:
        does = change("out" if what == "taken" else "add", "fig")
        steps = [new, calm, post("moss"), calm, clock(1_200_000), does, clock(0), *key, look, dict(does, second=True)]
    steps += [calm, show, look, *(post(n) for n in names if n != "fig" or what in ("added", "made")), calm]
    current = steps.index(first or new) + 1
    return {"seed": 0, "hosts": hosts, "wakers": [], "clocks": True, "gone": "fig" if what in ("taken", "late") else None,
            "from": next((i for i, x in enumerate(steps, 1) if x.get("second")), 0),
            "steps": [dict(x, id=i, round=i, **({"current": x["current"] or current} if "current" in x else {})) for i, x in enumerate(steps, 1)]}


LEFT = {"taken": "you took fig out of moss/party. Again: currents current remove moss/party @fig", "added": "you added fig to moss/party. Again: currents current add moss/party @fig",
        "made": "you made moss/party. In it now, besides you: dana, fig. Again: make a new one under another name", "late": "you took fig out of moss/party. Again: currents current remove moss/party @fig"}


def play_new_key(a, root):
    bad, cases = 0, [(w, v) for v in [None] + ([a.version] if a.old and a.shim else []) for w in LEFT]
    for (what, version), r in zip(cases, lives.pool_of(a, [dict(new_key(w, v), plant="new-key-%d" % i) for i, (w, v) in enumerate(cases)], root)):
        story, told = new_key(what, version), [line[7:].strip() for line in r["told"]]
        # Not checked: the list at fig's own computer, and the posts before the change was done again.
        falls = [(k, t) for k, t in r["falls"] if k not in ("a writer isn't told", "out of order", "lists that don't agree", "the members differ")
                 and not (k in ("one too many reads it", "a letter is lost") and int(re.match(r"#(\d+)", t).group(1)) < story["from"]) and "too few posts" not in t]
        shows, looks = {}, [t.split(": ", 1)[1] for t in told if t.startswith("members #")]
        for i, t in re.findall(r"^SHOW #(\d+) (.*)", "\n".join(told), re.M):
            shows.setdefault(int(i), []).append(t)
        shows = [shows[i] for i in sorted(shows)] or [[]]
        if not any(LEFT[what] in t for t in shows[0]):
            falls.append(("not named", "identity show doesn't say: " + LEFT[what]))
        if not any(t.startswith("check: changes ") for t in shows[0]):
            falls.append(("not named", "check doesn't count it"))
        n = len(story["hosts"]) - (what in ("taken", "late"))
        want = {"taken": "dana, moss", "added": "dana, fig, moss", "made": "dana, fig, moss", "late": "dana, fern, moss"}[what]
        if len(looks) < n or set(looks[-n:]) != {want}:
            falls.append(("not the same members", "%s, and not %s for each" % (looks[-n:], want)))
        if what != "made" and len(set(looks[:n])) < 2:
            falls.append(("the test itself", "the change was not missing anywhere before it was done again: %s" % looks[:n]))
        if len(shows) != 2 or shows[-1] != ["done"]:
            falls.append(("still named", "after it was done again: %s" % shows[-1:]))
        bad += bool(falls)
        done_with(a, "new-key-%d" % cases.index((what, version)), falls)
        print("%s a new key, %s; the others are on %s" % ("FAIL" if falls else "PASS", {"taken": "and before it fig taken out by a clock ahead", "added": "and before it fig added by a clock ahead",
              "made": "and before it a current made by a clock ahead", "late": "and fig taken out while it didn't stand yet, all clocks right"}[what], version or "this build"), flush=True)
        for t in ["%s: %s" % f for f in falls] + (["members: " + " | ".join(looks)] + ["shown: %s" % t for t in shows] if falls else []):
            print("       " + t[:420], flush=True)
    print("%d changes done again after a new key, %d wrong" % (len(cases), bad), flush=True)
    return bad


AGAIN = [dict(late=None, pear=None, old=False), dict(late=None, pear="known", old=False), dict(late=None, pear="known", old=True), dict(late=None, pear="between", old=False),
         dict(late=None, pear="after", old=False), dict(late="made", pear=None, old=False), dict(late="added", pear=None, old=False), dict(late="added", pear="known", old=False)]


def play_again(a, root):
    """Taken out on an older release, updated, taken out once more: what the notes of 0.5.9 ask for."""
    bad = 0
    for c, r in zip(AGAIN, lives.pool_of(a, [dict(again(**c), plant="again-%d" % i) for i, c in enumerate(AGAIN)], root)):
        st = again(**c)
        # What was posted before the second removal is the older release's matter.
        falls = [(k, t) for k, t in r["falls"] if k not in ("a writer isn't told", "out of order", "lists that don't agree")
                 and not (k in ("one too many reads it", "a letter is lost") and (int(re.match(r"#(\d+)", t).group(1)) < st["from"] or "pear" in t))]
        told = [line[7:].strip() for line in r["told"]]
        answers = [t for t in told if t.startswith("moss$ current remove")]
        added = [t for t in told if t.startswith("moss add: ")]
        if c["late"] == "added" and not any(t.startswith("moss add: 200") for t in added):
            falls.append(("the test itself", "moss could not add fig: %s" % added))
        elif c["pear"] and not any(t.startswith("fig knows #") for t in told):
            falls.append(("fig's computer doesn't know the current", "; ".join(t for t in told if t.startswith("fig does not know #")) or "it wasn't asked"))
        if c["pear"] and not any(t.startswith("fig add: 200") for t in told):
            falls.append(("the test itself", "fig could not add pear: %s" % [t for t in told if t.startswith("fig add")]))
        if len(answers) != 2 or " -> 0 " not in answers[-1]:
            falls.append(("the second removal", "it does not say done: %s" % answers[-1:]))
        pears = [t for t in told if re.match(r"#\d+ of .*pear$", t) and int(re.match(r"#(\d+)", t).group(1)) > st["from"]]
        if c["pear"] == "after" and any("not sealed" not in t or "not open" not in t for t in pears) or c["pear"] and not pears:
            falls.append(("one too many reads it", "pear, whom fig added and moss never knew of: %s" % "; ".join(pears)))
        bad += bool(falls)
        done_with(a, "again-%d" % AGAIN.index(c), falls)
        print("%s moss's clock %s; %s; the others are on %s" % ("FAIL" if falls else "PASS", {None: "right", "made": "20 minutes ahead when it made the current", "added": "20 minutes ahead when it added fig"}[c["late"]],
              {None: "fig added nobody", "known": "fig had added pear, and moss knew", "between": "fig's add of pear came after the first removal", "after": "fig's add of pear came after both removals"}[c["pear"]],
              OLD if c["old"] else "this build"), flush=True)
        for t in ["%s: %s" % f for f in falls] + answers + [t for t in told if re.match(r"fig (knows|does not know) #", t)] + [t for t in told if t.startswith("members #")] + pears + [t for t in told if "in the stores" in t]:
            print("       " + t.replace("\n", " / ")[:420], flush=True)
    print("%d second removals, %d wrong" % (len(AGAIN), bad), flush=True)
    return bad


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    for name in ("bin", "currents", "old", "workdir", "keep"):
        ap.add_argument("--" + name, type=os.path.abspath, required=name in ("bin", "currents"))
    ap.add_argument("--version", default="0.5.8", help="the older release in --old DIR")
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--only", default="", help="only the stories whose name has these words in it")
    ap.add_argument("--short", action="store_true", help="only the stories that differ most, for every round")
    ap.add_argument("--must", action="store_true", help="end with an error where the stories can't be played: a node whose clock can't be moved, no C compiler for --old")
    ap.add_argument("--again", action="store_true", help="only: taken out on 0.5.8, updated, and taken out once more (--old DIR, Linux)")
    ap.add_argument("--new-key", action="store_true", help="only: what a new key leaves behind is named, and holds once it is done again (with --old DIR also with that release)")
    a = ap.parse_args()
    with open(a.bin, "rb") as f:
        if os.name == "nt" or b"TEST_CLOCK" not in f.read():
            return sys.exit("only the clock of a debug build can be moved, on macOS and Linux") if a.must else print("only the clock of a debug build can be moved, on macOS and Linux")
    root = tempfile.mkdtemp(prefix="removed-")
    a.shim, a.patience, a.longest = None, 330, 900  # a post may wait 300 s for its date
    a.keep_all = True
    if a.keep:  # each start has a folder of its own, so that none writes over the logs of another
        a.keep = os.path.join(a.keep, "%s%s" % ("again" if a.again else "new-key" if a.new_key else "removed", "-" + a.version if a.old else ""))
    if sys.platform == "linux" and shutil.which("cc"):
        a.shim = os.path.join(root, "lives.so")
        subprocess.run(["cc", "-shared", "-fPIC", "-O1", "-o", a.shim, os.path.join(HERE, "lives.c"), "-ldl"], check=True)
    if a.must and a.old and not a.shim:
        sys.exit("an older release's clock is moved by tests/lives.c, which needs Linux and a C compiler")
    if a.again or a.new_key:
        try:
            sys.exit(1 if play_new_key(a, root) else 0) if a.new_key else sys.exit(1 if not (a.old and a.shim) or play_again(a, root) else 0)
        finally:
            shutil.rmtree(root, ignore_errors=True)
    times = {"2 minutes": 120_000, "20 minutes": 1_200_000, "15 days": 15 * 86_400_000}
    cases = [dict(ahead=t, restart=r) for t, r in itertools.product(times, (False, True))]
    cases += [dict(ahead=t, restart=True, added=True) for t in times]
    cases += [dict(ahead=t, restart=True, then=x) for t in ("2 minutes", "20 minutes") for x in ("again", "fig", "moss")
              if (t, x) != ("20 minutes", "moss")]  # --new-key plays that one
    cases += [dict(ahead="2 minutes", restart=False, then="moss")]  # what moss wrote before the new key may still wait for its date
    cases += [dict(ahead=t, restart=False, alone=True) for t in times]
    if a.old and a.shim:
        cases += [dict(ahead=t, restart=True, **{side: a.version}) for t in times for side in ("member", "creator")]
    def name(c):
        return "ahead %s%s%s%s%s%s" % (
            c["ahead"], ", nobody removed" if c.get("alone") else "", ", fig added later" if c.get("added") else "", ", restarted" if c["restart"] else "",
            ", then " + {"again": "removed again", "fig": "a new key for fig", "moss": "a new key for moss"}[c["then"]] if c.get("then") else "",
            "".join(", the %s's node is %s" % (k, c[k]) for k in ("creator", "member") if c.get(k)))
    if a.short:
        cases = [c for c in cases if c["restart"] and c["ahead"] == "20 minutes" and c.get("then") is None or c["ahead"] == "2 minutes" and c.get("then") == "moss"]
    cases = [c for c in cases if a.only in name(c)]
    if not cases:
        sys.exit("no story has this name")
    count = dict.fromkeys(("sealed", "lost", "else", "late", "untrue"), 0)
    try:
        for c, r in zip(cases, lives.pool_of(a, [dict(story(**dict(c, ahead=times[c["ahead"]])), plant="case-%d" % i) for i, c in enumerate(cases)], root)):
            falls = [(k, t) for k, t in r["falls"] if k not in ("a writer isn't told", "out of order", "lists that don't agree")]
            leaks = [t for k, t in falls if k in ("one too many reads it", "said no, and it went out")]
            lost = [t for k, t in falls if k == "a letter is lost"]
            wrong = [t for k, t in falls if t not in leaks and t not in lost]
            told = [line[7:].strip() for line in r["told"]]
            late, untrue = [t for t in told if " does not know #" in t], [t for t in told if t.startswith("UNTRUE: ")]
            old = bool(c.get("creator"))  # an older release can't be changed any more
            done_with(a, "case-%d" % cases.index(c), leaks or lost or wrong or untrue)
            for n, found in (("sealed", leaks), ("lost", lost), ("else", wrong), ("late", late), ("untrue", untrue)):
                count[n] += bool(found) and not old
            print("%s %s: the removal answers %s; %s" % ("told" if old else "FAIL" if leaks or lost or wrong else "PASS", name(c), [t[:150] for t in told if " remove: " in t],
                                                         "; ".join((["LOST: " + ", ".join(lost)] if lost else []) + (["SEALED TO FIG"] if leaks else []) + leaks + wrong)[:900] or "nothing more is sealed to fig"), flush=True)
            if late:
                print("     %s: the current reached dana late (%s)%s" % ("told" if old or not untrue else "FAIL", late[0][:200] + ("; and not when its date had come either" if len(late) > 1 else ""), "; " + untrue[0][:200] if untrue else ""), flush=True)
    finally:
        shutil.rmtree(root, ignore_errors=True)
        if a.workdir:
            os.makedirs(a.workdir, exist_ok=True)
    print("%d stories. After a 200 sealed to the one removed: %d. Posts lost: %d. Something else wrong: %d. The current reached a member late: %d, and the writer was told that it reaches them: %d" % (
        len(cases), count["sealed"], count["lost"], count["else"], count["late"], count["untrue"]))
    sys.exit(1 if count["sealed"] or count["lost"] or count["else"] or count["untrue"] else 0)


if __name__ == "__main__":
    main()

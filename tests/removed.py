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
import shutil
import subprocess
import sys
import tempfile

import lives

HERE = os.path.dirname(os.path.abspath(__file__))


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


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    for name in ("bin", "currents", "old", "workdir", "keep"):
        ap.add_argument("--" + name, type=os.path.abspath, required=name in ("bin", "currents"))
    ap.add_argument("--version", default="0.5.8", help="the older release in --old DIR")
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--only", default="", help="only the stories whose name has these words in it")
    a = ap.parse_args()
    with open(a.bin, "rb") as f:
        if os.name == "nt" or b"TEST_CLOCK" not in f.read():
            return print("only the clock of a debug build can be moved, on macOS and Linux")
    root = tempfile.mkdtemp(prefix="removed-")
    a.shim, a.patience, a.longest = None, 330, 900  # a post may wait 300 s for its date
    if sys.platform == "linux" and shutil.which("cc"):
        a.shim = os.path.join(root, "lives.so")
        subprocess.run(["cc", "-shared", "-fPIC", "-O1", "-o", a.shim, os.path.join(HERE, "lives.c"), "-ldl"], check=True)
    times = {"2 minutes": 120_000, "20 minutes": 1_200_000, "15 days": 15 * 86_400_000}
    cases = [dict(ahead=t, restart=r) for t, r in itertools.product(times, (False, True))]
    cases += [dict(ahead=t, restart=True, added=True) for t in times]
    cases += [dict(ahead=t, restart=True, then=x) for t in ("2 minutes", "20 minutes") for x in ("again", "fig", "moss")]
    cases += [dict(ahead="2 minutes", restart=False, then="moss")]  # what moss wrote before the new key may still wait for its date
    cases += [dict(ahead=t, restart=False, alone=True) for t in times]
    if a.old and a.shim:
        cases += [dict(ahead=t, restart=True, **{side: a.version}) for t in times for side in ("member", "creator")]
    def name(c):
        return "ahead %s%s%s%s%s%s" % (
            c["ahead"], ", nobody removed" if c.get("alone") else "", ", fig added later" if c.get("added") else "", ", restarted" if c["restart"] else "",
            ", then " + {"again": "removed again", "fig": "a new key for fig", "moss": "a new key for moss"}[c["then"]] if c.get("then") else "",
            "".join(", the %s's node is %s" % (k, c[k]) for k in ("creator", "member") if c.get(k)))
    cases = [c for c in cases if a.only in name(c)]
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

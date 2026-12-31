"""Somebody is added to a current days after an ordinary rotation of whoever made it: do they know the current?

    python tests/added_later.py --bin DEBUG-NODE --currents clients/currents.py

moss makes a current with fig and dana, writes in it and takes fig out. Then moss gets a new key by an ordinary rotation (no gap, all computers on).
The days go by one at a time, with a sync in each. Then fern's computer
comes into the network, and moss or dana adds fern. fern has to know the current, who is in it, and what moss wrote there before."""
import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile

import after_absence
import lives
import suite_end

HERE = os.path.dirname(os.path.abspath(__file__))
DAY = 86_400_000
# With two new keys the first one after the making ended 15 days ago, or both did.
CASES = ("no new key", "the first day after a new key", "15 days after a new key", "15 days after the first of two new keys", "both 15 days and more ago",
         "15 days after a new key, dana adds, then moss once more", "15 days after a new key, moss has 0.5.20")


def story(name):
    by = lambda kind, who, **m: dict(do=kind, who=who, current=1, **m)  # noqa: E731
    wait, calm = lambda secs: dict(do="wait", secs=secs), dict(do="calm", brief=True)  # noqa: E731
    look = dict(do="members", names=["moss", "dana", "fern"], current=1)
    post = by("post", "moss", via="api", call=None, file=False)
    go = lambda days: [x for _ in range(days) for x in (dict(do="time", ms=DAY), wait(9))]  # noqa: E731
    key, hold = [dict(do="rotate", who="moss"), wait(3)], [dict(do="held", current=1)]
    steps = [dict(do="new", who="moss", name="party", members=["fig", "dana"], via="api", open=False), calm, post, calm, by("out", "moss", names=["fig"], via="command"), calm]
    steps += [] if name == "no new key" else key
    steps += [post, calm] + go(0 if "first day" in name or name == "no new key" else 15)
    if "two" in name or "both" in name:
        steps += [dict(do="next key", who="moss"), wait(3), post] + go(2 if "two" in name else 15)
    steps += [dict(do="come", who="fern"), wait(12)] + hold + [by("add", "dana" if "dana adds" in name else "moss", names=["fern"], via="command"), wait(20), look]
    steps += [by("ask", "moss", words=["current", "add", "CURRENT", "@fern"]), wait(20)] if "dana adds" in name else [wait(70)]
    steps += [look] + hold
    names, by_ = ("moss", "fig", "dana", "fern"), (None, 0, 0, 0)
    hosts = [{"name": n, "agents": [n], "sessions": [], "by": b, "full": True, "version": after_absence.OLD if n == "moss" and "moss has" in name else None, "late": n == "fern"} for n, b in zip(names, by_)]
    made = next(i for i, x in enumerate(steps, 1) if x["do"] == "new")
    steps = [dict(x, current=made) if "current" in x else x for x in steps]
    return {"seed": 0, "hosts": hosts, "wakers": [], "clocks": True, "gone": None, "steps": [dict(x, id=i, round=i) for i, x in enumerate(steps, 1)]}


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    for name in ("bin", "currents", "old", "workdir", "keep"):
        ap.add_argument("--" + name, type=os.path.abspath, required=name in ("bin", "currents"))
    a = ap.parse_args()
    root = tempfile.mkdtemp(prefix="later-")
    a.jobs, a.shim, a.patience, a.longest = 8, None, 20, 1500
    if sys.platform == "linux" and shutil.which("cc"):
        a.shim = os.path.join(root, "lives.so")
        subprocess.run(["cc", "-shared", "-fPIC", "-O1", "-o", a.shim, os.path.join(HERE, "lives.c"), "-ldl"], check=True)
    bad = 0
    try:
        a.old = a.old or after_absence.published(os.path.join(root, "old"))
        for name, r in zip(CASES, lives.pool_of(a, [dict(story(n), plant="later-%d" % i) for i, n in enumerate(CASES)], root)):
            told = [line[7:].strip() for line in r["told"]]
            looks = {}
            for i, n, who in re.findall(r"^members #(\d+) for (\w+): (.*)", "\n".join(told), re.M):
                looks.setdefault(int(i), {})[n] = who
            at = [looks[i] for i in sorted(looks)]
            good = len(at) == 2 and set(at[1].values()) == {"dana, fern, moss"}
            # moss's two letters from before the add, open at fern's in the end.
            there = [t for t in told if t.startswith("HELD") and " fern: " in t]
            good = good and bool(there) and len(re.findall(r"\bpost open\b", there[-1])) >= 2 and not re.search(r"\b(event|post) (SEALED|NOT HERE)", there[-1])
            good = good and not r["falls"]  # nothing that the judge of lives.py finds is as it should be here
            bad += not good
            print("%s %s" % ("PASS" if good else "FAIL", name), flush=True)
            for t in ["first: %s" % (at[0] if at else "-"), "in the end: %s" % (at[1] if len(at) > 1 else "-")] + \
                    [t for t in told if t.startswith(("COME", "HELD", "KEL", "LOG", "ASK", "SEALED")) or "$ current " in t or "not all of it" in t] + ["%s: %s" % tuple(f) for f in r["falls"]]:
                print("       " + t[:1100], flush=True)
    finally:
        shutil.rmtree(root, ignore_errors=True)
    print("%d plays, %d wrong" % (len(CASES), bad), flush=True)
    suite_end.reached()
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()

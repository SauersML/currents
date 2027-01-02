#!/usr/bin/env python3
"""An agent withdraws its consent to the view of a node's owners, and at that moment a node ends, or finds no room, at each single write to its store
in turn. Once the node runs again and has room, the withdrawal counts wherever its letter is. Linux only: tests/store_gap.c stands between node and disk.

  python3 tests/consent_gap.py --bin target/debug/currents-node [--old-bin NODE [--mixed a|b]] [--clock] [--passes N [--until WRONG]] [--workdir DIR]

ivy lives on node a, wren on node b. Played for b, which gets the letter, and for a, where it is written. The writes are gone through from the first
until the withdrawal goes through untouched. With --old-bin both nodes are that release at first. What it leaves wrong is counted, not a red, and then
--bin starts from one of those homes and has to put it right. With --mixed only that node is the older release, and ivy says yes and no once.
With --clock the computers' clocks are apart instead (a debug build only): ivy's yes is dated ahead, and its no comes when the clock is right again.
With --passes only the end of the node that gets the letter is played, so many times over: where the writes fall shifts from one to the next. With
--until it is enough once so many writes were wrong, and that is no red: for a build without the mend.
"""
import argparse
import json
import os
import shutil
import subprocess
import sys
import time

from two_nodes import Network, check, not_played, report, req, run, wait_for, work_directory

HERE = os.path.dirname(os.path.abspath(__file__))
MOST = 90   # writes; a withdrawal takes far fewer


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True, type=os.path.abspath)
    ap.add_argument("--old-bin", type=os.path.abspath)
    ap.add_argument("--mixed", choices=("a", "b"))
    ap.add_argument("--clock", action="store_true")
    ap.add_argument("--passes", type=int)
    ap.add_argument("--until", type=int)
    ap.add_argument("--workdir")
    a = ap.parse_args()
    work = work_directory(a.workdir)
    if not sys.platform.startswith("linux") or not shutil.which("cc"):
        not_played("it needs Linux and a C compiler", work)
    shim = os.path.join(work, "store_gap.so")
    subprocess.run(["cc", "-shared", "-fPIC", "-O1", "-Wall", "-o", shim, os.path.join(HERE, "store_gap.c"), "-ldl"], check=True)
    first = a.old_bin if a.old_bin and not a.mixed else a.bin
    print("played with %s" % run(first, "--version"), flush=True)
    net = Network(first, work, {"a": ["ivy"], "b": ["wren"]}, 1)
    gap = {h: os.path.join(work, "gap-" + h) for h in "ab"}
    off = {"a": 0, "b": 0}   # how many seconds each node's clock is ahead
    for h, who in (("a", "ivy"), ("b", "wren")):
        net.agent(h, who)
        net.nodes[h].env = {"LD_PRELOAD": shim, "STORE_GAP": gap[h]}
    if a.mixed:
        net.nodes[a.mixed].bin = a.old_bin
        print("node %s is %s" % (a.mixed, run(a.old_bin, "--version")), flush=True)
    if a.clock:
        with open(a.bin, "rb") as f:
            if b"TEST_CLOCK" not in f.read():
                not_played("only a debug build's clock can be moved", work)
        for h in "ab":
            net.nodes[h].env["CURRENTS_TEST_CLOCK"] = os.path.join(work, "clock-" + h)

    def clock(h, secs):
        off[h] = secs
        with open(os.path.join(work, "clock-" + h + ".new"), "w") as f:
            f.write(str(int(secs * 1000)))
        os.replace(os.path.join(work, "clock-" + h + ".new"), os.path.join(work, "clock-" + h))

    def token(h):
        # By the clock of the computer it is for.
        real = time.time
        time.time = lambda: real() + off[h]
        try:
            return net.token(h)
        finally:
            time.time = real

    def says(h):
        """Whether ivy consents, as node H has it; None if it doesn't answer or has heard nothing."""
        try:
            st, r = req("GET", net.api[h], "/api/ui-consent", token(h))
        except OSError:
            return None
        return next((c["consent"] for c in r["consents"] if c["name"] == "ivy"), None) if st == 200 else None

    def say(yes):
        try:
            st, r = req("POST", net.api["a"], "/api/ui-consent", token("a"), {"consent": yes}, timeout=20)
            return "%s %s" % (st, r.get("note", "") if st == 200 else str(r)[:260])
        except OSError as e:
            return "no answer: %s" % e

    def letters(h):
        """The consent letters in the store of H, oldest first, each as its yes or no."""
        p = subprocess.run([net.nodes[h].bin, "query", os.path.join(work, h + ".json"),
                            "SELECT json_extract(meta, '$.ui_consent') FROM messages WHERE kind = 'consent' AND mode != 'dup' ORDER BY ts"], capture_output=True, text=True, timeout=60)
        assert p.returncode == 0, p.stderr[-400:]
        return [bool(json.loads(x)[0]) for x in p.stdout.splitlines() if x.strip()]

    def ended(h):
        return net.nodes[h].proc.poll() is not None

    def both(yes, secs=60):
        return wait_for(lambda: says("a") is yes and says("b") is yes, timeout=secs, every=.25)[0]

    def one(h, how, n):
        """ivy withdraws while the Nth write of node H is the last, or finds no room. Returns what came of it."""
        for _ in range(5):   # a yes that is newer than all before
            said = say(True)
            if both(True, 20):
                break
        else:
            raise SystemExit("the yes did not get through: %s, a %s, b %s" % (said, says("a"), says("b")))
        with open(gap[h] + ".new", "w") as f:
            f.write("%s %d" % (how, n))
        seen = gap[h] + ".seen"
        if os.path.exists(seen):
            os.unlink(seen)
        os.replace(gap[h] + ".new", gap[h])
        said = say(False)
        wait_for(lambda: ended(h) or says(h) is False, timeout=8 if how == "kill" else 5, every=.1)
        hit = ended(h)
        count = int(open(seen).read() or 0) if os.path.exists(seen) else 0
        hit = hit or how == "full" and count >= n
        os.unlink(gap[h])
        if ended(h) and not net.nodes[h].start():
            raise SystemExit("node %s doesn't start again after %s %d" % (h, how, n))
        here, known = [], None
        for _ in range(16):   # until it stays as it is: with its letter here the withdrawal counts
            here, known = letters(h), says(h)
            if here and not here[-1] and known is False:
                break
            time.sleep(1)
        got = bool(here) and not here[-1]
        return hit, got, known, said

    def sweep(h, how):
        wrong = []
        for n in range(1, MOST):
            hit, got, known, said = one(h, how, n)
            bad = got and known is not False
            if bad:
                wrong.append(n)
            lost = not got and said.startswith("200")
            print("  %s %s %d: %s; the letter is %s, ivy's consent there: %s; ivy was told: %s%s" % (h, how, n, "hit" if hit else "not reached", "there" if got else "not there", known, said,
                  "  WRONG" if bad else "  LOST" if lost else ""), flush=True)
            if lost:
                wrong.append(n)
            if not hit:
                return n, wrong
        raise SystemExit("no end after %d writes" % MOST)

    def clocks():
        check("before all: a no counts on both", say(False).startswith("200") and both(False, 30), (says("a"), says("b")))
        # Two hours ahead: no letter can be dated after it.
        clock("a", 7200)
        check("ivy's yes, said two hours ahead, counts where ivy lives", say(True).startswith("200") and says("a") is True)
        clock("a", 0)
        told = say(False)
        check("ivy's no counts there at once", told.startswith("200") and says("a") is False, told)
        check("ivy hears that other nodes will take that yes, and when", "say no once more after" in told, told)
        check("the letter of the no is on both", wait_for(lambda: letters("b")[-1:] == [False] and len(letters("b")) == len(letters("a")) - 1, timeout=60)[0], (letters("a"), letters("b")))
        check("and it is no on the other node", says("b") is False)
        check("a yes waits for that time", say(True).startswith("409") and says("a") is False)
        net.nodes["a"].stop()
        check("the node starts again", net.nodes["a"].start())
        check("and it is still no there", says("a") is False)
        for h in "ab":   # the time of that yes has come
            clock(h, 7260)
        came = wait_for(lambda: len(letters("b")) == len(letters("a")), timeout=180, every=1)[0]
        check("the yes reaches the other node when its time has come", came, (letters("a"), letters("b")))
        check("what counts then: no where ivy lives, yes on the other node", wait_for(lambda: says("b") is True, timeout=20)[0] and says("a") is False, (says("a"), says("b")))
        check("a second no counts on both", say(False).startswith("200") and both(False, 60), (says("a"), says("b")))
        # Just under ten minutes ahead, and the other clock is half a minute behind: the no is put off there, and then taken. (The yes
        # stays on its own node until its time has come.)
        base = 7260
        clock("b", base - 30)
        clock("a", base + 590)
        check("ivy's yes, said 590 s ahead", say(True).startswith("200") and says("a") is True)
        clock("a", base)
        told = say(False)
        check("ivy's no counts there at once, and nothing has to be said again", told.strip() == "200" and says("a") is False, told)
        n = len(letters("a"))
        check("the other node doesn't take the no yet", len(letters("b")) == n - 2, (letters("a"), letters("b")))
        check("then it does", wait_for(lambda: len(letters("b")) >= n - 1 and not letters("b")[-1], timeout=180, every=1)[0], (letters("a"), letters("b")))
        check("and the no counts there", wait_for(lambda: says("b") is False, timeout=10)[0], says("b"))

    try:
        net.start()
        check("ivy's yes is known on both", wait_for(lambda: say(True) and both(True, 5), timeout=60, every=1)[0])
        if a.clock:
            clocks()
            return report(work)
        if a.passes:
            wrong = writes = done = 0
            while done < a.passes and not (a.until and wrong >= a.until):
                n, bad = sweep("b", "kill")
                done, writes, wrong = done + 1, writes + n - 1, wrong + len(bad)
                print("PASS NUMBER %d: %d writes, wrong at %s" % (done, n - 1, bad or "none"), flush=True)
            print("PASSES %d, %d writes hit, %d wrong" % (done, writes, wrong), flush=True)
            check("writes were hit in each pass", writes > done)
            if not a.until:
                check("no withdrawal is there without counting", not wrong, wrong)
            return report(work)
        if a.mixed:
            told_no = say(False)
            check("ivy's no counts on both", both(False, 60), (told_no, says("a"), says("b")))
            return report(work)
        if not a.old_bin:
            for yes in (False, True, False, True, False):
                check("said at once after the one before, it counts on both: %s" % ("yes" if yes else "no"), say(yes).startswith("200") and both(yes, 20), (says("a"), says("b")))
            check("each is a letter of its own on both", all(letters(h)[-5:] == [False, True, False, True, False] for h in "ab"), (letters("a"), letters("b")))
        found = {}
        for h in "ba":
            for how in ("kill", "full"):
                n, wrong = sweep(h, how)
                found[h, how] = wrong
                what = "%s, %s at each of %d writes: wrong at %s" % ("the node that gets the letter" if h == "b" else "the node it is written on",
                                                                      "ended" if how == "kill" else "no room from", n - 1, wrong or "none")
                print("FOUND " + what, flush=True)
                if a.old_bin and n == 1:
                    net.stop()
                    not_played("no write of this release could be reached", work)
                check("writes were hit: %s %s" % (h, how), n > 1)
                if not a.old_bin:
                    check(what, not wrong)
        if a.old_bin:
            for h in "ba":
                n = next(iter(found[h, "kill"]), None)
                if n is None:
                    print("NOT PLAYED: no home of %s to put right, as this release went wrong there at no end" % h, flush=True)
                    continue
                for _ in range(8):
                    hit, got, known, said = one(h, "kill", n)
                    if got and known is True:
                        break
                check("%s: wrong again at write %d of the older release" % (h, n), got and known is True, (hit, got, known))
                node = net.nodes[h]
                node.stop()
                node.bin = a.bin
                check("%s: this build starts from that home" % h, node.start())
                check("%s: and the withdrawal counts" % h, wait_for(lambda: says(h) is False, timeout=10)[0], says(h))
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

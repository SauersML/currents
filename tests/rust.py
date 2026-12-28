#!/usr/bin/env python3
"""The Rust tests of the workspace, all of them or one part of several, each part on a machine of its own.

  python3 tests/rust.py [--target TARGET] [--part K/N] [--passed FILE] [--threads N] [--times] [--list]

Builds them as `cargo test` does and asks each test program for its list. --part 1/3, 2/3 and 3/3 are all of them together: every
test goes to exactly one part, by the same reckoning on each machine. A part is right only if its programs count as many passed as it has.
The unit tests of the libraries run beside the programs of tests/, as most of their time is waiting on timers; the tests in the
documentation run in the first part. --passed notes the tests that passed and, in lines that begin with "all", every test there is;
tests/run.py --complete reads both. --times prints how long the slowest took.
"""
import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import time

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# Letters of names in one command: Windows takes 32,767 for a whole command line.
LINE = 30_000 if os.name == "nt" else 500_000

# Tests that take long, in seconds on GitHub's Windows machines: the parts take about equally long. Any other counts 2.
SECONDS = {}


def seconds(test):
    return SECONDS.get(test.split(" ", 1)[1], 2)


def programs(target):
    """The test programs, built: name -> (file, folder of its package)."""
    cmd = ["cargo", "test", "--locked", "--lib", "--bins", "--test", "*", "--no-run", "--message-format", "json-render-diagnostics"]
    out = subprocess.run(cmd + (["--target", target] if target else []), cwd=REPO, stdout=subprocess.PIPE, check=True).stdout
    found = {}
    for line in out.decode().splitlines():
        m = json.loads(line) if line.startswith("{") else {}
        if m.get("reason") == "compiler-artifact" and m["profile"]["test"] and m.get("executable"):
            folder = os.path.dirname(m["manifest_path"])
            name = "%s/%s/%s" % (os.path.basename(folder), m["target"]["kind"][0], m["target"]["name"])
            if name in found:
                sys.exit("two test programs are called %s" % name)
            found[name] = (m["executable"], folder)
    if not found:
        sys.exit("cargo built no test programs")
    return found


def tests_of(exe, folder):
    """The names of its tests, without those that are only run by hand."""
    def names(*more):
        out = subprocess.run([exe, "--list", "--format", "terse"] + list(more), cwd=folder, stdout=subprocess.PIPE, check=True).stdout.decode()
        return [x[:-len(": test")] for x in out.splitlines() if x.endswith(": test")]
    by_hand = set(names("--ignored"))
    return [n for n in names() if n not in by_hand]


def part_of(tests, k, n):
    """Part K of N: each test, longest first, goes to the part that has the least so far."""
    parts, sums = [[] for _ in range(n)], [0] * n
    for t in sorted(tests, key=lambda t: (-seconds(t), t)):
        i = sums.index(min(sums))
        parts[i].append(t)
        sums[i] += seconds(t)
    return parts[k - 1]


def commands(names):
    """The names in pieces that fit a command line."""
    pieces, size = [[]], 0
    for n in names:
        if size + len(n) + 1 > LINE:
            pieces.append([])
            size = 0
        pieces[-1].append(n)
        size += len(n) + 1
    return pieces


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--target")
    ap.add_argument("--part", default="1/1", metavar="K/N", help="only the K-th of N parts of the tests")
    ap.add_argument("--passed", metavar="FILE", help="write the names of the tests that passed here, and of all there are")
    ap.add_argument("--threads", type=int, default=0, help="tests at once in a program (as many as processors)")
    ap.add_argument("--times", action="store_true", help="print how long the slowest took")
    ap.add_argument("--list", action="store_true", help="only print which tests this part has")
    a = ap.parse_args()
    k, n = map(int, a.part.split("/"))
    if not 1 <= k <= n:
        ap.error("--part %s: K is 1 to N" % a.part)
    built = programs(a.target)
    every = ["%s %s" % (p, t) for p in sorted(built) for t in tests_of(*built[p])]
    mine = part_of(every, k, n)
    print("%d Rust tests, %d of them in part %d of %d" % (len(every), len(mine), k, n), flush=True)
    if a.list:
        print("\n".join(sorted(mine)))
        return
    passed, wrong, times, printing = set(), [], {}, threading.Lock()

    def run(what, cmd, folder, names=None):
        env = dict(os.environ)
        if names:
            env["CARGO_MANIFEST_DIR"] = folder   # as cargo does; given to cargo itself it would build everything anew
        if a.times and names:
            env["RUSTC_BOOTSTRAP"] = "1"
            cmd = cmd + ["-Z", "unstable-options", "--report-time"]
        start = time.time()
        # Into a file: a program that a test started and that goes on would hold a pipe open.
        with tempfile.TemporaryFile() as f:
            p = subprocess.run(cmd, cwd=folder, env=env, stdin=subprocess.DEVNULL, stdout=f, stderr=subprocess.STDOUT)
            f.seek(0)
            said = f.read()
        out = said.decode(errors="replace")
        # The program's own count, as other output comes in the middle of the lines about single tests.
        count = re.findall(r"^test result: ok\. (\d+) passed; 0 failed; 0 ignored;", out, re.M)
        with printing:
            sys.stdout.buffer.write(b"\n==== %s\n" % what.encode() + said)
            sys.stdout.buffer.flush()
            good = p.returncode == 0 and count and (names is None or int(count[-1]) == len(names))
            print("== %s: %s in %.0f s" % (what, "ok" if good else "FAILED (exit %d)" % p.returncode, time.time() - start), flush=True)
            if not good:
                wrong.append("%s, %s" % (what, "exit %d" % p.returncode if p.returncode else "%s of %s tests passed" % (count[-1] if count else "none", "?" if names is None else len(names))))
                return
            passed.update("%s %s" % (what, t) for t in names or [])
            for name, took in re.findall(r"test (\S+)(?: - should panic)? \.\.\. ok <([\d.]+)s>", out):
                times["%s %s" % (what, name)] = float(took)

    def one_after_the_other(kinds):
        for p in sorted(built):
            names = sorted(t.split(" ", 1)[1] for t in mine if t.split(" ", 1)[0] == p)
            if names and p.split("/")[1] in kinds:
                pieces = commands(names)
                each = -(-(a.threads or os.cpu_count() or 4) // len(pieces))
                at_once = [threading.Thread(target=run, args=(p, [built[p][0], "--exact", "--test-threads", str(each)] + piece, built[p][1], piece)) for piece in pieces]
                for t in at_once:
                    t.start()
                for t in at_once:
                    t.join()

    kinds = {p.split("/")[1] for p in built}
    lanes = [threading.Thread(target=one_after_the_other, args=(kinds - {"test"},)), threading.Thread(target=one_after_the_other, args=({"test"},))]
    if k == 1:
        doc = ["cargo", "test", "--locked", "--doc"] + (["--target", a.target] if a.target else [])
        lanes.append(threading.Thread(target=run, args=("documentation", doc, REPO)))
    for t in lanes:
        t.start()
    for t in lanes:
        t.join()
    if a.times:
        for t in sorted(times, key=lambda t: -times[t])[:60]:
            print("%7.1f s  %s" % (times[t], t))
        print("%7.1f s  all together" % sum(times.values()))
    left = [t for t in mine if t not in passed]
    if a.passed and not wrong:
        with open(a.passed, "w", encoding="utf-8") as f:
            f.write("".join("all %s\n" % t for t in every) + "".join(t + "\n" for t in sorted(passed)))
    print("\n%d of %d tests passed%s" % (len(passed), len(mine), "".join("\nFAILED: " + w for w in wrong)))
    sys.exit(1 if wrong or left else 0)


if __name__ == "__main__":
    main()

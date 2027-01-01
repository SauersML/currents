#!/usr/bin/env python3
"""What a build does with its runs on Apple Silicon (.github/apple.py), with a stand-in for GitHub: when it goes on waiting, when it is red, and
which files it takes. A run that only lacked a machine is started again; anything else that isn't green, or isn't exactly what it should be, stops it.

  python3 tests/apple_runs.py
"""
import hashlib
import io
import json
import os
import re
import sys
import tempfile
import zipfile

sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), ".github"))
import apple  # noqa: E402

COMMIT, BUILD = "c" * 40, "77"
os.environ.update(GITHUB_REPOSITORY="moss/kettle", GITHUB_RUN_ID=BUILD)
GONE = "The job was not acquired by Runner of type hosted even after multiple attempts"
failed = 0


def check(what, ok, detail=""):
    global failed
    failed += not ok
    print("%s %s%s" % ("PASS" if ok else "FAIL", what, "" if ok else "  %s" % (detail,)))


def job(end, words=(), waited=3):
    dropped = end == "dropped"
    return {"id": 5, "name": "part / mac", "conclusion": "cancelled" if dropped else end, "runner_id": 0 if dropped or end == "stopped early" else 9,
            "steps": [] if dropped else [{}], "labels": ["macos-15"], "words": [GONE] if dropped else list(words), "created_at": "2026-12-29T10:00:00Z",
            "started_at": "2026-12-29T10:%02d:00Z" % waited, "completed_at": "2026-12-29T10:15:00Z"}


class GitHub:
    """Each run is a list of looks: (try, status, the end of that try's job)."""
    def __init__(self, **runs):
        self.runs = {int(n[1:]): list(looks) for n, looks in runs.items()}
        self.more, self.ends, self.store, self.minutes, self.started, self.refuses, self.unnamed = {}, {}, {}, 0, [], 0, 0

    def ask(self, path):
        m = re.match(r"actions/runs/(\d+)$", path)
        if m:
            n = int(m[1])
            looks = self.runs[n]
            attempt, status, end = looks.pop(0) if len(looks) > 1 else looks[0]
            if status == "completed":
                self.ends[n, attempt] = end
            self.unnamed -= 1
            return json.dumps({"id": n, "path": ".github/workflows/apple.yml", "event": "workflow_dispatch", "head_sha": COMMIT, "actor": {"login": "github-actions[bot]"},
                               "display_title": "apple" if self.unnamed >= 0 else "apple %d of build %s" % (n, BUILD), "run_attempt": attempt, "status": status, "html_url": "https://example.org/%d" % n,
                               "conclusion": None if status != "completed" else "cancelled" if end == "dropped" else end, "run_started_at": "2026-12-29T10:00:00Z", **self.more}).encode()
        m = re.match(r"actions/runs/(\d+)/attempts/(\d+)/jobs", path)
        if m:
            self.last = job(self.ends.get((int(m[1]), int(m[2])), "dropped"))
            return json.dumps({"jobs": [self.last, dict(job("skipped"), name="part / node")]}).encode()
        if path.startswith("check-runs/"):
            return json.dumps([{"message": w} for w in self.last["words"]]).encode()
        m = re.match(r"actions/runs/(\d+)/artifacts\?.*name=(.+)$", path)
        if m:
            return json.dumps({"artifacts": [dict(x, id=i, name=m[2]) for i, (run, name, x, _) in self.store.items() if (run, name) == (int(m[1]), m[2])]}).encode()
        return self.store[int(re.match(r"actions/artifacts/(\d+)/zip$", path)[1])][3]

    def put(self, run, name, files, **more):
        b = io.BytesIO()
        with zipfile.ZipFile(b, "w") as z:
            for n, data in files.items():
                z.writestr(n, data)
        self.store[len(self.store) + 1] = (run, name, {"expired": False, "size_in_bytes": len(b.getvalue()), "created_at": "2026-12-29T10:30:00Z",
                                                     "digest": "sha256:" + hashlib.sha256(b.getvalue()).hexdigest(), **more}, b.getvalue())

    def start(self, n):
        """As GitHub does it: with a new try, which here gets its machine. Nothing else starts one."""
        self.started.append(n)
        if len(self.started) <= self.refuses:
            return False
        if len(self.runs[n]) == 1 and self.runs[n][0][2] == "dropped" and (n, self.runs[n][0][0]) in self.ends:
            attempt = self.runs[n][0][0] + 1
            self.runs[n] = [(attempt, "queued", ""), (attempt, "completed", "success")]
        return True

    def watch(self, *numbers):
        def sleep(secs):
            self.minutes += secs / 60
            assert self.minutes < 600, "it waits for ever"
        return apple.watch(numbers or sorted(self.runs), COMMIT, self.ask, sleep, lambda: self.minutes * 60, lambda *_: None, self.start)


def refused(f, *a):
    try:
        f(*a)
    except apple.Wrong as e:
        return str(e)
    return ""


queued, drop = (1, "queued", ""), (1, "completed", "dropped")
g = GitHub(r1=[queued, (1, "completed", "success")], r2=[queued, queued, queued, (1, "completed", "success")])
wrong, lines = g.watch()
check("two green ones: it goes on when the later one has ended", not wrong and len(lines) == 2 and g.minutes == 3, (wrong, lines, g.minutes))
check("  and says how long each waited for a machine", all("| 3 min | success |" in x for x in lines), lines)
g = GitHub(r1=[drop, drop, (2, "queued", ""), (2, "completed", "dropped"), (3, "in_progress", ""), (3, "completed", "success")])
wrong, lines = g.watch()
check("no machine twice, then one: it waits for the third try", not wrong and [x.split("|")[2].strip() for x in lines] == ["1", "2", "3"] and "no machine came" in lines[0], (wrong, lines))
g = GitHub(r1=[queued, (3, "completed", "success")])
wrong, lines = g.watch()
check("two tries that began and ended between two looks are in the summary, too", not wrong and len(lines) == 3 and sum("no machine came" in x for x in lines) == 2, (wrong, lines))
g = GitHub(r1=[(n, "completed", "dropped") for n in range(1, 9)])
wrong, _ = g.watch()
check("after 8 tries without a machine it is red, says so, and starts no ninth", len(wrong) == 1 and "no machine came in 8 asks" in wrong[0] and len(g.started) == 7, (wrong, g.started))
g = GitHub(r1=[drop], r2=[(1, "completed", "success")])
wrong, lines = g.watch()
check("no machine: the build itself starts that run again, once, and no other", not wrong and g.started == [1] and len(lines) == 3 and g.minutes <= 3, (wrong, g.started, lines))
g = GitHub(r1=[drop])
g.refuses = 3
wrong, _ = g.watch()
check("GitHub refuses at first: it asks at each look", not wrong and g.started == [1] * 4, (wrong, g.started))
g = GitHub(r1=[drop])
g.refuses = 1000
wrong, _ = g.watch()
check("it can't be started again: red after some 20 minutes", len(wrong) == 1 and "could not be started again" in wrong[0] and 20 <= g.minutes <= 25, (wrong, g.minutes))
g = GitHub(r1=[(1, "completed", "failure")], r2=[queued, queued, (1, "completed", "success")])
wrong, lines = g.watch()
check("a test that failed is red, never waited for; the other is seen to its end", len(wrong) == 1 and "failure" in wrong[0] and len(lines) == 2 and g.minutes == 2, (wrong, lines, g.minutes))
g = GitHub(r1=[(1, "completed", "cancelled")])
wrong, _ = g.watch()
check("one that somebody stopped is red, too, and stays stopped", len(wrong) == 1 and "not for want of a machine" in wrong[0] and not g.started, (wrong, g.started))
for what, more in (("of another commit", {"head_sha": "d" * 40}), ("of another workflow", {"path": ".github/workflows/walk.yml"}), ("that a person started", {"actor": {"login": "moss"}}),
                   ("of another build", {"display_title": "apple 1 of build 177"}), ("by a push", {"event": "push"})):
    g = GitHub(r1=[(1, "completed", "success")])
    g.more = more
    check("a run %s is not taken" % what, refused(g.watch))
# GitHub gives a run its title a moment after it is made. Until then it has the workflow's name (run 53218276613, asked for 2 s after its start).
g = GitHub(r1=[queued, queued, (1, "completed", "success")])
g.unnamed = 1
said = refused(g.watch)
check("a run that has no title of its own yet is looked at again", not said and g.minutes == 2, said or g.minutes)
g = GitHub(r1=[queued, (1, "completed", "success")])
g.unnamed = 2
check("  but one that has ended without one is not taken", "not of this build" in refused(g.watch))
g = GitHub(r1=[queued, queued])
g.unnamed, g.more = 2, {"head_sha": "d" * 40}
check("  nor one of another commit, at the first look", "head_sha" in refused(g.watch) and not g.minutes, g.minutes)
g = GitHub(r1=[queued, queued])
g.more = {"display_title": "apple 1 of build 177"}
check("  nor one whose title is another build's, also while it runs", "not of this build" in refused(g.watch) and not g.minutes, g.minutes)


# ---- what is taken

NODE = b"\xcf\xfa\xed\xfe the node of part 1"


def note(part, node=NODE, **more):
    return json.dumps({"commit": COMMIT, "build": BUILD, "system": "aarch64-macos", "part": part, "sha256": hashlib.sha256(node).hexdigest(), "node": "built there",
                       "image": "macos15 1", "xcode": "Xcode 1", "rustc": "rustc 1", **more})


def round_(two=NODE, again=False, **change):
    """The runs 1 and 2, and 3 where part 2 played once more. CHANGE: artifacts that are otherwise, by name with _ for -."""
    g = GitHub(**{"r%d" % n: [(1, "completed", "success")] for n in (1, 2, 3)})
    things = {(1, "currents-node-aarch64-apple-darwin"): {"currents-node": NODE, "currents-node.sha256": "x"},
              (1, "suites-passed-aarch64-macos-1"): {"aarch64-macos.part1": "names"}, (1, "apple-note-1"): {"apple1.json": note("1")},
              (2, "suites-passed-aarch64-macos-2"): {"aarch64-macos.part2": "of its own node"}, (2, "suites-passed-aarch64-macos-rust1"): {"aarch64-macos.rust1": "all a\na"},
              (2, "apple-note-2"): {"apple2.json": note("2", two)}}
    if again:
        things.update({(3, "suites-passed-aarch64-macos-2"): {"aarch64-macos.part2": "of part 1's node"}, (3, "apple-note-2"): {"apple2.json": note("2")}})
    for (run, name), files in things.items():
        c = change.get(name.replace("-", "_"), {})
        g.put(run, name, c.get("files", files), **c.get("more", {}))
        if c.get("twice"):
            g.put(run, name, files)
    return g


def take(g, again=0):
    with tempfile.TemporaryDirectory() as d:
        apple.take(d, 1, 2, again, COMMIT, g.ask)
        out = {}
        for folder, _, files in os.walk(d):
            for f in files:
                with open(os.path.join(folder, f), "rb") as x:
                    out[os.path.relpath(os.path.join(folder, f), d).replace(os.sep, "/")] = x.read()
        return out


got = take(round_())
check("the node, the three lists and both notes are taken, and nothing else", sorted(got) == ["node/currents-node", "node/currents-node.sha256", "notes/apple1.json", "notes/apple2.json",
      "passed/aarch64-macos.part1", "passed/aarch64-macos.part2", "passed/aarch64-macos.rust1"] and got["node/currents-node"] == NODE, sorted(got))
other = round_(two=b"other bytes")
one, two = apple.sums(1, 2, COMMIT, other.ask)
check("two builds that differ are seen", one != two and len(set(apple.sums(1, 2, COMMIT, round_().ask))) == 1, (one, two))
check("  and part 2 with a node of its own is not taken", "sha256" in refused(take, other), refused(take, other))
got = take(round_(two=b"other bytes", again=True), 3)
check("  but with the node of part 1 it is: the suites of that run, the Rust tests of the first", got["passed/aarch64-macos.part2"] == b"of part 1's node" and got["passed/aarch64-macos.rust1"] == b"all a\na", got)
late = round_()   # try 1 stored its node before its suites failed; GitHub keeps that beside the one of the last try
late.put(1, "currents-node-aarch64-apple-darwin", {"currents-node": b"of try 1", "currents-node.sha256": "x"}, created_at="2026-12-29T09:00:00Z")
try:
    got = take(late)["node/currents-node"]
except apple.Wrong as e:
    got = e
check("a file of an earlier try beside it: the one of the last try is taken", got == NODE, got)
for what, change in (("a file too many", {"suites_passed_aarch64_macos_1": {"files": {"aarch64-macos.part1": "a", "x86_64-linux.part1": "b"}}}),
                     ("a file of another system", {"suites_passed_aarch64_macos_1": {"files": {"x86_64-linux.part1": "b"}}}),
                     ("a file that leads elsewhere", {"apple_note_1": {"files": {"../apple1.json": note("1")}}}),
                     ("an artifact that is there twice", {"apple_note_2": {"twice": True}}),
                     ("one from an earlier try", {"currents_node_aarch64_apple_darwin": {"more": {"created_at": "2026-12-29T09:00:00Z"}}}),
                     ("one that isn't what was stored", {"currents_node_aarch64_apple_darwin": {"more": {"digest": "sha256:0"}}}),
                     ("one that is no longer there", {"currents_node_aarch64_apple_darwin": {"more": {"expired": True}}}),
                     ("a node that isn't the one of the notes", {"currents_node_aarch64_apple_darwin": {"files": {"currents-node": b"swapped", "currents-node.sha256": "x"}}}),
                     ("a note of another build", {"apple_note_2": {"files": {"apple2.json": note("2", build="78")}}}),
                     ("a note of another commit", {"apple_note_1": {"files": {"apple1.json": note("1", commit="d" * 40)}}}),
                     ("the note of the other part", {"apple_note_2": {"files": {"apple2.json": note("1")}}})):
    check("not taken: " + what, refused(take, round_(**change)))
red = round_()
red.runs[2] = [(1, "completed", "failure")]
with tempfile.TemporaryDirectory() as d:
    was = os.getcwd()
    os.chdir(d)
    with open("node", "wb") as f:
        f.write(NODE)
    os.environ.update(COMMIT=COMMIT, BUILD=BUILD, SHA256=hashlib.sha256(NODE).hexdigest())
    apple.note("1", "node", "")
    check("the note of the node from before the suites", os.path.exists("apple1.json"))
    os.remove("apple1.json")
    for what, sha in (("another node than before the suites", hashlib.sha256(b"x").hexdigest()), ("no sum from before the suites", "")):
        os.environ["SHA256"] = sha
        check("no note: %s" % what, refused(apple.note, "1", "node", "") and not os.path.exists("apple1.json"))
    os.chdir(was)
check("not taken: a run that isn't green", "not green" in refused(take, red))
print("%d failed" % failed)
sys.exit(1 if failed else 0)

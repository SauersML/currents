#!/usr/bin/env python3
"""The Apple Silicon part of a build. Each of its jobs is a run of its own (apple.yml), so that one for which GitHub had no machine is
started again at once, and not only when the whole build is over. The build watches them, starts them again itself, and takes over what they
made. (again.yml can't: what a job's own token has begun starts no workflow when it ends.)

  python3 .github/apple.py note PART NODE [--of RUN]          in such a run: what was played there, and where
  python3 .github/apple.py watch RUN ...                      in the build: waits until these runs have ended green, and starts one again that got no machine
  python3 .github/apple.py sums ONE TWO                       whether both parts built the same bytes
  python3 .github/apple.py take DIR ONE TWO [AGAIN]           the node, the lists of what passed, and the notes of both parts
  python3 .github/apple.py check NOTES NODE                   whether both notes are of this build and of this very node

Part 1 builds the node that is published and plays half of the suites with it; part 2 builds it, too, and plays the other half. If the two
nodes aren't the same bytes, part 2 plays its half once more with the node of part 1 (AGAIN): every suite has then played what is published.

RUN is the number of a run, as the call that started it gave it. Nothing that comes from such a run is ever run here: it is read, and compared.
"""
import datetime
import hashlib
import io
import json
import os
import subprocess
import sys
import time
import zipfile

from again import verdict

SYSTEM, TARGET = "aarch64-macos", "aarch64-apple-darwin"
ASKS = 8            # each takes GitHub up to a quarter of an hour
EVERY = 60          # seconds; the calls of one repository are counted
STARTED_AGAIN = 20 * 60   # how long GitHub may refuse to start one again
LARGEST = 200 << 20


class Wrong(Exception):
    pass


def api(path):
    """What GitHub says at PATH of this repository. It may fail for a while."""
    until = time.monotonic() + 600
    while True:
        p = subprocess.run(["gh", "api", "repos/%s/%s" % (os.environ["GITHUB_REPOSITORY"], path)], stdout=subprocess.PIPE)
        if not p.returncode:
            return p.stdout
        if time.monotonic() > until:
            raise Wrong("GitHub has not answered for 10 minutes: %s" % path)
        time.sleep(30)


def start_again(run):
    """Asks GitHub for a machine once more. It refuses for a moment after a run has ended, and if somebody was faster."""
    return not subprocess.run(["gh", "api", "--method", "POST", "repos/%s/actions/runs/%d/rerun-failed-jobs" % (os.environ["GITHUB_REPOSITORY"], run)],
                              stdout=subprocess.DEVNULL).returncode


def when(text):
    return datetime.datetime.strptime(text, "%Y-%m-%dT%H:%M:%SZ")


def ours(run, commit):
    """RUN, if it is one that this build may have started. GitHub gives a run its title a moment after it is made; until then it has the
    workflow's name. So one that hasn't ended may still have that: `watch` looks at it again, and nothing is taken of a run that hasn't ended."""
    for what, right in (("path", ".github/workflows/apple.yml"), ("event", "workflow_dispatch"), ("head_sha", commit)):
        if run[what].split("@")[0] != right:
            raise Wrong("run %d: %s is %s, not %s" % (run["id"], what, run[what], right))
    named = run["display_title"].endswith(" of build " + os.environ["GITHUB_RUN_ID"]) or run["display_title"] == "apple" and run["status"] != "completed"
    if run["actor"]["login"] != "github-actions[bot]" or not named:
        raise Wrong("run %d is not of this build: %s, by %s" % (run["id"], run["display_title"], run["actor"]["login"]))
    return run


def jobs_of(run, attempt, ask=api):
    return json.loads(ask("actions/runs/%d/attempts/%d/jobs?per_page=100" % (run, attempt)))["jobs"]


def told(run, attempt, ask=api):
    """(whether nothing but a machine was missing, why not, a line on this try)."""
    jobs = [j for j in jobs_of(run["id"], attempt, ask) if j["conclusion"] != "skipped"]
    names, why = verdict(jobs, lambda j: [x["message"] for x in json.loads(ask("check-runs/%d/annotations" % j["id"]))])
    lines = []
    for j in jobs:
        waited = (when(j["started_at"] if j["runner_id"] else j["completed_at"]) - when(j["created_at"])).total_seconds() / 60
        lines.append("| %s | %d | %s | %d min | %s |" % (run["display_title"], attempt, ", ".join(j["labels"]), round(waited),
                                                      "no machine came" if j["name"] in names else j["conclusion"]))
    return bool(names), why, lines


def watch(numbers, commit, ask=api, sleep=time.sleep, clock=time.monotonic, say=print, start=start_again):
    """Until all runs NUMBERS have ended. One that got no machine is started again. (what is wrong, the lines of the summary)."""
    wrong, lines, seen, missing = [], [], dict.fromkeys(numbers, 0), {}   # the last try looked at; since when a new one is awaited
    left = list(numbers)
    while left:
        for n in list(left):
            run = ours(json.loads(ask("actions/runs/%d" % n)), commit)
            attempt = run["run_attempt"]
            if run["status"] != "completed":
                missing.pop(n, None)
                continue
            if seen[n] != attempt:
                for one in range(seen[n] + 1, attempt + 1):   # more than one, if a try began and ended between two looks
                    dropped, why, more = told(run, one, ask)
                    lines += more
                seen[n] = attempt
                say("%s, try %d: %s" % (run["display_title"], attempt, "no machine came" if dropped else run["conclusion"]))
                if run["conclusion"] == "success":
                    left.remove(n)
                elif not dropped:
                    wrong.append("%s: %s: %s" % (run["display_title"], why, run["html_url"]))
                    left.remove(n)
                elif attempt >= ASKS:
                    wrong.append("%s: no machine came in %d asks" % (run["display_title"], attempt))
                    left.remove(n)
                else:
                    missing[n] = clock()
                    start(n)
            elif clock() - missing[n] > STARTED_AGAIN:
                wrong.append("%s: no machine came, and it could not be started again: %s" % (run["display_title"], run["html_url"]))
                left.remove(n)
            else:
                start(n)
        if left:
            sleep(EVERY)
    return wrong, lines


def files_of(run, name, names, ask=api):
    """What the artifact NAME of the green run RUN has: exactly the files NAMES, as bytes."""
    if run["status"] != "completed" or run["conclusion"] != "success":
        raise Wrong("run %d is not green" % run["id"])
    there = [x for x in json.loads(ask("actions/runs/%d/artifacts?per_page=100&name=%s" % (run["id"], name)))["artifacts"] if x["name"] == name]
    there = [x for x in there if when(x["created_at"]) >= when(run["run_started_at"])]   # GitHub keeps those of earlier tries under the same name
    if len(there) != 1:
        raise Wrong("run %d has %d artifacts called %s from its last try" % (run["id"], len(there), name))
    it = there[0]
    if it["expired"] or it["size_in_bytes"] > LARGEST:
        raise Wrong("%s of run %d is no longer there, or too large" % (name, run["id"]))
    packed = ask("actions/artifacts/%d/zip" % it["id"])
    if it["digest"] != "sha256:" + hashlib.sha256(packed).hexdigest():
        raise Wrong("%s of run %d is not what was stored" % (name, run["id"]))
    with zipfile.ZipFile(io.BytesIO(packed)) as z:
        if sorted(z.namelist()) != sorted(names):
            raise Wrong("%s of run %d has %s, not %s" % (name, run["id"], z.namelist(), names))
        if sum(i.file_size for i in z.infolist()) > LARGEST:
            raise Wrong("%s of run %d is too large" % (name, run["id"]))
        return {n: z.read(n) for n in names}


def wrong_with(notes, commit, build, node):
    """What the notes of part 1 and part 2 say other than that both played the bytes NODE for this build. None: nothing."""
    sha = hashlib.sha256(node).hexdigest()
    for part, note in zip("12", notes):
        for what, right in (("commit", commit), ("build", str(build)), ("system", SYSTEM), ("part", part), ("sha256", sha)):
            if note.get(what) != right:
                return "part %s: %s is %r, not %r" % (part, what, note.get(what), right)
    return None


def take(to, one, two, again, commit, ask=api):
    """Writes the files into TO and returns the notes."""
    run1, run2 = (ours(json.loads(ask("actions/runs/%d" % n)), commit) for n in (one, two))
    last = ours(json.loads(ask("actions/runs/%d" % again)), commit) if again else run2
    node = files_of(run1, "currents-node-" + TARGET, ["currents-node", "currents-node.sha256"], ask)
    out = {"node/" + n: b for n, b in node.items()}
    for run, artifact, name in ((run1, "suites-passed-%s-1" % SYSTEM, SYSTEM + ".part1"), (last, "suites-passed-%s-2" % SYSTEM, SYSTEM + ".part2"),
                                (run2, "suites-passed-%s-rust1" % SYSTEM, SYSTEM + ".rust1")):
        out["passed/" + name] = files_of(run, artifact, [name], ask)[name]
    notes = []
    for part, run in (("1", run1), ("2", last)):
        name = "apple%s.json" % part
        out["notes/" + name] = files_of(run, "apple-note-" + part, [name], ask)[name]
        notes.append(json.loads(out["notes/" + name].decode("utf-8")))
    wrong = wrong_with(notes, commit, os.environ["GITHUB_RUN_ID"], node["currents-node"])
    if wrong:
        raise Wrong(wrong)
    for name, data in out.items():
        os.makedirs(os.path.dirname(os.path.join(to, name)), exist_ok=True)
        with open(os.path.join(to, name), "xb") as f:
            f.write(data)
    return notes


def sums(one, two, commit, ask=api):
    """The SHA-256 of the node that each part has built and played."""
    out = []
    for part, n in (("1", one), ("2", two)):
        run, name = ours(json.loads(ask("actions/runs/%d" % n)), commit), "apple%s.json" % part
        out.append(json.loads(files_of(run, "apple-note-" + part, [name], ask)[name].decode("utf-8"))["sha256"])
    return out


def said(*command):
    try:
        return " ".join(subprocess.run(command, stdout=subprocess.PIPE, encoding="utf-8").stdout.split())
    except OSError:
        return ""


def note(part, node, of):
    with open(node, "rb") as f:
        sha = hashlib.sha256(f.read()).hexdigest()
    if sha != os.environ["SHA256"]:
        raise Wrong("the node is not the one from before the suites: %s, not %s" % (sha, os.environ["SHA256"]))
    with open("apple%s.json" % part, "w", encoding="utf-8") as f:
        json.dump({"commit": os.environ["COMMIT"], "build": os.environ["BUILD"], "system": SYSTEM, "part": part, "sha256": sha,
                   "node": "the one of run %s" % of if of else "built there",
                   "image": "%s %s" % (os.environ.get("ImageOS"), os.environ.get("ImageVersion")), "xcode": said("xcodebuild", "-version"), "rustc": said("rustc", "--version"),
                   **({"rust tests": "built there, not the published program"} if part == "2" and not of else {})}, f, indent=1)


def summary(text):
    print(text, flush=True)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as f:
            f.write(text + "\n")


def output(name, value):
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as f:
        f.write("%s=%s\n" % (name, value))


def main():
    what, more = sys.argv[1] if len(sys.argv) > 1 else "", [x for x in sys.argv[2:] if x]
    commit = os.environ.get("GITHUB_SHA", "")
    if what == "note":
        return note(more[0], more[1], more[3] if more[2:3] == ["--of"] and len(more) > 3 else "")
    if what == "watch":
        wrong, lines = watch([int(x) for x in more], commit)
        summary("\n".join(["| Run | Ask | Machine | Waited | |", "|---|---|---|---|---|"] + lines))
        if wrong:
            raise Wrong("; ".join(wrong))
        return
    if what == "sums":
        one, two = sums(int(more[0]), int(more[1]), commit)
        output("node", one)
        output("differ", "true" if one != two else "false")
        return summary("Both parts built the same bytes: %s" % one if one == two else
                       "The two parts built different bytes (%s and %s). Part 2 plays its suites once more, with the node of part 1, which is the one that is published." % (one, two))
    if what == "take":
        notes = take(more[0], *(int(x) for x in more[1:3]), int(more[3]) if len(more) > 3 else 0, commit)
        output("node", notes[0]["sha256"])   # for pack: of the file that was taken, as the notes were compared with it
        return summary("\n".join("- part %s: node %s, %s; %s; %s; %s" % (n["part"], n["sha256"][:12], n["node"], n["image"], n["xcode"], n["rustc"]) for n in notes))
    if what == "check":
        notes = []
        for part in "12":
            with open(os.path.join(more[0], "apple%s.json" % part), encoding="utf-8") as f:
                notes.append(json.load(f))
        with open(more[1], "rb") as f:
            wrong = wrong_with(notes, commit, os.environ["GITHUB_RUN_ID"], f.read())
        if wrong:
            raise Wrong(wrong)
        return print("both parts played this very node, for this build")
    sys.exit(__doc__)


if __name__ == "__main__":
    try:
        main()
    except Wrong as e:
        sys.exit("apple: %s" % e)

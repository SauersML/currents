#!/usr/bin/env python3
"""Which earlier run spares a night its build (.github/built_already.py): only one that was green on all systems.

  python3 tests/built_already.py
"""
import os
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), ".github"))
from built_already import shows_it  # noqa: E402

ALL = ["aarch64-macos", "x86_64-macos", "x86_64-linux", "aarch64-linux", "x86_64-windows.exe"]
failed = 0


def run(event, branch="some", at=7):
    return {"id": at, "event": event, "head_branch": branch}


def jobs(systems, **ends):
    return [{"name": s + " / " + part, "conclusion": ends.get(part, "success")} for s in systems for part in ("node", "suites (1)")] + [{"name": "changes", "conclusion": "success"}]


def check(what, runs, by_run, right):
    global failed
    got = shows_it(runs, lambda i: by_run[i], ALL)
    failed += got != right
    print("%s %s%s" % ("PASS" if got == right else "FAIL", what, "" if got == right else ": %r instead of %r" % (got, right)))


check("a night on all five", [run("schedule", "main")], {7: jobs(ALL)}, 7)
check("a round by hand on all five", [run("workflow_dispatch", "main")], {7: jobs(ALL)}, 7)
check("a tag", [run("push", "v1.2.3")], {7: jobs(ALL)}, 7)
check("a round by hand on Linux alone is no build of all", [run("workflow_dispatch")], {7: jobs(ALL[2:4])}, None)
check("nor is one without the Macs", [run("workflow_dispatch")], {7: jobs(ALL[2:])}, None)
check("two rounds that have them all together are not one that has", [run("workflow_dispatch"), run("workflow_dispatch", at=8)], {7: jobs(ALL[:2]), 8: jobs(ALL[2:])}, None)
check("a later one that has them all is found", [run("workflow_dispatch"), run("workflow_dispatch", at=8)], {7: jobs(ALL[2:]), 8: jobs(ALL)}, 8)
check("a job that was skipped shows nothing", [run("workflow_dispatch")], {7: jobs(ALL[1:]) + jobs(ALL[:1], node="skipped", **{"suites (1)": "skipped"})}, None)
check("a push to main and a pull request don't count", [run("push", "main"), run("pull_request", at=8)], {7: jobs(ALL), 8: jobs(ALL)}, None)
check("nothing ran", [], {}, None)
sys.exit(failed and "%d failed" % failed)

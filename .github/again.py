#!/usr/bin/env python3
"""Starts the jobs of a build run again for which GitHub had no machine, if nothing else went wrong in it.

  python3 .github/again.py RUN [--attempt N] [--tries N] [--do]

GitHub drops a job when no machine comes for a quarter of an hour, which happens with Apple Silicon. Such a job never began and says
nothing about the code. Only if every job that isn't green is one of those, all of them are started again; the green ones stay.
A test that failed, or a run that somebody stopped, is never started again. Without --do it only says what it would do.
"""
import argparse
import json
import os
import subprocess
import sys

NO_MACHINE = "The job was not acquired by Runner"
TRIES = 5


def api(path, *more):
    return subprocess.run(["gh", "api", "repos/%s/%s" % (os.environ["CURRENTS_REPO"], path)] + list(more), stdout=subprocess.PIPE, check=True).stdout


def verdict(jobs, words):
    """(the names of the jobs to start again, why not). WORDS gives what GitHub says about a job."""
    left = [j for j in jobs if j["conclusion"] not in ("success", "skipped")]
    if not left:
        return [], "every job is green"
    for j in left:
        if j["conclusion"] != "cancelled" or j["runner_id"] or j["steps"] or not any(w.startswith(NO_MACHINE) for w in words(j)):
            return [], "%s: %s, and not for want of a machine" % (j["name"], j["conclusion"])
    return [j["name"] for j in left], ""


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("run", type=int)
    ap.add_argument("--attempt", type=int, help="look at this try of it (the last)")
    ap.add_argument("--tries", type=int, default=TRIES, help="after so many it is given up (%(default)s)")
    ap.add_argument("--do", action="store_true")
    a = ap.parse_args()
    attempt = a.attempt or json.loads(api("actions/runs/%d" % a.run))["run_attempt"]
    lines = api("actions/runs/%d/attempts/%d/jobs?per_page=100" % (a.run, attempt), "--paginate", "--jq", ".jobs[]").decode().splitlines()
    names, why = verdict([json.loads(x) for x in lines], lambda j: [x["message"] for x in json.loads(api("check-runs/%d/annotations" % j["id"]))])
    if names and attempt >= a.tries:
        sys.exit("no machine came in %d tries: %s" % (attempt, ", ".join(names)))
    if not names:
        print("not started again: " + why)
        return
    print("no machine came for: " + ", ".join(names))
    if a.do:
        api("actions/runs/%d/rerun-failed-jobs" % a.run, "--method", "POST")
        print("started again")


if __name__ == "__main__":
    main()

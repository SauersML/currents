#!/usr/bin/env python3
"""Whether a commit has been green on all systems already, so that the night needn't build it again.

  python3 .github/built_already.py COMMIT SYSTEM ...

Prints the run that shows it and ends with 0, else with 1. A round by hand can be for some of the systems only, and is as green: so the
systems are counted by the jobs that passed ("x86_64-linux / node"). One run has to have them all.
"""
import json
import os
import subprocess
import sys


def api(path):
    said = subprocess.run(["gh", "api", "--paginate", "--slurp", "repos/%s/actions/%s" % (os.environ["GITHUB_REPOSITORY"], path)], stdout=subprocess.PIPE, check=True).stdout
    return json.loads(said)


def shows_it(runs, jobs, systems):
    """The first of RUNS that has passed on all SYSTEMS, or None. JOBS gives the jobs of a run."""
    for run in runs:
        # A pull request and a push to main build on Linux alone.
        if run["event"] in ("schedule", "workflow_dispatch") or run["event"] == "push" and run["head_branch"] != "main":
            # One job that passed stands for its system: main() asks for green runs only (status=success), so no other job of it was red.
            passed = {j["name"].split(" / ")[0] for j in jobs(run["id"]) if j["conclusion"] == "success" and " / " in j["name"]}
            if set(systems) <= passed:
                return run["id"]
    return None


def main():
    commit, systems = sys.argv[1], sys.argv[2:]
    if not systems:
        sys.exit("which systems?")
    runs = [r for page in api("workflows/build.yml/runs?head_sha=%s&status=success&per_page=100" % commit) for r in page["workflow_runs"]]
    found = shows_it(runs, lambda i: [j for page in api("runs/%d/jobs?per_page=100" % i) for j in page["jobs"]], systems)
    print("green on all of them in run %d" % found if found else "not green yet on all of: " + " ".join(systems))
    sys.exit(0 if found else 1)


if __name__ == "__main__":
    main()

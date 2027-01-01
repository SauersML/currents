#!/usr/bin/env python3
"""What tests/run.py says of suites that end in each way, played with small stand-ins: only one that came to its end and shows no FAIL is ok
and noted as passed. With --limit, one that stands is ended and named, and the round goes on. No node is started.

  python3 tests/round.py --bin NODE --currents CLIENT [--workdir DIR]
"""
import os
import re
import shutil
import subprocess
import sys
import time

from two_nodes import check, report, suite_args

HERE = os.path.dirname(os.path.abspath(__file__))
START = "import os, sys, two_nodes\na, work = two_nodes.suite_args('currents')\n"
LEAVES = "for f in ('.currents/node/node.log', 'moss.log', '.currents/node/node.key'):\n    p = os.path.join(work, f)\n" \
         "    os.makedirs(os.path.dirname(p), exist_ok=True)\n    open(p, 'w').write(f)\n"
GOOD = {
    "whole": START + LEAVES + "two_nodes.check('one', True)\ntwo_nodes.report(work)",
    "not_here": START + "two_nodes.not_played('no such system', work)",
    "own_end": "import suite_end\nprint('ok: one')\nsuite_end.reached()",
}
BAD = {
    "red": (START + LEAVES + "two_nodes.check('one', False)\ntwo_nodes.report(work)", "exit 1"),
    "falls": (START + "raise ValueError('fell')", "exit 1"),
    "ends": ("import os\nos._exit(5)", "exit 5"),
    "missing": (None, "exit 2"),
    # These four end with 0, all the same.
    "returns_early": (START + "two_nodes.check('one', True)", "exit 0, but it did not come to its end"),
    "returns_after_fail": (START + "two_nodes.check('one', False)", "exit 0, but it says: FAIL one"),
    "own_fail": ("import suite_end\nprint('FAIL two')\nsuite_end.reached()", "exit 0, but it says: FAIL two"),
    "by_a_child": ("import suite_end, subprocess, sys\nsubprocess.run([sys.executable, '-c', 'import suite_end; suite_end.reached()'],\n"
                   "               cwd=__import__('os').path.dirname(__file__))", "exit 0, but it did not come to its end"),
    "falls_in_finally": (START + "try:\n    two_nodes.check('one', True)\n    raise ValueError('fell')\nfinally:\n    two_nodes.report(work)", "exit 1"),
}

# With a limit. Each has a program that goes on: it has the suite's output, too, which on Windows it gets only if it is given.
GOES_ON = "import subprocess, sys, time\nsubprocess.Popen([sys.executable, '-c', 'import time; time.sleep(100)', work], stdout=sys.stdout)\nprint('it began', flush=True)\n"
STAND = {
    "stands": (START + LEAVES + GOES_ON + "time.sleep(90)", "not at its end after 0.2 minutes"),
    # Without two_nodes: on Windows what a suite with it leaves ended with the suite here (its job lies in that of the venv's python.exe).
    "leaves_one": ("import os, sys, suite_end\nwork = sys.argv[sys.argv.index('--workdir') + 1]\n" + LEAVES + GOES_ON + "suite_end.reached()",
                   "exit 0, but 0.2 minutes later something it started still has its output"),
}


def main():
    a, work = suite_args("currents")
    tests, temp = os.path.join(work, "tests"), os.path.join(work, "t")
    os.makedirs(tests)
    os.mkdir(temp)
    for f in ("run.py", "suite_end.py", "work_folder.py", "two_nodes.py", "alone.py", "one_process.py"):
        shutil.copy(os.path.join(HERE, f), tests)
    for name, text in [*GOOD.items(), *((n, t) for n, (t, _) in [*BAD.items(), *STAND.items()] if t)]:
        with open(os.path.join(tests, name + ".py"), "w", encoding="utf-8") as f:
            f.write(text + "\n")

    def play(jobs, names, *more):
        note, logs = os.path.join(work, "note"), os.path.join(work, "logs-%d-%d" % (jobs, len(names)))
        p = subprocess.run([sys.executable, os.path.join(tests, "run.py"), "--bin", a.bin, "--jobs", str(jobs), "--passed", note, "--logs", logs, *more, *names],
                           env=dict(os.environ, TMPDIR=temp, TEMP=temp, TMP=temp), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=300)
        with open(note) as f:
            kept = sorted(os.path.relpath(os.path.join(d, x), logs).replace(os.sep, "/") for d, _, files in os.walk(logs) for x in files)
            return p.returncode, p.stdout.decode(errors="replace").replace("\r\n", "\n"), set(f.read().split()), kept

    def shown(name, ok, out):   # what the round inside says, only if it is needed, and never at the start of a line: this suite is read, too
        check(name, ok, "" if ok else "\n" + "\n".join("     | " + x for x in out.splitlines()[-40:]))

    for jobs in (1, 4):
        rc, out, noted, kept = play(jobs, [*GOOD, *BAD])
        said = dict(re.findall(r"^== (\w+): (.*) in \d+ s$", out, re.M))
        for name in GOOD:
            check("%s, %d at once: ok" % (name, jobs), said.get(name) == "ok" and name in noted, said.get(name))
        for name, (_, why) in BAD.items():
            check("%s, %d at once: failed (%s)" % (name, jobs, why), said.get(name) == "FAILED (%s)" % why and name not in noted, said.get(name))
        shown("%d at once: the round is red and names them all" % jobs, rc == 1 and "%d suites, %d failed: " % (len(GOOD) + len(BAD), len(BAD)) in out, out)
        shown("%d at once: it shows what a suite says" % jobs, "PASS one" in out and "not played here: no such system" in out, out)
        check("%d at once: of the red one the logs are kept, in no hidden folder, and nothing else" % jobs, kept == ["red/currents/node/node.log", "red/moss.log"], kept)
        rc, out, noted, kept = play(jobs, list(GOOD))
        shown("%d at once: only good ones, and the round is green" % jobs, rc == 0 and "%d suites, 0 failed" % len(GOOD) in out and noted == set(GOOD) and not kept, out)
        began = time.time()
        rc, out, noted, kept = play(jobs, [*STAND, "whole"], "--limit", "0.2")
        took = time.time() - began
        said = dict(re.findall(r"^== (\w+): (.*) in \d+ s$", out, re.M))
        for name, (_, why) in STAND.items():
            check("%s, %d at once: failed (%s)" % (name, jobs, why), said.get(name) == "FAILED (%s)" % why and name not in noted, said.get(name))
            shown("%s, %d at once: what it said is there, and what still ran" % (name, jobs), re.search(r"it began\n(.*\n)*?\n%s: .* What ran then:\n(  .*\n)*?  .*time\.sleep\(100\)" % name, out), out)
        check("%d at once: the round goes on after them, and doesn't wait for what they left" % jobs, rc == 1 and said.get("whole") == "ok" and noted == {"whole"} and took < 95, (rc, said, took))
        check("%d at once: their logs are kept" % jobs, kept == ["%s/%s" % (n, f) for n in sorted(STAND) for f in ("currents/node/node.log", "moss.log")], kept)
    # Whoever reads run.py goes away while a suite says a lot: run.py ends, and doesn't leave the suite waiting for somebody who reads it.
    with open(os.path.join(tests, "says_much.py"), "w", encoding="utf-8") as f:
        f.write(START + "for n in range(3000):\n    print('x' * 79, flush=True)\nimport suite_end\nsuite_end.reached()\n")
    p = subprocess.Popen([sys.executable, os.path.join(tests, "run.py"), "--bin", a.bin, "says_much"],
                         env=dict(os.environ, TMPDIR=temp, TEMP=temp, TMP=temp), stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    p.stdout.read(1)
    p.stdout.close()
    try:
        rc = p.wait(60)
    except subprocess.TimeoutExpired:
        rc = "still there after 60 seconds"
        p.terminate()
    check("nobody reads what it says any more: it ends, and not as if all was well", type(rc) is int and rc != 0, rc)
    report(work)


if __name__ == "__main__":
    main()

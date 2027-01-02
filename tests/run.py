#!/usr/bin/env python3
"""Every test: the client on its own, then each scenario on real nodes (loopback, throwaway keys and folders).

  python3 tests/run.py --bin target/debug/currents-node [--jobs N] [--part K/N] [--passed FILE] [--keep DIR] [--logs DIR] [--limit MINUTES] [ONLY ...]
  python3 tests/run.py --complete DIR SYSTEM ...

Each suite has its own folders and free ports, so --jobs N runs N suites at once (most of their time is waiting on
timers); a suite's output is printed whole when it ends. Of a suite that passed nothing stays, of one that failed what one
reads afterwards (work_folder.py). --part 1/2 and --part 2/2 on two machines are all of them.
--passed notes the suites that passed, and --complete reads such notes (SYSTEM.partK) of all machines: each suite has to have
passed on each system exactly once. A suite passed only if it ends with 0, came to its end (suite_end.py) and shows no line that begins with
FAIL; tests/round.py plays that. With --limit a suite that takes longer is ended and has failed: the round goes on, and says which it was and
what it had started that still ran. So has each Rust test there is on it, by the notes of tests/rust.py (SYSTEM.rustK).

Not here, so a round of this file alone says nothing of them:
- Only in system.yml, as they install into the home of the user, need a build's files, sudo or the system's own start at login: back_and_forth,
  command_exe (Windows), full_disk (Windows, Linux), join_time, little_room, move_released, old_install.sh, other_disk (Linux), printed_commands, real_login, real_login_windows, restart_advice (Windows), signed_install, broken_off
  on Windows, and the extensions' pi_extension.mjs and opencode_plugin.mjs. release_signature is there, in build.yml and in audit.yml.
- Only in build.yml: apple_runs, as_typed, built_already, codex_wakes, connectome_host, draft_release, interop, old_name, old_release_node, pi_releases, release_inputs, removed (all of it for a tag, some for a push).
- In a workflow of their own: agent_programs, browsers, codex_gap (a gap that is known, by hand), first_steps.sh, uninstall_steps, friend_server, network_lab, sandbox, signed_trial, walk.
- In none, only by hand: put_back, two_machines, which needs two computers, consent_gap (a node ends at each write in turn; Linux, an hour and
  more), consent_put_right (older releases' homes; two packages that nothing else here needs), and view_keys (beside an older release).
Before a tag a change to the installers gets a round of system.yml's installer steps on GitHub, on Windows and on Linux: nothing here shows Windows.
"""
import argparse
import collections
import concurrent.futures
import os
import re
import shutil
import stat
import subprocess
import sys
import threading
import time

import work_folder

HERE = os.path.dirname(os.path.abspath(__file__))
SUITES = ["client", "settings", "names", "taken_port", "by_hand", "mistakes", "waking", "queue_waiters", "codex_turns", "open_sessions", "two_nodes", "network", "big_files", "current",
          "start", "forget", "update", "check", "autostart", "own_service", "invite", "people", "guest", "join_many", "open_joins:1", "open_joins:2", "trust_held", "tool_calls", "put_out", "trust_lock", "first_hour", "what_helps", "newcomer", "join_sh", "installer", "broken_off", "hub_current", "added", "late_current", "late_keys", "late_writer", "places", "same_name:1", "same_name:2", "same_name:3", "exchange", "agy_program", "hooks", "hook_requests", "no_way", "privacy", "notify",
          "api_guard", "typed", "stand_in", "go_between", "gossip_churn", "receipts", "readers", "kel", "identity", "guest_identity", "recover_again", "mcpl_command", "live:1", "live:2",
          "private_talk", "quiet", "page", "view_load", "ten_guests", "search", "waiting", "last_read", "two_homes", "sessions_in", "reactions", "leaving", "together", "lives:1", "lives:2", "lives:3", "lives:4", "invite_batch", "power_cut", "odd_input", "local_only", "private_files", "goes_wrong", "no_room", "leaves_nothing", "round", "port_taken", "same_port", "many_agents", "proxy_refuses", "own_first", "turns", "notices", "old_word", "bring_over:1", "bring_over:2"]


# About how many seconds each takes, on an Intel Mac with four at once (v0.5.10): the longest start first, and the parts take
# equally long. One that isn't here counts 60.
SECONDS = {"client": 620, "invite_batch": 8, "people": 360, "guest": 290, "names": 240, "live:1": 380, "quiet": 420, "ten_guests": 180,
           "big_files": 150, "taken_port": 45, "by_hand": 20, "receipts": 130, "network": 130, "added": 110, "current": 200, "hub_current": 160,
           "notify": 125, "check": 500, "page": 550, "gossip_churn": 100, "waking": 85, "queue_waiters": 40, "codex_turns": 460, "two_nodes": 95, "invite": 100, "start": 130,
           "first_hour": 75, "what_helps": 45, "newcomer": 60, "join_sh": 150, "mistakes": 73, "live:2": 66, "join_many": 65, "identity": 190, "same_name:1": 390, "same_name:2": 260, "same_name:3": 390, "guest_identity": 40, "recover_again": 60, "readers": 49, "settings": 39, "api_guard": 37,
           "notices": 40, "old_word": 60, "bring_over:1": 490, "bring_over:2": 940, "late_current": 33, "late_keys": 90, "late_writer": 40, "places": 60, "search": 30, "waiting": 40, "last_read": 15, "together": 45, "two_homes": 60, "private_talk": 23, "open_sessions": 22, "autostart": 17, "own_service": 40, "kel": 15, "go_between": 6,
           "privacy": 6, "stand_in": 2, "mcpl_command": 4, "reactions": 120, "odd_input": 110, "local_only": 25, "leaving": 110, "lives:1": 125, "lives:2": 125, "lives:3": 110, "lives:4": 80, "agy_program": 15, "hooks": 25, "hook_requests": 20, "trust_held": 40, "tool_calls": 40, "goes_wrong": 60, "no_room": 110, "leaves_nothing": 40, "round": 15, "port_taken": 100, "same_port": 90, "installer": 25, "broken_off": 220, "typed": 30, "put_out": 60, "trust_lock": 30, "open_joins:1": 150, "open_joins:2": 150, "private_files": 60, "many_agents": 90, "proxy_refuses": 90, "own_first": 120, "turns": 240}


# What measures how long a browser takes gets the machine for itself on a Mac: GitHub's have 4 processors, and four suites at once keep them busy.
# On Windows, too, where eight at once run beside it.
ALONE = {"page"} if sys.platform in ("darwin", "win32") else set()
AFTER_ITS_END = 2   # minutes; with --limit, how long what a suite left may still have its output


def longest_first(names):
    return sorted(names, key=lambda n: -SECONDS.get(n, 60))


def part_of(names, k, n, jobs=1):
    """Part K of N: each suite, longest first, goes to the part that has the least so far. One that runs alone takes the place of JOBS."""
    parts = [[] for _ in range(n)]
    for name in longest_first(names):
        min(parts, key=lambda p: sum(SECONDS.get(x, 60) * (jobs if x in ALONE else 1) for x in p)).append(name)
    return parts[k - 1]


def incomplete(folder, systems):
    """What the notes in FOLDER lack or have too often, a line each."""
    passed, rust, every = ({s: collections.Counter() for s in systems}, {s: collections.Counter() for s in systems}, {s: [] for s in systems})
    wrong = []
    for file in sorted(os.listdir(folder)):
        system, _, kind = file.rpartition(".")
        if system not in passed or kind.rstrip("0123456789") not in ("part", "rust"):
            wrong.append("%s: of no system that was asked for" % file)
            continue
        with open(os.path.join(folder, file), encoding="utf-8") as f:
            lines = f.read().splitlines()
        if kind.startswith("part"):
            passed[system].update(lines)
        else:
            rust[system].update(x for x in lines if not x.startswith("all "))
            every[system].append({x[len("all "):] for x in lines if x.startswith("all ")})
    for system in systems:
        there = every[system][0] if every[system] else set()
        if not there:
            wrong.append("%s: no Rust tests" % system)
        if any(x != there for x in every[system]):
            wrong.append("%s: not every part has the same Rust tests" % system)
        for times, names, what in ((passed[system], set(SUITES), "suite"), (rust[system], there, "Rust test")):
            wrong += ["%s: %s did not pass" % (system, n) for n in sorted(names) if not times[n]]
            wrong += ["%s: %s ran %d times" % (system, n, c) for n, c in times.items() if c > 1]
            wrong += ["%s: %s is no %s" % (system, n, what) for n in times if n not in names]
        print("%s: %d suites, %d Rust tests" % (system, len(passed[system]), len(rust[system])))
    return wrong


def copy_logs(there, to):
    """Each *.log in THERE, to the same place in TO. A name that begins with a dot loses it: an upload leaves hidden ones out."""
    for folder, _, files in os.walk(there):
        for f in files:
            log = os.path.join(folder, f)
            if f.endswith(".log") and os.path.isfile(log) and not os.path.islink(log):
                at = os.path.join(to, *[x.lstrip(".") or "_" for x in os.path.relpath(log, there).split(os.sep)])
                try:
                    os.makedirs(os.path.dirname(at), exist_ok=True)
                    shutil.copyfile(log, at)
                except OSError as e:
                    print("a log could not be kept: %s" % str(e)[:300], flush=True)


def still_there(pid, there):
    """What runs of the suite PID with the folder THERE: what it started, and whatever names that folder."""
    if os.name == "nt":
        ask = ["powershell", "-NoProfile", "-Command", "Get-CimInstance Win32_Process | ForEach-Object { '{0} {1} {2:s} {3}' -f $_.ProcessId, $_.ParentProcessId, $_.CreationDate, $_.CommandLine }"]
    else:
        ask = ["ps", "-axww", "-o", "pid=,ppid=,etime=,command="]
    try:
        said = subprocess.run(ask, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=60).stdout.decode(errors="replace")
    except (OSError, subprocess.SubprocessError) as e:
        return ["what runs could not be asked: %s" % e]
    all_ = {int(m[1]): (int(m[2]), m[0].strip()) for m in re.finditer(r"(?m)^\s*(\d+)\s+(\d+)\s.*$", said)}
    its, more = set(), {pid}
    while more:
        its |= more
        more = {p for p, (parent, _) in all_.items() if parent in its} - its
    return [line[:400] for p, (_, line) in sorted(all_.items()) if p in its or there in line]


def main():
    if sys.argv[1:2] == ["--complete"]:
        if len(sys.argv) < 4:
            sys.exit("--complete DIR SYSTEM ...")
        wrong = incomplete(sys.argv[2], sys.argv[3:])
        print("\n".join(wrong) or "%d suites and every Rust test, each passed once on each of: %s" % (len(SUITES), ", ".join(sys.argv[3:])))
        sys.exit(1 if wrong else 0)
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True)
    ap.add_argument("--jobs", type=int, default=1, help="suites to run at once")
    ap.add_argument("--part", default="1/1", metavar="K/N", help="only the K-th of N parts of the suites")
    ap.add_argument("--passed", metavar="FILE", help="write the names of the suites that passed here")
    ap.add_argument("--keep", metavar="DIR", help="copy the folder of each suite that fails here: its nodes' logs and stores")
    ap.add_argument("--logs", metavar="DIR", help="copy only the logs of each suite that fails here, those of hidden folders, too: no key, no store")
    ap.add_argument("--limit", type=float, default=0, metavar="MINUTES", help="end a suite that takes longer: it has failed (0: no limit)")
    ap.add_argument("only", nargs="*", help="run only these suites")
    a = ap.parse_args()
    root = work_folder.make("currents-tests-")
    repo = os.path.dirname(HERE)
    k, n = map(int, a.part.split("/"))
    if not 1 <= k <= n:
        ap.error("--part %s: K is 1 to N" % a.part)
    names = part_of(a.only or SUITES, k, n, a.jobs)

    def argv_of(name):
        file, _, half = name.partition(":")
        argv = [sys.executable, os.path.join(HERE, file + ".py")] + (["--half", half] if half else [])
        if name != "client":
            argv += ["--bin", a.bin, "--workdir", os.path.join(root, name.replace(":", "-"))]
            argv += [] if name in ("api_guard", "gossip_churn", "typed") else ["--currents", os.path.join(repo, "clients", "currents.py")]
        return argv

    def report(name, rc, start):
        print("== %s: %s in %.0f s" % (name, "FAILED (%s)" % rc if rc else "ok", time.time() - start), flush=True)
        there = os.path.join(root, name.replace(":", "-"))
        if rc and a.keep and os.path.isdir(there):
            to = os.path.join(a.keep, "%s-%d" % (os.path.basename(there), int(start)))

            def sockets(folder, names):
                return [f for f in names if stat.S_ISSOCK(os.lstat(os.path.join(folder, f)).st_mode)]
            try:
                shutil.copytree(there, to, symlinks=True, ignore=sockets)
            except (OSError, shutil.Error) as e:
                print("not all of it could be kept: %s" % str(e)[:300], flush=True)
            print("kept: %s" % to, flush=True)
        if rc and a.logs:
            copy_logs(there, os.path.join(a.logs, os.path.basename(there)))
        if os.path.isdir(there):
            if rc and work_folder.prune(there):
                print("its logs and small files: %s" % there, flush=True)
            elif not rc:
                work_folder.remove(there)

    failed, running, over, stood = [], set(), threading.Event(), []

    def play(name, show=False):
        """Plays a suite: why it did not pass, or "", and what it said. SHOW: as it says it."""
        end = os.path.join(root, name.replace(":", "-") + ".end")
        p = subprocess.Popen(argv_of(name), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env=dict(os.environ, CURRENTS_SUITE_END=end))
        running.add(p)
        if over.is_set():
            p.terminate()
        out, whole, wrong, began, ended = [], threading.Event(), [], time.monotonic(), None

        def read():
            try:
                while True:
                    some = os.read(p.stdout.fileno(), 1 << 16)
                    if not some:
                        break
                    out.append(some)
                    if show and p not in stood:
                        sys.stdout.buffer.write(some)
                        sys.stdout.buffer.flush()
            except BaseException as e:
                wrong.append(e)
            finally:
                whole.set()
        threading.Thread(target=read, daemon=True).start()
        # Its output ends only when everybody who has it is gone, so also what the suite left running.
        while True:
            if wrong:   # nobody reads on, so not all of it is known, and the suite would wait for ever
                raise wrong[0]
            if p.poll() is not None:
                if whole.is_set():
                    break
                ended = ended or time.monotonic()
            now = time.monotonic()
            if a.limit and (now - began > a.limit * 60 or ended and now - ended > min(AFTER_ITS_END, a.limit) * 60):
                return stands(name, p, out, whole, show)
            if whole.wait(0.2):
                time.sleep(0.02)
        if wrong:
            raise wrong[0]
        p.stdout.close()
        running.discard(p)
        out, there = b"".join(out), os.path.exists(end)
        if there:
            try:
                os.unlink(end)
            except OSError:  # Windows, while a scanner holds it: the folder goes at the end anyway
                pass
        if p.returncode:
            return "exit %d" % p.returncode, out
        fail = re.search(rb"^FAIL\b[^\r\n]*", out, re.M)
        if fail:
            return "exit 0, but it says: %s" % fail[0].decode(errors="replace").strip()[:200], out
        return "" if there else "exit 0, but it did not come to its end", out

    def stands(name, p, out, whole, show):
        """The suite P took too long: it is ended, and what still has its output is not waited for."""
        why = "not at its end after %g minutes" % a.limit if p.poll() is None else "exit %d, but %g minutes later something it started still has its output" % (p.returncode, min(AFTER_ITS_END, a.limit))
        there = still_there(p.pid, os.path.join(root, name.replace(":", "-")))
        if p.poll() is None:
            p.terminate()   # it ends its nodes
            try:
                p.wait(30)
            except subprocess.TimeoutExpired:
                p.kill()
                p.wait()
        whole.wait(5)
        running.discard(p)
        stood.append(p)   # kept: if its pipe were closed here, the thread that still reads could get another suite's
        said = ("\n%s: %s. What ran then:\n%s\n" % (name, why, "\n".join("  " + x for x in there) or "  nothing found that it started or that names its folder")).encode(errors="replace")
        if show:
            sys.stdout.buffer.write(said)
            sys.stdout.buffer.flush()
        return why, b"".join(out) + said

    def end_all():
        """This run is being ended: each suite ends its nodes and goes; one that doesn't is ended in half a minute."""
        over.set()
        for p in list(running):
            p.terminate()
        t = threading.Timer(30, lambda: [p.kill() for p in list(running)])
        t.daemon = True
        t.start()

    if a.jobs <= 1:
        for name in names:
            start = time.time()
            try:
                sys.stdout.flush()
                rc = play(name, show=True)[0]
            except BaseException:
                end_all()
                for p in list(running):
                    p.wait()
                raise
            report(name, rc, start)
            if rc:
                failed.append(name)
    else:
        def one(name):
            start = time.time()
            rc, out = play(name)
            return name, rc, out, start

        for some, jobs in (([n for n in names if n not in ALONE], a.jobs), ([n for n in names if n in ALONE], 1)):
            with concurrent.futures.ThreadPoolExecutor(max_workers=jobs) as pool:
                plays = []
                try:
                    for n in longest_first(some):
                        plays.append(pool.submit(one, n))
                    for fut in concurrent.futures.as_completed(plays):
                        name, rc, out, start = fut.result()
                        sys.stdout.flush()
                        sys.stdout.buffer.write(b"\n==== %s\n" % name.encode() + out)
                        sys.stdout.buffer.flush()
                        report(name, rc, start)
                        if rc:
                            failed.append(name)
                except BaseException:
                    for fut in plays:
                        fut.cancel()
                    end_all()
                    raise
    if a.passed:
        with open(a.passed, "w") as f:
            f.write("".join(n + "\n" for n in names if n not in failed))
    print("\n%d suites, %d failed%s" % (len(names), len(failed), ": %s; logs in %s" % (", ".join(failed), root) if failed else ""))
    if not failed:
        work_folder.passed(root)
    sys.exit(1 if failed else 0)

if __name__ == "__main__":
    main()

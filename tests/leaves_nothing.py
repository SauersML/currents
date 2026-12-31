#!/usr/bin/env python3
"""What a run of the suites leaves in the temp folder (work_folder.py): a run that passes, fails, falls or is ended, and what a later
run removes. Each plays with a real node in a temp folder of its own.

  python3 tests/leaves_nothing.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import json
import os
import signal
import subprocess
import sys
import time

import work_folder
from two_nodes import check, report, suite_args

HERE = os.path.dirname(os.path.abspath(__file__))
WINDOWS = os.name == "nt"
SPOTLIGHT = ("mdworker", "mdworker_shared", "mds", "mds_stores")   # macOS reads new files for its search, whenever it likes
# A small suite: a node, a detached process with a file of the folder, and the kinds of files that suites leave.
STORY = r'''
import os, subprocess, sys, time
sys.path.insert(0, sys.argv[1])
bin_, end = sys.argv[2:4]
sys.argv = ["story", "--bin", bin_] + sys.argv[4:]
import two_nodes
a, work = two_nodes.suite_args()
net = two_nodes.Network(bin_, work, {"moss": ["moss"]}, 5)
assert net.nodes["moss"].start()
program = os.path.join(work, "x", "currents-node" + (".exe" if os.name == "nt" else ""))
os.makedirs(os.path.dirname(program))
import shutil
shutil.copy(bin_, program)
extra = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(300)", work], start_new_session=True)
def put(name, data):
    p = os.path.join(work, *name.split("/"))
    os.makedirs(os.path.dirname(p), exist_ok=True)
    open(p, "wb").write(data)
put("dist/install.sh", b"#!/bin/sh")
put("profile/Local State", b"{}")
put("profile/Default/Cache/f", b"1" * 100000)
put("deep/notes.json", b"{}")
put("big/mail.sqlite", b"1" * 5000000)
put("big/mail.sqlite-wal", b"1" * 5000000)
put("long.log", b"line\n" * 10)
print("FOLDER", work, net.nodes["moss"].proc.pid, extra.pid, flush=True)
for _ in range(3000 if end == "wait" else 0): time.sleep(0.1)   # in short steps: a signal just before one long sleep would be heard only after it
if end == "fall": raise ValueError("fell")
two_nodes.check("it is", end == "pass")
if end == "pass": net.nodes["moss"].stop()
two_nodes.report(work)
'''


def running(pid):
    if WINDOWS:
        return str(pid) in subprocess.run(["tasklist", "/FI", "PID eq %d" % pid, "/NH"], capture_output=True, text=True).stdout.split()
    s = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    return bool(s) and not s.startswith("Z")


def main():
    a, work = suite_args("currents")
    temp = os.path.join(work, "t")
    os.mkdir(temp)
    env = dict(os.environ, TMPDIR=temp, TEMP=temp, TMP=temp)

    def heeds():   # a run in the background of a script leaves SIGINT out, and so would what it starts
        for sig in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            signal.signal(sig, signal.SIG_DFL)

    def begin(end, *more):
        p = subprocess.Popen([sys.executable, "-c", STORY, HERE, a.bin, end, *more], env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                             preexec_fn=None if WINDOWS else heeds)
        said = b""
        while not said.rstrip().split(b"\n")[-1].startswith(b"FOLDER"):
            line = p.stdout.readline()
            if not line:
                raise RuntimeError("the story ended: %s" % said.decode(errors="replace"))
            said += line
        begin.said = said.decode(errors="replace")
        _, folder, node, extra = said.decode().rstrip().split("\n")[-1].split(" ")
        return p, folder, int(node), int(extra)

    def stopped(what, p, pids):
        """What P said till its end, which comes within 90 s of the signal. Its output ends only once nobody it started has that open."""
        try:
            return p.communicate(timeout=90)[0].decode()
        except subprocess.TimeoutExpired as e:
            there_still = [n for n, pid in (("the run itself", p.pid), ("the node", pids[0]), ("the other", pids[1])) if running(pid)]
            check("%s: it ends within 90 s" % what, False, "still running: %s; it said: %r" % (there_still, (e.output or b"")[-600:]))
            for pid in pids + [p.pid]:
                try:
                    os.kill(pid, signal.SIGKILL)
                except OSError:
                    pass
            return p.communicate(timeout=30)[0].decode()

    def ends(what, pids):
        until = time.time() + 5
        while any(map(running, pids)) and time.time() < until:
            time.sleep(0.1)
        left = [n for n in ("the node", "the other") if running(pids[n == "the other"])]
        if WINDOWS and "the other" in left:   # there only the nodes are ended
            subprocess.run(["taskkill", "/F", "/PID", str(pids[1])], capture_output=True)
            left.remove("the other")
        check("%s: its processes are ended" % what, not left, str(left))

    def files(folder):
        return sorted(os.path.relpath(os.path.join(d, f), folder).replace(os.sep, "/") for d, _, fs in os.walk(folder) for f in fs)

    def there():
        return sorted(os.listdir(temp))

    p, folder, *pids = begin("pass")
    p.communicate(timeout=60)
    ends("a run that passes", pids)
    # Windows: the folder of a program that ran on for a moment is removed by a later run.
    check("a run that passes leaves nothing", p.returncode == 0 and (WINDOWS or not there()), str(there()))
    if WINDOWS:
        work_folder.remove(folder)

    for end in ("fail", "fall"):
        p, folder, *pids = begin(end)
        out = p.communicate(timeout=60)[0].decode()
        ends(end, pids)
        got = files(folder)
        check("%s: logs, configs and small files stay" % end, p.returncode == 1 and {"moss.json", "moss.log", "long.log", "deep/notes.json", work_folder.MARK} <= set(got), str(got))
        gone = [f for f in got if f.startswith(("x/", "dist/", "profile/", "big/"))]
        check("%s: no program, installer, browser profile or large store" % end, not gone, str(gone))
        check("%s: it says where" % end, "kept, without programs and large files: " in out and os.path.basename(folder) in out.rstrip().split("\n")[-1], repr(out[-300:]))   # in one line: its own FAIL is meant
        check("%s: nothing else is in the temp folder" % end, there() == [os.path.basename(folder)], str(there()))
        kept = folder
        if end == "fail":
            work_folder.remove(folder)

    if not WINDOWS:   # which gives a program no chance to tidy up
        for sig in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            p, folder, *pids = begin("wait")
            p.send_signal(sig)
            out = stopped(sig.name, p, pids)
            ends(sig.name, pids)
            check("%s: nothing is left" % sig.name, p.returncode != 0 and not os.path.exists(folder) and there() == [os.path.basename(kept)], str(there()) + repr(out[-300:]))
        named = os.path.join(work, "named")
        p, folder, *pids = begin("wait", "--workdir", named)
        p.send_signal(signal.SIGTERM)
        stopped("a folder that the caller named", p, pids)
        ends("a folder that the caller named", pids)
        check("a folder that the caller named stays as it is", os.path.exists(os.path.join(named, "x", "currents-node")) and os.path.exists(os.path.join(named, "big", "mail.sqlite")))

    # What a later run removes. All are old, if nothing else is said.
    old = time.time() - 2 * work_folder.DAY

    def leave(name, mark=True, when=old, pid=0, folder=None):
        path = os.path.join(temp, name)
        os.makedirs(os.path.join(path, "in"))
        with open(os.path.join(path, "in", "a.log"), "w") as f:
            f.write("tea")
        if mark:
            m = os.path.join(path, work_folder.MARK)
            with open(m, "w") as f:
                json.dump({"v": 1, "folder": os.path.realpath(folder or path), "pid": pid}, f)
            os.utime(m, (when, when))
        os.utime(path, (when, when))
        return path

    gone = [leave("currents-old"), leave("currents-tests-old")]
    stays = {"younger than a day": leave("currents-young", when=time.time() - work_folder.DAY + 600), "without a mark": leave("currents-other", mark=False),
             "with the mark of another folder": leave("currents-copy", folder=gone[0]), "of another name": leave("somebody"),
             "of a run that goes on": leave("currents-runs", pid=os.getpid()), "with a mark that can't be read": leave("currents-broken")}
    with open(os.path.join(stays["with a mark that can't be read"], work_folder.MARK), "w") as f:
        f.write("no")
    os.utime(os.path.join(stays["with a mark that can't be read"], work_folder.MARK), (old, old))
    used = leave("currents-used")
    reader = subprocess.Popen([sys.executable, "-c", "import sys; f = open('in/a.log'); print(1, flush=True); sys.stdin.read()"], cwd=used, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    reader.stdout.readline()
    if not WINDOWS:
        outside = os.path.join(work, "outside")
        os.makedirs(outside)
        with open(os.path.join(outside, "a.log"), "w") as f:
            f.write("mine")
        os.symlink(outside, os.path.join(gone[0], "in", "link"))
        os.symlink(leave("elsewhere"), os.path.join(temp, "currents-link"))

    def only_spotlight(path):   # by what the run itself said of the folder
        by = [line.rsplit("(", 1)[-1].split(" ")[0] for line in begin.said.splitlines() if line.startswith("still in use, so it stays: %s (" % os.path.realpath(path))]
        return bool(by) and all(b in SPOTLIGHT for b in by)

    until = time.time() + 60
    while True:
        p, folder, *pids = begin("pass")
        p.communicate(timeout=60)
        ends("the later run", pids)
        left = [g for g in gone if os.path.exists(g)]
        if not left or not all(map(only_spotlight, left)) or time.time() > until:
            break
        print("Spotlight reads in %s, so they stay, as they should; another run follows" % ", ".join(map(os.path.basename, left)), flush=True)
        time.sleep(1)
    # Something else on the computer may look into a folder for a moment, and the next run gets it then.
    left, until = [g for g in gone if os.path.exists(g)], time.time() + 15
    by_it = len(left) < len(gone)
    while any(map(os.path.exists, left)) and time.time() < until:
        time.sleep(0.3)
        work_folder.sweep(temp)
    check("a later run removes what earlier ones left more than a day ago", by_it and not any(map(os.path.exists, gone)), str((left, there(), begin.said[-1500:])))
    for what, path in stays.items():
        check("a folder %s stays" % what, os.path.exists(os.path.join(path, "in", "a.log")))
    check("one that a process uses stays", reader.poll() is None and os.path.exists(os.path.join(used, "in", "a.log")))
    if not WINDOWS:
        check("where a link leads, nothing is removed", os.path.exists(os.path.join(outside, "a.log")) and os.path.exists(os.path.join(temp, "elsewhere", "in", "a.log")))
    reader.stdin.close()   # not kill: in a venv on Windows that ends only the program that started it, and it holds the folder a moment longer
    reader.wait()
    gone, until = work_folder.sweep(temp), time.time() + 15
    while not gone and time.time() < until:
        time.sleep(0.3)
        gone = work_folder.sweep(temp)
    check("and goes once nobody uses it", [os.path.basename(x) for x in gone] == ["currents-used"], str(gone))
    if not WINDOWS:
        # What is somebody else's stays as it is, its rights too, whatever has its name in a folder of ours or takes a folder's name meanwhile.
        theirs = leave("theirs", mark=False)
        notes = os.path.join(theirs, "in", "a.log")
        os.chmod(notes, 0o440)

        def as_before():
            st = os.stat(notes)
            with open(notes) as f:
                return f.read() == "tea" and st.st_mode & 0o777 == 0o440 and os.stat(theirs).st_mode & 0o777 == rights
        rights, look = os.stat(theirs).st_mode & 0o777, work_folder._in_use
        shut = leave("currents-shut")
        for d in ("shut", "dark"):
            os.makedirs(os.path.join(shut, d))
            os.link(notes, os.path.join(shut, d, "same file"))
            os.symlink(notes, os.path.join(shut, d, "to a file"))
            os.symlink(theirs, os.path.join(shut, d, "to a folder"))
            os.chmod(os.path.join(shut, d), 0o500 if d == "shut" else 0)
        gone = work_folder.sweep(temp)
        check("a folder of ours that nobody may write to or read goes", gone == [os.path.realpath(shut)] and not os.path.exists(shut), str((gone, there())))
        check("a file and a folder of somebody else that it had a link to are as before", as_before(), oct(os.stat(notes).st_mode))
        for how in ("a link", "another folder", "a link at the last moment"):
            swapped, aside = leave("currents-swapped"), os.path.join(work, "aside " + how)
            real, asked = work_folder._is_ours, []

            def swap():
                os.rename(swapped, aside)
                os.rename(theirs, swapped) if how == "another folder" else os.symlink(theirs, swapped)

            def meanwhile(paths):
                used = look(paths)
                asked.append(paths)
                if how != "a link at the last moment":
                    swap()
                return used

            def last(path, *more):   # the folder is open, and its mark was read through that
                ours = real(path, *more)
                if more and asked:
                    swap()
                return ours
            work_folder._in_use = meanwhile
            if how == "a link at the last moment":
                work_folder._is_ours = last
            work_folder.sweep(temp)
            work_folder._in_use, work_folder._is_ours = look, real
            if how == "another folder":
                if os.path.exists(swapped):
                    os.rename(swapped, theirs)
            check("a folder of ours has become %s meanwhile: nothing of somebody else's is touched" % how, os.path.exists(notes) and as_before(), str(there()))
            if os.path.islink(swapped):
                work_folder.remove(swapped)
                check("%s: nor when it is named for removal" % how, os.path.exists(notes) and as_before())
                os.unlink(swapped)
        # A program of somebody else, in a folder whose name begins like ours, and with that in its command line.
        p, folder, *pids = begin("wait")
        beside = folder + "-mine"
        os.mkdir(beside)
        other = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(300)", beside], cwd=beside, start_new_session=True)
        p.send_signal(signal.SIGTERM)
        stopped("beside somebody's folder", p, pids)
        check("somebody else's program and folder beside ours are still there", other.poll() is None and os.path.isdir(beside) and not os.path.exists(folder), str(there()))
        other.kill()
        other.wait()
    if not WINDOWS and not os.path.isdir("/proc/self/fd"):
        silent, path = os.path.join(work, "silent"), os.environ["PATH"]
        os.mkdir(silent)
        with open(os.path.join(silent, "lsof"), "w") as f:
            f.write("#!/bin/sh\nexit 1\n")
        os.chmod(os.path.join(silent, "lsof"), 0o700)
        unknown = leave("currents-unknown")
        os.environ["PATH"] = silent + os.pathsep + path
        gone = work_folder.sweep(temp)
        os.environ["PATH"] = path
        check("without an answer who uses it, a folder stays", os.path.exists(unknown) and not gone, str(gone))
    report(work)


if __name__ == "__main__":
    main()

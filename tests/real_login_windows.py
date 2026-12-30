#!/usr/bin/env python3
"""`currents restart` on Windows brings over an installation that v0.4.4's and then a later release's own installers have made in this user's
own home: with its two entries in the Run key (the node, and the job that keeps waiters running) and two attached sessions that a letter
wakes. Killed at every step, and then finished by the next restart, or by what Windows starts at the next login. After each all mail is
there, one node runs, a letter still wakes each session, the old commands and paths work, and both entries start what they should. At the
end docs/uninstall.md is followed while the job runs, and nothing is left.

  python tests/real_login_windows.py DIST [--after v0.5.9] [--all]
DIST: a release's files, as the build lays them out; --after: the later release (default: v0.5.8); --all: both ways after each step

It sets up the real home of whoever runs it, so it runs only on GitHub's computers.
"""
import json
import os
import re
import shutil
import subprocess
import sys
import time

REAL = dict(os.environ)
from bring_over import BROKEN, LETTERS  # noqa: E402
from move_released import UPDATE  # noqa: E402

os.environ.clear()
os.environ.update(REAL)  # the suites work in a throwaway home; this one is about the real one

HOME = os.path.realpath(os.path.expanduser("~"))
REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OLD, NEW, BIN, SHARE = (os.path.join(HOME, *p) for p in ((".islandmail",), (".currents",), (".local", "bin"), (".local", "share")))
KEPT = os.path.join(os.environ.get("RUNNER_TEMP") or "C:\\", "real-login")
CLAUDE = os.path.join(HOME, ".claude")
WOKEN = os.path.join(KEPT, "woken.txt")
STEPS = ["planned", "prepared", "stopped", "renamed", "moved", "config", "login", "started", "cleaning", "done"]
BACK = ["back", "back-stopped", "back-login", "back-config", "back-unlinked", "back-moved", "back-done"]
THREADS = {"moss": "0199a0b1-0000-7000-8000-0000000000a1", "moss.fern": "0199a0b1-0000-7000-8000-0000000000a2"}
NODE, JOB = "org.currents.node", "org.currents.notify"
FAILED = []
AFTER = sys.argv[sys.argv.index("--after") + 1] if "--after" in sys.argv else "v0.5.8"  # one from v0.5.6 on, which has `restart`
ENV = {k: v for k, v in os.environ.items() if not re.match(r"CURRENTS_(?!REPO)|ISLANDMAIL_|CLAUDE|CODEX|AI_AGENT", k)}


def check(what, ok, more=""):
    print("PASS" if ok else "FAIL", what, "" if ok else more, flush=True)
    if not ok:
        FAILED.append(what)
    return bool(ok)


def out(*argv, **env):
    # Into a file: a node that a command starts may keep a pipe open.
    with open(os.path.join(KEPT, "said.txt"), "w+b") as f:
        rc = subprocess.run(argv, stdout=f, stderr=f, env=dict(ENV, **env), timeout=900, stdin=subprocess.DEVNULL, cwd=KEPT).returncode
        f.seek(0)
        return rc, f.read().decode("utf-8", "replace").strip()


def cl(*args, by="currents", **env):
    return out(os.path.join(BIN, by + ".cmd"), *args, **env)


def broken(what, n, *args, **env):
    return out(os.path.join(SHARE, "currents", "venv", "Scripts", "python.exe"), "-c", BROKEN, os.path.join(SHARE, "currents", "currents.py"), what, str(n), *args, **env)


def powershell(line, **env):
    return out("powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", line, **env)


def running(what):
    # The processes with WHAT in their command line, without a Python launcher's child, which has the same line.
    said = powershell("[Console]::OutputEncoding = [Text.Encoding]::UTF8; ConvertTo-Json -Compress @(Get-CimInstance Win32_Process | "
                      "Select-Object ProcessId, ParentProcessId, Name, CommandLine)")[1]
    rows = [r for r in json.loads(said[said.index("["):]) if re.search(what, r["CommandLine"] or "") and re.match(r"(?i)python|.*-node\.exe", r["Name"])]
    ids = {r["ProcessId"] for r in rows}
    return [r["ProcessId"] for r in rows if r["ParentProcessId"] not in ids], ids


NODES, JOBS, WAITERS = r"-node(\.exe)?\"? +run ", r"notify keep\s*$", r"notify push\s*$"


def waited(ok, secs=60):
    until = time.monotonic() + secs
    while not ok():
        if time.monotonic() > until:
            return False
        time.sleep(0.5)
    return True


def stop():
    for what in (JOBS, WAITERS, NODES):  # the job first: it starts waiters
        for _ in range(20):
            ids = running(what)[1]
            if not ids:
                break
            for p in ids:
                subprocess.run(["taskkill", "/F", "/PID", str(p)], capture_output=True)
            time.sleep(0.5)


def entries(put=None):
    import winreg
    with winreg.CreateKey(winreg.HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Run") as k:
        for name, line in (put or {}).items():
            winreg.SetValueEx(k, name, 0, winreg.REG_SZ, line)
        found = {}
        for i in range(winreg.QueryInfoKey(k)[1]):
            n, v, _ = winreg.EnumValue(k, i)
            if "org." in n:
                found[n] = v
        return found


def login():
    # Both entries as Windows starts them: without our console, folder or PATH.
    ok = True
    for line in entries().values():
        ok = powershell("$r = Invoke-CimMethod Win32_Process -MethodName Create -Arguments @{CommandLine = $env:LINE; CurrentDirectory = 'C:\\'}; exit $r.ReturnValue", LINE=line)[0] == 0 and ok
    return ok


def link(path):
    return os.path.lexists(path) and os.path.normcase(os.path.realpath(path)) != os.path.normcase(path)


def away(path):
    if link(path):
        os.rmdir(path)
    elif os.path.isdir(path):
        waited(lambda: shutil.rmtree(path, ignore_errors=True) or not os.path.lexists(path), 30)


def copy(a, b):
    rc, said = out("robocopy", a, b, "/MIR", "/COPY:DATS", "/DCOPY:DAT", "/XJ", "/R:20", "/W:1", "/NFL", "/NDL", "/NJH", "/NJS", "/NP")
    if rc >= 8:
        sys.exit("robocopy %s: %s" % (rc, said))


def fresh():
    stop()
    for p in (OLD, NEW):
        away(p)
    for end in ("", ".lock", "-done"):
        if os.path.lexists(NEW + "-moving" + end):
            os.unlink(NEW + "-moving" + end)
    copy(os.path.join(KEPT, "folder"), OLD)
    copy(os.path.join(KEPT, "claude"), CLAUDE)
    with open(os.path.join(KEPT, "entries.json")) as f:
        entries(json.load(f))
    login()
    check("the old one runs", waited(lambda: cl("--take", "--as", "moss", "whoami")[0] == 0, 90) and waited(lambda: len(running(WAITERS)[0]) == len(THREADS), 60), entries())


count = [0]


def works(what, new, extra=(), programs=None):
    """All of it: the mail, one node, one folder that both names lead to, both entries, the job, its waiter, and a letter that wakes."""
    # PROGRAMS: whether hooks and entries lead to the new program, where that isn't the same as the folder's name.
    programs = new if programs is None else programs
    ok = waited(lambda: cl("--take", "--as", "moss", "whoami")[0] == 0, 90)
    said, tea = [cl("--take", "--as", who, "read", "--latest", "50")[1] for who in ("moss", "moss.tea")]
    once = lambda text, where: len(re.findall(r"(?m)> %s\s*$" % re.escape(text), where)) == 1  # noqa: E731
    ok = check("%s: all mail is there once, and one node runs" % what, ok and len(running(NODES)[0]) == 1
               and all(once(t, said) for t in LETTERS) and all(once(t, tea) for t in extra), (running(NODES), said[-1500:], tea[-600:])) and ok
    here, there = (NEW, OLD) if new else (OLD, NEW)
    ok = check("%s: one folder, where it belongs" % what, os.path.isdir(here) and not link(here) and (link(OLD) and os.path.samefile(OLD, NEW) if new else not os.path.lexists(there))
               and not [f for f in os.listdir(HOME) if f.startswith(".currents-moving")], os.listdir(HOME)) and ok
    run = entries()
    ok = check("%s: both entries lead to the %s name" % (what, ("old", "new")[programs]), sorted(run) == [NODE, JOB]
               and all(("islandmail" in v) != programs for v in run.values()), run) and ok
    ok = check("%s: the job that keeps waiters runs, once, and a waiter for each session" % what,
               waited(lambda: len(running(JOBS)[0]) == 1 and len(running(WAITERS)[0]) == len(THREADS), 60), (running(JOBS), running(WAITERS))) and ok
    with open(os.path.join(CLAUDE, "settings.json"), encoding="utf-8") as f:
        settings = f.read()
    ok = check("%s: Claude Code's hooks lead to the %s name" % (what, ("old", "new")[programs]), "notify hook" in settings and '"opus"' in settings
               and ("share/islandmail/" in settings) != programs, settings) and ok
    count[0] += 1
    for name, thread in THREADS.items():
        before = woken(thread)
        rc, sent = cl("--as", "moss.tea", "send", "--to", name, "wake %d" % count[0])
        ok = check("%s: a letter wakes %s's session" % (what, name), rc == 0 and waited(lambda: woken(thread) > before, 60), sent) and ok
    return ok


def woken(thread):
    # How often the stand-in for codex was started for THREAD.
    if not os.path.exists(WOKEN):
        return 0
    with open(WOKEN, encoding="utf-8", errors="replace") as f:
        return f.read().count(thread)


def page(name, after):
    # The lines of the first PowerShell block behind AFTER in docs/NAME.
    with open(os.path.join(REPO, "docs", name), encoding="utf-8") as f:
        return [x for x in f.read().split(after)[1].split("```powershell")[1].split("```")[0].splitlines() if x.strip()]


def uninstalled():
    """docs/uninstall.md, as somebody follows it who has two sessions attached and the job running."""
    fresh()
    rc, said = cl("restart")
    check("before it is taken off: brought over, and the job runs", rc == 0 and waited(lambda: len(running(JOBS)[0]) == 1, 60), said)
    for _ in range(20):  # as after a window that took the job down with it
        for p in running(JOBS)[1]:
            subprocess.run(["taskkill", "/F", "/PID", str(p)], capture_output=True)
        if not running(JOBS)[1]:
            break
        time.sleep(0.5)
    again = ("--as", "moss", "notify", "attach", "--queue", "--codex", os.path.join(KEPT, "codex.cmd"), "codex", THREADS["moss"])
    rc, said = cl(*again)
    check("attach starts the job at once, not at the next login", rc == 0 and waited(lambda: len(running(JOBS)[0]) == 1, 30), (said, running(JOBS)))
    was = running(JOBS)[0]
    rc, said = cl(*again)
    time.sleep(5)
    check("a second attach leaves that one", rc == 0 and running(JOBS)[0] == was, (said, was, running(JOBS)))
    rc, said = cl("setup", "--remove")
    check("setup --remove", rc == 0, said)
    check("the job's entry is gone, and the job and the waiters have ended", waited(lambda: not running(JOBS)[1] and not running(WAITERS)[1], 30) and JOB not in entries(),
          (running(JOBS), running(WAITERS), entries()))
    for line in page("uninstall.md", "## 2."):
        rc, said = cl(*line.split()[1:])
        check(line, rc == 0, said)
    for lines in (page("uninstall.md", "## 3."), page("uninstall.md", "## 4.")):
        rc, said = powershell("$ErrorActionPreference = 'Stop'; " + "; ".join(lines))
        check("the page's lines: %s" % lines[-1], rc == 0, said)
    check("no folder, no programs and no entry are left", not os.path.isdir(NEW) and not os.path.exists(os.path.join(SHARE, "currents")) and not entries(),
          (os.listdir(HOME), entries()))


def old_commands(what):
    old = os.path.join(SHARE, "islandmail")
    said = [cl("--take", "--as", "moss", "read", "--latest", "50", by="islandmail"),
            out(os.path.join(old, "venv", "Scripts", "python.exe"), os.path.join(old, "islandmail.py"), "--take", "--as", "moss", "read", "--latest", "50"),
            out(os.path.join(old, "venv", "Scripts", "python.exe"), os.path.join(old, "currents.py"), "--take", "--as", "moss", "read", "--latest", "50")]
    check("%s: the old command and the old paths read the mail" % what, all(rc == 0 and LETTERS[0] in s for rc, s in said), said)
    rc, said = out(os.path.join(BIN, "islandmail-node.exe"), "--version")
    check("%s: the old node command is there" % what, rc == 0 and said.startswith("currents-node "), said)


def main():
    if os.environ.get("GITHUB_ACTIONS") != "true" or os.name != "nt":
        sys.exit("only on GitHub's Windows computers: it sets up the home it runs in")
    dist = os.path.abspath(sys.argv[1])
    os.makedirs(KEPT, exist_ok=True)
    stop()
    for p in (OLD, NEW, os.path.join(SHARE, "islandmail"), os.path.join(SHARE, "currents")):
        away(p)
    for n in os.listdir(BIN) if os.path.isdir(BIN) else ():
        if n.startswith(("currents", "islandmail")):
            os.unlink(os.path.join(BIN, n))
    codex = os.path.join(KEPT, "codex.cmd")
    with open(codex, "w") as f:
        f.write("@echo %%*>>\"%s\"\r\n" % WOKEN)

    release = "https://github.com/SauersML/currents/releases/download/%s/install.ps1"
    for v in ("v0.4.4", AFTER):
        rc, said = powershell("$ProgressPreference = 'SilentlyContinue'; Invoke-WebRequest -UseBasicParsing '%s' -OutFile '%s'; & '%s' -Tag %s" % (
            release % v, os.path.join(KEPT, v + ".ps1"), os.path.join(KEPT, v + ".ps1"), v))
        if not check("%s's own installer" % v, rc == 0, said[-1500:]):
            sys.exit(1)
        if v == "v0.4.4":
            rc, said = cl("start", "moss", "--no-relay", "--listen", "127.0.0.1:18701", "--no-notify", by="islandmail")
            check("v0.4.4 starts a node", rc == 0, said[-1500:])
            for t in LETTERS:
                rc, said = cl("--as", "moss", "send", "--to", "moss", t, by="islandmail")
                check("a letter", rc == 0, said)
    os.makedirs(CLAUDE, exist_ok=True)
    with open(os.path.join(CLAUDE, "settings.json"), "w") as f:
        f.write('{"model": "opus"}')
    for name in ("moss.tea", "moss.fern"):
        rc, said = cl("--as", name, "whoami")
        check("%s has a name" % name, rc == 0, said)
    for args in (("restart",), ("autostart",), ("--as", "moss", "notify", "install"),
                 *(("--as", name, "notify", "attach", "--queue", "--codex", codex, "codex", thread) for name, thread in THREADS.items())):
        rc, said = cl(*args)
        check("%s: currents %s" % (AFTER, " ".join(args[:4])), rc == 0, said[-1500:])
    waited(lambda: os.path.isdir(os.path.join(OLD, "notify")), 20)
    stop()
    copy(OLD, os.path.join(KEPT, "folder"))
    copy(CLAUDE, os.path.join(KEPT, "claude"))
    run = entries()
    if not check("an installation as v0.4.4 and %s leave it" % AFTER, sorted(run) == [NODE, JOB] and all("islandmail" in v for v in run.values()) and not os.path.lexists(NEW), run):
        sys.exit(1)
    with open(os.path.join(KEPT, "entries.json"), "w") as f:
        json.dump(run, f)

    client = os.path.join(SHARE, "islandmail", "currents.py")
    with open(client, encoding="utf-8") as f:
        updates = "def cmd_update" in f.read()  # from v0.5.10 on
    if updates:
        # `currents update` itself: its own check refuses this build, which nobody has signed; then, with a stand-in for that check alone, all of it.
        there = os.path.join(KEPT, "releases", "download", "v9.9.9")
        os.makedirs(there, exist_ok=True)
        with open(os.path.join(there, "install.ps1"), "w") as f:
            f.write("param([string]$Tag)\n& '%s' -From '%s'\n" % (os.path.join(REPO, "install.ps1"), dist))
        for name in ("SHA256SUMS", "release.sigstore.json"):
            with open(os.path.join(there, name), "w") as f:
                f.write("{}\n")
        update = lambda: out(os.path.join(SHARE, "islandmail", "venv", "Scripts", "python.exe"), "-c", UPDATE, client, "/" + os.path.join(KEPT, "releases").replace("\\", "/"))  # noqa: E731
        fresh()
        rc, said = update()
        check("%s's own check refuses this build, and nothing changes" % AFTER, rc != 0 and "Nothing was changed" in said and not os.path.lexists(NEW) and len(running(NODES)[0]) == 1, said[-900:])
        checker = os.path.join(SHARE, "islandmail", "check_release.py")
        with open(checker, "w") as f:
            f.write("print('a stand-in for the check')\n")
        rc, said = update()
        check("%s: currents update brings all of it over" % AFTER, rc == 0 and "updated from %s to 9.9.9" % AFTER[1:] in said and "under Currents" in said, said[-1500:])
        works("by currents update", True)
        old_commands("by currents update")
        entries(run)

    fresh()
    rc, said = powershell("& '%s' -From '%s'" % (os.path.join(REPO, "install.ps1"), dist))
    check("this version is installed over it, while it runs", rc == 0 and "currents restart" in said, said[-1500:])
    works("installed, before the restart", False)
    old_commands("before the restart")
    began = time.monotonic()
    rc, said = cl("restart")
    check("restart brings it over, in %.1f s" % (time.monotonic() - began), rc == 0 and "under Currents" in said and "stays" not in said, said)
    works("brought over", True)
    old_commands("brought over")
    stop()
    login()
    works("after the next login", True)
    rc, said = cl("restart")
    check("a second restart is an ordinary one", rc == 0 and said.splitlines()[0] == "the node runs again" and "its program: " in said, said)
    works("restarted twice", True)

    fresh()
    rc, said = cl("restart", by="islandmail")
    check("the old command brings it over, too", rc == 0 and "under Currents" in said, said)
    works("brought over by the old command", True)

    fresh()
    rc, said = broken("start_moved", 1, "restart")
    check("a start that goes wrong: everything is as it was", rc == 0 and "Everything is as it was" in said, said)
    works("after a start that went wrong", False, programs=True)
    rc, said = cl("restart")
    check("and the next restart brings it over", rc == 0 and "under Currents" in said, said)
    works("after that", True)

    for i, step in enumerate(STEPS + BACK):
        for then in ("restart", "login") if "--all" in sys.argv else (("restart", "login")[i % 2],):
            what = "killed when %s, then the next %s" % (step, then)
            fresh()
            if step in BACK:
                rc, said = broken("start_moved", 1, "restart", CURRENTS_TEST_KILL_AT=step)
            else:
                rc, said = cl("restart", CURRENTS_TEST_KILL_AT=step)
            check("killed when %s" % step, rc == 9, (rc, said[-600:]))
            if then == "login":  # the computer went off
                stop()
                login()
                waited(lambda: running(NODES)[0], 60)
                check("%s: one node, one folder" % what, waited(lambda: cl("--take", "--as", "moss", "whoami")[0] == 0, 90) and len(running(NODES)[0]) == 1
                      and len([p for p in (OLD, NEW) if os.path.isdir(p) and not link(p)]) == 1, (running(NODES), os.listdir(HOME)))
            # (--take: the attached session has that name.) A letter in between goes out once, or its sender is told that it didn't.
            text = "in between %s %s" % (step, then)
            rc, said = cl("--take", "--as", "moss", "send", "--to", "moss.tea", text, by="islandmail")
            sent = rc == 0
            rc, said = cl("restart")
            check("%s: the next restart does it" % what, rc == 0, said[-600:])
            works(what, True, [text] if sent else [])
            if not sent:
                check("%s: the letter that was refused did not go out" % what, text not in cl("--as", "moss.tea", "read", "--latest", "50")[1])
    uninstalled()
    stop()
    print("\n%d failed" % len(FAILED))
    for f in FAILED:
        print("  " + f)
    sys.exit(1 if FAILED else 0)


if __name__ == "__main__":
    main()

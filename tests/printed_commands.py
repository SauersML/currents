#!/usr/bin/env python3
"""Every command our programs print for copying works as printed, in a home called "Jane O'Neil": there a path without quotes
breaks. The installer, `start`, a client whose node is down and join.sh run in it, each in a new terminal. What they print is
searched for commands that name this home, and each of those is run as it stands: a new one is tried without a word here.

  python3 tests/printed_commands.py DIST      DIST: a release's files, as the build lays them out

For a machine without a node (CI): nodes are found and stopped by their name, and the API is at its usual address.
"""
import one_process  # noqa: F401 - no signal reaches more than the process it is for
import os
import re
import shlex
import signal
import subprocess
import sys
import tempfile
import time
import urllib.request

REPO, DIST = os.path.dirname(os.path.dirname(os.path.abspath(__file__))), os.path.abspath(sys.argv[1])
WINDOWS = os.name == "nt"
HOME = os.path.join(os.path.realpath(tempfile.mkdtemp()), "Jane O'Neil")
ENV = {k: v for k, v in os.environ.items() if not k.startswith(("CURRENTS", "CLAUDE", "CODEX"))}
ENV.update(HOME=HOME, USERPROFILE=HOME, HOMEDRIVE=os.path.splitdrive(HOME)[0], HOMEPATH=os.path.splitdrive(HOME)[1], PYTHONUTF8="1")
quote = (lambda s: "'%s'" % s.replace("'", "''")) if WINDOWS else shlex.quote
OPTIONS = " --no-notify --no-relay --listen 127.0.0.1:14433 --config " + quote(os.path.join(HOME, ".currents", "node", "config.json"))
done, failed, words, terminals = [], [], ["run"], []


def check(what, ok, detail=""):
    print("%s %s%s" % ("PASS" if ok else "FAIL", what, "" if ok else "  | %s" % (detail,)), flush=True)
    if not ok:
        failed.append(what)
    return ok


def until(fn, secs=30):
    end = time.time() + secs
    while not fn() and time.time() < end:
        time.sleep(0.5)
    return fn()


def up():
    try:
        return bool(urllib.request.urlopen("http://127.0.0.1:8787/api/node", timeout=2).read())
    except OSError:
        return False


def nodes():
    for p in terminals:
        p.poll()  # one that has ended would still be listed
    argv = ["tasklist", "/FO", "CSV", "/NH", "/FI", "IMAGENAME eq currents-node.exe"] if WINDOWS else ["pgrep", "-x", "currents-node"]
    out = subprocess.run(argv, capture_output=True, text=True).stdout
    return re.findall(r'^"currents-node\.exe","(\d+)"' if WINDOWS else r"^(\d+)$", out, re.M)


def stop():
    for pid in nodes():
        os.kill(int(pid), signal.SIGTERM)
    check("no node runs", until(lambda: not nodes()), nodes())


def path_of_home():
    own = "([Environment]::GetEnvironmentVariable('Path', 'User') -split ';' | Where-Object { $_ -match 'Neil' }) -join ';'"
    return "$env:Path = (%s) + ';' + $env:Path; " % own


def clients():
    """Windows: the Python programs that run `currents join`, by number."""
    ask = "Get-CimInstance Win32_Process | Where-Object { $_.Name -like 'python*' -and $_.CommandLine -match ' join ' } | ForEach-Object { $_.ProcessId }"
    return re.findall(r"\d+", subprocess.run(["powershell", "-NoProfile", "-Command", ask], capture_output=True, text=True).stdout)


def terminal(line, stays=False):
    """LINE typed into a new terminal: its exit code and what it says. One that STAYS, a node, is left running once it answers."""
    print("$ " + re.sub(r"\bim1\w{16,}", "im1...", line), flush=True)
    if WINDOWS:  # PATH as the installer has set it for this home
        argv = ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", path_of_home() + line]
    else:
        argv = [ENV.get("SHELL") or "/bin/bash", "-lic" if sys.platform == "darwin" else "-ic", line]
    with tempfile.TemporaryFile() as f:  # not a pipe: a node left behind would hold it open
        p = subprocess.Popen(argv, env=ENV, cwd=HOME, stdin=subprocess.DEVNULL, stdout=f, stderr=f, start_new_session=not WINDOWS)
        terminals.append(p)
        until(lambda: p.poll() is not None or stays and up(), 300)
        f.seek(0)
        out = f.read().decode("utf-8", "replace").replace("\r", "")
    print(re.sub(r"\bim1\w{16,}", "im1...", "".join("    %s\n" % l for l in out.splitlines())), flush=True)
    return p.poll(), out


def commands(text):
    """The commands in TEXT that name this home, however it is quoted. One begins a line or follows ": ", and three spaces end it."""
    ours = re.compile(r"currents(-node)?(\.(?i:exe|cmd))?['\"\\]*\s+['\"]?(--as|%s)\b|^(cat|cp|export|mv|rm|tail) " % "|".join(words))
    lines = [l.strip() for l in text.splitlines()]
    for before, line in zip([""] + lines, lines):
        for part in re.split(r": | {3,}", line):
            if re.search(r"Jane\W+O\W+Neil", part) and ours.search(part):
                yield before + "; " + part if before.startswith("Stop-Process") else part


def try_all(text):
    """Runs each of them once, as printed, and those that these print."""
    for c in commands(text):
        if c in done:
            continue
        done.append(c)
        typed = re.sub(r"\bstart NAME$", lambda _: "start jane" + OPTIONS, c).replace("THEIR-NAME", "bob")
        if not re.search(r"['\" ]run ", c):
            code, out = terminal(typed)
            # The example of an invite is none, but the program that says so was found.
            check("works as printed: " + c, code == 0 or "im1..." in c and "invite" in out, "exit code %s" % code)
        else:  # it starts the node; a restart also stops the old one
            restart = c.startswith(("kill ", "Stop-Process "))
            if not restart:
                stop()
            old = nodes()
            code, out = terminal(typed, stays=not restart)
            check("works as printed: " + c, until(up) and nodes() and nodes() != old, "exit code %s, nodes %s, then %s" % (code, old, nodes()))
        try_all(out)


def moved_aside(home):
    return [n for n in os.listdir(os.path.join(home, ".local", "bin")) if ".exe.old" in n]


def as_user(home):
    ENV.update(HOME=home, USERPROFILE=home, HOMEPATH=os.path.splitdrive(home)[1])


def path_kept():
    """Windows: the variables in the user's own Path stay variables, and it stays the kind of setting that has them."""
    import winreg
    with winreg.CreateKey(winreg.HKEY_CURRENT_USER, "Environment") as k:
        try:
            before = winreg.QueryValueEx(k, "Path")
        except FileNotFoundError:
            before = None
        winreg.SetValueEx(k, "Path", 0, winreg.REG_EXPAND_SZ, r"%USERPROFILE%\tools;%NOT_SET_NOW%\bin;")
        code, _ = terminal("& %s -From %s" % (quote(os.path.join(REPO, "install.ps1")), quote(DIST)))
        once = winreg.QueryValueEx(k, "Path")
        terminal("& %s -From %s" % (quote(os.path.join(REPO, "install.ps1")), quote(DIST)))
        twice = winreg.QueryValueEx(k, "Path")
        if before:
            winreg.SetValueEx(k, "Path", 0, before[1], before[0])
    want = r"%USERPROFILE%\tools;%NOT_SET_NOW%\bin;" + os.path.join(HOME, ".local", "bin"), winreg.REG_EXPAND_SZ
    check("the installer adds its folder to the user's Path once, and leaves the rest as it was", code == 0 and once == twice == want, (once, twice))


def join_in_cmd():
    """Windows: the invite in single quotes, as `currents check` and invites print it, typed into cmd, which leaves them on."""
    invite = re.search(r"\bim1\w{16,}", terminal("currents invite --name wren")[1])
    code, said = terminal("cmd /d /c \"currents join '%s'\"" % invite[0]) if invite else (1, "")
    check("cmd: an invite in single quotes is read", code and "is not an invite" not in said and "own invite" in said or "made on this computer" in said, said[-600:])


def join_in_cmd():
    """Windows: the invite in single quotes, as `currents check` prints it, typed into cmd, which leaves them on."""
    line = "cmd /d /s /c \"\"%s\" join 'im1abc'\"" % os.path.join(HOME, ".local", "bin", "currents.cmd")
    said = subprocess.run(line, env=ENV, cwd=HOME, capture_output=True).stderr.decode("utf-8", "replace")
    check("cmd: an invite in single quotes is taken for one", "this invite is not whole" in said, said[-600:])


def held(install):
    """Windows: a file that another program has open for a moment, as a virus scanner does, stops no install."""
    import ctypes
    import threading
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.CreateFileW.restype = ctypes.c_void_p
    kernel.CloseHandle.argtypes = [ctypes.c_void_p]
    for name in ("bin/currents-node.exe", "bin/currents.cmd", "share/currents/currents.py"):
        handle = kernel.CreateFileW(os.path.join(HOME, ".local", *name.split("/")), 0x80000000, 1, None, 3, 0, None)  # others may read it, no more
        freed = threading.Timer(12, lambda: kernel.CloseHandle(handle))
        freed.start()
        code, said = terminal(install)
        check("the installer waits for a program that has %s open" % name, handle not in (None, ctypes.c_void_p(-1).value) and code == 0, said[-600:])
        freed.join()


def join_again():
    """The line for joining, pasted again after a first try that failed or was cut off, joins; after one that worked it
    says so and changes nothing; and another invite on a computer that has joined is a join of its own."""
    jane, fern, ash = HOME, HOME.replace("Jane", "Fern"), HOME.replace("Jane", "Ash")
    invites = {n: re.search(r"\bim1\w{16,}", terminal("currents invite --name " + n)[1]) for n in ("fern", "ash", "pine", "elm", "yew")}
    terminal("currents invite revoke elm")
    if not check("jane invites five", all(invites.values())):
        return
    stop()

    def line(name, port):
        if WINDOWS:
            return "& %s -From %s; currents join '%s' --no-autostart --api 127.0.0.1:%d" % (
                quote(os.path.join(REPO, "install.ps1")), quote(DIST), invites[name][0], port)
        return "bash %s '%s' --api 127.0.0.1:%d --no-service --from %s" % (quote(os.path.join(REPO, "join.sh")), invites[name][0], port, quote(DIST))

    def paste(home, name, port):
        as_user(home)
        code, said = terminal(line(name, port))
        as_user(jane)
        return said, code == 0 and ("joined as " + name in said if WINDOWS else said.splitlines()[-1:] == ["done: you are " + name])

    def jane_on():
        old = nodes()
        terminal("currents-node run " + quote(os.path.join(jane, ".currents", "node", "config.json")), stays=True)
        new = [n for n in nodes() if n not in old]
        check("jane's computer is on", until(up) and len(new) == 1, new)
        return new

    def off(pids):
        for n in pids:
            os.kill(int(n), signal.SIGTERM)
        check("jane's computer is off", until(lambda: not set(pids) & set(nodes())))

    def trust():
        with open(os.path.join(fern, ".currents", "node", "members.json"), "rb") as f:
            return f.read()

    os.mkdir(fern)
    for time_ in ("", ", the second time too"):  # the node of the first try goes on meanwhile
        said, _ = paste(fern, "fern", 8797)
        check("jane's computer is off: joining says so" + time_, "can't be reached now" in said and "imr1" in said and "joined as" not in said)
    # Another one is cut off while it waits.
    os.mkdir(ash)
    as_user(ash)
    with tempfile.TemporaryFile() as f:
        argv = ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", path_of_home() + line("ash", 8807)] if WINDOWS else ["bash", "-c", line("ash", 8807)]
        p = subprocess.Popen(argv, env=ENV, cwd=ash, stdin=subprocess.DEVNULL, stdout=f, stderr=f, start_new_session=not WINDOWS)
        there = until(lambda: os.path.exists(os.path.join(ash, ".currents", "node", "node.log")), 120)
        time.sleep(5)
        check("a first try is cut off while it waits", there and p.poll() is None, p.poll())
        if WINDOWS:
            subprocess.run(["taskkill", "/F", "/PID", str(p.pid)] + sum((["/PID", c] for c in clients()), []), capture_output=True)
        else:
            os.killpg(p.pid, signal.SIGKILL)
        p.wait()
    as_user(jane)
    pid = jane_on()
    said, ok = paste(fern, "fern", 8797)
    check("the same line joins after a try that failed", ok and "already joined" not in said)
    said, ok = paste(ash, "ash", 8807)
    check("the same line joins after a try that was cut off", ok and "already joined" not in said)
    was = trust()
    said, ok = paste(fern, "fern", 8797)
    check("after a join that worked it says so and changes nothing", ok and "already joined as fern; nothing was changed" in said and trust() == was)
    off(pid)
    said, ok = paste(fern, "fern", 8797)
    check("also while jane's computer is off", ok and "already joined as fern" in said and trust() == was)
    said, ok = paste(fern, "pine", 8797)
    check("another invite is not taken for the one that worked", "can't be reached now" in said and "joined as" not in said)
    pid = jane_on()
    said, ok = paste(fern, "pine", 8797)
    check("and joins when jane's computer is on", ok and "already joined" not in said)
    if not WINDOWS:  # tests/first_hour.py has the same for the client itself
        yew = HOME.replace("Jane", "Yew")
        os.mkdir(yew)
        said, ok = paste(yew, "elm", 8817)
        check("a revoked invite: join.sh says why, and to ask for a new one", not ok and "for a new invite" in said and "the invite was revoked" in said)
        as_user(yew)
        both = [subprocess.Popen(["bash", "-c", line("yew", 8817)], env=ENV, cwd=yew, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                 stderr=subprocess.STDOUT, text=True) for _ in range(2)]
        as_user(jane)
        said = [p.communicate(timeout=300)[0] for p in both]
        check("the same line twice at once: one waits for the other, and both end as joined", all("done: you are yew" in s for s in said)
              and sum("waiting for it" in s for s in said) == 1 and sum("already joined as yew" in s for s in said) == 1, said)
        check("and no lock stays", not os.path.lexists(os.path.join(yew, ".currents", "join.lock")))
    stop()
    as_user(fern)
    code, _ = terminal(("& %s -From %s" if WINDOWS else "bash %s --from %s") % (quote(os.path.join(REPO, "install.ps1" if WINDOWS else "install.sh")), quote(DIST)))
    as_user(jane)
    check("with no node running, an install leaves no old program behind", code == 0 and not moved_aside(fern), moved_aside(fern))


def main():
    if nodes() or up():
        sys.exit("a node runs here already: nothing was done")
    os.mkdir(HOME)
    install = ("& %s -From %s" if WINDOWS else "bash %s --from %s") % (quote(os.path.join(REPO, "install.ps1" if WINDOWS else "install.sh")), quote(DIST))
    code, said = terminal(install)
    check("the installer runs", code == 0, code)
    if WINDOWS:
        path_kept()
        held(install)
        join_in_cmd()
    words.extend(re.findall(r"(?m)^  ([a-z-]+) ", terminal("currents --help")[1]) + ["unmute", "unblock"])
    try_all(said)
    if WINDOWS:  # there it prints this one without the folder
        check("the installer says how to start", "  currents start NAME  " in said)
        try_all(terminal("currents start jane" + OPTIONS)[1])
    check("a node runs", up())
    code, said = terminal(install)
    check("with the usual node running, the installer names the one command that starts it again, and nothing about versions long ago",
          code == 0 and re.search(r"To restart it:\n  \S*currents restart\n", said) and "v0.1" not in said, said[-700:])
    for _ in range(3):  # Windows can't delete the program of the node, which still runs
        code, again = terminal(install)
        check("the installer runs once more beside the same node", code == 0 and up() and terminal("currents-node --version")[0] == 0, again[-600:])
    check("of the old programs only the one that runs stays", len(moved_aside(HOME)) == (1 if WINDOWS else 0), moved_aside(HOME))
    # Its line for the restart names no folder, so it is not found as the others are.
    line = re.search(r"(?m)^To restart it:\n  (.*restart)$", said)
    if check("the installer says how to restart the node", line, said[-600:]):
        old = nodes()
        code, _ = terminal(line.group(1))
        check("works as printed: " + line.group(1), code == 0 and until(up) and len(nodes()) == 1 and nodes() != old, (code, old, nodes()))
        done.append(line.group(1))
    try_all(said)
    try_all(terminal("currents start zoe" + OPTIONS)[1])  # refused: there is a node
    stop()
    code, said = terminal("currents who")
    check("a client whose node was ended starts it", code == 0 and up(), said[-300:])
    code, said = terminal("currents stop")
    check("currents stop: no node runs", code == 0 and not nodes(), said[-300:])
    said = terminal("currents who")[1]
    check("and then it stays off, and a client says how to start it", said.rstrip().endswith("To start it: currents restart") and not nodes(), said[-300:])
    check("works as printed: currents restart", terminal("currents restart")[0] == 0 and up())
    if not WINDOWS:
        code, said = terminal("bash %s --no-service --no-test" % quote(os.path.join(REPO, "join.sh")))
        check("join.sh runs", code == 0 and said.splitlines()[-1:] == ["done: you are jane"], code)
        try_all(said)
    join_again()
    stop()
    if WINDOWS:  # the installer ends by trying what it has installed
        other = HOME.replace("Jane", "Jos\u00e9")
        os.mkdir(other)
        ENV.update(USERPROFILE=other, HOMEPATH=os.path.splitdrive(other)[1])
        check("the installer runs in a home with an accent", terminal(install)[0] == 0)
    # Fewer than on the day this was written: they are no longer printed, or no longer found.
    check("all of them were found", len(done) >= (3 if WINDOWS else 5), done)
    print("%d printed commands, failed: %s" % (len(done), failed))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())

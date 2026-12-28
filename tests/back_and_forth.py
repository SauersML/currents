#!/usr/bin/env python3
"""From 0.5.9 to this build, back, and here again, with the real installers and the commands that the release notes name: Claude Code's
settings always have one line of ours for each event, whichever client wrote it, and `notify off --all` leaves the file as it was.
0.5.9 comes from its release on GitHub. In a home and at a port of its own; on Windows install.ps1, elsewhere install.sh.

  python3 tests/back_and_forth.py DIST      DIST: a release's files, as the build lays them out
"""
import one_process  # noqa: F401 - no signal reaches more than the process it is for
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WINDOWS, OLD = os.name == "nt", "v0.5.9"
INSTALLER = "install.ps1" if WINDOWS else "install.sh"
EVENTS = ("SessionStart", "Stop", "UserPromptSubmit")
FIRST = b'{\r\n  "model": "opus",\r\n  "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "echo mine"}]}]}\r\n}\r\n'
W = os.path.realpath(tempfile.mkdtemp(prefix="currents-back-"))
HOME = os.path.join(W, "home")
SETTINGS = os.path.join(HOME, ".claude", "settings.json")
failed, count = [], 0


def check(what, ok, seen=""):
    global count
    count += 1
    print(("PASS " if ok else "FAIL ") + what + ("" if ok else "\n     " + str(seen)[-3000:]), flush=True)
    if not ok:
        failed.append(what)


def free_port(kind):
    with socket.socket(socket.AF_INET, kind) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def env():
    e = {k: v for k, v in os.environ.items() if not k.upper().startswith(("CURRENTS", "ISLANDMAIL", "CLAUDE", "CODEX", "GEMINI", "ANTIGRAVITY", "OPENCODE", "XDG", "PIP", "UV", "PYTHON"))}
    tmp = os.path.join(W, "tmp")
    os.makedirs(tmp, exist_ok=True)
    e.update(HOME=HOME, NO_PROXY="127.0.0.1", PYTHONUTF8="1", TMPDIR=tmp, TEMP=tmp, TMP=tmp)
    bins = os.path.join(W, "bin")
    if not os.path.isdir(bins):   # a stand-in for Claude Code, which writes its settings anew by itself: it takes every command and does nothing
        os.makedirs(bins)
        claude = os.path.join(bins, "claude" + (".cmd" if WINDOWS else ""))
        with open(claude, "w") as f:
            f.write("@exit /b 0\n" if WINDOWS else "#!/bin/sh\nexit 0\n")
        os.chmod(claude, 0o755)
        if not WINDOWS:
            os.symlink(sys.executable, os.path.join(bins, "python3"))
    if WINDOWS:
        for k in [k for k in e if k.upper() == "PSMODULEPATH"]:
            del e[k]   # PowerShell 7's, if that started this
        drive, rest = os.path.splitdrive(HOME)
        e.update(USERPROFILE=HOME, HOMEDRIVE=drive, HOMEPATH=rest, APPDATA=os.path.join(HOME, "AppData", "Roaming"), LOCALAPPDATA=os.path.join(HOME, "AppData", "Local"))
        # Without the agent programs that are here.
        for k in [k for k in e if k.upper() == "PATH"]:
            del e[k]
        e["PATH"] = os.pathsep.join([bins] + [d for d in os.environ["PATH"].split(os.pathsep)
                                    if not any(os.path.exists(os.path.join(d, p + x)) for p in ("claude", "codex", "gemini", "agy", "opencode", "pi") for x in (".exe", ".cmd"))])
    else:
        e["PATH"] = bins + ":/usr/bin:/bin:/usr/sbin:/sbin"
    return e


def run(*argv):
    # Into a file: a node that goes on would hold a pipe open.
    log = os.path.join(W, "said")
    with open(log, "wb") as f:
        rc = subprocess.run(argv, env=env(), cwd=W, stdin=subprocess.DEVNULL, stdout=f, stderr=subprocess.STDOUT, timeout=600).returncode
    with open(log, encoding="utf-8", errors="replace") as f:
        return rc, f.read().strip()


def install(script, option, value):
    if WINDOWS:
        rc, out = run("powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script, "-" + option.capitalize(), value)
    else:
        rc, out = run("bash", script, "--" + option, value)
    check("the installer: %s %s" % (option, os.path.basename(value)), rc == 0, out)


def cl(*args):
    command = os.path.join(HOME, ".local", "bin", "currents")
    if WINDOWS:  # as the shells find it; releases before 0.5.10 have only the .cmd
        command += ".exe" if os.path.exists(command + ".exe") else ".cmd"
    rc, out = run(command, *args)
    check("currents " + " ".join(args[:4]), rc == 0, out)
    return out


def content():
    with open(SETTINGS, "rb") as f:
        return f.read()


def lines():
    """Our commands for each event."""
    hooks = json.loads(content().decode("utf-8-sig")).get("hooks") or {}
    return {e: [h["command"] for g in hooks.get(e, []) for h in g["hooks"] if "notify" in h["command"] and "moss" in h["command"]] for e in EVENTS}


def once(there):
    return all(len(v) == 1 for v in there.values())


def runs(there, shells):
    for shell in shells:
        p = subprocess.run(shell + [there["UserPromptSubmit"][0]], env=env(), cwd=W, capture_output=True, timeout=60,
                           input=json.dumps({"session_id": "t", "hook_event_name": "UserPromptSubmit", "cwd": W, "prompt": "x"}).encode())
        check("its line runs in " + os.path.basename(shell[0]), p.returncode == 0, (there["UserPromptSubmit"][0], p))


def main():
    dist, new_installer = os.path.abspath(sys.argv[1]), os.path.join(REPO, INSTALLER)
    bash = [next((p for p in (r"C:\Program Files\Git\bin\bash.exe", "/bin/bash") if os.path.exists(p)), "bash"), "-c"]
    every = [bash] + ([["powershell", "-NoProfile", "-Command"]] if WINDOWS else [])
    old_installer = os.path.join(W, "old-" + INSTALLER)
    with urllib.request.urlopen("https://github.com/SauersML/currents/releases/download/%s/%s" % (OLD, INSTALLER), timeout=120) as r, open(old_installer, "wb") as f:
        shutil.copyfileobj(r, f)
    os.makedirs(os.path.dirname(SETTINGS))
    with open(SETTINGS, "wb") as f:
        f.write(FIRST)

    def to_old():
        install(old_installer, "tag", OLD)
        cl("restart")

    def to_new():
        install(new_installer, "from", dist)
        cl("restart")
    install(old_installer, "tag", OLD)
    cl("start", "moss", "--no-relay", "--no-autostart", "--listen", "127.0.0.1:%d" % free_port(socket.SOCK_DGRAM), "--api", "127.0.0.1:%d" % free_port(socket.SOCK_STREAM))
    olds = lines()
    check("0.5.9 writes one line for each event", once(olds), olds)
    runs(olds, [bash])

    to_new()
    cl("setup")
    news = lines()
    print("     0.5.9: %s\n     now:   %s" % (olds["Stop"], news["Stop"]))
    check("setup puts one line in the place of 0.5.9's", once(news), news)
    runs(news, every)
    cl("setup")
    check("setup once more changes nothing", lines() == news, lines())
    cl("notify", "off", "--all")
    check("notify off --all: the file is byte for byte as before Currents", content() == FIRST, content())

    to_old()
    cl("notify", "on", "claude-code")
    check("back in 0.5.9, notify on: its own line, once", lines() == olds, lines())
    runs(olds, [bash])
    to_new()
    cl("setup")
    check("here again: the same line as the first time, once", lines() == news, lines())

    to_old()   # without notify off
    cl("notify", "on", "claude-code")
    # The notes ask only those on Windows to turn it off first: elsewhere 0.5.9 has to know the new line as its own.
    check("back without notify off: %s" % ("0.5.9's line is there" if WINDOWS else "0.5.9's line takes the place of the new one"),
          all(olds[e][0] in v for e, v in lines().items()) if WINDOWS else lines() == olds, lines())
    print("     lines for each event then: %s" % [len(v) for v in lines().values()])
    to_new()
    cl("setup")
    check("and here again: one line, also where there were two", lines() == news, lines())
    check("the first letter is still there", "You are moss" in cl("read", "--peek"))
    cl("notify", "off", "--all")
    check("notify off --all: again byte for byte as before Currents", content() == FIRST, content())


def stop_node():
    try:
        with open(os.path.join(HOME, ".currents", "node", "node.pid")) as f:
            os.kill(int(f.read()), signal.SIGTERM)
        time.sleep(3)
    except (OSError, ValueError):
        pass


if __name__ == "__main__":
    try:
        main()
    finally:
        stop_node()
        shutil.rmtree(W, ignore_errors=True)
    print("%d checks, %d failed%s" % (count, len(failed), ": " + "; ".join(failed) if failed else ""))
    sys.exit(bool(failed))

#!/usr/bin/env python3
"""How long the line that people paste takes on this computer, step by step: installation, join, test letter, first screen.

  python3 tests/join_time.py [--files DIR | --tag TAG] [--from] [--no-uv] [--plain] [--gap SECONDS]      one join, in this home
  python3 tests/join_time.py --files DIR --from --limit SECONDS                                           a test, in new homes

The first changes the home it runs in, as the line does: for a computer that is thrown away afterwards (CI). The one who invites
is a second node here, of an older release, in a folder of its own, so that nothing of the new one has run before.
--files  a folder with join.sh, as stamp_join.py makes it, and install.ps1; without it the release TAG from GitHub, else the latest
--from   they install the release files in that folder, too, and not those of GitHub
--limit  each join in a new home, without autostart. It fails only if three tries in a row took longer, and on a slow computer
         the limit is longer: SLOW times what this Python needs for reading the client
"""
import argparse
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time

WINDOWS = os.name == "nt"
INVITER = "v0.5.7"
API = "127.0.0.1:18787"
RELEASES = "https://github.com/SauersML/currents/releases/"
SLOW = 150   # a join takes 25 to 40 times as long as reading the client, on every kind of computer that was measured
SECRET = re.compile(r"im[r]?1[A-Za-z0-9]{20,}")


def out(*words):
    print(*words, flush=True)


def ask(argv, env, **more):
    p = subprocess.run(argv, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=600, **more)
    said = p.stdout.decode("utf-8", "replace")
    if p.returncode:
        sys.exit("%s: %s" % (os.path.basename(argv[0]), SECRET.sub("im1...", said)))
    return said


def at_home(home, **more):
    env = dict(os.environ, HOME=home, **more)
    env.pop("UV_CACHE_DIR", None)
    if WINDOWS:
        env.update(USERPROFILE=home, HOMEDRIVE=os.path.splitdrive(home)[0], HOMEPATH=os.path.splitdrive(home)[1])
        env.pop("PSMODULEPATH", None)
    return env


def client_of(home):
    exe = os.path.join(home, ".local", "bin", "currents.exe")   # releases before 0.5.10 have a .cmd
    return exe if os.path.exists(exe) else os.path.join(home, ".local", "bin", "currents.cmd" if WINDOWS else "currents")


def stop(home):
    try:
        with open(os.path.join(home, ".currents", "node", "node.pid")) as f:
            os.kill(int(f.read()), signal.SIGTERM)
    except (OSError, ValueError):
        pass


def inviter(home):
    """A node with an agent, moss, in HOME; returns what makes an invite for NAME."""
    env = at_home(home, CURRENTS_URL="http://" + API, ISLANDMAIL_URL="http://" + API)
    if WINDOWS:
        ask(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command",
             "irm %sdownload/%s/install.ps1 -OutFile $env:USERPROFILE\\i.ps1; & $env:USERPROFILE\\i.ps1 -Tag %s" % (RELEASES, INVITER, INVITER)], env)
    else:
        ask(["bash", "-c", "set -o pipefail; curl -fsSL --retry 3 %sdownload/%s/install.sh | bash -s -- --tag %s" % (RELEASES, INVITER, INVITER)], env)
    client = [client_of(home)]
    ask(client + ["start", "moss", "--api", API] + (["--no-autostart"] if WINDOWS else []), env)
    return lambda name: SECRET.search(ask(client + ["invite", "--name", name], env))[0]


def forget_files():
    """What was read before is read from the disk again, as on a computer that has just started."""
    how = {"linux": ["sudo", "-n", "sh", "-c", "sync; echo 3 > /proc/sys/vm/drop_caches"], "darwin": ["sudo", "-n", "purge"]}.get(sys.platform)
    if how:
        subprocess.run(how, stdin=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


class Watch:
    """Each line of the run with the second it came at: what is on the screen, and the shell's trace."""

    def __init__(self):
        self.lines, self.lock, self.start = [], threading.Lock(), time.monotonic()

    def add(self, kind, line):
        with self.lock:
            self.lines.append((time.monotonic() - self.start, kind, SECRET.sub("im1...", line.rstrip())))

    def pipe(self, kind, stream):
        for line in iter(stream.readline, b""):
            text = line.decode("utf-8", "replace")
            self.add("trace" if re.match(r"\++ |DEBUG: ", text) else kind, text)

    def file(self, path, done):
        at, rest = os.path.getsize(path) if os.path.exists(path) else 0, b""
        while True:
            last = done.is_set()
            try:
                with open(path, "rb") as f:
                    f.seek(at)
                    new = f.read()
            except OSError:
                new = b""
            at += len(new)
            *lines, rest = (rest + new).split(b"\n")
            for line in lines:
                self.add("log", line.decode("utf-8", "replace"))
            if last:
                return
            time.sleep(0.005)


def join(invite, files, base, own, no_uv, trace, home=None):
    env = at_home(home) if home else dict(os.environ)
    env.pop("CI", None)
    if no_uv:
        env["PATH"] = os.pathsep.join(d for d in env["PATH"].split(os.pathsep) if not any(os.path.exists(os.path.join(d, n)) for n in ("uv", "uv.exe")))
    if WINDOWS:
        env.pop("PSMODULEPATH", None)
        get = "& '%s' -From '%s'" % (os.path.join(files, "install.ps1"), files) if own else \
            "$t = [IO.File]::ReadAllText('%s'); iex $t" % os.path.join(files, "install.ps1") if files else "irm %s/install.ps1 | iex" % base
        argv = ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", "%s%s; Set-PSDebug -Off; currents join '%s'%s" % (
            "Set-PSDebug -Trace 1; " if trace else "", get, invite, " --no-autostart" if home else "")]
    else:
        if trace:
            env["SHELLOPTS"] = "xtrace"
        get = "cat '%s/join.sh'" % files if files else "curl -fsSL %s/join.sh" % base
        argv = ["bash", "-c", "%s | bash -s -- '%s'%s%s" % (get, invite, " --from '%s'" % files if own else "", " --no-service" if home else "")]
    watch, done = Watch(), threading.Event()
    p = subprocess.Popen(argv, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    threads = [threading.Thread(target=watch.pipe, args=("screen", p.stdout)), threading.Thread(target=watch.pipe, args=("screen", p.stderr))]
    tail = threading.Thread(target=watch.file, args=(os.path.join(home or os.path.expanduser("~"), ".currents", "join.log"), done))
    for t in threads + [tail]:
        t.daemon = True
        t.start()
    code = p.wait(900)
    took = time.monotonic() - watch.start
    for t in threads:
        t.join(3)   # a node that was started keeps a pipe open
    done.set()
    tail.join(3)
    return code, took, watch.lines


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--files")
    ap.add_argument("--tag")
    ap.add_argument("--from", dest="own", action="store_true")
    ap.add_argument("--limit", type=float)
    ap.add_argument("--no-uv", action="store_true")
    ap.add_argument("--plain", action="store_true", help="without the shell's trace, which costs a little time itself")
    ap.add_argument("--before", metavar="COMMAND", help="run this before the clock starts, for example to make the line slower")
    ap.add_argument("--gap", type=float, default=0.05)
    a = ap.parse_args()
    files, base = a.files and os.path.abspath(a.files), RELEASES + ("download/" + a.tag if a.tag else "latest/download")
    there = tempfile.mkdtemp(prefix="inviter-")
    try:
        invite = inviter(there)
        if not a.limit:
            forget_files()
            if a.before:
                subprocess.run(a.before, shell=True, check=True)
            return show(a, *join(invite("bob"), files, base, a.own, a.no_uv, not a.plain))
        for n in range(1, 4):
            limit, home = max(a.limit, SLOW * reading()), tempfile.mkdtemp(prefix="joins-")
            forget_files()
            code, took, lines = join(invite("bob%d" % n), files, base, a.own, a.no_uv, not a.plain, home)
            stop(home)
            show(a, code, took, lines)
            limit = max(limit, SLOW * reading())
            out("---- try %d: %.1f s, and it may take %.0f s" % (n, took, limit))
            if took <= limit:
                return None
        sys.exit("joining has become slow: the table above says what took so long")
    finally:
        stop(there)


def reading():
    """Seconds for reading the client: what every start of it costs, and a measure of how fast this computer is right now."""
    with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "clients", "currents.py"), encoding="utf-8") as f:
        text = f.read()
    began = time.monotonic()
    compile(text, "currents.py", "exec")
    return time.monotonic() - began


def show(a, code, took, lines):
    out("---- on the screen")
    for at, kind, line in lines:
        if kind == "screen" and re.match("currents|done|  |You are|Installing", line):
            out("%6.2f  %s" % (at, line[:160]))
    out("---- what took %.2f s or longer: seconds, from when, what began it" % a.gap)
    for (at, kind, line), nxt in zip(lines, lines[1:] + [(took, "", "")]):
        if nxt[0] - at >= a.gap:
            out("%6.2f  %6.2f  %-6s %s" % (nxt[0] - at, at, kind, line[:150]))
    first = next((at for at, kind, line in lines if kind == "screen" and line), took)
    out("---- total %.2f s, first line on the screen after %.2f s, exit code %d%s" % (took, first, code, ", uv" if shutil.which("uv") and not a.no_uv else ", no uv"))
    if code:
        sys.exit("the join failed")


if __name__ == "__main__":
    main()

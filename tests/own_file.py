#!/usr/bin/env python3
"""Windows: which program the node runs from after the installer, by install.ps1 as people run it. The last word counts: a file of one's own
that was named with --bin, or what the installer put there later. Also a first install, and one over a running node of the installer's own;
and the way of those whose node stayed behind: v0.5.19 with a file of their own, v0.5.20 over it, which left the node as it was, and then
this version by `currents update` or by the installer.

  python tests/own_file.py DIST --here [--no-admin]
DIST: a build's files, as for -From. --no-admin: it is red if whoever runs it has administrator's rights

Each way has a home folder of its own, but the entry in the Run key and the port 8787 are this user's: --here says that they may be used.
It is for GitHub's computers.
"""
import ctypes
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RELEASES = "https://github.com/SauersML/currents/releases/download/"
BEFORE, BETWEEN = "v0.5.19", "v0.5.20"   # their installers leave the path in autostart.json alone
# `currents update` of an installed client to DIST, which nobody has signed: with a stand-in for GitHub and for the check of the signature.
UPDATE = r"""
import importlib.util, sys
s = importlib.util.spec_from_file_location("im", sys.argv[1]); im = importlib.util.module_from_spec(s); s.loader.exec_module(im)
newest = im.version_of(sys.argv[3])
im.ask_github = lambda *a, **k: (newest, None, True)
im.RELEASES = "file://" + sys.argv[2] + "/latest"
sys.argv[1:] = ["update"]
im.main()
"""
POWERSHELL = os.path.join(os.environ.get("SystemRoot", r"C:\Windows"), "System32", "WindowsPowerShell", "v1.0", "powershell.exe")
FAILED = []


def check(what, ok, more=""):
    print("%s %s%s" % ("PASS" if ok else "FAIL", what, "" if ok else "\n" + str(more)[-2500:]), flush=True)
    if not ok:
        FAILED.append(what)
    return bool(ok)


def fetch(url, to):
    for left in (3, 2, 1, 0):
        try:
            with urllib.request.urlopen(url, timeout=60) as r, open(to, "wb") as f:
                f.write(r.read())
            return to
        except OSError:
            if not left:
                raise
            time.sleep(5)


class Home:
    def __init__(self, work, name):
        self.home, self.work = os.path.join(work, name), work
        os.mkdir(self.home)
        self.bin = os.path.join(self.home, ".local", "bin")
        self.node, self.folder = os.path.join(self.bin, "currents-node.exe"), os.path.join(self.home, ".currents", "node")
        self.env = {k: v for k, v in os.environ.items() if not k.upper().startswith(("CURRENTS", "ISLANDMAIL", "PIP_", "UV_", "PSMODULEPATH"))}
        drive, rest = os.path.splitdrive(self.home)
        self.env.update(HOME=self.home, USERPROFILE=self.home, HOMEDRIVE=drive, HOMEPATH=rest, TEMP=work, TMP=work)

    def run(self, *argv):   # to a file: a node that goes on holds no pipe open
        with open(os.path.join(self.work, "said"), "wb+") as f:
            code = subprocess.run(argv, env=self.env, cwd=self.work, stdin=subprocess.DEVNULL, stdout=f, stderr=subprocess.STDOUT, timeout=900).returncode
            f.seek(0)
            return code, f.read().decode("utf-8", "replace")

    def cl(self, *args):
        return self.run(os.path.join(self.bin, "currents.exe"), *args)

    def install(self, script, *options):
        return self.run(POWERSHELL, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script, *options)

    def note(self, name="program.json"):
        try:
            with open(os.path.join(self.folder, name), encoding="utf-8") as f:
                return os.path.normcase(json.load(f).get("bin") or "") or None   # PATHEXT has .EXE: another spelling of the same file
        except FileNotFoundError:
            return None

    def runs(self):
        """The file that the node of this home runs from, or None."""
        ps = "Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -like \"*$env:FOLDER*config.json*\" -and $_.Name -like '*node*' } | ForEach-Object { $_.ExecutablePath }"
        said = subprocess.run([POWERSHELL, "-NoProfile", "-Command", ps], env=dict(os.environ, FOLDER=self.folder), capture_output=True, text=True).stdout.split("\n")
        said = [x.strip() for x in said if x.strip()]
        return said[0] if len(said) == 1 else said or None

    def build(self):
        """The version that the node says it is."""
        try:
            with urllib.request.urlopen("http://127.0.0.1:8787/api/node", timeout=5) as f:
                return (re.search(r"\d+\.\d+\.\d+$", str(json.load(f).get("build"))) or [None])[0]
        except (OSError, ValueError):
            return None

    def login(self):
        """What Windows starts at the next login, by the entry in the Run key, with this home."""
        import winreg
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Run") as k:
            line = winreg.QueryValueEx(k, "org.currents.node")[0]
        subprocess.Popen(line, env=self.env, cwd=self.work, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        until = time.monotonic() + 60
        while not self.build() and time.monotonic() < until:
            time.sleep(1)
        return line

    def is_from(self, path):
        now = self.runs()
        return isinstance(now, str) and os.path.normcase(now) == os.path.normcase(path)


def left_behind(work, home, own, dist, ours, before, new, way):
    """A node of v0.5.19 from a file of one's own, noted for the login; v0.5.20 over it; then DIST by WAY."""
    h, theirs = home(way), os.path.join(work, way + " node", "currents-node.exe")
    os.mkdir(os.path.dirname(theirs))
    shutil.copyfile(own, theirs)
    code, said = h.install(before, "-Tag", BEFORE)
    code2, said2 = h.cl("start", "moss", "--bin", theirs)
    if not check("%s: %s with a node from a file of one's own" % (way, BEFORE), code == code2 == 0 and h.is_from(theirs) and h.build() == BEFORE[1:], (said, said2, h.runs())):
        return
    if BETWEEN[1:] + " is out" in h.cl("update", "--check")[1]:
        code, said = h.cl("update")
    else:   # there is a newer one by now
        code, said = h.install(fetch(RELEASES + BETWEEN + "/install.ps1", os.path.join(work, "between.ps1")), "-Tag", BETWEEN)
    there = subprocess.run([h.node, "--version"], capture_output=True, text=True).stdout
    check("%s: %s is installed over it, and the node stays behind" % (way, BETWEEN), code == 0 and BETWEEN[1:] in there and h.is_from(theirs) and h.build() == BEFORE[1:],
          (said, there, h.runs(), h.build()))
    if way == "update":
        releases, share = tempfile.mkdtemp(prefix="releases-"), os.path.join(h.home, ".local", "share", "currents")
        folder = os.path.join(releases, "download", "v" + new)
        os.makedirs(folder)
        with open(os.path.join(folder, "install.ps1"), "w") as f:
            f.write("param([string]$Tag)\n& '%s' -From '%s'\n" % (ours, dist))
        for name in ("SHA256SUMS", "release.sigstore.json"):
            with open(os.path.join(folder, name), "w") as f:
                f.write("{}\n")
        with open(os.path.join(share, "check_release.py"), "w") as f:
            f.write("print('a stand-in for the check')\n")
        code, said = h.run(os.path.join(share, "venv", "Scripts", "python.exe"), "-c", UPDATE, os.path.join(share, "currents.py"),
                           "/" + releases.replace("\\", "/"), "v" + new)
        check("update: it says updated", code == 0 and "updated from %s to %s" % (BETWEEN[1:], new) in said, said)
    else:
        code, said = h.install(ours, "-From", dist)
        check("installer: it says whose program the node takes next", code == 0 and "your node's program was " + theirs in said, said)
        code, said = h.cl("restart")
    runs = lambda: h.is_from(h.node) and h.build() == new
    check("%s: and the new version runs" % way, code == 0 and runs(), (said, h.runs(), h.build()))
    code, said = h.cl("restart")
    check("%s:   after a plain restart, too" % way, code == 0 and runs(), (said, h.runs(), h.build()))
    code, said = h.cl("stop")
    line = h.login()
    check("%s:   and after the next login" % way, code == 0 and runs(), (said, line, h.runs(), h.build()))
    code, said = h.cl("check")
    check("%s:   check has nothing against the node" % way, "file of your own" not in said and "still runs" not in said, said)
    # What the page of v0.5.20 names, and then without the start at login.
    said = [h.cl("autostart", "--bin", h.node), h.cl("restart"), h.cl("autostart", "off"), h.cl("restart")]
    check("%s:   and with the start at login switched off" % way, not any(code for code, _ in said) and runs(), (said, h.runs(), h.build()))
    h.cl("stop")


def main():
    dist = os.path.abspath(sys.argv[1])
    if os.name != "nt" or "--here" not in sys.argv:
        sys.exit(__doc__)
    if "--no-admin" in sys.argv:
        check("whoever runs this has no administrator's rights", not ctypes.windll.shell32.IsUserAnAdmin())
    work = os.path.realpath(tempfile.mkdtemp(prefix="own file "))
    ours, homes = os.path.join(REPO, "install.ps1"), []

    def home(name):
        homes.append(Home(work, name))
        return homes[-1]
    try:
        h = home("first")
        code, said = h.install(ours, "-From", dist)
        check("a first install says how to go on, and speaks of no other program", code == 0 and "currents start NAME" in said and "your node's program" not in said
              and not os.path.exists(h.folder), said)
        code, said = h.cl("start", "moss")
        check("  the node runs from the installed file, and nothing is noted", code == 0 and h.is_from(h.node) and h.note() is None, (said, h.runs(), h.note()))
        code, said = h.install(ours, "-From", dist)
        check("over a running node of the installer's own: it names the restart", code == 0 and re.search(r"(?m)^  currents restart\s*$", said)
              and "your node's program" not in said and h.is_from(h.node), said)
        code, said = h.cl("restart")
        check("  which goes on with it", code == 0 and h.is_from(h.node) and "its program: " + h.node in said and h.note() is None, (said, h.runs(), h.note()))
        h.cl("autostart", "off")
        h.cl("stop")

        h, own = home("own"), os.path.join(work, "my node", "currents-node-x86_64-windows.exe")
        os.mkdir(os.path.dirname(own))
        fetch(RELEASES + BEFORE + "/currents-node-x86_64-windows.exe", own)
        before = fetch(RELEASES + BEFORE + "/install.ps1", os.path.join(work, "before.ps1"))
        new = re.search(r"\d+\.\d+\.\d+", subprocess.run([os.path.join(dist, "currents-node-x86_64-windows.exe"), "--version"], capture_output=True, text=True).stdout)[0]
        for way in "update", "installer":
            left_behind(work, home, own, dist, ours, before, new, way)
        code, said = h.install(before, "-Tag", BEFORE)
        check("%s by its own installer" % BEFORE, code == 0, said)
        code, said = h.cl("start", "moss", "--bin", own)
        if not check("  a node from a file of one's own, noted for the login", code == 0 and h.is_from(own) and h.note("autostart.json") == os.path.normcase(own), (said, h.runs())):
            return
        code, said = h.install(ours, "-From", dist)
        check("this version is installed: it says whose program the node takes next, and how to keep one's own", code == 0 and "your node's program was " + own in said
              and "--bin" in said and "currents start NAME" not in said and h.note() == os.path.normcase(h.node) == h.note("autostart.json") and h.is_from(own), (said, h.note(), h.runs()))
        code, said = h.cl("restart")
        check("  a plain restart takes the installed one", code == 0 and h.is_from(h.node) and "its program: " + h.node in said, (said, h.runs()))
        code, said = h.cl("restart", "--bin", own)
        check("one's own again, by --bin: a newer one is named", code == 0 and h.is_from(own) and "a newer one, " in said and h.note() == os.path.normcase(own), (said, h.runs()))
        code, said = h.cl("restart")
        check("  and a plain restart stays with it", code == 0 and h.is_from(own), (said, h.runs()))
        code, said = h.cl("check")
        check("  check names the way to the installed one, and no path of this person", "from a file of your own" in said and "restart --bin" in said and work not in said, said)
        code, said = h.cl("autostart", "off")
        check("without the start at login the note stays", code == 0 and h.note() == os.path.normcase(own) and h.note("autostart.json") is None, (said, h.note()))
        code, said = h.cl("restart")
        check("  and counts", code == 0 and h.is_from(own), (said, h.runs()))
        code, said = h.install(ours, "-From", dist)
        check("the installer once more", code == 0 and h.note() == os.path.normcase(h.node), said)
        os.unlink(own) if h.cl("stop")[0] == 0 and not h.runs() else None
        code, said = h.cl("restart")
        check("  one's own file is gone, and the node runs from the installed one", code == 0 and not os.path.exists(own) and h.is_from(h.node), (said, h.runs()))
    finally:
        for h in homes:
            if os.path.exists(os.path.join(h.bin, "currents.exe")):
                h.cl("autostart", "off")
                h.cl("stop")
        print("%d failed%s" % (len(FAILED), ": " + "; ".join(FAILED) if FAILED else ""), flush=True)


if __name__ == "__main__":
    main()
    sys.exit(1 if FAILED else 0)   # here, as main also returns early, where a way can't go on

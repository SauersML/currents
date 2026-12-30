#!/usr/bin/env python3
"""Windows: which program the node runs from after the installer, by install.ps1 as people run it. The last word counts: a file of one's own
that was named with --bin, or what the installer put there later. Also a first install, and one over a running node of the installer's own.

  python tests/own_file.py DIST --here [--no-admin]
DIST: a build's files, as for -From. --no-admin: it is red if whoever runs it has administrator's rights

Each way has a home folder of its own, but the entry in the Run key and the port 8787 are this user's: --here says that they may be used.
It is for GitHub's computers.
"""
import ctypes
import json
import os
import re
import subprocess
import sys
import tempfile
import time
import urllib.request

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RELEASES = "https://github.com/SauersML/currents/releases/download/"
BEFORE = "v0.5.19"   # its installer leaves the path in autostart.json alone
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
        return self.run("powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script, *options)

    def note(self, name="program.json"):
        try:
            with open(os.path.join(self.folder, name), encoding="utf-8") as f:
                return os.path.normcase(json.load(f).get("bin") or "") or None   # PATHEXT has .EXE: another spelling of the same file
        except FileNotFoundError:
            return None

    def runs(self):
        """The file that the node of this home runs from, or None."""
        ps = "Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -like \"*$env:FOLDER*config.json*\" -and $_.Name -like '*node*' } | ForEach-Object { $_.ExecutablePath }"
        said = subprocess.run(["powershell", "-NoProfile", "-Command", ps], env=dict(os.environ, FOLDER=self.folder), capture_output=True, text=True).stdout.split("\n")
        said = [x.strip() for x in said if x.strip()]
        return said[0] if len(said) == 1 else said or None

    def is_from(self, path):
        now = self.runs()
        return isinstance(now, str) and os.path.normcase(now) == os.path.normcase(path)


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
        code, said = h.install(fetch(RELEASES + BEFORE + "/install.ps1", os.path.join(work, "before.ps1")), "-Tag", BEFORE)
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

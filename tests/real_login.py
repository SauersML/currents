#!/usr/bin/env python3
"""`currents restart` brings over an installation that v0.4.4's own join.sh has made, with the system's own launchd, systemd or cron:
tests/bring_over.py has stand-ins for them. Killed at every step, with a start that goes wrong, twice in a
row, without a session bus, and with the start file changed in between. After each all mail
is there, one node runs, the system starts it again when it is killed, and nothing is left under the old name.

  python3 tests/real_login.py DIST      DIST: a release's files, as the build lays them out

It sets up the real home of whoever runs it, so it runs only on GitHub's computers.
"""
import os
import re
import shutil
import signal
import subprocess
import sys
import time

REAL = dict(os.environ)
from bring_over import BROKEN, LETTERS, STEPS  # noqa: E402

os.environ.clear()
os.environ.update(REAL)  # the suites work in a throwaway home; this one is about the real one

MAC, HOME = sys.platform == "darwin", os.path.expanduser("~")
REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OLD, NEW, BIN = os.path.join(HOME, ".islandmail"), os.path.join(HOME, ".currents"), os.path.join(HOME, ".local", "bin")
KEPT = os.path.join(os.environ.get("RUNNER_TEMP") or "/tmp", "real-login")
CLIENT = os.path.join(HOME, ".local", "share", "currents", "currents.py")
PYTHON = os.path.join(HOME, ".local", "share", "currents", "venv", "bin", "python")
FAILED = []


def check(what, ok, more=""):
    print("PASS" if ok else "FAIL", what, "" if ok else more, flush=True)
    if not ok:
        FAILED.append(what)
    return ok


def out(*argv, **env):
    p = subprocess.run(argv, capture_output=True, text=True, errors="replace", env=dict(ENV, **env), timeout=600, stdin=subprocess.DEVNULL)
    return p.returncode, (p.stdout + p.stderr).strip()


def currents(*args, broken=None, **env):
    return out(PYTHON, *(["-c", BROKEN, CLIENT, *map(str, broken)] if broken else [CLIENT]), *args, **env)


def nodes():
    return [int(p) for p in out("pgrep", "-f", "--", "-node run %s/" % re.escape(HOME))[1].split() if p.isdigit()]


def waited(ok, secs=60):
    until = time.monotonic() + secs
    while not ok():
        if time.monotonic() > until:
            return False
        time.sleep(0.5)
    return True


class Launchd:
    kind, folder, names = "launchd", os.path.join(HOME, "Library", "LaunchAgents"), ("org.islandmail.node", "org.currents.node")

    def file(self, new):
        return os.path.join(self.folder, self.names[new] + ".plist")

    def on(self, new):
        return out("launchctl", "print", "gui/%d/%s" % (os.getuid(), self.names[new]))[0] == 0

    def off(self):
        for n in (0, 1):
            out("launchctl", "bootout", "gui/%d/%s" % (os.getuid(), self.names[n]))
            waited(lambda: not self.on(n))

    def start_old(self):
        waited(lambda: out("launchctl", "bootstrap", "gui/%d" % os.getuid(), self.file(0))[0] == 0 or self.on(0))


class Systemd(Launchd):
    kind, folder, names = "systemd", os.path.join(HOME, ".config", "systemd", "user"), ("islandmail-node", "currents-node")

    def file(self, new):
        return os.path.join(self.folder, self.names[new] + ".service")

    def on(self, new):
        return out("systemctl", "--user", "is-active", self.names[new])[0] == 0 and out("systemctl", "--user", "is-enabled", self.names[new])[0] == 0

    def off(self):
        for n in (0, 1):
            out("systemctl", "--user", "disable", "--now", self.names[n])
        out("systemctl", "--user", "daemon-reload")

    def start_old(self):
        out("systemctl", "--user", "daemon-reload")
        out("systemctl", "--user", "enable", "--now", self.names[0])


class Cron:
    kind = "cron"

    def on(self, new):
        table = out("crontab", "-l")[1]
        return ("/.currents/" in table) == bool(new) and ("islandmail" in table) != bool(new) and table.count("@reboot") == 1

    def off(self):
        pass

    def file(self, new):
        return None

    def start_old(self):
        subprocess.run(["crontab", os.path.join(KEPT, "crontab")], check=True)
        line = next(l for l in out("crontab", "-l")[1].splitlines() if l.startswith("@reboot"))
        subprocess.Popen(["/bin/sh", "-c", line[len("@reboot"):]], env=ENV, stdin=subprocess.DEVNULL, start_new_session=True)


def stop(by):
    by.off()
    for p in nodes():
        try:
            os.kill(p, signal.SIGKILL)
        except OSError:
            pass
    waited(lambda: not nodes())


def works(by, what, new):
    ok = waited(lambda: currents("--as", "moss", "whoami")[0] == 0, 90)
    said = currents("--as", "moss", "read", "--latest", "50")[1]
    ok = check("%s: all mail is there, and one node runs" % what, ok and len(nodes()) == 1 and all(said.count("> " + t) == 1 for t in LETTERS), (nodes(), said[-600:])) and ok
    ok = check("%s: %s has it under the %s name alone" % (what, by.kind, ("old", "new")[new]), waited(lambda: by.on(new), 10) and (by.kind == "cron" or not by.on(not new)
               and os.path.exists(by.file(new)) and not os.path.lexists(by.file(not new)))) and ok
    real, link = (NEW, OLD) if new else (OLD, NEW)
    return check("%s: the folder is where it belongs" % what, os.path.isdir(real) and not os.path.islink(real) and (os.readlink(OLD) == ".currents" if new else not os.path.lexists(link))) and ok


def fresh(by):
    stop(by)
    for p in (OLD, NEW):
        if os.path.islink(p):
            os.unlink(p)
        elif os.path.isdir(p):
            shutil.rmtree(p)
    for end in ("", ".lock", "-done"):
        if os.path.lexists(NEW + "-moving" + end):
            os.unlink(NEW + "-moving" + end)
    shutil.copytree(os.path.join(KEPT, "folder"), OLD, symlinks=True)
    if by.file(0):
        if os.path.lexists(by.file(1)):
            os.unlink(by.file(1))
        shutil.copy2(os.path.join(KEPT, "start"), by.file(0))
    by.start_old()
    waited(lambda: currents("--as", "moss", "whoami")[0] == 0, 90)


def main():
    if os.environ.get("GITHUB_ACTIONS") != "true":
        sys.exit("only on GitHub's computers: it sets up the home it runs in")
    dist, by = os.path.abspath(sys.argv[1]), Launchd() if MAC else Cron() if "--cron" in sys.argv else Systemd()
    if by.kind == "systemd":
        ENV["XDG_RUNTIME_DIR"] = "/run/user/%d" % os.getuid()
    elif by.kind == "cron":  # as on a computer without systemd for its users
        for k in ("XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"):
            ENV.pop(k, None)
    for p in (OLD, NEW, os.path.join(HOME, ".local", "share", "islandmail"), os.path.join(HOME, ".local", "share", "currents")):
        if os.path.islink(p):
            os.unlink(p)
        elif os.path.lexists(p):
            shutil.rmtree(p)
    for n in ("currents", "currents-node", "islandmail", "islandmail-node"):
        if os.path.lexists(os.path.join(BIN, n)):
            os.unlink(os.path.join(BIN, n))
    if os.path.lexists(KEPT):
        shutil.rmtree(KEPT)
    os.makedirs(KEPT)
    for f in ("install.sh", "join.sh"):
        rc, said = out("curl", "-fsSL", "--retry", "3", "-o", os.path.join(KEPT, f), "https://github.com/SauersML/currents/releases/download/v0.4.4/" + f)
        if rc:
            sys.exit("v0.4.4's %s can't be fetched: %s" % (f, said))
    # That installer by itself takes the newest release, which from v0.5.14 on has no files under the old name. join.sh keeps what is installed.
    # It takes the newest cryptography, which an Intel Mac would have to compile (from 49 on): the ready-made one.
    rc, said = out("bash", os.path.join(KEPT, "install.sh"), "--tag", "v0.4.4", PIP_ONLY_BINARY="cryptography")
    if not check("v0.4.4's install.sh installs v0.4.4", rc == 0 and out(os.path.join(BIN, "islandmail-node"), "--version")[1].split()[1:2] == ["0.4.4"], said[-1500:]):
        sys.exit(1)
    rc, said = out("bash", os.path.join(KEPT, "join.sh"), "--start", "moss", "--no-test", "--ref", "v0.4.4")
    if not check("v0.4.4's join.sh sets it up, with %s" % by.kind, rc == 0 and by.on(0), said[-1500:]):
        sys.exit(1)
    for t in LETTERS:
        out(os.path.join(BIN, "islandmail"), "--as", "moss", "send", "--to", "moss", t)
    rc, said = out("bash", os.path.join(REPO, "install.sh"), "--from", dist)
    check("this version is installed over it", rc == 0, said[-1500:])
    if not works(by, "before", 0):
        sys.exit(1)
    if by.kind == "cron":
        with open(os.path.join(KEPT, "crontab"), "w") as f:
            f.write(out("crontab", "-l")[1] + "\n")
    stop(by)
    shutil.copytree(OLD, os.path.join(KEPT, "folder"), symlinks=True)
    if by.file(0):
        shutil.copy2(by.file(0), os.path.join(KEPT, "start"))

    fresh(by)
    began = time.monotonic()
    rc, said = currents("restart")
    check("restart brings it over, in %.1f s" % (time.monotonic() - began), rc == 0 and "under Currents" in said, said)
    works(by, "brought over", 1)
    if by.kind != "cron":
        was = nodes()
        for p in was:
            os.kill(p, signal.SIGKILL)
        check("killed, %s starts it again under its new name" % by.kind, waited(lambda: nodes() and nodes() != was, 60), nodes())
        works(by, "started again", 1)
    rc, said = currents("restart")
    check("a second restart is an ordinary one", rc == 0 and "under Currents" not in said, said)
    works(by, "restarted twice", 1)

    fresh(by)
    rc, said = currents("restart", broken=("start_moved", 1))
    check("a start that goes wrong: everything is as it was", rc == 0 and "Everything is as it was" in said, said)
    works(by, "after a start that went wrong", 0)
    rc, said = currents("restart")
    check("and the next restart brings it over", rc == 0 and "under Currents" in said, said)
    works(by, "after that", 1)

    if by.kind == "systemd":  # as after su: systemd runs the node, and `systemctl --user` reaches nothing
        alone = ("env", "-u", "XDG_RUNTIME_DIR", "-u", "DBUS_SESSION_BUS_ADDRESS", PYTHON, CLIENT, "restart")
        fresh(by)
        was = nodes()
        check("without a session bus systemctl --user fails here", out("env", "-u", "XDG_RUNTIME_DIR", "-u", "DBUS_SESSION_BUS_ADDRESS", "systemctl", "--user", "show-environment")[0] != 0)
        rc, said = out(*alone)
        check("without a session bus: it stays, and says why", rc == 0 and "can't be reached from this session" in said and nodes() != was, said)
        works(by, "without a session bus", 0)
        time.sleep(15)  # systemd starts one that ended again after 10 s: a second node would show now
        works(by, "without a session bus, 15 s later", 0)
        currents("restart", CURRENTS_TEST_KILL_AT="moved")
        rc, said = out(*alone)
        check("cut off, and then without a session bus: it says so", rc == 1 and "can't be finished from here" in said, said)
        rc, said = currents("restart")
        check("and the next restart with one does it", rc == 0, said)
        works(by, "after a restart without a session bus", 1)
    if by.file(0):  # somebody writes the start file anew in between
        for step in ("stopped", "moved"):
            fresh(by)
            currents("restart", CURRENTS_TEST_KILL_AT=step)
            with open(by.file(0), encoding="utf-8") as f:
                text = f.read()
            with open(by.file(0), "w", encoding="utf-8") as f:
                f.write(text.replace("</dict></plist>", "<key>EnvironmentVariables</key><dict><key>NO_PROXY</key><string>kettle.example</string></dict>\n</dict></plist>") if MAC
                        else text.replace("[Service]\n", "[Service]\nEnvironment=\"NO_PROXY=kettle.example\"\n"))
            for n in (1, 2):
                rc, said = currents("restart")
                there = [p for p in (by.file(0), by.file(1)) if os.path.lexists(p)]
                check("start file changed when %s: restart %d keeps the change, in one file" % (step, n), rc == 0 and len(there) == 1 and "kettle.example" in open(there[0]).read(), (rc, there, said[-600:]))
            works(by, "start file changed when %s" % step, 1)

    # A crontab is one line that changes, without files to prepare; only systemd is told which unit starts at login.
    for step in [s for s in STEPS if by.kind != "cron" or s not in ("preparing start", "put")] + ["enabled"] * (by.kind == "systemd"):
        fresh(by)
        rc, said = currents("restart", CURRENTS_TEST_KILL_AT=step)
        check("killed when %s" % step, rc == 9, (rc, said[-600:]))
        rc, said = currents("restart")
        check("killed when %s: the next restart does it" % step, rc == 0, said[-600:])
        works(by, "killed when %s" % step, 1)
    stop(by)
    if by.file(1) and os.path.lexists(by.file(1)):
        os.unlink(by.file(1))
    if by.kind == "cron":
        out("crontab", "-r")
    print("\n%d failed" % len(FAILED))
    sys.exit(1 if FAILED else 0)


ENV = {k: v for k, v in os.environ.items() if not k.startswith(("CURRENTS_", "ISLANDMAIL_"))}
if __name__ == "__main__":
    main()

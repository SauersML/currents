#!/usr/bin/env python3
"""macOS and Linux: the system starts the node from a program that somebody put there themselves, and the installer changes neither that nor the
service's file. `check` says that the node stayed behind, without any path, as what it prints is passed on. `restart` and `update` say which
program runs and what helps: a line for a program, and for a script what it has to start. A real node; launchctl and systemctl are stand-ins,
so nothing of the computer's own is touched. The line itself with the real systemd is played before a release.

  python3 tests/own_service.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import contextlib
import os
import plistlib
import re
import shlex
import shutil
import signal
import socket
import subprocess
import sys

from two_nodes import check, client_module, free_port, not_played, report, suite_args

# Starts anew what the service's file names, as launchd and systemd do. Its one service is the one in this home.
STAND_IN = r'''#!%s
import glob, os, plistlib, shlex, signal, subprocess, sys, time
home, me, a = os.environ["HOME"], os.path.basename(sys.argv[0]), sys.argv[1:]
note, refuses = os.path.join(home, "service.pid"), os.path.join(home, "refuses")
pid = int(open(note).read()) if os.path.exists(note) else 0
def runs():
    r = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True).stdout.strip() if pid else ""
    return bool(r) and not r.startswith("Z")
if "print" in a: print("\tpid = %%d" %% pid)
elif "show" in a: print(pid)
elif "reset-failed" in a and os.path.exists(refuses) and open(refuses).read() == "once": os.unlink(refuses)
elif "bootstrap" in a and os.path.exists(refuses): sys.exit(1)
elif "restart" in a or "kickstart" in a:
    if runs(): os.kill(pid, signal.SIGTERM)
    while runs(): time.sleep(0.1)
    if os.path.exists(refuses): sys.exit(1)
    if me == "launchctl":
        with open(glob.glob(home + "/Library/LaunchAgents/*.plist")[0], "rb") as f: argv = plistlib.load(f)["ProgramArguments"]
    else:
        with open(glob.glob(home + "/.config/systemd/user/*.service")[0]) as f: argv = shlex.split(f.read().partition("ExecStart=")[2].splitlines()[0])
    with open(os.path.join(home, "service.log"), "ab") as log:
        p = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
    with open(note, "w") as f: f.write(str(p.pid))
'''
UPDATE = r"""
import importlib.util, sys
s = importlib.util.spec_from_file_location("im", sys.argv[1]); im = importlib.util.module_from_spec(s); s.loader.exec_module(im)
im.ask_github = lambda *a, **k: (im.version_of(im.VERSION), None, True)
sys.argv[1:] = ["update"]
im.main()
"""


def main():
    a, work = suite_args("currents")
    if os.name == "nt":
        not_played("Windows has no such file; tests/own_file.py has its way", work)
    work, im = os.path.realpath(work), client_module()
    home, theirs = os.path.join(work, "odd h\u00f6me"), os.path.join(work, "my \u00f6wn door")
    bins, share, stand = (os.path.join(home, ".local", *x) for x in (("bin",), ("share", "currents"), ("stand",)))
    for folder in theirs, bins, share, stand:
        os.makedirs(folder)
    config, client, installed = os.path.join(home, ".currents", "node", "config.json"), os.path.join(share, "currents.py"), os.path.join(bins, "currents-node")
    for name in "launchctl", "systemctl", "crontab":
        with open(os.path.join(stand, name), "w") as f:
            f.write(STAND_IN % sys.executable if name != "crontab" else "#!/bin/sh\nexit 1\n")
        os.chmod(os.path.join(stand, name), 0o700)
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CURRENTS_", "ISLANDMAIL_"))}
    env.update(PATH=os.pathsep.join((stand, bins, "/usr/bin", "/bin", "/usr/sbin", "/sbin")))
    with open(a.currents, encoding="utf-8") as f:
        text = f.read()

    def install(version):
        """The client says it is VERSION, and so does the program at the installer's place, which only that is asked of."""
        with open(client, "w", encoding="utf-8") as f:
            f.write(text.replace('VERSION = "%s"' % im.VERSION, 'VERSION = "%s"' % version))
        with open(installed, "w") as f:
            f.write("#!/bin/sh\necho currents-node %s\n" % version)
        os.chmod(installed, 0o700)

    def cl(*args):
        r = subprocess.run([sys.executable, *(["-c", UPDATE, client] if args == ("update",) else [client, *args])], env=dict(env, HOME=home), cwd=work,
                           stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, encoding="utf-8", errors="replace", timeout=180)
        return r.returncode, r.stdout

    def service(*argv):
        file = os.path.join(home, *(("Library", "LaunchAgents", "org.currents.node.plist") if sys.platform == "darwin" else (".config", "systemd", "user", "currents-node.service")))
        os.makedirs(os.path.dirname(file), exist_ok=True)
        with open(file, "wb") as f:
            if sys.platform == "darwin":
                plistlib.dump({"Label": "org.currents.node", "ProgramArguments": list(argv)}, f)
            else:
                f.write(("[Service]\nExecStart=%s\n" % " ".join('"%s"' % x for x in argv)).encode())
        return file

    def no_path(what, *outs):
        found = [x for x in (home, theirs, work, os.path.basename(home), os.path.basename(theirs), ".service", ".plist", ascii(os.path.basename(home))[1:-1]) for out in outs if x in out]
        check(what, not found, (found, outs))

    install("99.0.0")
    own = os.path.join(theirs, "currents-node")
    shutil.copy2(a.bin, own)
    try:
        rc, out = cl("start", "moss", "--no-relay", "--no-notify", "--bin", own, "--api", "127.0.0.1:%d" % free_port(), "--listen", "127.0.0.1:%d" % free_port(socket.SOCK_DGRAM))
        if not check("moss has a node", rc == 0, out):
            return
        release, script = os.path.join(theirs, "currents-node-x86_64-linux"), os.path.join(theirs, "start it.sh")
        shutil.copy2(a.bin, release)
        with open(script, "w") as f:
            f.write('#!/bin/sh\nexec "%s" run "$1"\n' % own)
        os.chmod(script, 0o700)
        for what, runs, argv in (("a program", own, (own, "run", config)), ("its name in a release", release, (release, "run", config)), ("a script", own, (script, config))):
            file = service(*argv)
            rc, out = cl("restart")
            help_ = out.partition("To take it: ")[2].strip()
            check("%s: restart says which one runs, and that a newer one is installed" % what,
                  rc == 0 and "its program: %s, %s" % (runs, im.VERSION) in out and "a newer one, 99.0.0, is at " + installed in out, out)
            if what == "a script":
                check("  that it can't be known is said first", out.startswith("currents: %s starts something of your own; whether" % file), out)
                check("  and what it has to start", help_ == "%s starts something of your own, and that has to start %s" % (file, installed), out)
            else:
                check("  and the line that helps", help_.startswith("mv -n ") and help_.endswith(" && currents restart") and "ln -s" in help_, out)
            rc, said = cl("check")
            rc2, as_json = cl("check", "--json")
            row = re.search(r"(?m)^program .*$", said)
            check("  check says that it stayed behind, and who says more", rc == rc2 == 1 and row and "still runs %s" % im.VERSION in row[0] and "a program of your own" in row[0]
                  and row[0].endswith(": currents restart") and "a program of your own" in as_json, said)
            no_path("  without any path", said, as_json)
            rc, out = cl("update")
            check("  update ends with the same help, and with 1", rc == 1 and "but the node still runs %s: %s" % (im.VERSION, help_) in out, out)
            if what == "a script":
                continue
            line = help_[:-len(" && currents restart")]
            aside = "%s-%s.old" % (runs, im.VERSION)
            shutil.copy2(runs, runs + ".kept")
            with open(aside, "w") as f:
                f.write("somebody's")
            r = subprocess.run(line, shell=True, stdin=subprocess.DEVNULL, capture_output=True, text=True)
            check("  a name that was taken after the line was made: nothing is overwritten, and it stops", r.returncode and open(aside).read() == "somebody's"
                  and not os.path.islink(runs) and os.path.getsize(runs) == os.path.getsize(a.bin), (r, os.listdir(theirs)))
            line = cl("restart")[1].partition("To take it: ")[2].strip()[:-len(" && currents restart")]
            r = subprocess.run(line, shell=True, stdin=subprocess.DEVNULL, capture_output=True, text=True)
            check("  taken before: the next name is free", not r.returncode and open(aside).read() == "somebody's" and os.path.getsize(aside + "-2") == os.path.getsize(a.bin)
                  and os.path.samefile(runs, installed), (line, r, os.listdir(theirs)))
            os.unlink(runs)
            os.rename(runs + ".kept", runs)
        # A script that isn't there or may not be run: said while the node still runs, and that one goes on. What a script does can't be known, so then
        # that is said before, and if no node comes, how to start one by hand.
        runs_now = lambda: [pid for pid, cmd in im.command_lines().items() if cmd.endswith(" run " + config)]
        before = runs_now()
        for what in "isn't there", "is no program that may be run":
            if what == "isn't there":
                os.rename(script, script + ".away")
            else:
                shutil.copy2(script + ".away", script)
                os.chmod(script, 0o600)
            rc, out = cl("restart")
            check("a script that %s: nothing is stopped, and it is said" % what, rc == 1 and "nothing was changed, as the node wouldn't start again: %s starts %s, and that %s" % (file, script, what) in out
                  and "To start it anew without this look: " in out and len(before) == 1 and before == runs_now(), (out, before))
        with open(script, "w") as f:
            f.write("#!/bin/sh\nexit 1\n")
        os.chmod(script, 0o700)
        rc, out = cl("restart")
        by_hand = out.partition("To start it by hand until then: ")[2].strip()
        check("a script that starts nothing: said before that it isn't known, and then that the node is down", rc == 1 and not runs_now()
              and out.startswith("currents: %s starts something of your own; whether that starts the node again isn't known here\n" % file) and "and it is down: look at what %s starts" % file in out, out)
        check("  with the line that starts it by hand", shlex.split(by_hand)[1:] == ["run", config] and os.path.samefile(shlex.split(by_hand)[0], own), out)
        # The system refuses, as systemd does after five starts in ten seconds: then what it starts is started without it.
        service(own, "run", config)
        check("the service has its node again", cl("restart")[0] == 0 and len(runs_now()) == 1)
        for how in ("always",) if sys.platform == "darwin" else ("once", "always"):
            with open(os.path.join(home, "refuses"), "w") as f:
                f.write(how)
            rc, out = cl("restart")
            alone = [pid for pid, cmd in im.command_lines().items() if cmd.endswith(" run " + config)]
            with open(os.path.join(home, "service.pid")) as f:
                served = int(f.read()) in alone
            check("the system refuses (%s): %s" % (how, "it is asked again, and has the node" if how == "once" else "the node runs, and it is said that nothing starts it again"),
                  rc == 0 and len(alone) == 1 and "the node runs again" in out and ("but not by its service" in out) == (how != "once") and served == (how == "once") and "its program: " + own in out, (out, alone, served))
        rc, out = cl("restart", "--bin", release)
        check("  and one that somebody names then is taken", rc == 0 and "but not by its service" in out and "its program: " + release in out, out)
        os.unlink(os.path.join(home, "refuses"))
        # A program that somebody built, newer than what is installed.
        install("0.4.9")
        service(own, "run", config)
        cl("restart")
        rc, said = cl("check")
        check("a newer one of one's own isn't behind", "0.4.9 is installed, and the node runs %s, from a file of your own" % im.VERSION in said and "still runs" not in said, said)
        rc, out = cl("update")
        check("  nor for update", rc == 0 and "still runs" not in out and " mv " not in out, out)
    finally:
        for pid, line in im.command_lines().items():
            if line.startswith(theirs + os.sep) and line.endswith(" run " + config):
                with contextlib.suppress(ProcessLookupError):
                    os.kill(pid, signal.SIGTERM)
        report(work)


if __name__ == "__main__":
    main()

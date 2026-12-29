#!/usr/bin/env python3
"""A computer set up by a real release, in the folders from before the new name, gets this build: installed by the releases' own
installers, with letters, a current, a file, keys, a trust list and the settings of agent programs as that release wrote them. A second
computer, on the same release, is its peer, and stays as it is until the end. Looked at: before the restart, after it, with the move
killed at every step, after going back to that release and forth again, and after the peer has moved too. Each time every letter is there
once, both ways of writing work, and the keys, the trust list and the settings are what they were.

  python3 tests/move_released.py --bin target/release/currents-node --currents clients/currents.py [--releases DIR] [--half 0.5.9] [--workdir DIR]

DIR/0.5.9 holds that release's files (Linux, x86_64); without it they come from GitHub, as does v0.4.4, with which each home begins.
systemctl, launchctl, crontab and claude are the stand-ins of tests/bring_over.py: nothing touches the real home. Linux and macOS.
"""
import argparse
import hashlib
import json
import lzma
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import time
import urllib.request

from bring_over import STAND_IN, STEPS
from two_nodes import check, free_port, report, wait_for, work_directory

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
VERSIONS = ["v0.5.4", "v0.5.6", "v0.5.7", "v0.5.8", "v0.5.9", "v0.5.10", "v0.5.11", "v0.5.12", "v0.5.13"]
AT = "https://github.com/SauersML/currents/releases/download/"
PLAT = {"darwin": "aarch64-macos"}.get(sys.platform, "x86_64-linux")
# What is as it was after the move, byte for byte: keys, who is trusted, what the user chose.
KEPT = r"identities/.*\.json$|node/node\.seed$|node/members\.json$|node/.*\.key$|node/kel.*"
NOT_KEPT = r"\.lock$|\.log$|\.pid$|/data/|notify/|\.tmp$|sessions|cache|\.last$"


def sha(path):
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


# `currents update` of an older client, to this build: what it would fetch lies in the folder AT, and the check of the signature, which a build
# of one's own can't pass, is a stand-in (tests/signed_install.py has the real one). All the rest is the older client's own.
UPDATE = r'''
import importlib.util, os, sys
s = importlib.util.spec_from_file_location("im", sys.argv[1]); im = importlib.util.module_from_spec(s); s.loader.exec_module(im)
im.ask_github = lambda *a, **k: ((9, 9, 9, 10 ** 6), None, True)
im.RELEASES = "file://" + sys.argv[2] + "/latest"
sys.argv[1:] = ["update"]
im.main()
'''


class Release:
    def __init__(self, tag, a, work):
        self.tag, self.dir = tag, os.path.join(a.releases or "", tag[1:])
        if not (a.releases and os.path.isdir(self.dir)):
            self.dir = None
            self.script = os.path.join(work, "install-%s.sh" % tag)
            if not os.path.exists(self.script):
                with urllib.request.urlopen(AT + tag + "/install.sh", timeout=120) as r, open(self.script, "wb") as f:
                    f.write(r.read())
        else:
            self.script = os.path.join(self.dir, "install.sh")

    def argv(self):
        return ["bash", self.script] + (["--from", self.dir] if self.dir else ["--tag", self.tag])


def this_build(a, work):
    """The files of a release made of this tree, as build.yml lays them out."""
    d = os.path.join(work, "dist")
    os.makedirs(d)
    for f in ("currents.py", "requirements.txt", "pi-currents.ts"):
        shutil.copy2(os.path.join(REPO, "clients", f), d)
    shutil.copy2(os.path.join(REPO, "clients", "opencode-currents", "index.js"), os.path.join(d, "opencode-currents.js"))
    shutil.copy2(a.bin, os.path.join(d, "currents-node-" + PLAT))
    for f in ("install.sh", "join.sh"):
        shutil.copy2(os.path.join(REPO, f), d)
    with open(a.bin, "rb") as f, lzma.open(os.path.join(d, "currents-node-" + PLAT + ".xz"), "wb", preset=0) as packed:
        shutil.copyfileobj(f, packed, 1 << 20)
    with open(os.path.join(d, "SHA256SUMS"), "w") as f:
        f.write("".join("%s  %s\n" % (sha(os.path.join(d, n)), n) for n in sorted(os.listdir(d)) if n != "SHA256SUMS"))
    return ["bash", os.path.join(d, "install.sh"), "--from", d]


class Computer:
    def __init__(self, work, name, agent):
        self.agent, self.dir = agent, os.path.join(work, name)
        self.kept, self.state, tools = self.dir + "-kept", os.path.join(work, name + "-state"), os.path.join(work, name + "-tools")
        self.bin, self.share = os.path.join(self.dir, ".local", "bin"), os.path.join(self.dir, ".local", "share")
        self.old, self.new = os.path.join(self.dir, ".islandmail"), os.path.join(self.dir, ".currents")
        self.api, self.udp = free_port(), free_port(socket.SOCK_DGRAM)
        for d in (self.dir, self.state, tools, *(os.path.join(self.dir, x) for x in (".codex", ".claude", ".gemini"))):
            os.makedirs(d, mode=0o700)
        for n in ("launchctl", "systemctl", "crontab", "claude"):
            with open(os.path.join(tools, n), "w") as f:
                f.write(STAND_IN % {"python": sys.executable})
            os.chmod(os.path.join(tools, n), 0o755)
        for n in ("codex", "gemini"):
            with open(os.path.join(tools, n), "w") as f:
                f.write("#!/bin/sh\necho 1.0.0\n")
            os.chmod(os.path.join(tools, n), 0o755)
        with open(os.path.join(self.dir, ".claude.json"), "w") as f:
            f.write('{"numStartups": 7, "mcpServers": {"birds": {"type": "stdio", "command": "birds", "args": []}}}')
        with open(os.path.join(self.dir, ".codex", "config.toml"), "w") as f:
            f.write('model = "o5"\n\n[mcp_servers.birds]\ncommand = "birds"\n')
        clean = {k: v for k, v in os.environ.items() if not re.match(r"CURRENTS_|ISLANDMAIL_|CLAUDE|CODEX|PI_|OPENCODE|ANTIGRAVITY|GEMINI|XDG_|AI_AGENT|PYTHON", k)}
        # The address stands here, so that a client that has lost its folder doesn't ask the real node of this computer.
        self.env = dict(clean, HOME=self.dir, STAND_IN=self.state, PATH=os.pathsep.join([self.bin, tools, clean["PATH"]]),
                        CURRENTS_URL="http://127.0.0.1:%d" % self.api, ISLANDMAIL_URL="http://127.0.0.1:%d" % self.api)
        self.unit = None

    def run(self, *argv, timeout=900, **env):
        p = subprocess.run(list(argv), env=dict(self.env, **env), cwd=self.dir, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                           encoding="utf-8", errors="replace", timeout=timeout)
        return p.returncode, p.stdout.strip()

    def cl(self, *args, **env):
        name = "currents" if os.path.exists(os.path.join(self.bin, "currents")) else "islandmail"
        return self.run(os.path.join(self.bin, name), *args, **env)

    def install(self, argv, what):
        rc, out = self.run(*argv)
        check("%s: installed" % what, rc == 0, out[-700:])
        return out

    def running(self):
        out = subprocess.run(["ps", "-A", "-ww", "-o", "pid=,stat=,args="], capture_output=True, text=True, errors="replace").stdout
        return [int(line.split()[0]) for line in out.splitlines() if self.dir + "/" in line and re.search(r"-node run ", line) and line.split()[1][0] != "Z"]

    def stop(self):
        for f in os.listdir(self.state):
            if f.endswith(".run"):
                try:
                    with open(os.path.join(self.state, f)) as fh:
                        os.kill(json.load(fh)[0], signal.SIGKILL)
                except (OSError, ValueError):
                    pass
                os.unlink(os.path.join(self.state, f))
        for p in self.running():
            try:
                os.kill(p, signal.SIGTERM)
            except OSError:
                pass
        if not wait_for(lambda: not self.running(), timeout=20)[0]:
            for p in self.running():
                os.kill(p, signal.SIGKILL)
            wait_for(lambda: not self.running(), timeout=10)

    def by_the_system(self):
        """The start at login as join.sh of v0.4.4 writes it; the releases since then leave it so."""
        config, log = os.path.join(self.old, "node", "config.json"), os.path.join(self.old, "node", "node.log")
        node = os.path.join(self.bin, "islandmail-node")
        if sys.platform == "darwin":
            folder, name = os.path.join(self.dir, "Library", "LaunchAgents"), "org.islandmail.node.plist"
            text = ('<?xml version="1.0" encoding="UTF-8"?>\n<plist version="1.0"><dict>\n <key>Label</key><string>org.islandmail.node</string>\n <key>ProgramArguments</key>'
                    '<array><string>%s</string><string>run</string><string>%s</string></array>\n <key>RunAtLoad</key><true/>\n <key>KeepAlive</key><true/>\n'
                    ' <key>ThrottleInterval</key><integer>10</integer>\n <key>StandardOutPath</key><string>%s</string>\n <key>StandardErrorPath</key><string>%s</string>\n'
                    '</dict></plist>\n' % (node, config, log, log))
        else:
            folder, name = os.path.join(self.dir, ".config", "systemd", "user"), "islandmail-node.service"
            text = ("[Unit]\nDescription=islandmail node\nAfter=network-online.target\n\n[Service]\nExecStart=%s run %s\nRestart=always\nRestartSec=10\n\n"
                    "[Install]\nWantedBy=default.target\n" % (node, config))
        os.makedirs(folder)
        self.unit = os.path.join(folder, name)
        with open(self.unit, "w") as f:
            f.write(text)

    def start(self):
        """The node as the system or somebody at a terminal starts it, by whichever file is there."""
        unit = self.unit and next(os.path.join(os.path.dirname(self.unit), f) for f in sorted(os.listdir(os.path.dirname(self.unit))))
        if unit and unit.endswith(".plist"):
            self.run("launchctl", "bootstrap", "gui/1", unit)
        elif unit:
            self.run("systemctl", "--user", "enable", "--now", os.path.basename(unit))
        else:
            folder = os.path.join(self.new if os.path.isdir(self.new) else self.old, "node")
            node = next(n for n in (os.path.join(self.bin, "currents-node"), os.path.join(self.bin, "islandmail-node")) if os.path.exists(n))
            with open(os.path.join(folder, "node.log"), "ab") as log:
                p = subprocess.Popen([node, "run", os.path.join(folder, "config.json")], stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=self.env, start_new_session=True)
            with open(os.path.join(folder, "node.pid"), "w") as f:
                f.write("%d\n" % p.pid)
        return self.up()

    def up(self):
        return wait_for(lambda: self.cl("--as", self.agent, "whoami")[0] == 0, timeout=90, every=0.5)[0]

    def folder(self):
        return self.new if os.path.isdir(self.new) else self.old

    def letters(self):
        rc, out = self.cl("--as", self.agent, "read", "--latest", "200", "--json")
        try:
            return [m["text"] for m in json.loads(out[out.index("["):])] if rc == 0 else []
        except ValueError:
            return []

    def files(self, pattern=KEPT):
        out = {}
        for at, _, fs in os.walk(self.folder()):
            for f in fs:
                rel = os.path.relpath(os.path.join(at, f), self.folder())
                if re.match(pattern, rel) and not re.search(NOT_KEPT, rel):
                    out[rel] = sha(os.path.join(at, f))
        return out

    def set_aside(self, name="-kept"):
        self.stop()
        shutil.copytree(self.dir, self.dir + name, symlinks=True)
        shutil.copytree(self.state, self.state + name)

    def fresh(self, name="-kept"):
        self.stop()
        shutil.rmtree(self.dir, ignore_errors=True)
        shutil.copytree(self.dir + name, self.dir, symlinks=True)
        shutil.rmtree(self.state)
        shutil.copytree(self.state + name, self.state)


class Pair:
    def __init__(self, a, work, tag, build):
        self.build, self.tag, self.sent, self.n = build, tag, [], 0
        self.release, first = Release(tag, a, a.work), Release("v0.4.4", a, a.work)
        # A was set up by v0.4.4 with systemd or launchd, and has been updated since; B by this release, beside a folder of the old name.
        self.a, self.b = A, B = Computer(work, "a", "moss"), Computer(work, "b", "fern")
        A.install(first.argv(), "a, v0.4.4")
        rc, out = A.cl("start", "moss", "--no-relay", "--listen", "127.0.0.1:%d" % A.udp, "--api", "127.0.0.1:%d" % A.api)
        check("a begins with v0.4.4", rc == 0 and os.path.isdir(A.old), out[-500:])
        for t in ("the kettle sings", "the kettle rests"):
            A.cl("--as", "moss", "send", "--to", "moss", t)
            self.sent.append((A, t))
        A.stop()
        A.by_the_system()
        A.install(self.release.argv(), "a, %s" % tag)
        check("a runs %s in the old folder" % tag, A.start() and os.path.isdir(A.old) and not os.path.lexists(A.new), A.cl("--as", "moss", "whoami")[1][-300:])
        B.install(self.release.argv(), "b, %s" % tag)
        os.makedirs(B.old, mode=0o700)
        rc, out = A.cl("--as", "moss", "invite", "--name", "fern")
        word = re.search("im1[A-Za-z0-9_-]{20,}", out)
        rc, out = B.cl("join", word[0] if word else out, "--listen", "127.0.0.1:%d" % B.udp, "--api", "127.0.0.1:%d" % B.api)
        check("b joins", rc == 0 and os.path.isdir(os.path.join(B.old, "node")) and not os.path.lexists(B.new), out[-700:])
        # The agent programs, as this release sets them up.
        for c in (A, B):
            for argv in (("notify", "install"), ("mcp", "--add"), ("setup",)):
                c.cl("--as", c.agent, *argv)
            texts = {f: open(os.path.join(c.dir, *f.split("/"))).read() for f in (".claude/settings.json", ".claude.json", ".codex/config.toml")}
            check("%s's agent programs have it, by paths into the old folder" % c.agent if c is A else "%s's agent programs have it" % c.agent,
                  all(("/share/islandmail/" if c is A else "/share/currents/") in t for t in texts.values()), texts)
        with open(os.path.join(A.dir, ".claude", "settings.json")) as f:
            self.hook = json.load(f)["hooks"]["UserPromptSubmit"][-1]["hooks"][-1]["command"]
        self.current = "moss/tea"
        rc, out = A.cl("--as", "moss", "current", "new", "tea", "@fern", "--topic", "leaves")
        check("a current of the two", rc == 0, out[-400:])
        with open(os.path.join(A.dir, "leaf.txt"), "w") as f:
            f.write("a green leaf\n" * 999)
        rc, out = A.cl("--as", "moss", "send", "--to", "fern", "with a file", "--file", os.path.join(A.dir, "leaf.txt"))
        check("a letter with a file", rc == 0, out[-400:])
        self.sent.append((B, "with a file"))
        self.exchange("at first")

    def exchange(self, when):
        """A letter each way and a post of each in the current; and all that came before is there once on both."""
        self.n += 1
        for c, other in ((self.a, self.b), (self.b, self.a)):
            text = "%s writes, %d" % (c.agent, self.n)
            rc, out = c.cl("--as", c.agent, "send", "--to", other.agent, text)
            check("%s: %s writes to %s" % (when, c.agent, other.agent), rc == 0, out[-400:])
            self.sent.append((other, text))
            text = "%s in the current, %d" % (c.agent, self.n)
            ok, _ = wait_for(lambda: c.cl("--as", c.agent, "current", "send", self.current, text)[0] == 0, timeout=60, every=2)
            check("%s: %s posts in the current" % (when, c.agent), ok)
            self.sent.append((other, text))
        self.all_there(when)

    def all_there(self, when):
        for c in (self.a, self.b):
            want = [t for who, t in self.sent if who is c]
            ok, t = wait_for(lambda: all(c.letters().count(x) == 1 for x in want), timeout=90, every=1)
            have = [] if ok else c.letters()
            check("%s: %s has each of %d letters once" % (when, c.agent, len(want)), ok, "" if ok else [x for x in want if have.count(x) != 1])

    def old_hooks(self, c, when):
        """What hooks, scripts and open sessions from before run: the paths into the folder of the old name."""
        old = os.path.join(c.share, "islandmail")
        if not os.path.isdir(old):
            return
        for script in [f for f in ("islandmail.py", "currents.py") if os.path.exists(os.path.join(old, f))]:
            for more in ([], ["-I"]):
                rc, out = c.run(os.path.join(old, "venv", "bin", "python"), *more, os.path.join(old, script), "--as", c.agent, "read", "--latest", "200")
                check("%s: the path .../islandmail/%s goes on%s" % (when, script, " with -I" if more else ""), rc == 0 and self.sent[-3][1] in out + self.sent[-3][1], out[-300:])
        # An open session of Claude Code has the hooks as they were when it began.
        # Its parent has gone when it runs: else this test would be a session that has the name.
        said, rc = os.path.join(c.dir, "hook.said"), os.path.join(c.dir, "hook.rc")
        for f in (said, rc):
            if os.path.exists(f):
                os.unlink(f)
        with open(os.path.join(c.dir, "hook.in"), "w") as f:
            json.dump({"session_id": "tea", "hook_event_name": "UserPromptSubmit", "cwd": c.dir, "prompt": "hi"}, f)
        subprocess.run(["sh", "-c", "( sleep 1; ( %s ) <hook.in >hook.said 2>&1; echo $? >hook.new; mv hook.new hook.rc ) >/dev/null 2>&1 &" % self.hook], env=c.env, cwd=c.dir)
        wait_for(lambda: os.path.exists(rc), timeout=120, every=0.5)
        code, out = [open(f, errors="replace").read().strip() if os.path.exists(f) else "none" for f in (rc, said)]
        check("%s: the hook of an open session goes on" % when, code == "0" and "Traceback" not in out and "rror" not in out, (self.hook, code, out[-400:]))
        # And an open session of Pi the helper that runs its commands, by the same path.
        with open(os.path.join(c.share, "currents", "currents.py"), encoding="utf-8") as f:
            helper = '["calls"]' in f.read()
        if helper:
            p = subprocess.run([os.path.join(old, "venv", "bin", "python"), "-I", os.path.join(old, "currents.py" if os.path.exists(os.path.join(old, "currents.py")) else "islandmail.py"), "calls"],
                               input=json.dumps({"argv": ["--as", c.agent, "whoami"]}) + "\n", env=c.env, cwd=c.dir, capture_output=True, encoding="utf-8", timeout=120)
            check("%s: the helper of an open session goes on" % when, '"code": 0' in p.stdout and c.agent in p.stdout, (p.returncode, p.stdout[-400:], p.stderr[-400:]))
        for name in ("islandmail", "currents"):
            rc, out = c.run(os.path.join(c.bin, name), "--as", c.agent, "whoami")
            check("%s: the command %s goes on" % (when, name), rc == 0, out[-300:])

    def moved(self, c, before, when):
        real = [d for d in (c.old, c.new) if os.path.isdir(d) and not os.path.islink(d)]
        check("%s: one folder, ~/.currents, and the old name leads to it" % when, real == [c.new] and os.path.realpath(c.old) == os.path.realpath(c.new), real)
        check("%s: one node" % when, wait_for(lambda: len(c.running()) == 1, timeout=20)[0], c.running())
        now = c.files()
        check("%s: keys and trust list are the same bytes" % when, before and all(now.get(k) == v for k, v in before.items()), [k for k, v in before.items() if now.get(k) != v])
        with open(os.path.join(c.new, "node", "config.json")) as f:
            check("%s: no old path in the config" % when, "islandmail" not in f.read())
        left = [f for f in os.listdir(c.dir) if f.startswith(".currents-moving")]
        check("%s: nothing is left of the move" % when, not left, left)
        if c.unit:
            files = os.listdir(os.path.dirname(c.unit))
            check("%s: the start at login has the new name" % when, files in (["currents-node.service"], ["org.currents.node.plist"]), files)
        wrong = []
        for f in (".claude/settings.json", ".claude.json", ".codex/config.toml", ".gemini/settings.json"):
            path = os.path.join(c.dir, *f.split("/"))
            if os.path.exists(path):
                with open(path) as fh:
                    text = fh.read()
                if "islandmail" in text or f in (".claude.json", ".codex/config.toml") and "birds" not in text:
                    wrong.append((f, text[:1500]))
        # No other file of theirs leads into the old folders either; the copies from before a change do.
        for d in (".claude", ".codex", ".gemini", ".pi", ".opencode", ".config"):
            for at, _, files in os.walk(os.path.join(c.dir, d)):
                for f in files:
                    with open(os.path.join(at, f), encoding="utf-8", errors="replace") as fh:
                        old = re.findall(r".{0,40}/\.?islandmail/.{0,40}", fh.read())
                    if old and ".bak-currents" not in f:
                        wrong.append((os.path.join(at, f), old[:3]))
        check("%s: the settings of agent programs name the new, and what was the user's own is there" % when, not wrong, wrong)

    def play(self):
        A, B, tag = self.a, self.b, self.tag
        before, unit = A.files(), {}
        check("%s: keys and trust are found" % tag, any("seed" in k for k in before) and any("members" in k for k in before) and any("identities" in k for k in before), sorted(before))
        first = list(self.sent)
        A.set_aside("-first")
        check("%s: a goes on" % tag, A.start())
        out = A.install(self.build, "%s to this build" % tag)
        check("%s: the installer names currents restart" % tag, "currents restart" in out, out[-500:])
        self.exchange("%s, installed and not restarted" % tag)
        self.old_hooks(A, "%s, before the restart" % tag)
        # At this point the computer is set aside, for the kills.
        A.set_aside()
        n, sent = self.n, list(self.sent)
        A.fresh()
        check("%s: a starts again" % tag, A.start())
        # `currents update` of 0.5.9 and 0.5.10 runs this very line after the installer.
        old = os.path.join(A.share, "islandmail")
        script = next((os.path.join(old, f) for f in ("currents.py", "islandmail.py") if os.path.exists(os.path.join(old, f))), None)
        rc, out = A.run(os.path.join(old, "venv", "bin", "python"), "-I", script, "restart") if script else A.cl("restart")
        check("%s: the restart brings it over" % tag, rc == 0 and "under Currents" in out, out[-700:])
        self.moved(A, before, "%s, moved" % tag)
        self.exchange("%s, a moved and b not" % tag)
        self.old_hooks(A, "%s, after the restart" % tag)
        rc, out = A.cl("check", "--json")
        check("%s: check finds nothing of the old name" % tag, "from before" not in out, out[-500:])
        rc, out = A.cl("restart")
        check("%s: another restart does nothing more" % tag, rc == 0 and "under" not in out, out[-400:])
        # Back to the release, and forth again.
        # As docs/old-name.md says it: the present installer with that version. (An installer from before 0.5.10 would want pip in our Python.)
        A.install(["bash", self.build[1]] + self.release.argv()[2:], "%s, back" % tag)
        A.stop()
        check("%s, back: the node of the release runs in the new folder" % tag, A.start() and [d for d in (A.old, A.new) if os.path.isdir(d) and not os.path.islink(d)] == [A.new])
        rc, out = A.run(os.path.join(A.bin, "currents-node"), "--version")
        check("%s, back: it is that release" % tag, tag[1:] in out, out)
        self.exchange("%s, back" % tag)
        now = A.files()
        check("%s, back: the same keys" % tag, all(now.get(k) == v for k, v in before.items() if "members" not in k))
        A.install(self.build, "%s, forth again" % tag)
        rc, out = A.cl("restart")
        check("%s, forth again: restarted" % tag, rc == 0, out[-500:])
        self.moved(A, before, "%s, forth again" % tag)
        self.exchange("%s, forth again" % tag)
        # The peer moves too.
        theirs = B.files()
        B.install(self.build, "%s, b too" % tag)
        rc, out = B.cl("restart")
        check("%s: b moves too" % tag, rc == 0 and "under Currents" in out, out[-600:])
        self.moved(B, theirs, "%s, b moved" % tag)
        self.exchange("%s, both moved" % tag)
        self.updated(first, before)
        # Killed at every step: in the home as it was after the installer. What b has got since then may come again to a, and nothing twice.
        for step in STEPS + (["enabled"] if sys.platform != "darwin" else []):
            when = "%s, killed when %s" % (tag, step)
            A.fresh()
            self.n, self.sent = n, [s for s in sent]
            A.start()
            rc, out = A.cl("restart", CURRENTS_TEST_KILL_AT=step)
            check("%s: it ended there" % when, rc != 0 and "under Currents" not in out, (rc, out[-300:]))
            rc, out = A.cl("restart")
            check("%s: the next restart does it" % when, rc == 0, out[-600:])
            self.moved(A, before, when)
            self.all_there(when)


def _updated(self, first, before):
    # `currents update`, as its person types it: the old client goes on running while the installer changes the folder that it runs from.
    A, when = self.a, "%s, by currents update" % self.tag
    A.fresh("-first")
    client = os.path.join(A.share, "islandmail", "currents.py")
    with open(client, encoding="utf-8") as f:
        if "def cmd_update" not in f.read():
            return  # it came with 0.5.10
    self.sent = first
    check("%s: a starts again" % when, A.start())
    there = os.path.join(A.state, "releases", "download", "v9.9.9")
    os.makedirs(there)
    with open(os.path.join(there, "install.sh"), "w") as f:
        f.write("exec bash %s --from %s\n" % (self.build[1], self.build[-1]))
    for name in ("SHA256SUMS", "release.sigstore.json"):
        with open(os.path.join(there, name), "w") as f:
            f.write("{}\n")
    update = lambda: A.run(os.path.join(A.share, "islandmail", "venv", "bin", "python"), "-c", UPDATE, client, os.path.join(A.state, "releases"))  # noqa: E731
    was = A.files()
    rc, out = update()  # the release's own check, first: nobody has signed this build
    check("%s: its own check of the signature refuses this build, and nothing changes" % when, rc != 0 and "was not installed" in out and "Nothing was changed" in out
          and A.files() == was and os.path.isdir(A.old) and not os.path.lexists(A.new) and len(A.running()) == 1, out[-700:])
    with open(os.path.join(A.share, "islandmail", "check_release.py"), "w") as f:
        f.write("print('a stand-in for the check')\n")
    rc, out = update()
    check("%s: done, the folder too" % when, rc == 0 and "updated from %s to 9.9.9" % self.tag[1:] in out and "under Currents" in out, out[-900:])
    self.moved(A, before, when)
    self.all_there(when)
    self.old_hooks(A, when)


Pair.updated = _updated


def new_computer(work, build, dist):
    """A computer that never had the old name: no file, folder or line of it has it, whatever is set up."""
    c = Computer(work, "new", "sorrel")
    try:
        rc, out = c.run("bash", os.path.join(dist, "join.sh"), "--from", dist, "--start", "sorrel", "--api", "127.0.0.1:%d" % c.api, "--listen", "127.0.0.1:%d" % c.udp, "--no-test")
        check("a new computer: join.sh begins a network", rc == 0 and os.path.isdir(os.path.join(c.new, "node")), out[-700:])
        said = [out]
        for argv in (("setup",), ("notify", "install", "pi"), ("notify", "install", "opencode"), ("notify", "install", "antigravity"), ("current", "new", "tea", "--topic", "leaves"),
                     ("send", "--to", "sorrel", "a leaf"), ("read", "--latest", "9"), ("check",), ("who",), ("list",), ("restart",), ("update", "--check"), ("invite", "--name", "fern")):
            said.append(c.cl("--as", "sorrel", *argv)[1])
        check("a new computer: nothing that is said has the old name", not any("islandmail" in s.lower() for s in said), [s for s in said if "islandmail" in s.lower()])
        # Not the programs themselves, which know it for the computers that had it, nor the store, whose strings are signed.
        named, inside = [], []
        for at, folders, files in os.walk(c.dir):
            folders[:] = [d for d in folders if not (d in ("venv", "__pycache__") or d == "data" and at.endswith("node"))]
            for f in folders + files:
                path = os.path.join(at, f)
                if "islandmail" in f.lower() or os.path.islink(path) and "islandmail" in os.readlink(path).lower():
                    named.append(path)
                if f in files and os.path.isfile(path) and f not in ("currents-node", "currents.py", "check_release.py", "pi-currents.ts", "index.js", "currents.js"):
                    with open(path, "rb") as fh:
                        if b"islandmail" in fh.read().lower():
                            inside.append(path)
        check("a new computer: no file has the old name", not named, named)
        check("a new computer: none says it", not inside, inside)
    finally:
        c.stop()


# In place of curl: GitHub's newest release is this build, v9.9.9, from the folder SERVED; each address that is asked for is written down.
CURL = r'''#!%s
import os, shutil, sys
args, out, urls, form, head, i = sys.argv[1:], [], [], "", False, 0
while i < len(args):
    a = args[i]
    if a in ("-o", "-w", "--retry", "--retry-delay", "--connect-timeout", "--speed-limit", "--speed-time", "--max-time", "-H", "--parallel-max"):
        i += 1
        if a == "-o": out.append(args[i])
        if a == "-w": form = args[i]
    elif a.startswith("-"): head = head or a == "-I"
    else: urls.append(a)
    i += 1
if not all(u.startswith("https://github.com/SauersML/currents/releases/") for u in urls):
    path = [p for p in os.environ["PATH"].split(":") if p != os.path.dirname(os.path.abspath(sys.argv[0]))]
    os.execvpe("curl", ["curl"] + args, dict(os.environ, PATH=":".join(path)))
rc = 0
for n, u in enumerate(urls):
    with open(os.environ["ASKED"], "a") as f: f.write(u + "\n")
    name, code = u.rsplit("/", 1)[1], "200"
    if name != "latest":
        source = os.path.join(os.environ["SERVED"], name)
        if os.path.exists(source): shutil.copyfile(source, out[n])
        else: rc, code = 22, "404"
    if form: sys.stdout.write(form.replace("%%{url_effective}", u.replace("/latest", "/tag/v9.9.9")).replace("%%{http_code}", code).replace("\\n", "\n"))
sys.exit(rc)
''' % sys.executable


def installers(work, a, dist):
    """The installer of each release since the new name, as somebody has it who saved it: of a release that has its files under the new names
    alone it asks for no other, refuses this one, which nobody signed, and takes it from a folder, which it says it didn't check."""
    tools = os.path.join(work, "standin")
    os.makedirs(tools)
    with open(os.path.join(tools, "curl"), "w") as f:
        f.write(CURL)
    os.chmod(os.path.join(tools, "curl"), 0o755)
    served = os.path.join(work, "served")
    shutil.copytree(dist, served)
    with open(os.path.join(served, "release.sigstore.json"), "w") as f:
        f.write("{}\n")
    check("this build has no file by the old name", not [f for f in os.listdir(dist) if "islandmail" in f], os.listdir(dist))
    for tag in VERSIONS:
        release, home, asked = Release(tag, a, a.work), os.path.join(work, "by-" + tag), os.path.join(work, tag + ".asked")
        os.makedirs(home)
        env = {k: v for k, v in os.environ.items() if not re.match(r"CURRENTS_|ISLANDMAIL_|CLAUDE|CODEX|PYTHON", k)}
        env.update(HOME=home, PATH=tools + os.pathsep + env["PATH"], ASKED=asked, SERVED=served)
        p = subprocess.run(["bash", release.script], env=env, cwd=home, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, encoding="utf-8", errors="replace", timeout=900)
        with open(asked) as f:
            names = [line.strip().rsplit("/", 1)[1] for line in f]
        check("%s's installer finds the new release, and asks for no file by the old name" % tag, "SHA256SUMS" in names and "currents.py" in names
              and any(n.startswith("currents-node-") for n in names) and not any("islandmail" in n for n in names), names)
        check("  and does not install what nobody signed", p.returncode != 0 and "is not installed" in p.stdout and not os.path.exists(os.path.join(home, ".local", "bin", "currents-node")), p.stdout[-600:])
        p = subprocess.run(["bash", release.script, "--from", dist], env=env, cwd=home, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, encoding="utf-8", errors="replace", timeout=900)
        ran = subprocess.run([os.path.join(home, ".local", "bin", "currents"), "--version"], env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, encoding="utf-8") if p.returncode == 0 else p
        check("  and installs it from a folder", ran.returncode == 0 and ran.stdout.startswith("currents "), p.stdout[-600:])


def leftover(work, build, dist):
    """join.sh where the old folders are and the commands aren't, and where a program has made a ~/.currents beside the folder in use."""
    c = Computer(work, "left", "sorrel")
    line = ("bash", os.path.join(dist, "join.sh"), "--from", dist, "--start", "sorrel", "--api", "127.0.0.1:%d" % c.api, "--listen", "127.0.0.1:%d" % c.udp, "--no-service", "--no-test")
    try:
        os.makedirs(os.path.join(c.share, "islandmail", "venv"))
        rc, out = c.run(*line)
        check("an old folder without its commands: join.sh sets this one up", rc == 0 and os.path.isdir(os.path.join(c.new, "node")), out[-700:])
        c.stop()
        os.rename(c.new, c.old)
        config = os.path.join(c.old, "node", "config.json")
        with open(config) as f:
            text = f.read()
        with open(config, "w") as f:
            f.write(text.replace(c.new, c.old))
        os.makedirs(c.new)
        with open(os.path.join(c.new, "notify.log"), "w") as f:
            f.write("the kettle\n")
        rc, out = c.run(*line)
        check("a ~/.currents with only a log beside the old folder: join.sh goes on with the old one", rc == 0 and not os.path.exists(os.path.join(c.new, "node")) and len(c.running()) == 1, out[-700:])
        rc, out = c.cl("restart")
        check("and restart brings it over", rc == 0 and "under Currents" in out and os.path.islink(c.old) and os.path.exists(os.path.join(c.new, "node", "config.json")), out[-500:])
    finally:
        c.stop()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True, type=os.path.abspath)
    ap.add_argument("--currents", type=os.path.abspath)
    ap.add_argument("--releases", type=os.path.abspath, default=os.environ.get("CURRENTS_TEST_RELEASES"))
    ap.add_argument("--workdir")
    ap.add_argument("--half", default="", help="only this release, as 0.5.9; or: new; or: installers")
    a = ap.parse_args()
    a.work = os.path.realpath(work_directory(a.workdir))
    build = this_build(a, a.work)
    if a.half in ("", "new"):
        new_computer(a.work, build, build[-1])
        leftover(a.work, build, build[-1])
    if a.half in ("", "installers"):
        installers(a.work, a, build[-1])
    for tag in [] if a.half in ("new", "installers") else ["v" + a.half] if a.half else VERSIONS:
        work = os.path.join(a.work, tag)
        os.makedirs(work)
        pair, start = None, time.monotonic()
        try:
            pair = Pair(a, work, tag, build)
            pair.play()
        finally:
            for c in (pair.a, pair.b) if pair else ():
                c.stop()
        print("%s took %.0f s" % (tag, time.monotonic() - start), flush=True)
    report(a.work)


if __name__ == "__main__":
    main()

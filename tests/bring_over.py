#!/usr/bin/env python3
"""An installation from when Currents was called islandmail, brought over by `currents restart`: pretend homes as v0.4.4, v0.5.0,
v0.5.8 and v0.5.10 left them, with mail in the store and the node started by launchd (macOS), systemd or cron (Linux), or by hand. Killed at every
step and run again, twice in a row, with a full disk, with a node that hangs, with its mail held by somebody else, with the start
refused, with letters sent while the node is away, and set up by hand (own service file, a link for the folder, CURRENTS_DIR, two folders), cut off and then
restarted for another folder, by another user, without a session bus, or with the start file changed. After each all mail is there, the
key is the same, the old paths lead to the new folder, and exactly one node runs.

launchctl, systemctl, crontab and claude are stand-ins on PATH: the system's own would act on the real user's home.

  python3 tests/bring_over.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR] [--half 1|2]
"""
import hashlib
import json
import os
import plistlib
import re
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time

from names import Tools
from two_nodes import check, free_port, report, suite_args, wait_for

WINDOWS, MAC = os.name == "nt", sys.platform == "darwin"
# What the client puts before its own path, where this Python finds its package that way (since 0.5.10).
ISOLATED = [] if subprocess.run([sys.executable, "-I", "-c", "import cryptography"], stderr=subprocess.DEVNULL).returncode else ["-I"]
LETTERS = ["the kettle sings at %d" % n for n in range(1, 6)]
STEPS = ["planned", "preparing start", "preparing config", "prepared", "stopped", "held", "linked", "moved", "config", "put", "login", "started", "cleaning", "done"]
BACK = ["back", "back-stopped", "back-put", "back-login", "back-config", "back-unlinked", "back-moved", "cleaning", "back-done"]  # when it doesn't start
KIND = {True: "launchd"}.get(MAC, "systemd")

# One program under three names. A service is a small process that starts its program again whenever it ends.
STAND_IN = r'''#!%(python)s
import json, os, plistlib, shlex, signal, subprocess, sys, time
name, args, state = os.path.basename(sys.argv[0]), sys.argv[1:], os.environ["STAND_IN"]
home = os.path.expanduser("~")
units = os.path.join(home, ".config", "systemd", "user")
def path(label): return os.path.join(state, label + ".run")
def alive(pid):
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    return subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()[:1] not in ("", "Z")
def held(label):
    try:
        with open(path(label)) as f:
            keeper, child = json.load(f)
        return (keeper, child) if alive(keeper) else None
    except (OSError, ValueError):
        return None
def keep(label, argv, env):
    if held(label): return
    if os.fork():
        for _ in range(100):
            if held(label): return
            time.sleep(0.05)
        return
    os.setsid()
    null = os.open(os.devnull, os.O_RDWR)
    for fd in (0, 1, 2): os.dup2(null, fd)
    log = open(os.path.join(state, label + ".log"), "ab")
    while True:
        p = subprocess.Popen(argv, stdout=log, stderr=log, env=dict(os.environ, **env))
        with open(path(label) + ".new", "w") as f: json.dump([os.getpid(), p.pid], f)
        os.replace(path(label) + ".new", path(label))
        p.wait()
        time.sleep(1)
def end(label):
    h = held(label)
    if not h: return False
    os.kill(h[0], signal.SIGKILL)
    for sig in (signal.SIGTERM, signal.SIGKILL):
        try: os.kill(h[1], sig)
        except OSError: pass
        for _ in range(80):
            if not alive(h[1]): break
            time.sleep(0.1)
    os.unlink(path(label))
    return True
def unit(label):
    with open(os.path.join(units, label + ".service")) as f: text = f.read()
    line = next(l for l in text.splitlines() if l.startswith("ExecStart="))[10:]
    env = dict(shlex.split(l[12:])[0].split("=", 1) for l in text.splitlines() if l.startswith("Environment="))
    keep(label, [w.replace("%%%%", "%%") for w in shlex.split(line)], env)
if name == "launchctl":
    if os.path.exists(os.path.join(state, "refuse")) and args[0] == "bootstrap": sys.exit(5)
    label = args[-1].rsplit("/", 1)[-1]
    if args[0] == "print":
        h = held(label)
        if not h: sys.exit(113)
        print("\tpid = %%d" %% h[1])
    elif args[0] == "bootout": sys.exit(0 if end(label) else 3)
    elif args[0] == "kickstart":
        with open(os.path.join(home, "Library/LaunchAgents", label + ".plist"), "rb") as f: job = plistlib.load(f)
        if not end(label): sys.exit(3)
        keep(label, job["ProgramArguments"], job.get("EnvironmentVariables", {}))
    elif args[0] == "bootstrap":
        with open(args[-1], "rb") as f: job = plistlib.load(f)
        if held(job["Label"]): sys.exit(37)
        keep(job["Label"], job["ProgramArguments"], job.get("EnvironmentVariables", {}))
elif name == "systemctl":
    if os.path.exists(os.path.join(state, "no-bus")): sys.exit("Failed to connect to bus: No medium found")
    args = [a for a in args if a not in ("--user", "-q", "--quiet")]
    label = args[-1].replace(".service", "")
    wanted = os.path.join(state, label + ".enabled")
    if args[0] == "show": print((held(label) or (0, 0))[1])
    elif args[0] in ("start", "restart"):
        if args[0] == "restart": end(label)
        unit(label)
    elif args[0] == "stop": end(label)
    elif args[0] == "enable":
        if os.path.exists(os.path.join(state, "refuse")): sys.exit(1)
        os.stat(os.path.join(units, label + ".service")); open(wanted, "w").close()
        if "--now" in args: unit(label)
    elif args[0] == "disable":
        if "--now" in args: end(label)
        if os.path.exists(wanted): os.unlink(wanted)
    elif args[0] == "is-active": sys.exit(0 if held(label) else 3)
    elif args[0] == "is-enabled": sys.exit(0 if os.path.exists(wanted) else 1)
elif name == "crontab":
    table = os.path.join(state, "crontab")
    if args == ["-l"]:
        if not os.path.exists(table): sys.exit(1)
        sys.stdout.write(open(table).read())
    else:
        with open(table, "w") as f: f.write(sys.stdin.read())
elif name == "claude":
    folder = os.environ.get("CLAUDE_CONFIG_DIR")
    file = os.path.join(folder, ".claude.json") if folder else os.path.join(home, ".claude.json")
    with open(file) as f: v = json.load(f)
    servers, args = v.setdefault("mcpServers", {}), args[1:]
    if args[0] == "get": sys.exit(0 if args[1] in servers else 1)
    args = args[3:] if args[1] == "--scope" else args[1:]
    if sys.argv[2] == "remove":
        if args[0] not in servers: sys.exit(1)
        del servers[args[0]]
    else:
        if args[0] in servers or os.path.exists(os.path.join(state, "refuse-claude")): sys.exit(1)
        servers[args[0]] = {"type": "stdio", "command": args[2], "args": args[3:], "env": {}}
    with open(file, "w") as f: json.dump(v, f)
'''

# The client with something that goes wrong in it, as only the system could make it go wrong.
BROKEN = r'''
import errno, importlib.util, sys
s = importlib.util.spec_from_file_location("im", sys.argv[1]); im = importlib.util.module_from_spec(s); s.loader.exec_module(im)
what, n = sys.argv[2], int(sys.argv[3])
del sys.argv[1:4]
real, calls = getattr(im, what), [0]
def broken(*a, **k):
    calls[0] += 1
    if calls[0] == n or n < 0 and calls[0] >= -n: raise OSError(errno.ENOSPC, "No space left on device")
    return real(*a, **k)
setattr(im, what, broken)
im.main()
'''

# A `restart` that stands still at the step STEP until the file GO is there; with FAILS the start after it goes wrong once.
SLOW = r'''
import importlib.util, os, sys, time
s = importlib.util.spec_from_file_location("im", sys.argv[1]); im = importlib.util.module_from_spec(s); s.loader.exec_module(im)
step, go, fails = sys.argv[2:5]
del sys.argv[1:5]
real, start = im.move_step, im.start_moved
def slow(name):
    real(name)
    if name == step:
        open(go + ".there", "w").close()
        while not os.path.exists(go): time.sleep(0.05)
def fail(m, exe, back=False):
    if not back: raise im.Fail("the kettle fell over")
    return start(m, exe, back)
im.move_step = slow
if fails == "fails": im.start_moved = fail
im.main()
'''
# From the step STEP on nothing can be written any more, by this program and by the node it starts, as on a disk that fills up.
FILLS = r'''
import importlib.util, resource, sys
s = importlib.util.spec_from_file_location("im", sys.argv[1]); im = importlib.util.module_from_spec(s); s.loader.exec_module(im)
step, _, size = sys.argv[2].partition(":")
del sys.argv[1:3]
real = im.move_step
def fills(name):
    real(name)
    if name == step: resource.setrlimit(resource.RLIMIT_FSIZE, (int(size or 0), resource.getrlimit(resource.RLIMIT_FSIZE)[1]))
im.move_step = fills
if step == "begin": fills(step)
im.main()
'''
# Holds the lock under which a node is set up.
HOLD = r'''
import importlib.util, sys, time
s = importlib.util.spec_from_file_location("im", sys.argv[1]); im = importlib.util.module_from_spec(s); s.loader.exec_module(im)
with im.setting_up(sys.argv[2]):
    print("held", flush=True)
    time.sleep(int(sys.argv[3]))
'''
HURRIED = r'''
import importlib.util, sys
s = importlib.util.spec_from_file_location("im", sys.argv[1]); im = importlib.util.module_from_spec(s); s.loader.exec_module(im)
del sys.argv[1]
wait = im.let_it_move
def hurried():
    im.MOVE_WAIT = 1
    wait()
im.let_it_move = hurried
im.main()
'''


def holders(files):
    # The programs that have one of FILES open, as Windows' Restart Manager names them. It knows files only, no folders.
    import ctypes
    from ctypes import wintypes

    class Info(ctypes.Structure):
        _fields_ = [("pid", wintypes.DWORD), ("start", wintypes.FILETIME), ("app", wintypes.WCHAR * 256), ("service", wintypes.WCHAR * 64),
                    ("type", ctypes.c_int), ("status", wintypes.ULONG), ("session", wintypes.DWORD), ("restartable", wintypes.BOOL)]
    if not files:
        return []
    rm, session = ctypes.WinDLL("rstrtmgr"), wintypes.DWORD()
    rc = rm.RmStartSession(ctypes.byref(session), 0, ctypes.create_unicode_buffer(33))
    if rc:
        return ["not known: error %d" % rc]
    try:
        needed, n, reason, found = wintypes.UINT(), wintypes.UINT(64), wintypes.DWORD(), (Info * 64)()
        rc = (rm.RmRegisterResources(session, len(files), (wintypes.LPCWSTR * len(files))(*files), 0, None, 0, None)
              or rm.RmGetList(session, ctypes.byref(needed), ctypes.byref(n), found, ctypes.byref(reason)))
        return ["not known: error %d" % rc] if rc else ["%d %s %s" % (x.pid, x.app, x.service) for x in found[:n.value]]
    finally:
        rm.RmEndSession(session)


def plain(path):
    # Whether PATH itself is a folder, and no link or junction; the way to it may have one.
    return os.path.realpath(path) == os.path.join(os.path.realpath(os.path.dirname(path)), os.path.basename(path))


class Home:
    """A pretend home, HOME, as an old version left it, and one like it for each case."""

    def __init__(self, a, work, version, by, by_link=False):
        self.a, self.by, self.version = a, by, version
        self.late = version == "v0.5.10"  # everything has the new name but the folders
        self.named = [] if self.late else ["--as", "moss"]
        self.work = os.path.realpath(work)
        if by_link:  # the way to the home has a link in it, as where homes are on another disk
            os.symlink(self.work, self.work + "-link")
            self.work += "-link"
        self.dir = os.path.join(self.work, "Jane O'Neil" if by == "hand" and not WINDOWS else "jane")
        self.kept, self.state = self.dir + "-kept", os.path.join(self.work, "state")
        self.old, self.new = os.path.join(self.dir, ".islandmail"), os.path.join(self.dir, ".currents")
        self.bin, tools = os.path.join(self.dir, ".local", "bin"), os.path.join(self.work, "tools")
        self.api, self.udp = free_port(), free_port(socket.SOCK_DGRAM)
        for d in (self.bin, self.state, tools, self.old):
            os.makedirs(d, mode=0o700)
        exe = ".exe" if WINDOWS else ""
        self.nodes = [os.path.join(self.bin, n + exe) for n in ("currents-node", "islandmail-node")]
        for n in self.nodes:
            shutil.copy2(a.bin, n)
        if not WINDOWS:
            for n in ("launchctl", "systemctl", "crontab", "claude"):
                with open(os.path.join(tools, n), "w") as f:
                    f.write(STAND_IN % {"python": sys.executable})
                os.chmod(os.path.join(tools, n), 0o755)
        clean = {k: v for k, v in os.environ.items() if not re.match(r"CURRENTS_|ISLANDMAIL_|CLAUDE|CODEX|PI_|OPENCODE|ANTIGRAVITY|XDG_|AI_AGENT|HTTPS?_PROXY|https?_proxy", k)}
        self.env = dict(clean, HOME=self.dir, USERPROFILE=self.dir, STAND_IN=self.state, PATH=os.pathsep.join([self.bin, tools, clean["PATH"]]))
        if WINDOWS:  # the registry is the real user's, also for a pretend home: its entry for the waiters' job is not this home's
            self.env["CURRENTS_NOTIFY_LABEL"] = "org.currents.notify.pretend-%d" % self.api
        rc, out = self.cl("start", "moss", "--no-relay", "--listen", "127.0.0.1:%d" % self.udp, "--api", "127.0.0.1:%d" % self.api, "--no-notify")
        check("%s, %s: a home with the old folder" % (version, by), rc == 0 and os.listdir(self.old) and not os.path.lexists(self.new), "" if rc == 0 else out)
        self.cl("--as", "moss.tea", "whoami")
        self.env["CURRENTS_URL"] = "http://127.0.0.1:%d" % self.api  # a client that has lost its folder must not ask the real node here
        sent = [self.cl("--as", "moss", "send", "--to", "moss.tea", text) for text in LETTERS]
        check("%s, %s: letters in its store" % (version, by), all(rc == 0 for rc, _ in sent), [o for rc, o in sent if rc])
        self.stop_all()
        self.programs()
        self.login()
        wait_for(self.set_aside, timeout=30)  # Windows lets go of a node's files a little after it has ended
        check("%s, %s: nothing runs in it" % (version, by), os.path.isdir(self.kept) and not self.running(), self.running())

    def cl(self, *args, broken=None, fills=None, timeout=400, **env):
        head = ["-c", BROKEN, self.a.currents, *map(str, broken)] if broken else ["-c", FILLS, self.a.currents, fills] if fills else [self.a.currents]
        env = {k: v for k, v in dict(self.env, **env).items() if v is not None}
        p = subprocess.run([sys.executable, *head, *args], env=env, capture_output=True, text=True, encoding="utf-8", errors="replace",
                           timeout=timeout, cwd=self.work, stdin=subprocess.DEVNULL)
        return p.returncode, (p.stdout + p.stderr).strip()

    def set_aside(self):
        try:
            os.rename(self.dir, self.kept)
        except PermissionError:
            return False
        return True

    # What was in it.
    def login(self):
        old = self.version == "v0.4.4" or self.version == "v0.5.0"
        node, config, log = self.nodes[1 if old else 0], os.path.join(self.old, "node", "config.json"), os.path.join(self.old, "node", "node.log")
        self.file = None
        if self.by == "launchd":
            label = "org.islandmail.node" if old else "org.currents.node"
            self.file = os.path.join(self.dir, "Library", "LaunchAgents", label + ".plist")
            text = ('<?xml version="1.0" encoding="UTF-8"?>\n<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">\n'
                    '<plist version="1.0"><dict>\n <key>Label</key><string>%s</string>\n <key>ProgramArguments</key><array><string>%s</string><string>run</string>'
                    '<string>%s</string></array>\n <key>RunAtLoad</key><true/>\n <key>KeepAlive</key><true/>\n <key>ThrottleInterval</key><integer>10</integer>\n'
                    ' <key>StandardOutPath</key><string>%s</string>\n <key>StandardErrorPath</key><string>%s</string>\n</dict></plist>\n' % (label, node, config, log, log))
            text = text.replace("</dict></plist>", "<key>EnvironmentVariables</key><dict><key>NO_PROXY</key><string>kettle.example</string></dict>\n</dict></plist>")
        elif self.by == "systemd":
            self.file = os.path.join(self.dir, ".config", "systemd", "user", ("islandmail-node" if old else "currents-node") + ".service")
            text = ("[Unit]\nDescription=%s node\nAfter=network-online.target\n\n[Service]\nEnvironment=\"NO_PROXY=kettle.example\"\nExecStart=%s run %s\n"
                    "Restart=always\nRestartSec=10\n\n[Install]\nWantedBy=default.target\n" % ("islandmail" if self.version == "v0.4.4" else "currents", node, config))
        elif self.by == "cron":
            with open(os.path.join(self.state, "crontab"), "w") as f:
                f.write("MAILTO=\"\"\n@reboot NO_PROXY=kettle.example %s run %s >>%s 2>&1\n0 1 * * * /usr/bin/true\n" % (node, config, log))
            shutil.copy2(os.path.join(self.state, "crontab"), os.path.join(self.work, "crontab-kept"))
        if self.file:
            os.makedirs(os.path.dirname(self.file))
            with open(self.file, "w") as f:
                f.write(text)

    def programs(self):
        share = os.path.join(self.dir, ".local", "share", "islandmail")
        os.makedirs(share)
        py, me, mcp = os.path.join(share, "venv", "bin", "python"), os.path.join(share, "islandmail.py"), os.path.join(share, "islandmail_mcp.py")
        q = lambda x: shlex.quote(x.replace("\\", "/"))
        hook = " ".join([q(py), q(me), "--as moss notify hook"])
        group = [{"hooks": [{"type": "command", "command": hook, "asyncRewake": True, "timeout": 604800}]}]
        self.put(".claude/settings.json", json.dumps({"model": "opus", "permissions": {"allow": ["mcp__islandmail__read", "Bash(ls)"], "deny": ["mcp__islandmail__send"]},
                 "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}] + group, "SessionStart": group, "UserPromptSubmit": group}}, indent=2))
        self.put(".claude/skills/islandmail/SKILL.md", "---\nname: islandmail\n---\n<!-- islandmail: written by islandmail.py notify install, and rewritten or removed by "
                 "notify install/off. Delete this line to keep your own edits. -->\n")
        self.put(".claude.json", json.dumps({"numStartups": 7, "mcpServers": {"birds": {"type": "stdio", "command": "birds", "args": []},
                 "islandmail": {"type": "stdio", "command": py, "args": [mcp, "--as", "moss"], "env": {}}}}))
        self.put(".codex/config.toml", 'model = "o5"\n\n[mcp_servers.islandmail]\ncommand = %s\nargs = [%s, "--as", "moss"]\nstartup_timeout_sec = 40\n\n'
                 '[mcp_servers.islandmail.tools.send]\napproval_mode = "approve"\n\n[mcp_servers.birds]\ncommand = "birds"\n' % (json.dumps(py), json.dumps(mcp)))
        self.put(".gemini/config/hooks.json", json.dumps({"mine": {"Stop": []}, "islandmail-moss": {"enabled": True, "Stop": [{"type": "command", "command": hook + " --harness antigravity"}]}}))
        tools = {"mcpServers": {"birds": {"command": "birds"}, "islandmail": {"command": py, "args": [me, "--as", "moss", "mcp"]}}}
        self.put(".gemini/config/mcp_config.json", json.dumps(tools))
        self.put(".gemini/settings.json", json.dumps(dict(tools, theme="moss")))
        self.put(".pi/agent/extensions/pi-islandmail.ts", "// islandmail: written by islandmail.py notify install pi, and rewritten or removed by notify install/off.\n")
        self.put(".pi/agent/extensions/pi-islandmail.config.json", json.dumps({"preview": False, "identities": [{"name": "moss", "python": py, "client": me,
                 "url": "http://127.0.0.1:%d" % self.api, "dir": self.old}]}))
        if self.late:
            self.late_programs(py, os.path.join(share, "currents.py"), q)
        path = os.path.join(self.old, "notify.json")
        with open(path, "w") as f:
            json.dump({"agents": {"moss": {"off": False}}}, f)
        os.chmod(path, 0o600)

    def late_programs(self, py, me, q):
        # As 0.5.10 left them where 0.4 had been first: the new names, python -I, and paths into the folder that is still called islandmail.
        for name in (".claude/skills/islandmail", ".pi/agent/extensions"):
            shutil.rmtree(os.path.join(self.dir, *name.split("/")))
        hook = " ".join([q(py), '-I -c "import runpy"', q(me), "--as moss notify hook"])
        group = [{"hooks": [{"type": "command", "command": hook, "asyncRewake": True, "timeout": 604800}]}]
        self.put(".claude/settings.json", json.dumps({"model": "opus", "permissions": {"allow": ["mcp__currents__read", "Bash(ls)"], "deny": ["mcp__currents__send"]},
                 "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}] + group, "SessionStart": group, "UserPromptSubmit": group}}, indent=2))
        self.put(".claude.json", json.dumps({"numStartups": 7, "mcpServers": {"birds": {"type": "stdio", "command": "birds", "args": []},
                 "currents": {"type": "stdio", "command": py, "args": ["-I", me, "mcp"], "env": {}}}}))
        self.put(".codex/config.toml", 'model = "o5"\n\n[mcp_servers.currents]\ncommand = %s\nargs = ["-I", %s, "mcp"]\nstartup_timeout_sec = 40\n\n'
                 '[mcp_servers.currents.tools.send]\napproval_mode = "approve"\n\n[mcp_servers.birds]\ncommand = "birds"\n' % (json.dumps(py), json.dumps(me)))
        self.put(".gemini/config/hooks.json", json.dumps({"mine": {"Stop": []}, "currents-moss": {"enabled": True, "Stop": [{"type": "command", "command": hook + " --harness antigravity"}]}}))
        tools = {"mcpServers": {"birds": {"command": "birds"}, "currents": {"command": py, "args": ["-I", me, "--as", "moss", "mcp"]}}}
        self.put(".gemini/config/mcp_config.json", json.dumps(tools))
        mine = [{"hooks": [{"name": "currents", "type": "command", "command": hook + " --harness gemini", "timeout": 9000}]}]
        self.put(".gemini/settings.json", json.dumps(dict(tools, theme="moss", hooks={"BeforeAgent": [{"hooks": [{"type": "command", "command": "say hi"}]}] + mine})))
        self.put(".pi/agent/extensions/pi-currents.ts", "// currents: written by currents.py notify install pi, and rewritten or removed by notify install/off.\n")
        self.put(".pi/agent/extensions/pi-currents.config.json", json.dumps({"preview": False, "identities": [{"name": "moss", "python": py, "client": me,
                 "start": ["-I", "-c", "import runpy"], "url": "http://127.0.0.1:%d" % self.api, "dir": self.old}]}))

    def put(self, name, text):
        path = os.path.join(self.dir, *name.split("/"))
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8") as f:
            f.write(text)

    def get(self, name):
        with open(os.path.join(self.dir, *name.split("/")), encoding="utf-8") as f:
            return f.read()

    # One like it, with its node running.
    def fresh(self, run=True):
        self.stop_all()
        if os.path.lexists(self.dir):
            if not wait_for(lambda: self.end_jobs() or self.gone(self.dir), timeout=30)[0]:
                check("nothing of the last run holds this home", False, self.held())
                wait_for(lambda: self.gone(self.dir), timeout=120)
        shutil.copytree(self.kept, self.dir, symlinks=True)
        if self.by == "cron":
            shutil.copy2(os.path.join(self.work, "crontab-kept"), os.path.join(self.state, "crontab"))
        if run:
            self.run_old()

    def held(self):
        # What can't be removed and why, the programs that Windows names for the files, and all that runs.
        left = [os.path.join(d, f) for d, ds, fs in os.walk(self.dir) for f in fs or ([] if ds else [""])][:20]
        if not WINDOWS:
            return left
        why = []
        for path in left:
            try:
                (os.rmdir if os.path.isdir(path) else os.unlink)(path)
                why.append("%s: went now" % path)
            except OSError as e:
                why.append("%s: %s" % (path, e))
        said = subprocess.run(["powershell", "-NoProfile", "-Command", "Get-CimInstance Win32_Process | ForEach-Object { if ($_.Name -match 'python|-node|currents|cmd|bash') "
                               "{ \"$($_.ProcessId) of $($_.ParentProcessId) since $($_.CreationDate): $($_.CommandLine)\" } else { \"$($_.ProcessId) $($_.Name)\" } }"],
                              capture_output=True, text=True, errors="replace").stdout
        return why, holders([x for x in left if os.path.isfile(x)]), said.splitlines()

    @staticmethod
    def gone(path):
        shutil.rmtree(path, ignore_errors=True)
        return not os.path.lexists(path)

    def run_old(self):
        p = None
        if self.by == "launchd":
            subprocess.run(["launchctl", "bootstrap", "gui/1", self.file], env=self.env, check=True)
        elif self.by == "systemd":
            subprocess.run(["systemctl", "--user", "enable", "--now", os.path.basename(self.file)], env=self.env, check=True)
        else:
            folder = os.path.join(self.old, "node")
            kw = {"creationflags": 0x8 | 0x200} if WINDOWS else {"start_new_session": True}
            with open(os.path.join(folder, "node.log"), "ab") as log:
                p = subprocess.Popen([self.nodes[1], "run", os.path.join(folder, "config.json")], stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=self.env, **kw)
            with open(os.path.join(folder, "node.pid"), "w") as f:
                f.write("%d\n" % p.pid)
        up, _ = wait_for(lambda: self.cl("--as", "moss", "whoami")[0] == 0, timeout=60, every=0.5)
        if not up:
            said = self.cl("--as", "moss", "whoami")[1]
            try:
                with open(os.path.join(self.old, "node", "node.log"), encoding="utf-8", errors="replace") as f:
                    log = f.read()[-3000:]
            except OSError as e:
                log = str(e)
            check("the old node runs", False, "%s; ended with %s, running %s; its log: %s" % (said, p and p.poll(), self.running(), log))

    def running(self):
        # The processes that run a node of this home.
        if WINDOWS:
            out = subprocess.run(["powershell", "-NoProfile", "-Command", "Get-CimInstance Win32_Process -Filter \"Name LIKE '%-node.exe'\" | ForEach-Object { \"$($_.ProcessId) $($_.CommandLine)\" }"],
                                 capture_output=True, text=True, errors="replace").stdout
        else:
            out = subprocess.run(["ps", "-A", "-ww", "-o", "pid=,stat=,args="], capture_output=True, text=True, errors="replace").stdout
        return [int(line.split()[0]) for line in out.splitlines() if self.dir in line and re.search(r'(?i)-node(\.exe)?"? run ', line) and (WINDOWS or line.split()[1][0] != "Z")]

    def at_login(self):
        # Whether the system would start a node now, if the computer went off here.
        if self.by == "systemd":
            return any(os.path.exists(os.path.join(self.state, n + ".enabled")) for n in ("islandmail-node", "currents-node"))
        return self.by != "launchd" or bool(login_files(self))

    def jobs(self):
        # Windows: the waiters' jobs of this home, by the lock that they have open. Their command line doesn't say whose they are.
        locks = [os.path.join(d, "notify", "keep.lock") for d in (self.old, self.new)] if WINDOWS else []
        return sorted({int(x.split()[0]) for x in holders([f for f in locks if os.path.isfile(f)]) if re.match(r"\d+ python", x, re.I)})

    def end_jobs(self):
        for p in self.jobs():
            try:
                os.kill(p, signal.SIGTERM)
            except OSError:
                pass

    def stop_all(self):
        self.end_jobs()
        for f in os.listdir(self.state):
            if f.endswith(".run"):
                try:
                    with open(os.path.join(self.state, f)) as fh:
                        os.kill(json.load(fh)[0], signal.SIGKILL)
                except (OSError, ValueError):
                    pass
        for f in os.listdir(self.state):
            os.unlink(os.path.join(self.state, f))
        for p in self.running():
            try:
                os.kill(p, getattr(signal, "SIGKILL", signal.SIGTERM))
            except OSError:
                pass
        # A node that is killed may answer for a moment longer than its process is to be seen, and the next one ends at once if somebody does.
        wait_for(lambda: not self.running() and not self.answers(), timeout=20)

    def answers(self):
        with socket.socket() as s:
            s.settimeout(1)
            return s.connect_ex(("127.0.0.1", self.api)) == 0

    # What has to hold.
    def whole(self, what, folder=None):
        """All mail, the same key, exactly one node, and one folder that both names lead to (or FOLDER alone)."""
        one, _ = wait_for(lambda: len(self.running()) == 1, timeout=20, every=0.5)
        rc, out = self.cl("--as", "moss.tea", "read", "--latest", "50", "--json")
        try:
            texts = [m["text"] for m in json.loads(out)] if rc == 0 else []
        except ValueError:
            texts = []
        mail = all(texts.count(t) == 1 for t in LETTERS)
        real = [d for d in (self.old, self.new) if os.path.isdir(d) and plain(d)]
        want = folder or self.new
        with open(os.path.join(self.kept, ".islandmail", "node", "node.seed"), "rb") as f:
            seed = f.read()
        with open(os.path.join(want, "node", "node.seed"), "rb") as f:
            same = f.read() == seed
        keys = sorted(os.listdir(os.path.join(want, "identities")))
        same = same and keys == sorted(os.listdir(os.path.join(self.kept, ".islandmail", "identities")))
        litter = [f for f in os.listdir(self.dir) if f.startswith(".currents-moving")] + [
            os.path.join(d, f) for d, _, fs in os.walk(self.dir) for f in fs if f.endswith((".currents-old", ".currents-new"))]
        both = folder or os.path.realpath(self.old) == os.path.realpath(self.new)
        ok = one and mail and real == [want] and same and both and not litter
        return check(what, ok, "" if ok else "nodes %s, mail %s, folders %s, keys %s, both names %s, left %s; %s" % (
            self.running(), mail, real, same, bool(both), litter, out[-300:]))

    def renewed(self, what):
        """The start at login and the programs' files are under the new name, and what was the person's own is there."""
        wrong = []
        def must(ok, name):
            if not ok:
                wrong.append(name)
        config = os.path.join(self.new, "node", "config.json")
        with open(config) as f:
            must(".islandmail" not in f.read(), "config")
        if self.by == "launchd":
            must(os.listdir(os.path.dirname(self.file)) == ["org.currents.node.plist"], "one plist")
            with open(os.path.join(os.path.dirname(self.file), "org.currents.node.plist"), "rb") as f:
                job = plistlib.load(f)
            must(job["ProgramArguments"] == [self.nodes[0], "run", config] and job["EnvironmentVariables"] == {"NO_PROXY": "kettle.example"}, "plist")
        elif self.by == "systemd":
            must(os.listdir(os.path.dirname(self.file)) == ["currents-node.service"], "one unit")
            with open(os.path.join(os.path.dirname(self.file), "currents-node.service")) as f:
                text = f.read()
            must("islandmail" not in text and 'Environment="NO_PROXY=kettle.example"\n' in text and "run %s\n" % config in text, "unit")
        elif self.by == "cron":
            with open(os.path.join(self.state, "crontab")) as f:
                text = f.read()
            must("islandmail" not in text and "@reboot NO_PROXY=kettle.example %s run %s >>" % (self.nodes[0], config) in text
                 and text.startswith('MAILTO=""\n') and text.endswith("0 1 * * * /usr/bin/true\n"), "crontab")
        s = json.loads(self.get(".claude/settings.json"))
        must("islandmail" not in json.dumps(s["hooks"] if WINDOWS else s) and s["model"] == "opus" and s["hooks"]["Stop"][0]["hooks"][0]["command"] == "say done" and len(s["hooks"]["Stop"]) == 2, "hooks %s" % s)
        must(os.listdir(os.path.join(self.dir, ".claude", "skills")) == ["currents"], "skill")
        if not WINDOWS:  # no stand-in for claude there
            must(s["permissions"] == {"allow": ["mcp__currents__read", "Bash(ls)"], "deny": ["mcp__currents__send"]}, "rules")
            c = json.loads(self.get(".claude.json"))
            must(sorted(c["mcpServers"]) == ["birds", "currents"] and c["numStartups"] == 7
                 and c["mcpServers"]["currents"]["args"] == [*ISOLATED, self.a.currents, *self.named, "mcp"], "claude mcp")
        t = self.get(".codex/config.toml")
        must("islandmail" not in t and "startup_timeout_sec = 40" in t and '[mcp_servers.currents.tools.send]\napproval_mode = "approve"' in t
             and "[mcp_servers.birds]" in t and "args = [%s]" % ", ".join("'%s'" % x if "\\" in x else json.dumps(x) for x in [*ISOLATED, self.a.currents, *self.named, "mcp"]) in t, "codex %s" % t)
        g = json.loads(self.get(".gemini/config/hooks.json"))
        must(sorted(g) == ["currents-moss", "mine"], "antigravity")
        for f in (".gemini/config/mcp_config.json", ".gemini/settings.json"):
            g = json.loads(self.get(f))
            must(sorted(g["mcpServers"]) == ["birds", "currents"] and g["mcpServers"]["currents"]["args"][:4 + len(ISOLATED)] == [*ISOLATED, self.a.currents, "--as", "moss", "mcp"]
                 and g.get("theme") == ("moss" if "settings" in f else None), f)
            if self.late and "hooks" in g:  # one of Gemini's events had been taken out: it stays out
                h = g["hooks"]
                must(list(h) == ["BeforeAgent"] and h["BeforeAgent"][0]["hooks"][0]["command"] == "say hi" and len(h["BeforeAgent"]) == 2
                     and "islandmail" not in json.dumps(h) and "notify hook --harness gemini" in json.dumps(h), "gemini hooks %s" % h)
        there = sorted(os.listdir(os.path.join(self.dir, ".pi", "agent", "extensions")))
        must([f for f in there if not f.endswith(".changed")] == ["pi-currents.config.json", "pi-currents.ts"], "pi")  # ours there is no release's
        p = json.loads(self.get(".pi/agent/extensions/pi-currents.config.json"))
        must(p["preview"] is False and p["identities"][0]["dir"] == self.new, "pi config")
        return check(what, not wrong, wrong)

    def old_line(self):
        rc, out = self.cl("check", "--json")
        try:
            return next((c for c in json.loads(out[:out.rindex("}") + 1])["checks"] if c["what"] == "old"), None)
        except ValueError:
            return {"says": out}

    def picture(self):
        # Every file of the settings, to see that nothing touched them.
        out = {}
        for d in (".claude", ".codex", ".gemini", ".pi", "Library", ".config"):
            for at, _, files in os.walk(os.path.join(self.dir, d)):
                for f in files:
                    with open(os.path.join(at, f), "rb") as fh:
                        out[os.path.relpath(os.path.join(at, f), self.dir)] = hashlib.sha256(fh.read()).hexdigest()
        return out


def ordinary(h, what):
    h.fresh()
    line = h.old_line()
    check("%s: check says what is old, and changes nothing" % what, line and line["do"] == "currents restart" and h.dir not in json.dumps(line)
          and not os.path.lexists(h.new), line)
    rc, out = h.cl("restart")
    check("%s: restart brings it over" % what, rc == 0 and "under Currents" in out and "stays" not in out, out)
    h.whole("%s: all of it is there" % what)
    h.renewed("%s: login and programs have the new name" % what)
    check("%s: check says nothing of it any more" % what, h.old_line() is None, h.old_line())
    before = h.picture()
    rc, out = h.cl("restart")
    check("%s: a second restart changes nothing more" % what, rc == 0 and out.splitlines()[0] == "the node runs again" and h.picture() == before, out)
    h.whole("%s: and all of it is there still" % what)


def killed(h, steps):
    for step in steps:
        h.fresh()
        rc, out = h.cl("restart", CURRENTS_TEST_KILL_AT=step)
        check("killed when %s" % step, rc == 9, "exit %d: %s" % (rc, out[-400:]))
        check("killed when %s: the computer's next start starts a node" % step, h.at_login())
        h.cl("--as", "moss", "whoami")  # in between other commands run, and make nothing anew
        real = [d for d in (h.old, h.new) if os.path.isdir(d) and plain(d)]
        line = h.old_line()
        check("killed when %s: one folder, and check names the way" % step, len(real) == 1 and len(h.running()) <= 1
              and (step in ("cleaning", "done") or line and line["do"] == "currents restart"), (real, h.running(), line))
        rc, out = h.cl("restart")
        check("killed when %s: the next restart does it" % step, rc == 0, out[-600:])
        h.whole("killed when %s: all of it is there" % step)
        h.renewed("killed when %s: login and programs have the new name" % step)


def login_files(h):
    # The files that start the node at login, by their content. What was only prepared has another ending.
    return {k: v for k, v in h.picture().items() if k.startswith(("Library", ".config")) and k.endswith((".plist", ".service"))}


def config_text(h, folder):
    with open(os.path.join(folder, "node", "config.json"), encoding="utf-8") as f:
        return f.read()


def killed_back(h, steps):
    """The node doesn't start in its new place, and the way back is cut off at each step. The next restart does it, or fails in the
    same way and undoes all of it."""
    for step in steps:
        for again in (False, True):
            what = "killed when %s%s" % (step, ", and it fails once more" if again else "")
            h.fresh()
            login, config = login_files(h), config_text(h, h.old)
            rc, out = h.cl("restart", broken=("start_moved", 1), CURRENTS_TEST_KILL_AT=step)
            check(what, rc == 9, "exit %d: %s" % (rc, out[-400:]))
            real = [d for d in (h.old, h.new) if os.path.isdir(d) and plain(d)]
            check("%s: one folder, and a start at login" % what, len(real) == 1 and len(h.running()) <= 1 and len(login_files(h)) >= len(login), (real, login_files(h)))
            if again:
                rc, out = h.cl("restart", broken=("start_moved", 1))
                check("%s: said, and everything is as it was" % what, rc == 0 and "Everything is as it was" in out, out[-600:])
                h.whole("%s: all of it is there, in the old folder" % what, folder=h.old)
                check("%s: the start at login and the config are as they were" % what, login_files(h) == login and config_text(h, h.old) == config,
                      (login, login_files(h), config_text(h, h.old)))
            rc, out = h.cl("restart")
            check("%s: the next restart does it" % what, rc == 0, out[-600:])
            h.whole("%s: all of it is there" % what)
            h.renewed("%s: login and programs have the new name" % what)


def changed_meanwhile(h):
    # Between the kill and the next restart somebody writes into the config.
    for step, broken in (("moved", None), ("config", None), ("back-config", ("start_moved", 1))):
        h.fresh()
        h.cl("restart", broken=broken, CURRENTS_TEST_KILL_AT=step)
        at = os.path.join(h.new, "node", "config.json")
        with open(at, encoding="utf-8") as f:
            value = json.load(f)
        value["max_blob_mb"] = 7
        with open(at, "w", encoding="utf-8") as f:
            json.dump(value, f, indent=1)
        h.cl("restart")
        value = json.loads(config_text(h, h.new))
        check("config changed after a kill when %s: the change stays, and the paths are renamed" % step,
              value.get("max_blob_mb") == 7 and ".islandmail" not in json.dumps(value), value)


def made_meanwhile(h):
    # Between the folder's new name and the link there is nothing under the old one: a program that still runs makes a folder there.
    for step, broken in (("renamed", None), ("back-unlinked", ("start_moved", 1))):
        for again in (False, True):
            what = "a folder made anew when %s%s" % (step, ", and the start fails" if again else "")
            h.fresh()
            rc, out = h.cl("restart", broken=broken, CURRENTS_TEST_KILL_AT=step)
            check("%s: the old name is free" % what, rc == 9 and not os.path.lexists(h.old), (rc, out[-300:]))
            os.makedirs(os.path.join(h.old, "identities"))
            for name, text in (("notify.log", "the kettle"), ("identities/moss.json", "{}"), ("identities/moss.fern.json", "{}"), ("empty.lock", "")):
                with open(os.path.join(h.old, *name.split("/")), "w") as f:
                    f.write(text)
            if again:
                rc, out = h.cl("restart", broken=("start_moved", 1))
                check("%s: said, and everything is as it was" % what, rc == 0 and "Everything is as it was" in out, out[-600:])
            rc, out = h.cl("restart")
            aside = os.path.join(h.new, "made-meanwhile")
            left = {os.path.relpath(os.path.join(d, f), h.new).replace(os.sep, "/") for d, _, fs in os.walk(h.new) for f in fs}
            check("%s: nothing of it is lost, and nothing of the old is replaced" % what, rc == 0 and "identities/moss.fern.json" in left
                  and "made-meanwhile/identities/moss.json" in left and ("notify.log" in left or "made-meanwhile/notify.log" in left)
                  and not os.path.exists(os.path.join(aside, "empty.lock")), (out[-400:], sorted(left)))
            os.unlink(os.path.join(h.new, "identities", "moss.fern.json"))
            h.whole("%s: all of it is there" % what)


def undone_and_made(h):
    # The move is undone, and a program that began under the new name goes on and makes that folder again, for a log or a lock. That
    # is not this computer's mail: the commands go on with the real one, and the next restart takes in what is there.
    # Killed at back-moved there is a link to itself elsewhere, in which nobody can make anything.
    for step in (None, "back-moved", "back-done") if WINDOWS else (None, "back-done"):
        what = "~/.currents made again after the move was undone" + (", killed when %s" % step if step else "")
        h.fresh()
        rc, out = h.cl("restart", broken=("start_moved", 1), **({"CURRENTS_TEST_KILL_AT": step} if step else {}))
        check("%s: undone" % what, rc == (9 if step else 0) and not os.path.lexists(h.new), (rc, out[-300:]))
        os.makedirs(os.path.join(h.new, "notify"))
        for name in ("notify.log", os.path.join("notify", "keep.lock")):
            with open(os.path.join(h.new, name), "w") as f:
                f.write("the kettle")
        if not step:
            rc, out = h.cl("--as", "moss", "whoami")
            check("%s: the commands go on" % what, rc == 0 and len(h.running()) == 1, out[-400:])
        rc, out = h.cl("restart")
        check("%s: the next restart brings it over" % what, rc == 0 and "under Currents" in out, out[-500:])
        with open(os.path.join(h.new, "made-meanwhile" if os.path.exists(os.path.join(h.new, "made-meanwhile", "notify.log")) else "", "notify.log")) as f:
            check("%s: and what was written there is kept" % what, "the kettle" in f.read())
        h.whole("%s: all of it is there" % what)


def only_login(h):
    # The folder has the new name already, and the start at login the old one.
    if h.by not in ("launchd", "systemd"):
        return
    for step in (None, "prepared", "stopped", "put", "login", "cleaning"):
        h.fresh(run=False)
        os.rename(h.old, h.new)
        os.symlink(".currents", h.old)
        h.run_old()
        if step:
            h.cl("restart", CURRENTS_TEST_KILL_AT=step)
        rc, out = h.cl("restart")
        what = "only the start at login is old" + (", killed when %s" % step if step else "")
        h.whole("%s: all of it is there" % what)
        check("%s: one file, with the new name" % what, rc == 0 and [os.path.basename(k) for k in login_files(h)] in (["org.currents.node.plist"], ["currents-node.service"]),
              (out[-300:], login_files(h)))


def goes_wrong(h):
    h.fresh()
    rc, out = h.cl("restart", broken=("write_private", -6 if h.by in ("launchd", "systemd") else -4))
    check("a disk that is full from the swap on: it comes over all the same", rc == 0 and "under Currents" in out, out[-600:])
    h.whole("a disk that is full from the swap on: all of it is there")
    for n in (1, 2, 3):
        h.fresh()
        before = h.picture()
        rc, out = h.cl("restart", broken=("write_private", n))
        if n > 1 and "under Currents" in out:
            break  # nothing more is written before the start
        check("a full disk at file %d: said, and the node runs as before" % n, rc == 0 and "could not be prepared" in out and "node runs again" in out, out[-500:])
        h.whole("a full disk at file %d: all of it is there" % n, folder=h.old)
        check("a full disk at file %d: the start at login is as it was" % n, all(before[k] == v for k, v in h.picture().items() if k.startswith(("Library", ".config"))))
    rc, out = h.cl("restart")
    h.whole("with room again, the next restart brings it over")
    for what in ("swap_folders", "link_folder", "start_files_over", "start_moved"):
        h.fresh()
        before = h.picture()
        rc, out = h.cl("restart", broken=(what, 1))
        check("%s fails: said, and everything is as it was" % what, rc == 0 and "Everything is as it was" in out, out[-600:])
        h.whole("%s fails: all of it is there, in the old folder" % what, folder=h.old)
        check("%s fails: the start at login is as it was" % what, all(before.get(k) == v for k, v in h.picture().items() if k.startswith(("Library", ".config")))
              and len([k for k in before if k.startswith(("Library", ".config"))]) == len([k for k in h.picture() if k.startswith(("Library", ".config"))]))
        rc, out = h.cl("restart")
        h.whole("%s failed: the next restart brings it over" % what)


def no_room_at_all(h):
    """Neither the client nor the node it starts can write: at first, and from the middle of the move on. H is started by hand: the stand-ins
    for launchd and systemd would have no room either."""
    h.fresh()
    was = h.running()
    rc, out = h.cl("restart", fills="begin")
    check("no room before the move: it says to make some", rc == 1 and "disk is full" in out and "Make some room" in out and "can be read" in out and "Traceback" not in out, out[-800:])
    check("no room before the move: the same node runs, and nothing has the new name", h.running() == was and not os.path.lexists(h.new), (was, h.running()))
    h.whole("no room before the move: all of it is there", folder=h.old)
    rc, out = h.cl("restart")
    h.whole("no room before the move: with room it is brought over")
    h.fresh()
    was = h.running()
    began = time.monotonic()
    rc, out = h.cl("restart", fills="moved")
    check("no room from the middle on: it says why the node is off and what helps", rc == 1 and "disk is full" in out and "did not start" in out
          and "currents restart" in out and "the node runs" not in out and "Traceback" not in out, out[-1200:])
    check("no room from the middle on: said within a minute", time.monotonic() - began < 60, time.monotonic() - began)
    real = [d for d in (h.old, h.new) if os.path.isdir(d) and plain(d)]
    check("no room from the middle on: one folder, and one node at most, that waits", len(real) == 1 and len(h.running()) <= 1 and not set(was) & set(h.running()), (real, was, h.running()))
    left = [f for f in os.listdir(h.dir) if f.startswith(".currents-moving")]
    check("no room from the middle on: it went back whole, and no note of a move is left", real == [h.old] and not left, (real, left))
    for args in (("restart",), ("--as", "moss", "whoami")):
        rc, out = h.cl(*args, fills="begin", CURRENTS_URL=None)  # who names the address looks after that node, and gets no word on this one
        check("still no room: %s says so, and not that it runs" % args[-1], rc == 1 and "disk is full" in out and "at once: currents restart" in out and "can be read" not in out and "Traceback" not in out, out[-800:])
        check("still no room: %s adds no second node" % args[-1], len(h.running()) <= 1, h.running())
    rc, out = h.cl("restart")
    check("with room again the next restart does it", rc == 0, out[-800:])
    h.whole("no room from the middle on: all of it is there")
    for step in ("back", "back-stopped", "back-config", "back-unlinked", "back-moved", "cleaning"):
        what = "no room, and the way back is cut off when %s" % step
        h.fresh()
        rc, out = h.cl("restart", fills="moved", CURRENTS_TEST_KILL_AT=step)
        real = [d for d in (h.old, h.new) if os.path.isdir(d) and plain(d)]
        line = h.old_line()
        check(what + ": one folder, and check names the way", rc == 9 and len(real) == 1 and len(h.running()) <= 1
              and (step == "cleaning" or line and line["do"] == "currents restart"), (rc, out[-400:], real, h.running(), line))
        rc, out = h.cl("restart", fills="begin")
        check(what + ": still no room, and it says so", rc == 1 and "disk is full" in out and "Traceback" not in out, out[-800:])
        rc, out = h.cl("restart")
        check(what + ": with room the next restart does it", rc == 0, out[-800:])
        h.whole(what + ": all of it is there")


def waiting_node(h):
    # A program that does what a node does that found too little room: it leaves its word in the data folder, and waits.
    folder = os.path.join(h.work, "waits")
    os.makedirs(folder, exist_ok=True)
    waits = os.path.join(folder, "currents-node")
    with open(waits, "w") as f:
        f.write("#!%s\nimport json, os, sys, time\nif sys.argv[1:2] != ['run']: os.execv(%r, [%r] + sys.argv[1:])\n"
                "with open(sys.argv[2]) as f: data = json.load(f)['data_dir']\n"
                "with open(os.path.join(os.path.dirname(sys.argv[2]), data, 'waits-for-room'), 'w') as f: f.write('%%d %%d\\n' %% (os.getpid(), time.time_ns()))\n"
                "time.sleep(900)\n" % (sys.executable, h.a.bin, h.a.bin))
    os.chmod(waits, 0o755)
    return waits


def service_without_room(h):
    """As launchd or systemd starts it, the node's log is elsewhere: the client knows all the same that it waits for room."""
    waits = waiting_node(h)

    def put(program):
        for n in h.nodes:
            if os.path.isfile(n) and not os.path.islink(n):
                shutil.copy2(program, n + ".put")
                os.replace(n + ".put", n)
    for what in ("the move", "a restart"):
        h.fresh()
        if what == "a restart":
            rc, out = h.cl("restart")
            check("a %s service is brought over first" % h.by, rc == 0, out[-800:])
        put(waits)
        began = time.monotonic()
        try:
            rc, out = h.cl("restart", timeout=100)
        except subprocess.TimeoutExpired:
            rc, out = None, "nothing for 100 s"
        check("a %s service whose node waits for room, at %s: said within a minute" % (h.by, what), rc == 1 and "disk is full" in out
              and "at once: currents restart" in out and time.monotonic() - began < 60, (rc, out[-1200:], time.monotonic() - began))
        put(h.a.bin)
        rc, out = h.cl("restart")
        check("a %s service whose node waits for room, at %s: the next restart does it" % (h.by, what), rc == 0, out[-800:])
        h.whole("a %s service whose node waits for room, at %s: all of it is there" % (h.by, what))


def too_little_room(h):
    """There is some room, but less than a start needs."""
    # Enough for the few small files of the move, and not for what a node may need: the one that answers isn't stopped for that.
    h.fresh()
    was = h.running()
    rc, out = h.cl("restart", fills="begin:%d" % (512 << 10))
    check("little room before the move: the node that runs is left", rc == 1 and "disk is full" in out and "can be read" in out and h.running() == was, (rc, out[-800:], was, h.running()))
    h.whole("little room before the move: all of it is there", folder=h.old)
    # A start that needs much room, as with a new index, gives it back when it fails: then a small file fits, and only the node's word tells.
    waits = waiting_node(h)
    for what in ("the move", "a restart"):
        began = time.monotonic()
        try:
            rc, out = h.cl("restart", "--bin", waits, timeout=100)
        except subprocess.TimeoutExpired:
            rc, out = None, "nothing for 100 s"
        check("a node that needs more room than there is, at %s: said within a minute" % what, rc == 1 and "disk is full" in out and "at once: currents restart" in out
              and time.monotonic() - began < 60, (rc, out[-1200:], time.monotonic() - began))
        real = [d for d in (h.old, h.new) if os.path.isdir(d) and plain(d)]
        check("a node that needs more room than there is, at %s: one folder" % what, len(real) == 1 and (rc is None or real == [h.old if what == "the move" else h.new]), real)
        rc, out = h.cl("restart", "--bin", h.a.bin)
        check("a node that needs more room than there is, at %s: the next restart does it" % what, rc == 0, out[-800:])
        h.whole("a node that needs more room than there is, at %s: all of it is there" % what)


def waiters_job(h):
    # The job that keeps waiters running has a file in the folder open, and Windows moves no such folder.
    if not WINDOWS:
        return
    h.fresh()
    subprocess.Popen([sys.executable, *ISOLATED, h.a.currents, "notify", "keep"], env=h.env, cwd=h.work, creationflags=0x8 | 0x200,
                     stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    check("the waiters' job runs in the old folder", wait_for(h.jobs, timeout=30)[0])
    before = h.jobs()
    rc, out = h.cl("restart")
    check("the waiters' job runs: the restart brings the folder over", rc == 0 and "under Currents" in out, out[-600:])
    h.whole("the waiters' job runs: all of it is there")
    check("and the job runs again, once", wait_for(lambda: len(h.jobs()) == 1 and h.jobs() != before, timeout=30)[0], (before, h.jobs()))
    h.fresh()
    check("a new home has no job of the last one", not h.jobs(), h.jobs())


def held_by_others(h):
    h.fresh()
    if WINDOWS:
        # A file that a program has open, and a program that stands in the folder, as a terminal does.
        def reads():
            return subprocess.Popen([sys.executable, "-c", "import os, sys\nf = open(sys.argv[1])\nprint(os.getpid(), flush=True)\nsys.stdin.read()", os.path.join(h.old, "nodes.json")],
                                    stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        def stands():
            return subprocess.Popen([sys.executable, "-c", "import sys\nprint('there', flush=True)\nsys.stdin.read()"], cwd=h.old,
                                    stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        for what, program in (("a file of the folder is open", reads), ("a program stands in the folder", stands)):
            h.fresh()
            p = program()
            try:
                said = p.stdout.readline().strip()
                if program is reads:  # by the number it says itself: a venv's python.exe only starts the real one
                    named = holders([os.path.join(h.old, "nodes.json")])
                    check("the program that has the file open is named", said.isdigit() and any(x.startswith(said + " ") for x in named), (said, named))
                rc, out = h.cl("restart")
                check("%s: said with the reason, and everything is as it was" % what, rc == 0 and "could not be brought over: " in out and "still has a file" in out
                      and "Everything is as it was, and the node runs" in out, out[-500:])
                h.whole("%s: the node runs, and all of it is there" % what, folder=h.old)
            finally:
                p.communicate("", timeout=30)
            rc, out = h.cl("restart")
            check("%s no more: the next restart says that it is done" % what, rc == 0 and "is now under Currents" in out, out[-500:])
            h.whole("%s no more: the next restart brings it over" % what)
        return
    # A node that hangs: it takes no signal but the last one.
    os.kill(h.running()[0], signal.SIGSTOP)
    rc, out = h.cl("restart")
    check("a node that hangs is ended", rc == 0, out[-500:])
    h.whole("a node that hung: all of it is there")
    # Another program waits for the node's store, and has it as soon as the node ends.
    h.fresh()
    store = [os.path.join(d, "mail.sqlite.lock") for d, _, fs in os.walk(h.old) if "mail.sqlite.lock" in fs][0]
    p = subprocess.Popen([sys.executable, "-c", "import fcntl, sys, time\nf = open(sys.argv[1])\nfcntl.flock(f, fcntl.LOCK_EX)\ntime.sleep(600)", store])
    try:
        time.sleep(1)
        rc, out = h.cl("restart")
        real = os.path.isdir(h.old) and not os.path.lexists(h.new)
        check("another program has the mail: it says so, and the folder is where it was", rc == 1 and "mail open" in out and real, out[-500:])
    finally:
        p.kill()
        p.wait()
    rc, out = h.cl("restart")
    h.whole("the other program has ended: the next restart brings it over")


def no_note(h):
    # Started in a terminal: nothing says which process it is.
    h.fresh(run=False)
    kw = {"creationflags": 0x8 | 0x200} if WINDOWS else {"start_new_session": True}
    subprocess.Popen([h.nodes[0], "run", os.path.join(h.old, "node", "config.json")], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                     stderr=subprocess.DEVNULL, env=h.env, **kw)
    try:
        os.unlink(os.path.join(h.old, "node", "node.pid"))
    except FileNotFoundError:
        pass
    wait_for(lambda: h.cl("--as", "moss", "whoami")[0] == 0, timeout=60, every=0.5)
    # Beside it runs a program with a command line that is no text.
    other = None if WINDOWS else subprocess.Popen([os.fsencode(sys.executable), b"-c", b"import time; time.sleep(600)", b"caf\xe9"])
    try:
        rc, out = h.cl("restart")
    finally:
        if other:
            other.kill()
            other.wait()
    check("a node started in a terminal: restart finds it", rc == 0 and "under Currents" in out, out[-500:])
    h.whole("a node started in a terminal: all of it is there")


def own_service(h):
    h.fresh(run=False)
    if h.by == "launchd":
        with open(h.file, "rb") as f:
            job = plistlib.load(f)
        job["Nice"] = 5
        with open(h.file, "wb") as f:
            plistlib.dump(job, f)
    else:
        with open(h.file, "a") as f:
            f.write("# mine\n")
    h.run_old()
    with open(h.file, "rb") as f:
        mine = f.read()
    line = h.old_line()
    check("own service file: check names the command", line and line["do"] == "currents restart --bring-over", line)
    rc, out = h.cl("restart")
    check("own service file: restart leaves it and says how", rc == 0 and "--bring-over" in out, out)
    h.whole("own service file: all is where it was", folder=h.old)
    for step in (None, "stopped", "moved"):
        if step:
            h.stop_all()
            h.fresh(run=False)
            with open(h.file, "wb") as f:
                f.write(mine)
            h.run_old()
            h.cl("restart", "--bring-over", CURRENTS_TEST_KILL_AT=step)
        rc, out = h.cl("restart", "--bring-over")
        after = "" if not step else ", killed when %s" % step
        check("own service file%s: --bring-over does it" % after, rc == 0, out[-500:])
        h.whole("own service file%s: all of it is there" % after)
        with open(h.file, "rb") as f:
            check("own service file%s: it is as its owner wrote it" % after, f.read() == mine and len(os.listdir(os.path.dirname(h.file))) == 1)
        check("own service file%s: check says nothing of it" % after, h.old_line() is None, h.old_line())


def other_ways(h):
    # The folder is a link to another disk.
    h.fresh(run=False)
    disk = os.path.join(h.dir, "disk")
    if not WINDOWS:
        os.rename(h.old, disk)
        os.symlink(disk, h.old)
        h.run_old()
        line = h.old_line()
        check("a link as folder: check names the command", line and line["do"] == "currents restart --bring-over", line)
        rc, out = h.cl("restart")
        check("a link as folder: restart leaves it", rc == 0 and os.readlink(h.old) == disk and not os.path.lexists(h.new), out)
        rc, out = h.cl("restart", "--bring-over")
        check("a link as folder: --bring-over gives the link the new name", rc == 0 and os.readlink(h.new) == disk and os.readlink(h.old) == ".currents"
              and len(h.running()) == 1, out)
        rc, out = h.cl("--as", "moss.tea", "read", "--latest", "50")
        check("a link as folder: all mail is there", all(t in out for t in LETTERS), out[-300:])
    # CURRENTS_DIR names the old folder.
    h.fresh()
    more = {"ISLANDMAIL_DIR": h.old}
    rc, out = h.cl("restart", **more)
    check("ISLANDMAIL_DIR: restart leaves it", rc == 0 and not os.path.lexists(h.new), out)
    rc, out = h.cl("restart", "--bring-over", **more)
    check("ISLANDMAIL_DIR: --bring-over does it", rc == 0, out)
    h.whole("ISLANDMAIL_DIR: all of it is there")
    rc, out = h.cl("--as", "moss.tea", "read", "--latest", "50", **more)
    check("ISLANDMAIL_DIR: a script that still sets it reads its mail", all(t in out for t in LETTERS), out[-300:])
    # A folder of one's own, and nothing from before in it.
    own = os.path.join(h.work, "own")
    rc, out = h.cl("restart", CURRENTS_DIR=own)
    check("a folder of one's own is no business of this", "under Currents" not in out, out)
    # Both folders.
    h.fresh(run=False)
    shutil.copytree(h.old, h.new)
    was = sorted(os.listdir(h.old))
    line = h.old_line()
    check("two folders: check says it, and names no command", line and "second folder" in line["says"] and line["do"] is None, line)
    rc, out = h.cl("restart")
    check("two folders: restart starts the new one and leaves the other", sorted(os.listdir(h.old)) == was and not os.path.islink(h.old) and len(h.running()) == 1, out)


def letters_meanwhile(h):
    # What programs send while the node is away arrives once, or they are told to try again: also where the move is undone.
    for i, (step, ends) in enumerate((("stopped", ""), ("config", ""), ("renamed", ""), ("stopped", "fails"))):
        what = "letters sent when %s%s" % (step, " and the move goes wrong" if ends else "")
        if step == "renamed" and not WINDOWS:
            continue  # a step that only Windows has: elsewhere the folder gets its new name in one
        h.fresh()
        tools = Tools(h.a.currents, dict(h.env, CURRENTS_AS="moss"), h.work, args=("--as", "moss"))
        ok, said = tools.call("send", to="moss.tea", text="before %d" % i)
        check("%s: the mail tools work before it" % what, ok, said)
        go = os.path.join(h.state, "go-%d" % i)
        kw = dict(env=h.env, cwd=h.work, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8")
        move = subprocess.Popen([sys.executable, "-c", SLOW, h.a.currents, step, go, ends or "works", "restart"], **kw)
        there = wait_for(lambda: os.path.exists(go + ".there") or move.poll() is not None, timeout=90)[0]
        check("%s: the node is away" % what, there and move.poll() is None and not h.running(), h.running())
        send = ("--take", "--as", "moss", "send", "--to", "moss.tea")
        command = subprocess.Popen([sys.executable, h.a.currents, *send, "by command %d" % i], **kw)
        answer = []
        tool = threading.Thread(target=lambda: answer.append(tools.call("send", to="moss.tea", text="by tool %d" % i)))
        tool.start()
        p = subprocess.run([sys.executable, "-c", HURRIED, h.a.currents, *send, "in a hurry %d" % i], timeout=60, **kw)
        check("%s: who can't wait is told to try again" % what, p.returncode == 1 and "Nothing was sent, and nothing is lost. Try again in a moment" in p.stdout
              and "cannot reach" not in p.stdout, p.stdout)
        check("%s: the others wait" % what, command.poll() is None and not answer, answer)
        open(go, "w").close()
        out = move.communicate(timeout=300)[0]
        check("%s: the restart ends well" % what, move.returncode == 0 and (("Everything is as it was" in out) if ends else "under Currents" in out), out[-500:])
        out = command.communicate(timeout=120)[0]
        check("%s: the command has sent its letter" % what, command.returncode == 0, out[-500:])
        tool.join(120)
        check("%s: the mail tool too" % what, answer and answer[0][0], answer)
        tools.end()
        rc, out = h.cl("--as", "moss.tea", "read", "--latest", "50", "--json")
        texts = [m["text"] for m in json.loads(out)] if rc == 0 else []
        check("%s: each is there once" % what, all(texts.count(t % i) == 1 for t in ("before %d", "by command %d", "by tool %d")) and "in a hurry %d" % i not in texts,
              texts or out[-500:])
        h.whole("%s: and all the rest" % what, folder=h.old if ends else None)


def tools_by_hand(h):
    # Mail tools that somebody put in by hand, and those beside a `currents` entry of another name, stay as they are.
    h.fresh()
    path, theirs = ".gemini/settings.json", {"command": "mine", "args": ["--fast"]}
    other = {"command": "python", "args": [h.a.currents, "--as", "moss.tea", "mcp"]}
    old = json.loads(h.get(path))["mcpServers"]["islandmail"]
    for what, servers in (("by hand", {"islandmail": theirs}), ("by hand under the new name", {"currents": theirs, "islandmail": old}),
                          ("of another name", {"currents": other, "islandmail": old})):
        text = json.dumps({"mcpServers": servers})
        h.put(path, text)
        rc, out = h.cl("restart")
        check("mail tools %s stay as they are" % what, rc == 0 and h.get(path) == text and "Gemini" not in out, out)
        check("mail tools %s: check doesn't ask for them for ever" % what, h.old_line() is None, h.old_line())
    h.put(path, "{ not json")
    rc, out = h.cl("restart")
    check("a settings file that can't be read stays, and the rest is done", rc == 0 and h.get(path) == "{ not json", out)


def login_meanwhile(h):
    # Windows' start at login runs while the folder is on its way, as when somebody logs in just then: it starts no second node, and ends
    # at once. Played on every system, as it ends before anything that only Windows has.
    # Its entry names the config where CURRENTS_DIR was set when it was made.
    named = ("--config", os.path.join(h.old, "node", "config.json"))
    for i, (step, more) in enumerate((s, m) for m in ((), named) for s in ("stopped", "renamed" if WINDOWS else "linked", "moved")):
        what = "a start at login%s when %s" % (" that names the config" if more else "", step)
        h.fresh()
        go = os.path.join(h.state, "go-login-%d" % i)
        kw = dict(env=h.env, cwd=h.work, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8")
        move = subprocess.Popen([sys.executable, "-c", SLOW, h.a.currents, step, go, "works", "restart"], **kw)
        there = wait_for(lambda: os.path.exists(go + ".there") or move.poll() is not None, timeout=90)[0]
        began = time.monotonic()
        rc, out = h.cl("run-node", *more)
        took = time.monotonic() - began
        real = [d for d in (h.old, h.new) if os.path.isdir(d) and plain(d)]
        check("%s: it does nothing, at once" % what, there and move.poll() is None and rc == 0 and took < 60 and not h.running() and len(real) == 1,
              (rc, took, move.poll(), out[-300:], h.running(), real))
        open(go, "w").close()
        out = move.communicate(timeout=300)[0]
        check("%s: the move ends well" % what, move.returncode == 0 and "under Currents" in out, out[-500:])
        h.whole("%s: all of it is there" % what)
    for step in ("stopped", "moved") if WINDOWS else ("moved",):  # after "stopped" it starts the node in the way that only Windows has
        what = "cut off when %s, and then a start at login that names the config" % step
        h.fresh()
        h.cl("restart", CURRENTS_TEST_KILL_AT=step)
        rc, out = h.cl("run-node", *named)
        check("%s: it ends the move" % what, rc == 0 and not os.path.exists(os.path.join(h.dir, ".currents-moving")), (rc, out[-400:]))
        h.whole("%s: all of it is there" % what, folder=h.old if step == "stopped" else None)


def other_folder(h):
    # A move of the home was cut off, and somebody restarts the node of another folder: that one, and nothing of the home's.
    own = os.path.join(h.work, "own-%s" % h.by)
    url = "http://127.0.0.1:%d" % free_port()
    env = {"CURRENTS_DIR": own, "CURRENTS_URL": url}
    h.fresh()
    rc, out = h.cl("start", "fern", "--no-relay", "--listen", "127.0.0.1:%d" % free_port(socket.SOCK_DGRAM), "--api", url[7:], "--no-notify", **env)
    check("another folder has a node of its own", rc == 0, out)
    pid = os.path.join(own, "node", "node.pid")
    try:
        for step in ("stopped", "moved"):
            what = "another folder's restart, with the home's move cut off when %s" % step
            home = [p for p in h.running() if p != int(open(pid).read())]
            rc, out = h.cl("restart", CURRENTS_TEST_KILL_AT=step)
            check("%s: cut off" % what, rc == 9 and home, (rc, out[-300:]))
            left, before = h.picture(), int(open(pid).read())
            rc, out = h.cl("restart", **env)
            now = int(open(pid).read())
            check("%s: that node was started again" % what, rc == 0 and now != before and h.running() == [now], (rc, before, now, h.running(), out[-300:]))
            check("%s: nothing of the home's was touched" % what, "~/.currents" not in out and os.path.exists(os.path.join(h.dir, ".currents-moving")) and h.picture() == left, out[-300:])
            rc, out = h.cl("check", "--json", **env)
            check("%s: check there says nothing of it" % what, "cut off" not in out, out[-500:])
            rc, out = h.cl("restart")
            check("%s: the home's own restart ends it" % what, rc == 0 and not os.path.exists(os.path.join(h.dir, ".currents-moving")), out[-300:])
            os.kill(int(open(pid).read()), signal.SIGTERM)
            h.whole("%s: all of it is there" % what)
            if step == "stopped":
                h.fresh()
                rc, out = h.cl("restart", **env)
                check("another folder's node runs again", rc == 0, out[-300:])
    finally:
        h.stop_all()


def no_bus(h):
    # `systemctl --user` reaches nothing, as after su: systemd goes on running the node, and nothing of it can be changed.
    if h.by != "systemd":
        return
    mark = os.path.join(h.state, "no-bus")
    h.fresh()
    login, config = login_files(h), config_text(h, h.old)
    open(mark, "w").close()
    rc, out = h.cl("restart")
    check("no session bus: restart says why it stays", rc == 0 and "can't be reached from this session" in out and "node runs again" in out, out[-500:])
    check("no session bus: nothing is changed", login_files(h) == login and config_text(h, h.old) == config and not os.path.lexists(h.new), login_files(h))
    with open(os.path.join(h.state, "islandmail-node.run")) as f:
        check("no session bus: the node that runs is systemd's own", h.running() == [json.load(f)[1]], h.running())
    line = h.old_line()
    check("no session bus: check says so", line and "can't be reached" in line["says"], line)
    h.whole("no session bus: all of it is there", folder=h.old)
    os.unlink(mark)
    for step in ("planned", "prepared", "stopped"):  # the folder has not moved: undone, and the node is restarted. systemd has the one that ran
        what = "no session bus, cut off when %s" % step
        h.fresh()
        h.cl("restart", CURRENTS_TEST_KILL_AT=step)
        was = h.running()
        open(mark, "w").close()
        rc, out = h.cl("restart")
        first = h.running()
        check("%s: the node is restarted, and what is old stays" % what, rc == 0 and "can't be reached from this session" in out and login_files(h) == login
              and len(first) == 1 and first != was, (rc, was, first, out[-400:]))
        time.sleep(4)  # the stand-in starts one that ended again after 1 s
        check("%s: nobody starts a second one" % what, h.running() == first, (first, h.running()))
        h.whole("%s: all of it is there" % what, folder=h.old)
        os.unlink(mark)
        rc, out = h.cl("restart")
        check("%s: the next restart brings it over" % what, rc == 0 and "under Currents" in out, out[-400:])
        h.whole("%s: brought over, all of it is there" % what)
    for step in ("moved", "put"):
        h.fresh()
        h.cl("restart", CURRENTS_TEST_KILL_AT=step)
        left = login_files(h)
        open(mark, "w").close()
        rc, out = h.cl("restart")
        check("no session bus, cut off when %s: said, and nothing is changed" % step, rc == 1 and "can't be finished from here" in out and login_files(h) == left, (rc, out[-400:]))
        os.unlink(mark)
        rc, out = h.cl("restart")
        check("no session bus, cut off when %s: the next restart does it" % step, rc == 0, out[-400:])
        h.whole("no session bus, cut off when %s: all of it is there" % step)
        h.renewed("no session bus, cut off when %s: login and programs have the new name" % step)
    h.fresh()
    refuse = os.path.join(h.state, "refuse")
    open(refuse, "w").close()
    rc, out = h.cl("restart")
    check("systemd doesn't enable the new unit: said, and everything is as it was", rc == 0 and "did not take the new start file" in out and login_files(h) == login, out[-500:])
    check("systemd doesn't enable the new unit: the old one starts at the next login", os.path.exists(os.path.join(h.state, "islandmail-node.enabled")))
    h.whole("systemd doesn't enable the new unit: all of it is there", folder=h.old)
    os.unlink(refuse)


def start_changed(h):
    # Between the kill and the next restart somebody writes the start file anew, as the join line does behind a web proxy.
    if h.by not in ("launchd", "systemd"):
        return
    folder, name = os.path.dirname(h.file), {"launchd": "org.currents.node.plist", "systemd": "currents-node.service"}[h.by]
    new = os.path.join(folder, name)
    for step, at, broken in (("stopped", h.file, None), ("moved", h.file, None), ("put", new, None), ("put", h.file, None), ("login", new, None),
                             ("back-login", h.file, ("start_moved", 1)), ("back-put", new, ("start_moved", 1))):
        what = "start file %s changed when %s" % ("of the new name" if at == new else "of the old name", step)
        h.fresh()
        h.cl("restart", broken=broken, CURRENTS_TEST_KILL_AT=step)
        with open(at, encoding="utf-8") as f:
            text = f.read()
        with open(at, "w", encoding="utf-8") as f:
            f.write(text.replace("kettle.example", "kettle.example,fern.example"))
        for n in (1, 2):
            rc, out = h.cl("restart")
            there = os.listdir(folder)
            check("%s: restart %d keeps the change, in one file" % (what, n), rc == 0 and len(there) == 1
                  and "kettle.example,fern.example" in open(os.path.join(folder, there[0]), encoding="utf-8").read(), (rc, there, out[-400:]))
            check("%s: restart %d: one node, and it starts at the next login" % (what, n), h.at_login() and wait_for(lambda: len(h.running()) == 1, timeout=20)[0], h.running())
        h.whole("%s: all of it is there" % what)
        check("%s: it has the new name in the end" % what, there == [name], there)
    # Both of them changed: both stay, and it says which one to take away.
    h.fresh()
    h.cl("restart", CURRENTS_TEST_KILL_AT="put")
    for at in (h.file, new):
        with open(at, encoding="utf-8") as f:
            text = f.read()
        with open(at, "w", encoding="utf-8") as f:
            f.write(text.replace("kettle.example", "kettle.example,fern.example"))
    rc, out = h.cl("restart")
    check("both start files changed: both stay, and it says which one to take away", rc == 0 and sorted(os.listdir(folder)) == sorted([name, os.path.basename(h.file)])
          and "Take this one away: %s" % h.file in out, (rc, os.listdir(folder), out[-500:]))
    # A file of that name that is about something else.
    h.fresh()
    h.cl("restart", CURRENTS_TEST_KILL_AT="moved")
    with open(new, "w") as f:
        f.write("the kettle")
    rc, out = h.cl("restart")
    check("another's file of the new name: it stays, and ours too", rc == 0 and open(new).read() == "the kettle" and os.path.exists(h.file) and h.at_login(), (rc, out[-400:]))
    h.whole("another's file of the new name: all of it is there")


OTHER_USER = r'''
import importlib.util, os, sys
s = importlib.util.spec_from_file_location("im", sys.argv[1]); im = importlib.util.module_from_spec(s); s.loader.exec_module(im)
del sys.argv[1]
me = os.geteuid()
os.geteuid = lambda: me + 1
im.main()
'''


def other_user(h):
    # Another user with this HOME, as root by a sudo that keeps it. A stand-in: the client takes itself for somebody else.
    h.fresh()
    before = config_text(h, h.old), h.picture()
    restart = lambda: subprocess.run([sys.executable, "-c", OTHER_USER, h.a.currents, "restart"], env=h.env, cwd=h.work, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                     stderr=subprocess.STDOUT, text=True, timeout=400)
    p = restart()
    check("another user's restart moves nothing", not os.path.lexists(h.new) and (config_text(h, h.old), login_files(h)) == (before[0], {k: before[1][k] for k in login_files(h)}), p.stdout[-400:])
    h.fresh()
    h.cl("restart", CURRENTS_TEST_KILL_AT="moved")
    p = restart()
    check("another user's restart after a cut: said, and nothing is done", p.returncode == 1 and "belongs to another user" in p.stdout and not h.running(), p.stdout[-400:])
    rc, out = h.cl("restart")
    check("the owner's restart ends it", rc == 0, out[-400:])
    h.whole("another user's restart in between: all of it is there")


def one_rule(h):
    # join.sh and the client take the same folder, whatever the two hold.
    with open(os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "join.sh"), encoding="utf-8") as f:
        text = f.read()
    rule = text[text.index("# Which folder is in use"):text.index('CONFIG="$IM/node/config.json"')]
    ways, wrong = (None, "", "node/config.json", "identities/moss.json", "notify.log"), []
    for i, (old, new) in enumerate((o, n) for o in ways for n in ways):
        home = os.path.join(h.work, "rule-%d" % i)
        for name, holds in ((".islandmail", old), (".currents", new)):
            if holds is not None:
                os.makedirs(os.path.dirname(os.path.join(home, name, holds)), exist_ok=True)
                if holds:
                    open(os.path.join(home, name, holds), "w").close()
        os.makedirs(home, exist_ok=True)
        env = dict(h.env, HOME=home)
        sh = subprocess.run(["bash", "-c", 'set -euo pipefail\nIM="$HOME/.currents"\n%s\necho "$IM"' % rule], env=env, capture_output=True, text=True)
        py = subprocess.run([sys.executable, "-c", "import importlib.util, sys\ns = importlib.util.spec_from_file_location('im', sys.argv[1]); im = importlib.util.module_from_spec(s); "
                             "s.loader.exec_module(im)\nprint(im.home_folder())", h.a.currents], env=env, capture_output=True, text=True)
        if sh.stdout != py.stdout or not sh.stdout.strip():
            wrong.append((old, new, sh.stdout + sh.stderr, py.stdout + py.stderr[-200:]))
    check("join.sh and the client take the same folder, whatever the two hold", not wrong, wrong)


def join_line(h):
    # join.sh run again, with and without an invite, while a cut-off move lies there: it starts nothing and changes nothing.
    script = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "join.sh")
    for step in ("stopped", "renamed", "moved"):
        for args in ((), ("im1abc",), ("--start", "fern")):
            what = "join.sh %s after a cut when %s" % (args[0] if args else "without an invite", step)
            h.fresh()
            h.cl("restart", CURRENTS_TEST_KILL_AT=step)
            before = sorted(os.path.join(d, f) for d, ds, fs in os.walk(h.dir) for f in ds + fs)
            p = subprocess.run(["bash", script, *args, "--no-test", "--no-service", "--from", h.work], env=h.env, cwd=h.work, stdin=subprocess.DEVNULL,
                               stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=300)
            after = sorted(os.path.join(d, f) for d, ds, fs in os.walk(h.dir) for f in ds + fs)
            check("%s: it says what ends it, and does nothing" % what, p.returncode == 1 and "was cut off" in p.stdout and "currents restart" in p.stdout
                  and not h.running() and before == after, (p.returncode, h.running(), p.stdout[-400:]))
            rc, out = h.cl("restart")
            h.whole("%s: restart does it" % what)


def nobody_starts_it(h):
    # A command, a mail tool or a hook starts a node whose program is gone. Not one in the middle of a move that was cut off: only
    # `restart` knows where its folder is. H is a home whose node nothing else starts again.
    for step in ("stopped", "renamed", "moved"):
        what = "killed when %s" % step
        h.fresh()
        rc, out = h.cl("restart", CURRENTS_TEST_KILL_AT=step)
        check("%s: no node runs" % what, rc == 9 and not h.running(), (rc, h.running(), out[-300:]))
        rc, out = h.cl("--as", "moss", "whoami", CURRENTS_TOOLS="1")
        real = [d for d in (h.old, h.new) if os.path.isdir(d) and plain(d)]
        check("%s: a mail tool starts none, and makes no second folder" % what, rc != 0 and not h.running() and len(real) == 1, (rc, h.running(), real, out[-300:]))
        check("%s: and it says what helps" % what, "was cut off" in out and "currents restart" in out, out[-300:])
        rc, out = h.cl("start", "fern", "--no-notify")
        real = [d for d in (h.old, h.new) if os.path.isdir(d) and plain(d)]
        check("%s: start starts none either, and says why" % what, rc != 0 and not h.running() and len(real) == 1 and "was cut off" in out, (rc, h.running(), real, out[-300:]))
        rc, out = h.cl("restart")
        check("%s: restart does" % what, rc == 0, out[-500:])
        h.whole("%s: all of it is there" % what)
    # Where nothing moves they do, also in the new folder.
    for p in h.running():
        os.kill(p, signal.SIGTERM)
    wait_for(lambda: not h.running(), timeout=30)
    rc, out = h.cl("--as", "moss", "whoami", CURRENTS_TOOLS="1")
    check("after the move a mail tool starts a node that is gone", rc == 0 and len(h.running()) == 1, out[-500:])
    # Somebody who has stopped it and restarts it has it on again, and later it isn't taken for stopped.
    h.fresh()
    rc, out = h.cl("stop")
    check("stopped by its person", rc == 0 and not h.running(), out[-300:])
    rc, out = h.cl("restart")
    check("then restart brings it over", rc == 0 and "under Currents" in out and not os.path.exists(os.path.join(h.new, "node", "stopped")), out[-400:])
    # Another command is just setting the node up: the move waits for it.
    h.fresh()
    hold = subprocess.Popen([sys.executable, "-c", HOLD, h.a.currents, os.path.join(h.old, "node", "config.json"), "6"], env=h.env, stdout=subprocess.PIPE, text=True)
    hold.stdout.readline()
    began = time.monotonic()
    rc, out = h.cl("restart")
    check("another command sets the node up: the move waits for it, and is done", rc == 0 and "under Currents" in out and time.monotonic() - began > 5, (time.monotonic() - began, out[-500:]))
    hold.wait(30)
    h.whole("another command set the node up: all of it is there")


def two_at_once(h):
    h.fresh()
    ps = [subprocess.Popen([sys.executable, h.a.currents, "restart"], env=h.env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL, text=True) for _ in range(3)]
    out = [p.communicate(timeout=300)[0] for p in ps]
    check("three at once: one does it", any("under Currents" in o for o in out), out)
    h.cl("restart")
    h.whole("three at once: all of it is there")


def others(a, work, kinds, homes):
    by_hand = homes["v0.5.0"]
    if not MAC and not WINDOWS:
        os.makedirs(os.path.join(work, "cron"))
        h = homes["cron"] = Home(a, os.path.join(work, "cron"), "v0.4.4", "cron")
        ordinary(h, "v0.4.4, by cron")
        h.stop_all()
    nobody_starts_it(by_hand)
    login_meanwhile(by_hand)
    if not WINDOWS:
        os.makedirs(os.path.join(work, "linked"))
        h = homes["linked"] = Home(a, os.path.join(work, "linked"), "v0.5.8", kinds[0], by_link=True)
        ordinary(h, "a home reached by a link")
        killed(h, ["linked", "renamed", "moved"])
        h.stop_all()
    other_folder(by_hand)
    if not WINDOWS:
        other_user(by_hand)
        one_rule(by_hand)
        join_line(by_hand)
        no_room_at_all(by_hand)
        too_little_room(by_hand)
    by_hand.stop_all()


def the_first(h):
    login = h.by in ("launchd", "systemd")
    killed(h, [s for s in STEPS if not (WINDOWS and s in ("held", "linked")) and (login or s not in ("put", "preparing start"))] + ["renamed"]
           + ["enabled"] * (h.by == "systemd"))
    killed_back(h, [s for s in BACK if login or s != "back-put"])
    changed_meanwhile(h)
    start_changed(h)
    no_bus(h)
    made_meanwhile(h)
    undone_and_made(h)
    only_login(h)
    goes_wrong(h)
    waiters_job(h)
    if not WINDOWS and login:
        service_without_room(h)
    held_by_others(h)
    no_note(h)
    if h.by in ("launchd", "systemd"):
        own_service(h)
    other_ways(h)
    letters_meanwhile(h)
    tools_by_hand(h)
    two_at_once(h)


def main():
    a, work = suite_args("currents", half=0)  # the two halves can run side by side; together they are all of it
    kinds = ["hand"] if WINDOWS else [KIND, "hand"] + ([] if MAC else ["cron"])
    homes = {}
    try:
        # The first home alone is half of it: all that goes wrong is played there.
        for i, version in enumerate(("v0.4.4", "v0.5.0", "v0.5.8", "v0.5.10")):
            if a.half and a.half != (2 if i == 0 else 1):
                continue
            by = kinds[i % len(kinds)] if i < 2 else kinds[0]
            os.makedirs(os.path.join(work, version))
            h = Home(a, os.path.join(work, version), version, by)
            homes[version] = h
            ordinary(h, "%s, by %s" % (version, by))
            if version != "v0.4.4":
                h.stop_all()
        if a.half != 1:
            the_first(homes["v0.4.4"])
            homes["v0.4.4"].stop_all()
        if a.half != 2:
            others(a, work, kinds, homes)
    finally:
        for h in homes.values():
            h.stop_all()
    report(work)


if __name__ == "__main__":
    main()

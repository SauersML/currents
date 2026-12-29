#!/usr/bin/env python3
"""Windows: what install.ps1 says about restarting a node that runs, and whether its lines, run as printed, bring the new version.

  python tests/restart_advice.py DIST [CASE ...]      DIST: a build's files, as for -From. CASE: the first word of a title, as 4a

One node at a time, each in a home of its own. Without a CASE: all of them, some minutes.
"""
import json, os, re, socket, subprocess, sys, tempfile, time, urllib.request
if os.environ.get("GITHUB_ACTIONS") != "true": raise SystemExit("only on GitHub's computers: it starts and stops nodes")
REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FILES, NEW = os.path.abspath(sys.argv[1]), os.path.join(REPO, "install.ps1")
with open(os.path.join(FILES, "currents.py"), encoding="utf-8") as f: VERSION = re.search(r'(?m)^VERSION = "([^"]+)"', f.read())[1]
W = os.path.realpath(tempfile.mkdtemp(prefix="advice-"))
ONLY = sys.argv[2:]
bad, done, n = [], 0, 0

def check(what, ok, detail=""):
    global done
    done += 1
    print("%s %s%s" % ("PASS" if ok else "FAIL", what, "" if ok else "\n     " + str(detail)[-3000:].replace("\n", "\n     ")), flush=True)
    if not ok: bad.append(what)
    return bool(ok)
def note(t): print("     " + str(t).strip().replace("\n", "\n     "), flush=True)
def until(f, secs=60):
    end = time.time() + secs
    while True:
        v = f()
        if v or time.time() > end: return v
        time.sleep(1)
def port(kind):
    with socket.socket(socket.AF_INET, kind) as s: s.bind(("127.0.0.1", 0)); return s.getsockname()[1]
def published(tag):
    to = os.path.join(W, "install-%s.ps1" % tag)
    if not os.path.exists(to): urllib.request.urlretrieve("https://github.com/SauersML/currents/releases/download/%s/install.ps1" % tag, to)
    return to

class Home:
    def __init__(s, name, shell):
        s.home, s.shell = os.path.join(W, name), shell
        os.mkdir(s.home)
        s.api, s.udp = "127.0.0.1:%d" % port(socket.SOCK_STREAM), "127.0.0.1:%d" % port(socket.SOCK_DGRAM)
        s.env = {k: v for k, v in os.environ.items() if not k.upper().startswith(("CURRENTS", "ISLANDMAIL", "PIP", "UV", "PSMODULEPATH"))}
        drive, rest = os.path.splitdrive(s.home)
        s.bin = os.path.join(s.home, ".local", "bin")
        s.env.update(HOME=s.home, USERPROFILE=s.home, HOMEDRIVE=drive, HOMEPATH=rest, PYTHONUTF8="1", CURRENTS_URL="http://" + s.api)
        s.env["PATH"] = s.bin + ";" + s.env["PATH"]
        s.node = os.path.join(s.home, ".currents", "node")
        s.config, s.pidfile = os.path.join(s.node, "config.json"), os.path.join(s.node, "node.pid")
    def run(s, *c, timeout=420):
        global n
        n += 1
        with open(os.path.join(W, "out%d" % n), "wb+") as f:   # a file: a node left running holds no pipe open
            try: rc = subprocess.run(c, env=s.env, cwd=s.home, stdin=subprocess.DEVNULL, stdout=f, stderr=subprocess.STDOUT, timeout=timeout).returncode
            except subprocess.TimeoutExpired: rc = "no end after %d s" % timeout
            f.seek(0)
            return rc, f.read().decode("utf-8", "replace").replace("\r\n", "\n")
    def ps(s, text):   # as a file, so that the lines stay the lines that were printed
        global n
        n += 1
        file = os.path.join(W, "typed%d.ps1" % n)
        with open(file, "w", encoding="utf-8-sig") as f: f.write(text + "\n")
        return s.run(s.shell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", file)
    def install(s, script, *rest): return s.run(s.shell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script, *rest)
    def update(s, script): return s.install(script, "-From", FILES)
    def build(s):
        try: return json.load(urllib.request.urlopen("http://%s/api/node" % s.api, timeout=3)).get("build") or "?"
        except (OSError, ValueError): return None
    def pids(s):
        out = subprocess.run(["powershell", "-NoProfile", "-Command", "Get-CimInstance Win32_Process -Filter \"Name='currents-node.exe'\" | ForEach-Object { \"$($_.ProcessId) $($_.CommandLine)\" }"], capture_output=True, text=True).stdout
        return [int(l.split()[0]) for l in out.splitlines() if s.config.lower() in l.lower()]
    def noted(s):
        try:
            with open(s.pidfile) as f: return f.read().strip()
        except OSError: return None
    def end(s):
        for p in s.pids(): subprocess.run(["taskkill", "/F", "/PID", str(p)], stdout=subprocess.DEVNULL)
        until(lambda: not s.pids(), 20)

def lines_of(out):
    """The lines under "To restart it:", as printed, without the two spaces before them."""
    after = out.partition("To restart it:\n")[2].splitlines()
    got = []
    for l in after:
        if not l.startswith("  "): break
        got.append(l[2:])
    return got
def kind(lines, pid):
    if lines == ["currents restart"]: return "restart"
    if len(lines) == 2 and lines[0] == "Stop-Process -Id %d; Start-Sleep 3" % pid and lines[1].startswith("Start-Process -WindowStyle Hidden "): return "two lines"
    return "other: %r" % (lines,)

def case(title, folder, old, by_hand, want, shell="powershell", script=NEW, pidfile=None):
    if ONLY and title.split()[0].strip(".:") not in ONLY: return
    print("\n== %s [%s]" % (title, shell), flush=True)
    began, h = time.time(), Home(folder, shell)
    try:
        rc, out = h.install(published(old), "-Tag", old)
        if not check("%s by its own installer" % old, rc == 0, out): return
        rc, out = h.run(os.path.join(h.bin, "currents.cmd"), "start", "ada", "--no-relay", "--listen", h.udp, "--api", h.api)
        if not check("currents start", rc == 0 and until(h.build) == old[1:], (rc, out, h.build())): return
        first = h.pids()
        check("one node, and node.pid has its number", len(first) == 1 and h.noted() == str(first[0]), (first, h.noted()))
        if by_hand:
            rc, out = h.install(published(old), "-Tag", old)
            typed = lines_of(out)
            if not check("%s's installer again prints the two lines" % old, rc == 0 and kind(typed, first[0]) == "two lines", out): return
            rc, out = h.ps("\n".join(typed))
            up = until(lambda: h.build() and h.pids() and h.pids() != first)
            if not check("  run as printed: a node started by hand", rc == 0 and up and h.build() == old[1:], (rc, out, h.build(), h.pids())): return
        if pidfile == "missing": os.unlink(h.pidfile)
        if pidfile == "empty": open(h.pidfile, "w").close()
        now = h.pids()
        if not check("one node runs", len(now) == 1, now): return
        note("the node's number %s, node.pid %r" % (now[0], h.noted()))
        rc, out = h.update(script)
        check("the installer ends well, and no error is seen", rc == 0 and not re.search(r"Get-Content|CategoryInfo|FullyQualifiedErrorId|Exception", out), (rc, out))
        lines = lines_of(out)
        for l in lines: note("printed: " + l)
        check("the old node still runs beside the new files", h.pids() == now and h.build() == old[1:], (h.pids(), h.build()))
        got = kind(lines, now[0])
        check("it says: " + want, got == want, (got, out))
        if not lines: return
        rc, out = h.ps("\n".join(lines))
        note("run as printed: exit code %s, %s" % (rc, " ".join(out.split())[-300:]))
        new = until(lambda: h.build() == VERSION and h.pids() and h.pids() != now)
        check("run as printed, they bring the new version, one node, another number", new and rc == 0 and len(h.pids()) == 1, (rc, out, h.build(), h.pids()))
        rc, out = h.run(os.path.join(h.bin, "currents.cmd"), "--as", "ada", "who", timeout=90)
        check("the client and the node talk", rc == 0 and "ada" in out, (rc, out))
        rc, out = h.update(script)
        now, lines = h.pids(), lines_of(out)
        for l in lines: note("printed: " + l)
        if pidfile != "missing":
            check("the installer once more, now with a node of this build: `currents restart`", rc == 0 and kind(lines, now[0]) == "restart", (h.noted(), now, out))
            return
        # The node writes its number only where node.pid is there already (note_pid in main.rs).
        if not check("the installer once more, now with a node of this build: node.pid is still missing, and it says the two lines again", rc == 0 and h.noted() is None and kind(lines, now[0]) == "two lines", (h.noted(), now, out)): return
        rc, out = h.ps("\n".join(lines))
        new = until(lambda: h.build() == VERSION and h.pids() and h.pids() != now)
        check("  run as printed: one node of this build, another number", rc == 0 and new and len(h.pids()) == 1, (rc, out, h.build(), h.pids()))
        rc, out = h.run(os.path.join(h.bin, "currents.cmd"), "--as", "ada", "who", timeout=90)
        check("  the client and the node talk", rc == 0 and "ada" in out, (rc, out))
    finally:
        h.end()
        print("     %d s" % (time.time() - began), flush=True)

case("1. 0.5.9, then started by hand", "one", "v0.5.9", True, "two lines")
case("2. 0.5.9 as `currents start` left it", "two", "v0.5.9", False, "restart")
case("3a. 0.5.10 started by hand", "three", "v0.5.10", True, "restart")
case("3b. 0.5.11 started by hand", "threeb", "v0.5.11", True, "restart")
case("4a. node.pid missing", "four", "v0.5.9", False, "two lines", pidfile="missing")
case("4b. node.pid empty", "fourb", "v0.5.9", False, "two lines", pidfile="empty")
case("1b. as 1, in PowerShell 7, a home with a space", "one b", "v0.5.9", True, "two lines", shell="pwsh")
if not done: raise SystemExit("no such case: %s" % " ".join(ONLY))
print("\n%d checks, %d failed" % (done, len(bad)))
for b in bad: print("  failed: " + b)
sys.exit(bool(bad))

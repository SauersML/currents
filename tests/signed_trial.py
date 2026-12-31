"""A release's signed files as their users meet them, on a throwaway computer of GitHub's (.github/workflows/signed-trial.yml).

  python tests/signed_trial.py [--short] DIST TAG [OLD ...]

DIST has the files of the draft of TAG. The installers get them the way they get a published release, signature and all.
From each OLD version: two computers with letters, a private current and hooks update by the steps of the release notes. The
newest OLD one is also what somebody has who gets removed, the oldest what somebody joins with who takes the line again later.
Then new computers: the installer, `start`, an invite, a join with one line, letters both ways, the page, names, open and
private words. --short: only the installer, its signature and one join.
"""
import argparse, itertools, json, os, re, socket, subprocess, sys, tempfile, time, urllib.request
from concurrent.futures import ThreadPoolExecutor
if os.environ.get("GITHUB_ACTIONS") != "true": raise SystemExit("only on GitHub's computers: it installs into this home and starts and stops nodes")
args = argparse.ArgumentParser(); args.add_argument("--short", action="store_true"); args.add_argument("dist"); args.add_argument("tag"); args.add_argument("old", nargs="*")
args = args.parse_args(); DIST, TAG, NEW, OLDS, SHORT = os.path.abspath(args.dist), args.tag, args.tag[1:].split("-")[0], args.old, args.short
if not SHORT and not 1 <= len(OLDS) <= 5: raise SystemExit("one to five older versions, the newest first")
REPO = os.environ.get("GITHUB_REPOSITORY", "SauersML/currents")
class Enough(Exception): pass
WIN = os.name == "nt"
W = os.path.realpath(tempfile.mkdtemp(prefix="trial-")); bad = []; homes = []
nth = itertools.count()
def check(what, ok, detail=""):
    print("%s %s%s" % ("PASS" if ok else "FAIL", what, "" if ok else "\n     " + str(detail)[-2500:].replace("\n", "\n     ")), flush=True)
    if not ok: bad.append(what)
    return bool(ok)
def note(t): print("     " + str(t).strip().replace("\n", "\n     "), flush=True)
def until(f, secs=90, gap=3):
    end = time.time() + secs
    while True:
        v = f()
        if v or time.time() > end: return v
        time.sleep(gap)
def port(kind=socket.SOCK_STREAM):
    with socket.socket(socket.AF_INET, kind) as s: s.bind(("127.0.0.1", 0)); return s.getsockname()[1]
def fetch(url, to):
    for wait in (5, 20, 60, None):
        try:
            with urllib.request.urlopen(url, timeout=120) as r: open(to, "wb").write(r.read()); return
        except OSError:
            if wait is None: raise
            time.sleep(wait)
os.mkdir(W + "/bin")
if not WIN:   # curl that takes what DIST has from there, everything else from the net
    open(W + "/bin/curl", "w").write("""#!/bin/bash
args=("$@"); out="" rest=() left=0
for ((i = 0; i < ${#args[@]}; i++)); do
    case "${args[i]}" in
        -o) out="${args[i+1]}"; i=$((i + 1)) ;;
        https://*/releases/download/$SERVED_TAG/*)
            if [ -f "$SERVED/${args[i]##*/}" ]; then cp "$SERVED/${args[i]##*/}" "$out"; else rest+=(-o "$out" "${args[i]}"); left=1; fi ;;
        https://*) rest+=(${out:+-o "$out"} "${args[i]}"); left=1 ;;
        *) rest+=("${args[i]}") ;;
    esac
done
if [ "$left" = 1 ]; then exec /usr/bin/curl "${rest[@]}"; fi
case " $* " in *http_code*) printf 200 ;; esac
"""); os.chmod(W + "/bin/curl", 0o755)
FAKE = ("function Invoke-WebRequest([switch]$UseBasicParsing, [int]$TimeoutSec, [Parameter(Position=0)][string]$Uri, [string]$OutFile) { "
        "$f = Join-Path $env:SERVED ($Uri -split '/')[-1]; if (($Uri -like \"*/releases/download/$env:SERVED_TAG/*\") -and (Test-Path $f)) { Copy-Item $f $OutFile } "
        "else { Microsoft.PowerShell.Utility\\Invoke-WebRequest -UseBasicParsing $Uri -OutFile $OutFile } }; "
        # From 0.5.10 on the installer downloads by a WebClient (as in tests/signed_install.py).
        "function New-Object { if ($args[0] -ne 'Net.WebClient') { return Microsoft.PowerShell.Utility\\New-Object @args }; "
        "$c = Microsoft.PowerShell.Utility\\New-Object Net.WebClient; "
        "$c | Add-Member -MemberType ScriptMethod -Name DownloadFileTaskAsync -Force -Value { param($uri, $to) "
        "$f = Join-Path $env:SERVED ([string]$uri -split '/')[-1]; "
        "if (([string]$uri -like \"*/releases/download/$env:SERVED_TAG/*\") -and (Test-Path $f)) { Copy-Item $f $to; [Threading.Tasks.Task]::FromResult($true) } "
        "else { (Microsoft.PowerShell.Utility\\New-Object Net.WebClient).DownloadFileTaskAsync([Uri]$uri, $to) } }; "
        # From 0.5.24 on it asks for the stream and writes the file itself.
        "$c | Add-Member -MemberType ScriptMethod -Name OpenReadTaskAsync -Force -PassThru -Value { param($uri) "
        "$f = Join-Path $env:SERVED ([string]$uri -split '/')[-1]; "
        "if (([string]$uri -like \"*/releases/download/$env:SERVED_TAG/*\") -and (Test-Path $f)) { [Threading.Tasks.Task]::FromResult([IO.File]::OpenRead($f)) } "
        "else { (Microsoft.PowerShell.Utility\\New-Object Net.WebClient).OpenReadTaskAsync([Uri]$uri) } } }; ")
class Computer:
    def __init__(s, name, real=False):
        s.name, s.home = name, os.path.expanduser("~") if real else os.path.join(W, name); os.makedirs(s.home, exist_ok=True); homes.append(s)
        s.api, s.udp = "127.0.0.1:%d" % port(), "127.0.0.1:%d" % port(socket.SOCK_DGRAM)
        s.env = {k: v for k, v in os.environ.items() if not k.startswith(("CURRENTS", "ISLANDMAIL", "CLAUDE", "CODEX", "PIP", "UV", "OPENCODE", "PI_", "XDG_")) or k == "XDG_RUNTIME_DIR"}   # GitHub's Linux sets XDG_CONFIG_HOME: one folder for every computer here
        s.env.update(HOME=s.home, PYTHONUTF8="1", CURRENTS_URL="http://" + s.api, SERVED=DIST, SERVED_TAG=TAG)
        if WIN:
            drive, rest = os.path.splitdrive(s.home); s.env.update(USERPROFILE=s.home, HOMEDRIVE=drive, HOMEPATH=rest)
            s.env["PATH"] = os.path.join(s.home, ".local", "bin") + ";" + s.env["PATH"]
        else: s.env["PATH"] = W + "/bin:" + s.home + "/.local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
        s.bin = os.path.join(s.home, ".local", "bin")
    def p(s, *a): return os.path.join(s.home, *a)
    def run(s, *c, input=None, timeout=600, env=None):
        with open(W + "/out%d" % next(nth), "wb+") as f:   # a file: a node left running holds no pipe open
            r = subprocess.run(c, env=dict(s.env, **(env or {})), cwd=s.home, input=input and input.encode(), stdin=None if input else subprocess.DEVNULL, stdout=f, stderr=subprocess.STDOUT, timeout=timeout)
            f.seek(0); return r.returncode, f.read().decode("utf-8", "replace").replace("\r\n", "\n")
    def ps(s, text): return s.run("powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", "$ErrorActionPreference = 'Stop'; " + text)
    def cur(s, *a, **k):   # releases before 0.5.13 have a .cmd on Windows
        exe = os.path.join(s.bin, "currents.exe"); return s.run(exe if os.path.exists(exe) else os.path.join(s.bin, "currents.cmd" if WIN else "currents"), *a, **k)
    def me(s, *a): return s.cur("--as", s.name, *a)
    def install(s, tag=TAG, where=DIST):
        if WIN: return s.ps(FAKE + "& '%s' -Tag %s" % (os.path.join(where, "install.ps1"), tag))
        return s.run("bash", where + "/install.sh", "--tag", tag)
    def version(s): return s.run(os.path.join(s.bin, "currents-node" + (".exe" if WIN else "")), "--version")[1].strip()
    def running(s):
        try: return json.load(urllib.request.urlopen("http://%s/api/node" % s.api, timeout=3)).get("build") or "?"
        except (OSError, ValueError): return None
    def pids(s):   # this home's nodes only: by the config they run
        conf = s.p(".currents", "node", "config.json")
        if WIN: out = subprocess.run(["powershell", "-NoProfile", "-Command", "Get-CimInstance Win32_Process -Filter \"Name='currents-node.exe'\" | ForEach-Object { \"$($_.ProcessId) $($_.CommandLine)\" }"], capture_output=True, text=True).stdout
        else: out = subprocess.run(["ps", "-A", "-ww", "-o", "pid=,args="], capture_output=True, text=True).stdout
        return [int(l.split()[0]) for l in out.splitlines() if conf.replace("\\", "/") in l.replace("\\", "/") and "currents-node" in l]
    def stop(s):
        for n in s.pids():
            subprocess.run(["taskkill", "/F", "/PID", str(n)] if WIN else ["kill", str(n)], stdout=subprocess.DEVNULL)
        until(lambda: not s.pids(), 20, 1)
    def start(s):
        log = open(s.p(".currents", "node", "node.log"), "ab")
        subprocess.Popen([os.path.join(s.bin, "currents-node" + (".exe" if WIN else "")), "run", s.p(".currents", "node", "config.json")], env=s.env, cwd=s.home, stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                         **({"creationflags": 0x00000208} if WIN else {"start_new_session": True}))
        return until(s.running, 60, 1)
    def mail(s, who=None): return s.cur("--as", who or s.name, "read", "--to-me", "--latest", "50")[1]
    def keys(s):
        d = s.p(".currents", "identities"); return {f: json.load(open(os.path.join(d, f))).get("seed") for f in os.listdir(d) if f.endswith(".json")}
def letters(a, b, tag):
    for x, y in ((a, b), (b, a)):
        t = "%s from %s, gr\u00fc\u00dfe" % (tag, x.name); rc, out = x.me("send", "--to", y.name, t)
        check("%s: %s writes to %s" % (tag, x.name, y.name), rc == 0, out)
        check("%s: %s reads it" % (tag, y.name), until(lambda: t in y.mail()), y.mail())
def first(c):
    rc, out = c.cur("start", c.name, "--no-relay", "--listen", c.udp, "--api", c.api); return check("%s: currents start %s" % (c.name, c.name), rc == 0, out)
def old_files(old):   # that version's own installers, from GitHub
    d = W + "/old-" + old
    if not os.path.isdir(d):
        os.mkdir(d)
        for n in ("install.ps1",) if WIN else ("install.sh", "join.sh"): fetch("https://github.com/%s/releases/download/%s/%s" % (REPO, old, n), d + "/" + n)
    return d
def paste(c, inv, old=None):
    """The README's line for joining: its installer (Windows) or join.sh, of this release or of OLD."""
    if WIN:
        rc, out = c.install(old, old_files(old)) if old else c.install()
        if rc: return rc, out
        rc, more = c.cur("join", inv, "--api", c.api, "--no-autostart"); return rc, out + more
    return c.run("bash", "-s", "--", inv, "--api", c.api, "--no-service", input=open((old_files(old) if old else DIST) + "/join.sh").read())
def is_in(c, rc, out): return rc == 0 and ("joined as " + c.name in out if WIN else out.rstrip().endswith("done: you are " + c.name))
def not_yet(rc, out): return "can't be reached now" in out and "imr1" in out and "joined as" not in out and (WIN or rc != 0)
def again(a, old):
    """The line for joining, pasted a second time, from alice's computer off to on."""
    print("== THE SAME LINE AGAIN")
    fern, stork, heron = Computer("fern"), Computer("stork"), Computer("heron"); inv = {c.name: invite(a, c.name) for c in (fern, stork, heron)}
    rc, out = paste(heron, inv["heron"], old=old); check("heron joins with %s" % old, is_in(heron, rc, out), out); letters(a, heron, "joined with " + old)
    a.stop()
    for n in ("first", "second"):   # on Windows the node of the first goes on, and its program can't be deleted
        rc, out = paste(fern, inv["fern"]); check("fern, alice's computer off, the %s time: it says so" % n, not_yet(rc, out), out); note(out)
    rc, out = paste(stork, inv["stork"], old=old); check("stork with %s, alice's computer off: no join" % old, "can't be reached now" in out and "joined as" not in out, out)
    if WIN:   # the old installer moves the program that runs aside, and may not be able to a second time: the new one has to work after that
        for _ in range(2): rc, out = stork.install(old, old_files(old)); note("stork, the installer of %s again: exit code %s, %s" % (old, rc, " ".join(out.split())[-300:]))
    rc, out = paste(stork, inv["stork"]); check("stork with the new line, still off: it says so", not_yet(rc, out), out)
    rc, out = paste(heron, inv["heron"]); check("heron with the new line, off: already joined", is_in(heron, rc, out) and "already joined as heron" in out, out); note(out)
    rc, out = heron.install(); heron.stop(); check("heron updates and starts the new version", rc == 0 and heron.start() == NEW, (out, heron.running()))
    rc, out = paste(heron, inv["heron"]); check("  the line again, off: already joined", is_in(heron, rc, out) and "already joined as heron" in out, out)
    check("alice's computer is on again", a.start())
    for c in (fern, stork, heron):
        rc, out = paste(c, inv[c.name]); check("%s, alice's computer on: the same line, and in" % c.name, is_in(c, rc, out), out); note(out)
    letters(a, fern, "second try"); letters(a, stork, "second try after " + old); letters(a, heron, "after the update")
    rc, out = paste(fern, inv["fern"]); check("fern once more: already joined, nothing was changed", is_in(fern, rc, out) and "already joined as fern; nothing was changed" in out, out)
    for c in (fern, stork, heron):
        c.stop(); rc, out = c.install(); left = [n for n in os.listdir(c.bin) if ".exe.old" in n]
        check("%s, no node running: an install leaves no old program behind" % c.name, rc == 0 and not left, (left, out))
def removed(a, old):
    """Somebody who has the version before, and somebody who was removed."""
    print("== WITH " + old)
    g = Computer("gus"); inv = invite(a, "gus")
    rc, out = paste(g, inv, old=old); check("gus joins with %s" % old, is_in(g, rc, out) and g.running() == old[1:], (out, g.running())); letters(a, g, "gus with " + old)
    rc, out = g.cur("--as", "gus", "name", "gus.tests"); note(out)
    rc, out = g.cur("--as", "gus.tests", "send", "--to", "alice", "from gus's other session"); check("gus.tests writes to alice, who let in gus", rc == 0, out)
    check("  alice has it, without an allow", until(lambda: "from gus's other session" in a.mail()), a.mail())
    rc, out = a.me("send", "--to", "gus.tests", "to gus's other session"); check("  and answers it", rc == 0 and until(lambda: "to gus's other session" in g.mail("gus.tests")), out)
    rc, out = paste(g, inv)
    if WIN:   # there the line is the installer, which updates
        check("gus pastes the new line: the new version is installed, the node goes on, and gus is in", rc == 0 and g.version().endswith(NEW)
              and g.running() == old[1:] and "already joined as gus" in out, (out, g.version(), g.running()))
    else:
        check("gus pastes the new line: already joined", is_in(g, rc, out) and "already joined as gus" in out, out)
        check("  it names the newer version once, with the command that updates, and updates nothing", out.count("a newer version is out, %s." % TAG) == 1
                         and re.search(r"To update: (curl -fsSL \S+/install\.sh \| bash && \S+currents restart|\S+currents update)", out) and g.version().endswith(old[1:]), (out, g.version()))
        rc, out = g.install(); check("  the installer updates", rc == 0 and g.version().endswith(NEW), out)
    note(out)
    rc, out = g.cur("restart"); check("  currents restart starts the new one", rc == 0 and until(lambda: g.running() == NEW, 60, 1), (out, g.running()))
    letters(a, g, "gus updated"); rc, out = g.cur("--as", "gus.tests", "send", "--to", "alice", "gus.tests, updated")
    check("  gus.tests still writes to alice", rc == 0 and until(lambda: "gus.tests, updated" in a.mail()), out)
    rc, out = a.cur("remove", "gus"); check("alice removes gus", rc == 0, out)
    rc, out = paste(g, inv); check("gus's old line says so, and to ask for a new invite", rc != 0 and "has removed this computer" in out and "Ask them for a new invite" in out and "joined as" not in out, out); note(out)
    rc, out = paste(g, invite(a, "gus")); check("a new invite lets gus in again", is_in(g, rc, out), out); letters(a, g, "gus again")
    g.stop()
    if WIN:   # every home here is of one Windows account, which has one entry for the start at login: alice's by now
        rc, out = g.cur("forget", "gus", "--yes"); check("currents forget while the login starts a node: refused, with the command that helps", rc != 0 and "currents autostart off" in out and "nothing was changed" in out, out)
        rc, out = g.cur("autostart", "off"); check("  that command works", rc == 0, out)
    rc, out = g.cur("forget", "gus"); check("currents forget gus: what would go", rc == 0 and "this would go: " in out, out); note(out)
    check("  the node runs once more", g.start()); g.stop()   # and forget at once, called one time: Windows lets go of its files a little later
    rc, out = g.cur("forget", "gus", "--yes"); aside = [n for n in os.listdir(g.p(".currents", "node")) if n.startswith("unused-")]
    check("  with --yes, once: all of it is aside", rc == 0 and len(aside) == 1 and not os.path.exists(g.p(".currents", "node", "config.json"))
          and {"config.json", "members.json", "node.seed", "data"} <= set(os.listdir(g.p(".currents", "node", aside[0]))), (out, aside)); note(out)
    rc, out = g.cur("start", "juniper", "--no-relay", "--listen", g.udp, "--api", g.api); check("  a new node starts in its place", rc == 0 and g.running() == NEW, out)
    g.stop()
VIEW = r"""
import base64, json, os, sys
sys.path.insert(0, sys.argv[1])
from current import ui_call
at, key, data = int(sys.argv[2]), sys.argv[3], os.urandom(5 << 20)
st, inner, j, _, _ = ui_call(at, key, "POST", "/ui/api/files", {"name": "map.png", "type": "image/png", "data": base64.urlsafe_b64encode(data).decode().rstrip("=")})
f = j.get("file") or {}
sent = ui_call(at, key, "POST", "/ui/api/messages", {"current": "attic", "text": "a map", "files": [f.get("id", "")], "open": True})[1]
print("RESULT", json.dumps({"file": [st, inner, f.get("size") == len(data)], "letter": sent, "without": ui_call(at, key, "POST", "/ui/api/files", raw=os.urandom(5 << 20))[0]}))
"""
def view(a):
    """The page of `currents ui --post`: a file goes in, and nothing large without the link's key. By the Python that Currents installed."""
    print("== THE PAGE"); rc, out = a.me("ui", "--post"); m = re.search(r"/ui#k=(\S+)", out)
    if not check("alice: currents ui --post", rc == 0 and m, out): return
    page = urllib.request.urlopen("http://%s/ui" % a.api, timeout=30).read().decode(); check("  the page is there", "<html" in page.lower(), page[:300])
    open(W + "/view.py", "w").write(VIEW); py = a.p(".local", "share", "currents", "venv", *(("Scripts", "python.exe") if WIN else ("bin", "python")))
    rc, out = a.run(py, W + "/view.py", os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "tests"), a.api.split(":")[1], m[1])
    said = re.search(r"RESULT (.*)", out); got = json.loads(said[1]) if said else {}
    check("  it takes a file of 5 MB, sends it with a letter, and refuses 5 MB without the key", got == {"file": [200, 201, True], "letter": 201, "without": 401}, (rc, out))
def side_by_side(*fs):
    with ThreadPoolExecutor(len(fs)) as pool: return [f.result() for f in [pool.submit(f) for f in fs]]
def invite(c, name, *more):
    rc, out = c.me("invite", "--name", name, *more); m = re.search(r"im1[A-Za-z0-9]+", out); check("%s: currents invite --name %s" % (c.name, name), rc == 0 and m, out); return m.group(0)
def hooks(c):
    try: h = json.load(open(c.p(".claude", "settings.json"), encoding="utf-8")).get("hooks", {})
    except OSError: return {}
    return {k: sum("notify hook" in json.dumps(g) for g in v) for k, v in h.items()}
def restart(c, line):
    """Runs the installer's line for the restart, as in the window it ran in."""
    return c.ps("$env:Path = '%s;' + $env:Path; " % c.bin + line) if WIN else c.run("bash", "-c", line)
def update(c, other, old):
    """Steps 1 and 3 of the notes. The other node rests, so that the installer sees one node and says how to restart it."""
    other.stop(); before = c.keys()
    rc, out = c.install(); check("%s, step 1: the installer" % c.name, rc == 0, out)
    check("  the signature is right, and it says so", "signature is right: built by %s from %s" % (REPO, TAG) in " ".join(out.split()), out)
    check("  the node goes on with the old version until then", c.running() == old[1:], c.running())
    m = re.search(r"To restart it:\n((?:  .*\n)+)", out)
    if check("  it says how to restart", m, out):
        note(m.group(1)); rc, out = restart(c, m.group(1)); check("  the line works", rc == 0, out)
    check("  the new version runs", until(lambda: c.running() == NEW, 60, 1), (c.running(), NEW)); note(c.version())
    rc, out = c.cur("notify", "on", "claude-code"); check("%s: currents notify on claude-code once more" % c.name, rc == 0, out)
    h = hooks(c); check("  one set of hooks", h and set(h.values()) == {1}, h)
    check("  the same keys", all(c.keys().get(k) == v for k, v in before.items()), (list(before), list(c.keys())))
    other.start()
def tail():
    for c in homes:
        for f in (c.p(".currents", "node", "node.log"), c.p(".currents", "join.log")):
            if os.path.exists(f): print("== %s\n%s" % (f, open(f, encoding="utf-8", errors="replace").read()[-3500:]))
try:
    for old, names in zip(() if SHORT else OLDS, (("clover", "dill"), ("basil", "sorrel"), ("carol", "dave"), ("fennel", "thyme"), ("tansy", "borage"))):
        c, d = map(Computer, names)
        print("== UPDATE from " + old)
        theirs = old_files(old)
        for x in (c, d):
            os.mkdir(x.p(".claude")); open(x.p(".claude", "settings.json"), "w").write('{"model": "opus"}\n')
        for x, (rc, out) in zip((c, d), side_by_side(lambda: c.install(old, theirs), lambda: d.install(old, theirs))): check("%s: %s by its own installer" % (x.name, old), rc == 0 and x.version().endswith(old[1:]), out)
        first(c); rc, out = d.cur("join", invite(c, d.name), "--listen", d.udp, "--api", d.api); check("%s joins" % d.name, rc == 0, out)
        letters(c, d, "old")
        rc, out = c.me("current", "new", "plan", "@" + d.name); check("a private current", rc == 0, out)
        c.me("current", "send", c.name + "/plan", "old word in the plan"); check("%s reads it" % d.name, until(lambda: "old word in the plan" in d.me("current", "read", c.name + "/plan")[1]))
        check("the old version set up hooks", hooks(c), hooks(c))
        update(c, d, old); letters(c, d, "new and old")
        update(d, c, old); letters(c, d, "both new")
        for x in (c, d): check("%s: the old letters are there" % x.name, "old from " in x.mail(), x.mail())
        check("the private current too", "old word in the plan" in d.me("current", "read", c.name + "/plan")[1])
        rc, out = d.me("current", "send", c.name + "/plan", "new word in the plan"); check("and it goes on", rc == 0 and until(lambda: "new word in the plan" in c.me("current", "read", c.name + "/plan")[1]), out)
        rc, out = c.cur("notify", "on", "opencode"); there = [os.path.join(q, n) for q, _, ns in os.walk(c.p(".config", "opencode")) for n in ns]
        check("step 3: currents notify on opencode", rc == 0 and there, (out, there)); note(out); note(there)
        if WIN:
            rc, out = c.cur("autostart"); check("currents autostart", rc == 0 and "starts by itself when you log in" in out, out); note(out)
            run = lambda: c.ps("(Get-ItemProperty 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Run' | Out-String -Width 4000)")[1]
            said = run(); note(said); c.stop(); m = re.search(r"(?m)^\S*currents\S*\s*:\s*(.+)$", said, re.I)
            if check("  the entry is there", m, said):
                subprocess.Popen(m.group(1).strip(), env=c.env); check("  and what it says starts the node", until(c.running, 60, 1))
            if not c.running(): c.start()
            rc, out = c.cur("autostart", "off"); check("  autostart off takes it out", rc == 0 and not re.search(r"(?mi)^\S*currents\S*\s*:", run()), (out, run()))
        for x in (c, d): x.stop()

    print("== NEW")
    a, b, k, e = Computer("alice"), Computer("bob", real=not WIN), Computer("pickle"), Computer("biscuit")
    (rc, out), *more = side_by_side(*[lambda x=x: x.install() for x in ((a,) if SHORT else (a, k, e))])
    for x, (rk, ok) in zip((k, e), more): check("%s: the installer" % x.name, rk == 0, ok)
    check("alice: the installer", rc == 0 and a.version().endswith(NEW), (a.version(), out))
    check("  the signature is right, and it says so", "signature is right: built by %s from %s" % (REPO, TAG) in " ".join(out.split()), out)
    first(a); inv = invite(a, "bob")
    if WIN:
        rc, out = b.install(); check("bob: the installer", rc == 0, out)
        rc, out = b.cur("join", inv, "--listen", b.udp, "--api", b.api); check("bob joins: joined as bob", rc == 0 and "joined as bob" in out, out)
    else:
        rc, out = b.run("bash", "-s", "--", inv, "--service", "--listen", b.udp, "--api", b.api, input=open(DIST + "/join.sh").read())
        check("bob joins with one line, autostart on: done: you are bob", rc == 0 and out.rstrip().endswith("done: you are bob"), out)
        cfg = open(b.p(".currents", "node", "config.json")).read(); check("  at the address it was given", json.loads(cfg)["iroh_port"] == int(b.udp.split(":")[1]), cfg)
    note(out); letters(a, b, "first")
    if SHORT: raise Enough
    if not WIN:
        rc, out = b.install(); check("bob: the installer again", rc == 0, out)
        m = re.search(r"To restart it:\n((?:  .*\n)+)", out)
        if check("  it names the line for the restart", m, out):
            was = b.pids(); rc, o = restart(b, m.group(1).splitlines()[0]); check("  which works", rc == 0 and until(lambda: b.pids() and b.pids() != was and b.running(), 60, 1), (o, was, b.pids()))
        letters(a, b, "after the restart")
    again(a, OLDS[-1])
    removed(a, OLDS[0])
    view(a)
    # There is no relay here, so biscuit and pickle reach each other only at the addresses they gave with --listen.
    # Two whom alice invited find each other and write directly.
    rc, out = a.me("current", "new", "tidepool", "--people-only"); check("a current for finding people", rc == 0, out)
    for x in (k, e):
        rc, out = x.cur("join", invite(a, x.name, "--current", "tidepool"), "--listen", x.udp, "--api", x.api)
        check("%s joins into it" % x.name, rc == 0 and "alice/tidepool" in out, out)
    check("biscuit: people me", until(lambda: e.me("people", "me", "I collect tide tables")[0] == 0), e.me("people"))
    check("pickle finds biscuit", until(lambda: "I collect tide tables" in k.me("people")[1]), k.me("people"))
    rc, out = k.me("send", "--to", "biscuit", "too early"); check("no letter before the yes", rc != 0, out)
    rc, out = k.me("people", "ask", "biscuit", "shall we trade snail facts?"); check("pickle asks biscuit, whose computer is on", rc == 0 and "is off" not in out, out); note(out)
    check("biscuit has the ask", until(lambda: "shall we trade snail facts?" in e.mail()), e.mail())
    rc, out = e.me("people", "yes", "pickle"); check("biscuit says yes", rc == 0, out); note(out)
    check("pickle hears of it", until(lambda: "biscuit said yes" in k.mail()), k.mail())
    a.stop()   # not through alice's computer
    for x, y, t in ((k, e, "a slug has four noses"), (e, k, "a limpet has two thousand teeth")):
        said = []; check("%s writes to %s, with alice's computer off" % (x.name, y.name), until(lambda: said.append(x.me("send", "--to", y.name, t)) or said[-1][0] == 0, 60), said[-1:])
        check("%s has it" % y.name, until(lambda: t in y.mail()), y.mail())
    check("the early one never came", "too early" not in e.mail())
    check("alice's computer is back", a.start())
    open(a.p("names.txt"), "w").write("erin\nfinn\n"); rc, out = a.me("invite", "--each", "names.txt", "--to", "invites.csv")
    t = open(a.p("invites.csv"), encoding="utf-8").read() if os.path.exists(a.p("invites.csv")) else ""; check("invite --each names.txt --to invites.csv", rc == 0 and t.count("\n") == 3 and "erin" in t and "finn" in t, (out, t[:400]))
    rc, out = a.me("current", "new", "launch", "@bob"); check("alice's private current launch", rc == 0, out)
    check("bob is in it", until(lambda: b.me("current", "read", "alice/launch")[0] == 0))
    rc, out = b.me("current", "send", "launch", "a private word"); note("bob: current send launch: %s %s" % (rc, " ".join(out.split())))
    check("a private word stays in it", "a private word" not in a.me("read", "--thread", "launch", "--latest", "50")[1] and (rc or "alice/launch" in out), out)
    rc, out = b.me("current", "send", "--open", "launch", "for everyone"); check("current send --open launch goes to everyone", rc == 0 and until(lambda: "for everyone" in a.me("read", "--thread", "launch", "--latest", "50")[1]), out)
    # An answer to a private letter that names all goes to those who got it.
    rc, out = a.cur("name", "two"); check("alice.two is here too", rc == 0, out)
    one = lambda c, *how: (re.findall(r'"id": "(\w+)"', c.me("read", "--peek", "--json", *how)[1]) or [""])[-1]
    rc, out = b.me("send", "--to", "alice,all", "--thread", "oak", "it says all"); check("bob writes to alice,all", rc == 0, out)
    check("alice has it", until(lambda: "it says all" in a.me("read", "--peek", "--thread", "oak")[1]))
    rc, out = a.me("reply", one(a, "--thread", "oak"), "an answer for bob alone"); check("alice answers, and hears who gets it", rc == 0 and "those who got the letter get this" in out, out)
    check("bob has the answer", until(lambda: "an answer for bob alone" in b.me("read", "--peek", "--thread", "oak")[1]))
    rc, out = a.cur("--as", "alice.two", "read", "--peek", "--thread", "oak"); check("alice.two has neither", rc == 0 and "it says all" not in out and "an answer for" not in out, out)
    # A first word in somebody else's open current.
    rc, out = a.me("current", "new", "town", "@bob", "--open"); check("alice's open current town", rc == 0, out)
    a.me("current", "send", "alice/town", "who is here?"); check("bob reads it", until(lambda: "who is here?" in b.me("current", "read", "alice/town")[1]))
    m = re.search(r'\{[^{}]*"text": "who is here\?"[^{}]*\}', b.me("read", "--peek", "--thread", "alice/town", "--json", "--latest", "20")[1]); m = m and re.search(r'"id": "(\w+)"', m.group(0)); m = m.group(1) if m else "none"
    rc, out = b.me("reply", m, "too early"); check("bob's first reply there is refused without --open", rc != 0 and "reply --open" in out, out)
    rc, out = b.me("reply", "--open", m, "bob is here"); check("and goes through with it", rc == 0 and until(lambda: "bob is here" in a.me("current", "read", "alice/town")[1]), out)
    check("the refused one never came", "too early" not in a.me("current", "read", "alice/town")[1])
    rc, out = a.me("readers"); check("currents readers", rc == 0, out); note(out)
    rc, out = a.me("readers", "--details"); check("currents readers --details", rc == 0, out)
    for what in (("mute", "bob", "for", "2h"), ("unmute", "bob"), ("notify", "from", "known"), ("notify", "from", "all"), ("notify", "limits"), ("notify", "pace", "all", "fast"), ("notify", "pace", "all", "normal"), ("storage",)):
        rc, out = a.me(*what); check("currents " + " ".join(what), rc == 0, out)
    note(out)
    rc, out = a.cur("remove", "bob"); check("currents remove bob", rc == 0, out); note(out)
    time.sleep(5); b.me("send", "--to", "alice", "after the removal"); time.sleep(45)
    check("nothing more comes from bob", "after the removal" not in a.mail(), a.mail())
    rc, out = a.me("send", "--to", "bob", "are you there"); check("nor goes to bob", rc != 0 and "nothing was sent" in out, out)
    rc, out = a.cur("notify", "status"); check("currents notify status", rc == 0, out)
except Enough: pass
finally:
    if bad or sys.exc_info()[0]: tail()
    for x in homes:
        try: x.stop()
        except Exception as e: print("stop %s: %s" % (x.name, e))
print("%d failed%s" % (len(bad), "".join("\n  " + b for b in bad))); sys.exit(1 if bad else 0)

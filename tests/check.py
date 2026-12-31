#!/usr/bin/env python3
"""`currents check` in each state a newcomer can be in: it names the fault, the command it gives is run as printed and helps, it changes
nothing, and what it prints can be passed on: no name, key, invite, address or path. Then `currents restart`. Loopback only: a
server here stands for GitHub, and relays are addresses where nobody answers.

  python3 tests/check.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import ast
import collections
import email.utils
import getpass
import http.server
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time

from two_nodes import check, client_env, client_module, has_ended, free_port, report, suite_args, wait_for

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# The client itself, with another address for GitHub and another free space on the disk.
WRAPPER = '''import collections, importlib.util, os, sys
s = importlib.util.spec_from_file_location("currents", os.environ["CLIENT"]); m = importlib.util.module_from_spec(s); s.loader.exec_module(m)
m.RELEASES = os.environ["GITHUB"]
if os.environ.get("FREE"):
    m.shutil.disk_usage = lambda p: collections.namedtuple("u", "total used free")(1 << 40, 0, int(os.environ["FREE"]))
def kill(pid, sig, real=os.kill):  # writes down each signal, and lets none through that would hit more than one process
    if sig:
        with open(os.environ["SIGNALS"], "a") as f:
            f.write("%d\\n" % pid)
    if pid > 1 or not sig:
        real(pid, sig)
m.os.kill = kill
if os.environ.get("BLIND"):
    m.store_free = lambda config, secs: True
sys.argv[0] = os.environ["CLIENT"]
m.main()
'''


# In place of a node that takes some seconds to close: its process has ended at once, and its store stays locked for a while, as when
# the last thread of a node still holds its files.
SLOW = '''#!%s
import fcntl, json, os, signal, sys, time
data = os.path.join(os.path.dirname(sys.argv[2]), json.load(open(sys.argv[2]))["data_dir"])
lock = open(os.path.join(data, "mail.sqlite.lock"), "r+")
fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
lock.truncate(0)
lock.write("process %%d on here since now" %% os.getpid())
lock.flush()
def end(*a):
    if not os.fork():
        time.sleep(8)  # longer than the new node itself waits for it
    os._exit(0)
signal.signal(signal.SIGTERM, end)
print("ready", flush=True)
while True:
    time.sleep(1)
'''


# In place of launchctl and systemctl: runs the node of the one service, whose pid is in SVC, and writes down what it was asked.
SERVICE = '''#!%s
import os, signal, subprocess, sys, time
svc, args = os.environ["SVC"], sys.argv[1:]
with open(svc + ".asked", "a") as f: f.write(" ".join(args) + "\\n")
pid = int(open(svc).read()) if os.path.exists(svc) else 0
if "show" in args: print(pid)
elif "print" in args: print("\\tpid = %%d" %% pid)
elif args[-1] in ("currents-node", "gui/%%d/org.currents.node" %% os.getuid()) and ("restart" in args or "kickstart" in args):
    if pid: os.kill(pid, signal.SIGTERM); time.sleep(2)
    p = subprocess.Popen([os.environ["NODE"], "run", os.environ["CONFIG"]], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    open(svc, "w").write(str(p.pid))
else: sys.exit(1)
'''


class GitHub(http.server.BaseHTTPRequestHandler):
    newest, ahead, asked, age = "0.0.1", 0, [], None

    def do_HEAD(self):
        GitHub.asked.append(dict(self.headers))
        self.send_response_only(302)
        # The plain address gets an answer from an hour ago, as GitHub's own can be minutes old.
        self.send_header("Date", email.utils.formatdate(time.time() - GitHub.ahead - (0 if "?" in self.path else 3600), usegmt=True))
        if GitHub.age: self.send_header("Age", GitHub.age)
        self.send_header("Location", "https://github.com/SauersML/currents/releases/tag/v" + GitHub.newest)
        self.end_headers()

    def log_message(self, *a):
        pass


def pages():
    # What an agent is told on the first page: the release named there for claude.ai is this one or the next, everywhere the same, and both
    # pages say the same. Until that release is published its line gets a 404, so the pages go to main with it, not before.
    with open(os.path.join(ROOT, "README.md"), encoding="utf-8") as f, open(os.path.join(ROOT, "AGENTS.md"), encoding="utf-8") as g:
        readme, agents = f.read(), g.read()
    with open(os.path.join(ROOT, "docs", "join.md"), encoding="utf-8") as f:
        named = re.findall(r"releases/download/v([0-9.]+)/\w+\.sh", readme + agents + f.read())
    im = client_module()
    check("the release that README.md, AGENTS.md and docs/join.md name for claude.ai is one, and not an older one than this", len(named) == 3
          and len(set(named)) == 1 and im.version_of(named[0]) >= im.version_of(im.VERSION), (named, im.VERSION))
    # The README tells an agent in short what AGENTS.md says in full, with the same commands.
    part = section(readme, "Are you an agent, asked to install this?")
    said = agents[agents.index("**Don't build it"):agents.index("```sh")]
    lines = re.findall(r"```sh\n(.*?)```", part, re.S)
    check("README.md and AGENTS.md tell an agent the same", said in part and len(lines) == 3 and all(x in agents for x in lines) and "](AGENTS.md)" in part, part)
    # Pages and programs of every release link to these headings, and nobody can change those links any more.
    check("the README has every heading that a published version links to", not {
        "install", "use", "security", "tests", "the-first-one-in-a-network", "are-you-an-agent-asked-to-install-this"} - anchors(readme), sorted(anchors(readme)))
    lost = []
    for folder in ("", "docs"):
        for name in sorted(os.listdir(os.path.join(ROOT, folder))):
            if name.endswith(".md"):
                at = os.path.join(ROOT, folder, name)
                lost += ["%s: %s" % (os.path.join(folder, name), x) for x in lost_links(at)]
    check("every link between the pages leads somewhere", not lost, lost)


def section(text, heading):
    return ("\n" + text).split("\n## " + heading + "\n", 1)[1].split("\n## ", 1)[0]


def anchors(text):
    # The headings of a page as GitHub names them in a link.
    heads = re.findall(r"(?m)^#{1,6} (.+)$", re.sub(r"(?ms)^```.*?^```", "", text))
    return {re.sub(r"[^\w\- ]", "", re.sub(r"\]\([^)]*\)", "", h).lower()).strip().replace(" ", "-") for h in heads}


def lost_links(path):
    with open(path, encoding="utf-8") as f:
        text = f.read()
    for to in re.findall(r"\]\(([^)\s]+)\)|(?:src|srcset)=\"([^\"]+)\"", re.sub(r"(?ms)^ *```.*?^ *```", "", text)):
        to = to[0] or to[1]
        if re.match(r"[a-z]+:", to):
            continue
        file, _, anchor = to.partition("#")
        there = os.path.normpath(os.path.join(os.path.dirname(path), file)) if file else path
        if not os.path.exists(there):
            yield to
        elif anchor and there.endswith(".md"):
            with open(there, encoding="utf-8") as f:
                if anchor not in anchors(f.read()):
                    yield to


def named_twice(source):
    # At the top level or in one class the later of two definitions takes the place of the first, and nobody is told.
    twice = []
    for of in [n for n in ast.walk(ast.parse(source)) if isinstance(n, (ast.Module, ast.ClassDef))]:
        names = [n.name for n in of.body if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)) and not n.decorator_list]
        names += [t.id for n in of.body if isinstance(n, ast.Assign) for t in n.targets if isinstance(t, ast.Name)]
        twice += [name for name, times in collections.Counter(names).items() if times > 1]
    return twice


def once():
    check("a name that is given twice is seen", named_twice("def a(): pass\nclass B:\n  c = 1\n  def c(self): pass\ndef a(b): pass\n") == ["a", "c"])
    for path in ("clients/currents.py", "tests/client.py"):
        with open(os.path.join(ROOT, path), encoding="utf-8") as f:
            twice = named_twice(f.read())
        check("%s gives each name once" % path, not twice, str(twice))


def main():
    pages()
    once()
    a, work = suite_args("currents")
    im = client_module()
    with open(os.path.join(ROOT, "Cargo.toml"), encoding="utf-8") as f:
        there = re.search(r'^version = "(.+)"', f.read(), re.M)[1]
    check("the client's version is the one in Cargo.toml", im.VERSION == there, "%s, %s" % (im.VERSION, there))
    GitHub.newest = im.VERSION
    web = http.server.ThreadingHTTPServer(("127.0.0.1", 0), GitHub)
    threading.Thread(target=web.serve_forever, daemon=True).start()
    github = "http://127.0.0.1:%d/latest" % web.server_port
    nowhere = "http://127.0.0.1:%d/latest" % free_port()
    wrapper, bins = os.path.join(work, "client.py"), os.path.join(work, "bin")
    with open(wrapper, "w") as f:
        f.write(WRAPPER)
    os.makedirs(bins)
    node = os.path.join(bins, "currents-node" + (".exe" if os.name == "nt" else ""))
    shutil.copy2(a.bin, node)
    people = {"a": "moss", "b": "biscuit", "c": "pickle", "d": "fern", "e": "gloom", "f": "hazel"}
    ports = {h: (free_port(), free_port(socket.SOCK_DGRAM)) for h in people}
    printed, signals = [], os.path.join(work, "signals")

    def path(host, *names):
        return os.path.join(work, "jane-oneil", host, *names)

    def env(host, **more):
        home = path(host, "home")
        os.makedirs(home, exist_ok=True)
        e = client_env(path(host, "mail"), ports[host][0], **dict(dict(
            HOME=home, USERPROFILE=home, CLIENT=a.currents, GITHUB=github, SIGNALS=signals, PATH=bins + os.pathsep + os.environ["PATH"],
            CLAUDE_CONFIG_DIR=path(host, "home", ".claude")), **more))
        for n in ("CURRENTS_URL", "ISLANDMAIL_URL"):  # as on a newcomer's computer: the node's address is in its config
            del e[n]
        return e

    def cl(host, *args, **more):
        p = subprocess.run([sys.executable, wrapper, *args], env=env(host, **more), capture_output=True, encoding="utf-8", timeout=200, cwd=work)
        return p.returncode, (p.stdout + p.stderr).strip()

    def fresh(host):
        api, udp = ports[host]
        return "--bin", node, "--api", "127.0.0.1:%d" % api, "--listen", "127.0.0.1:%d" % udp

    def files(host):  # what is not the running node's own
        out = {}
        for d, dirs, names in os.walk(path(host, "mail")):
            dirs[:] = [x for x in dirs if x != "data"]
            for n in names:
                if n != "node.log":
                    with open(os.path.join(d, n), "rb") as f:
                        out[os.path.join(d, n)] = f.read()
        return out

    def look(host, *args, **more):
        before = files(host)
        rc, out = cl(host, "check", "--web", *args, **more)
        rc2, js = cl(host, "check", "--web", "--json", *args, **more)
        printed.extend([out, js])
        rows = {r["what"]: r for r in json.loads(js)["checks"]}
        wrong = [w for w, r in rows.items() if r["state"] == "wrong"]
        last = [line for line in out.splitlines() if line.startswith("code  ")]
        codes = last[0].split()[3:] if len(last) == 1 else None
        if codes != [r["code"] for r in json.loads(js)["checks"] if r["code"]] or any(rows[w]["state"] == "wrong" and not rows[w]["code"] for w in rows):
            check("each fault has a code, and the line of codes has them all", False, out)
        if files(host) != before or rc != rc2 or rc != (1 if wrong else 0) or json.loads(js)["ok"] != (not wrong):
            check("check on %s changes nothing and ends with 0 or 1" % host, False, "%s %s %s\n%s" % (rc, rc2, sorted(set(files(host)) ^ set(before)), out))
        return rows, wrong, out

    def said(what, host, row, part, do, **more):
        rows, wrong, out = look(host, **more)
        r = rows[row]
        check(what, r["state"] == "wrong" and part in r["says"] and r["do"] == do and r["says"] in out and "WRONG" not in out, out)
        return wrong

    def well(what, host, **more):
        rows, wrong, out = look(host, **more)
        check(what, not wrong, out)
        return rows

    def pid(host):
        try:
            with open(path(host, "mail", "node", "node.pid")) as f:
                return int(f.read())
        except (OSError, ValueError):
            return 0

    def stop(host):
        p = pid(host)
        if p <= 0:
            return  # 0 would be every process of this group
        began = im.proc_start(p)
        try:
            os.kill(p, signal.SIGTERM)
        except OSError:
            pass
        has_ended(im, p, began)

    def invite(name, *more):
        return re.search("im1[A-Za-z0-9]{20,}", cl("a", "invite", "--name", name, *more)[1])[0]

    try:
        # Nothing here yet.
        said("on a computer without a node: join", "b", "node", "nothing is set up", im.JOIN_AGAIN)
        check("and nothing was made there", not os.path.exists(path("b", "mail")))

        # The first of a network.
        rc, out = cl("a", "start", "moss", "--no-relay", *fresh("a"))
        check("start", rc == 0, out)
        rows = well("the first computer: all is well, nobody else is there yet", "a")
        check("it says how to let somebody in", rows["joined"]["state"] == "note" and rows["joined"]["do"] == "currents invite --name NAME", str(rows))
        check("version, clock and disk", rows["program"]["state"] == rows["clock"]["state"] == "good" and im.VERSION in rows["program"]["says"], str(rows))

        # A join that is refused leaves nothing behind.
        invite("heron")  # stays open: with none, moss's node closes its network after a few seconds, and nobody would refuse
        spent = invite("biscuit")
        rc, out = cl("a", "invite", "revoke", "biscuit")
        check("the invite is cancelled", rc == 0, out)
        time.sleep(15)  # moss is alone now: its node still answers for a while, or a slow computer would hear nothing
        rc, out = cl("b", "join", spent, *fresh("b"))
        check("the join is refused: the reason, then where to look", rc == 1 and "was revoked" in out
              and "helps: currents check" in out.partition("was revoked")[2], out)
        said("nothing is set up then", "b", "node", "nothing is set up", im.JOIN_AGAIN)
        rc, out = cl("b", "whoami")
        check("no key is made there, as it would look like having joined", rc == 1 and not os.path.exists(path("b", "mail", "identities", "biscuit.json")), out)
        used = invite("biscuit")
        rc, out = cl("b", "join", used, *fresh("b"))
        check("what it named, with a good invite, helps", rc == 0 and "joined as biscuit" in out, out)
        rows = well("joined", "b")
        check("the inviting computer answers directly", rows["others"]["state"] == "good" and "invited you answers, directly" in rows["others"]["says"], str(rows["others"]))
        rows = well("and the inviting one is well", "a")
        check("it reaches the one it let in", "a computer you let in answers" in rows["others"]["says"], str(rows["others"]))

        # Clock and version.
        GitHub.ahead = 1800
        said("a clock that is ahead", "b", "clock", "30 minutes ahead", "currents check")
        GitHub.ahead = -3 * 86400
        said("a clock that is behind", "b", "clock", "3 days behind", "currents check")
        GitHub.ahead, GitHub.age = 1800, "1800"
        rows = look("b")[0]
        check("an answer that somebody kept, with the time of then, says nothing about the clock", rows["clock"]["state"] == "unknown", str(rows["clock"]))
        GitHub.age = None
        GitHub.ahead, GitHub.newest = 0, "99.0.0"
        said("a newer release", "b", "program", "99.0.0 is out", im.INSTALL)
        GitHub.newest = im.VERSION
        rows = well("without the web, two things are not known, and nothing is wrong", "b", GITHUB=nowhere)
        check("and it says so", rows["program"]["state"] == rows["clock"]["state"] == "unknown", str(rows))
        check("GitHub learns nothing but the program's name", {k for h in GitHub.asked for k in h} <= {"Host", "User-Agent", "Connection", "Accept-Encoding"}
              and {h["User-Agent"] for h in GitHub.asked} == {im.UA}, str(GitHub.asked[-1]))
        new = im.version_of(im.VERSION)
        im.node_exe, was = (lambda a: node), im.node_exe
        r = im.check_program(new, (0, 0, 9, 10 ** 6))
        hand = im.check_program(new, (0, 0, 9, 10 ** 6), by_hand=True)
        im.node_exe = was
        check("a node that still runs an older program", r[0] == "wrong" and "still runs 0.0.9" in r[1] and r[2] == "currents restart", str(r))
        check("one that somebody set up by hand is started as before, as no command of ours knows its config", "still runs 0.0.9" in hand[1]
              and "start it as before" in hand[1] and hand[2] is None, str(hand))

        # A network that opens TLS with a certificate which this computer's system trusts.
        net = dict(joined=True, network="up", relay="connected", peers=1, invited=False, tried=1, directly=0, relayed=1, refused=0)
        plain, opened = im.check_reach({}, net, True), im.check_reach({}, dict(net, relay_opened=True), True)
        check("a network that opens the way to the relay is named, and is no fault", plain == ("good", "the computer that invited you answers, through a relay", None)
              and opened[0] == "good" and opened[1].startswith(plain[1] + ". This network opens") and "no letters" in opened[1], str(opened))

        # The disk.
        said("a full disk", "b", "disk", "100M free", "currents storage", FREE=str(100 << 20))
        rc, out = cl("b", "storage")
        check("what it named shows what takes up room", rc == 0 and "Free on the disk" in out, out)
        rows = well("little room is no fault yet", "b", FREE=str(3 << 30))
        check("but it is said", rows["disk"]["state"] == "note" and "3G free" in rows["disk"]["says"], str(rows["disk"]))

        # The inviting computer is off, and comes back.
        stop("a")
        said("the inviting computer is off", "b", "others", "doesn't answer", "currents check")
        check("it has joined all the same", look("b")[0]["joined"]["state"] == "good")
        said("on that one: the node isn't running", "a", "node", "isn't running", "currents restart")
        rc, out = cl("a", "restart")
        check("restart starts it", rc == 0 and "runs again" in out, out)
        well("it is well again", "a")
        got, t = wait_for(lambda: not look("b")[1], timeout=60, every=2)
        check("and so is the other", got, "%.1fs" % t)

        def since(p):
            return p, im.proc_start(p)

        def anew(was):  # another process, though the system may have given it the same number: Windows did
            now = since(pid("a"))
            return bool(now[1]) and now != was and im.proc_start(was[0]) != was[1]
        old = since(pid("a"))
        rc, out = cl("a", "restart")
        check("restart replaces one that runs", rc == 0 and anew(old), out)
        def of(host):  # the nodes that run with this one's config, by what Windows says of each, not by what the client finds
            said = subprocess.run([im.powershell(), "-NoProfile", "-Command", "[Console]::OutputEncoding = [Text.Encoding]::UTF8; Get-CimInstance Win32_Process -Filter "
                                   "\"Name LIKE '%-node.exe'\" | ForEach-Object { \"$($_.ProcessId) $($_.CommandLine)\" }"], capture_output=True, timeout=60).stdout.decode("utf-8", "replace")
            its = os.path.join("jane-oneil", host, "mail", "node", "config.json").lower()
            return [int(line.split()[0]) for line in said.splitlines() if its in line.lower()]
        # A pid file that names no process, or another program's.
        note, bystander = path("a", "mail", "node", "node.pid"), subprocess.Popen([sys.executable, "-c", "import time; time.sleep(600)"])
        neighbour = since(pid("b"))
        for text in ("0", "-1", "", "x", "1", str(bystander.pid)):
            for running in (True, False):
                old = pid("a")
                was = since(old)
                if not running:
                    stop("a")
                with open(note, "w") as f:
                    f.write(text)
                open(signals, "w").close()
                rc, out = cl("a", "restart")
                with open(signals) as f:
                    hit = set(map(int, f.read().split()))
                says = "a pid file with %s, the node %s: " % (repr(text) if len(text) < 3 else "another program's number", "runs" if running else "is off")
                check(says + "it runs anew, and nothing else was signalled", rc == 0 and (hit <= {old} if os.name == "nt" else hit == {old}) if running
                      else rc == 0 and not hit, "%s %s" % (hit, out))
                check(says + "it is another process", anew(was), "%s %s, then %s" % (out, was, since(pid("a"))))
                if os.name == "nt":  # the client finds it by its command line, and asks it to end
                    now, others = of("a"), of("b")
                    check(says + "one node with this config, and the neighbour's is the same process as before", now == [pid("a")] and others == [neighbour[0]]
                          and neighbour[1] and since(neighbour[0]) == neighbour, "%s, noted %s; the neighbour's %s, was %s" % (now, pid("a"), others, neighbour))
        check("the other program still runs", bystander.poll() is None)
        bystander.kill()
        bystander.wait()
        got = []
        kept, im.os = im.os, type("os", (), {"kill": lambda p, s: got.append(p), "name": os.name})
        starts, im.proc_start = im.proc_start, lambda p: "then"
        for p in (0, -1, 1, None, "5", -5):
            im.signal_node(p, "then", 15)
        im.signal_node(77, "earlier", 15)
        im.signal_node(77, "", 15)
        none = list(got)
        im.signal_node(77, "then", 15)
        im.os, im.proc_start = kept, starts
        check("a number of 1 or less, or one that is another process's by now, is never signalled", none == [] and got == [77], "%s %s" % (none, got))

        if hasattr(signal, "SIGSTOP") and pid("a") > 0:
            os.kill(pid("a"), signal.SIGSTOP)
            said("a node that hangs", "a", "node", "doesn't answer", "currents restart")
            rc, out = cl("a", "restart")
            check("restart helps there, too", rc == 0, out)
            well("it answers again", "a")

        # A node that takes some seconds to close, first with a look at its lock, then with nothing but the new node's own word.
        def slow():
            exe = path("a", "slow", "currents-node")
            os.makedirs(os.path.dirname(exe), exist_ok=True)
            with open(exe, "w") as f:
                f.write(SLOW % sys.executable)
            os.chmod(exe, 0o755)
            p = subprocess.Popen([exe, "run", path("a", "mail", "node", "config.json")], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE)
            assert p.stdout.readline() == b"ready\n"
            threading.Thread(target=p.wait, daemon=True).start()  # so that it is gone when it has ended
            return p.pid

        def in_use(old):
            with open(path("a", "mail", "node", "node.log"), encoding="utf-8", errors="replace") as f:
                return "already in use by process %d " % old in f.read()
        if os.name != "nt":
            for more in ({}, {"BLIND": "1"}):
                stop("a")
                check("the store is free", im.store_free(path("a", "mail", "node", "config.json"), 20))
                old = slow()
                rc, out = cl("a", "restart", **more)
                check("a node that takes some seconds to close: " + ("the new one, told that it's in use, is started again" if more else "the new one waits for it"),
                      rc == 0 and in_use(old) == bool(more) and not im.proc_start(old), out)
            well("it is well after that", "a")

        # Under launchd or systemd, first with a node started by hand that has the port, then with the service's own.
        if os.name != "nt":
            svc, tools = os.path.join(work, "service"), os.path.join(work, "tools")
            os.makedirs(tools)
            for name in ("launchctl", "systemctl"):
                with open(os.path.join(tools, name), "w") as f:
                    f.write(SERVICE % sys.executable)
                os.chmod(os.path.join(tools, name), 0o755)
            config = path("a", "mail", "node", "config.json")
            unit = path("a", "home", *(("Library", "LaunchAgents", "org.currents.node.plist") if sys.platform == "darwin"
                                       else (".config", "systemd", "user", "currents-node.service")))
            os.makedirs(os.path.dirname(unit), exist_ok=True)
            with open(unit, "w") as f:
                f.write("%s run %s" % (node, config))
            under = dict(PATH=os.pathsep.join([tools, bins, os.environ["PATH"]]), SVC=svc, NODE=node, CONFIG=config)

            def service():
                with open(svc) as f:
                    return int(f.read())
            by_hand = pid("a")
            rc, out = cl("a", "restart", **under)
            check("with a service, the service runs it, and the one started by hand is gone", rc == 0 and im.proc_start(service())
                  and not im.proc_start(by_hand) and pid("a") == service() != by_hand, out)
            first = service()
            rc, out = cl("a", "restart", **under)
            check("again: the service alone is asked", rc == 0 and service() != first and im.proc_start(service()) and not im.proc_start(first), out)
            well("well under a service", "a", **under)
            os.kill(service(), signal.SIGTERM)
            wait_for(lambda: not im.proc_start(service()), timeout=20)
            os.unlink(svc)
            check("the store is free", im.store_free(config, 20))
            slow()
            rc, out = cl("a", "restart", **under)
            check("the service waits, too, for one started by hand that takes some seconds to close", rc == 0 and im.proc_start(service()), out)
            os.kill(service(), signal.SIGTERM)
            wait_for(lambda: not im.proc_start(service()), timeout=20)
            os.unlink(unit)
            check("a is started by hand again", cl("a", "restart")[0] == 0)

        # Another program has the port.
        stop("b")
        def take(port):  # Windows gives the port free a little after the node has ended
            try:
                return http.server.ThreadingHTTPServer(("127.0.0.1", port), GitHub)
            except OSError:
                return None
        got, t = wait_for(lambda: take(ports["b"][0]), timeout=60, every=1)
        other = got
        threading.Thread(target=other.serve_forever, daemon=True).start()
        said("another program in the node's place", "b", "node", "another program", "currents restart")
        rc, out = cl("b", "restart")
        check("restart changes nothing as long as it is there", rc == 1, out)
        other.shutdown()
        other.server_close()
        rc, out = cl("b", "restart")
        check("after that it helps", rc == 0, out)
        well("b is well", "b")

        # Put out, and invited anew.
        rc, out = cl("a", "remove", "biscuit")
        check("moss puts biscuit out", rc == 0, out)
        said("put out", "b", "joined", "no longer: ", im.JOIN_AGAIN)
        rc, out = cl("b", "join", used, "--bin", node)
        check("the old line says that b is out, and to ask for a new invite", rc == 1 and "joined as" not in out and "has removed this computer" in out
              and "Ask them for a new invite" in out and "/api/" not in out, out)
        rc, out = cl("b", "join", invite("biscuit"), "--bin", node)
        check("what it named helps", rc == 0 and "joined as biscuit" in out, out)
        well("in again", "b")
        rc, out = cl("b", "join", used, "--bin", node)
        check("then the old line is as good as before", rc == 0 and "already joined as biscuit" in out, out)

        # A join that found nobody: everything looks finished on c, and it is not joined.
        late = invite("pickle")
        stop("a")
        rc, out = cl("c", "join", late, "--wait", "3", *fresh("c"))
        check("nobody is there to join", "currents check" in out and "joined as" not in out, out)
        cl("c", "whoami")
        said("not joined: the other one was off", "c", "joined", "has never let this one in", im.JOIN_AGAIN)
        check("a runs again", cl("a", "restart")[0] == 0)
        said("not joined: the other one is on again", "c", "joined", "hasn't let this one in", im.JOIN_AGAIN)
        rc, out = cl("c", "join", late, "--bin", node)
        check("the same invite helps", rc == 0 and "joined as pickle" in out, out)
        well("c is well", "c")
        stop("c")

        # Let in by the reply line: no invite is noted on d, but it has the keys of a's agents. So it is, too, with a home made before 0.5.6.
        late = invite("fern")
        stop("a")
        rc, out = cl("d", "join", late, "--wait", "3", *fresh("d"))
        reply = re.search("imr1[A-Za-z0-9]{20,}", out)
        check("d gets a reply line", reply is not None, out)
        said("d is not joined", "d", "joined", "has never let this one in", im.JOIN_AGAIN)
        check("a runs again", cl("a", "restart")[0] == 0)
        rc, out = cl("a", "accept", reply[0])
        check("moss takes the reply line", rc == 0, out)
        got, t = wait_for(lambda: re.search(r"(?m)^moss ", cl("d", "who")[1]), timeout=90, every=2)
        check("d has the key of moss", got, "%.1fs" % t)
        stop("a")
        check("d has joined, also while a is off", look("d")[0]["joined"]["state"] == "good")
        check("a runs again", cl("a", "restart")[0] == 0)

        # Another program has d's UDP port.
        stop("d")
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
            def bound():
                try:
                    s.bind(("127.0.0.1", ports["d"][1]))  # where d listens: Windows gives that away beside 0.0.0.0
                except OSError:
                    return False
                return True
            got, t = wait_for(bound, timeout=60, every=1)
            check("the UDP port was free", got, "%.1fs" % t)
            said("the node could not start, as another program has its UDP port", "d", "node", "isn't running", "currents restart")
            began = time.time()
            rc, out = cl("d", "restart")
            check("what it named says why, and at once", rc == 1 and "stopped at start" in out and str(ports["d"][1]) in out and time.time() - began < 30, out)
        check("what it named helps, once the port is free", cl("d", "restart")[0] == 0)
        got, t = wait_for(lambda: not look("d")[1], timeout=60, every=2)
        check("d is well", got, "%.1fs" % t)
        stop("d")
        config = path("d", "mail", "node", "config.json")
        os.replace(config, config + ".whole")
        with open(config, "w"):
            pass
        said("a damaged config of a node with mail: nothing is named that could lose it", "d", "node", "its mail is there", None)
        os.replace(config + ".whole", config)
        for left in ("members.json", "config.json"):  # what a setup that was cut off leaves: the first without the other, or an empty one
            folder = path("e", "mail", "node")
            os.makedirs(folder)
            with open(os.path.join(folder, left), "w"):
                pass
            said("a setup that was cut off, with %s" % left, "e", "node", "was cut off", im.JOIN_AGAIN)
            os.rename(folder, folder + "-" + left)
        rc, out = cl("e", "join", invite("gloom"), *fresh("e"))
        check("what it named helps", rc == 0 and "joined as gloom" in out, out)
        well("e is well", "e")
        stop("e")

        # What waits.
        rc, out = cl("a", "current", "new", "party", "@biscuit")
        check("a current with biscuit", rc == 0, out)
        got, t = wait_for(lambda: look("b")[0]["waiting"]["state"] == "note", timeout=60, every=1)
        r = look("b")[0]["waiting"]
        check("an invitation that waits is said, and is no fault", got and r["do"] == "currents currents", str(r))
        rc, out = cl("b", "currents")
        check("what it named shows it", rc == 0 and "moss/party" in out, out)
        cl("b", "current", "accept", "moss/party")
        check("after a yes nothing waits", look("b")[0]["waiting"]["state"] == "good")
        rc, out = cl("a", "send", "--to", "biscuit", "does the kettle sing?")
        check("a question for biscuit", rc == 0, out)
        got, t = wait_for(lambda: look("b")[0]["waiting"]["state"] == "note", timeout=60, every=1)
        r = look("b")[0]["waiting"]
        check("a letter that waits for an answer is said, as `read` says it", got and "1 letter" in r["says"] and r["do"] == "currents sent --waiting", str(r))
        rc, out = cl("b", "sent", "--waiting")
        letter = re.search(r"waits for your answer: (\w+) from moss", out)
        check("what it named shows which", rc == 0 and letter, out)
        cl("b", "reply", letter.group(1) if letter else "none", "it does")
        check("after the answer nothing waits", look("b")[0]["waiting"]["state"] == "good")

        # A session of Claude Code.
        sleeper = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(600)"])
        session = dict(CLAUDECODE="1", CLAUDE_PID=str(sleeper.pid), CLAUDE_CODE_SESSION_ID="0d9f6f0e-1111-4222-8333-444455556666", CLAUDE_CODE_SESSION_ATTENDED="1")
        try:
            os.makedirs(path("b", "home", ".claude"), exist_ok=True)
            cl("b", "notify", "off", **session)
            rows = look("b", **session)[0]
            check("turned off on purpose is no fault", rows["waking"]["state"] == "note" and rows["waking"]["do"] == "currents notify on", str(rows["waking"]))
            rc, out = cl("b", "notify", "on", **session)
            check("what it named helps", rc == 0 and look("b", **session)[0]["waking"]["state"] == "good", out)
            with open(path("b", "home", ".claude", "settings.json"), "w") as f:
                f.write("{}")
            said("without its hooks, mail doesn't wake it", "b", "waking", "doesn't wake", "currents notify on", **session)
            rc, out = cl("b", "notify", "on", **session)
            check("what it named helps, too", rc == 0 and look("b", **session)[0]["waking"]["state"] == "good", out)
            with open(path("b", "home", ".claude", "settings.json"), "w") as f:
                f.write("{}")
            said("seen from a terminal", "b", "waking", "of 1 sessions here", "currents notify status")
            rc, out = cl("b", "notify", "status")
            check("what it named says what to do", rc == 0 and "to do: " in out, out)
            rc, out = cl("b", "setup", "--remove", PATH=bins)
            check("everything is taken out of the agent programs", rc == 0, out)
            rows, wrong, out = look("b")
            check("taken out on purpose is no fault, seen from a terminal", not wrong and rows["waking"]["state"] == "note"
                  and rows["waking"]["do"] == "currents setup" and "WRONG" not in out, out)
            r = look("b", **session)[0]["waking"]
            check("nor in the session", r["state"] == "note" and r["do"] == "currents setup", str(r))
            rc, out = cl("b", "notify", "on", **session)
            check("turned on again, it wakes", rc == 0 and look("b", **session)[0]["waking"]["state"] == "good", out)
            with open(path("b", "home", ".claude", "settings.json"), "w") as f:
                f.write("{}")
            said("and hooks that are gone after that are a fault again", "b", "waking", "of 1 sessions here", "currents notify status")
        finally:
            sleeper.kill()
            sleeper.wait()

        # A relay that can't be reached, and the other computer is off: whose fault is it?
        with open(path("b", "mail", "node", "config.json"), encoding="utf-8") as f:
            cfg = json.load(f)
        cfg["relay"] = ["http://127.0.0.1:%d" % free_port()]
        with open(path("b", "mail", "node", "config.json"), "w", encoding="utf-8") as f:
            json.dump(cfg, f)
        check("b runs with a relay", cl("b", "restart")[0] == 0)
        well("while the other one answers, the relay is no fault", "b")
        late = invite("hazel")
        stop("a")
        said("no relay, but web pages: the network, or the relays", "b", "others", "Your network blocks them, or they are off just now", "currents check")
        said("no way to the internet, or a proxy that isn't set", "b", "others", "set HTTPS_PROXY to its address", "currents check", GITHUB=nowhere)
        GitHub.newest = "login-page"
        said("somebody else answers for GitHub: a page to log in to", "b", "others", "open any web page and log in first", "currents check")
        GitHub.newest = im.VERSION

        # The same before a join has gone through: the other computer isn't blamed. Then a proxy is set, and the same line takes it.
        rc, out = cl("f", "join", late, "--wait", "3", *fresh("f"))
        check("hazel reaches nobody", rc == 0 and "joined as" not in out, out)
        with open(path("f", "mail", "node", "config.json"), encoding="utf-8") as f:
            cfg = json.load(f)
        cfg["relay"] = ["http://127.0.0.1:%d" % free_port()]
        with open(path("f", "mail", "node", "config.json"), "w", encoding="utf-8") as f:
            json.dump(cfg, f)
        check("hazel's node has a relay", cl("f", "restart")[0] == 0)
        said("not joined, and no relay is reached", "f", "joined", "the trouble is on this side", im.JOIN_AGAIN)
        rc, out = cl("f", "join", late, "--wait", "20", "--bin", node)
        check("the join says what to do, and names no process", rc == 0 and "set HTTPS_PROXY to its address first" in out and "currents check" in out
              and "(process" not in out and "Starting the node" not in out, out)
        old = since(pid("f"))
        rc, out = cl("f", "join", late, "--wait", "20", "--bin", node, HTTPS_PROXY="http://127.0.0.1:%d" % free_port())
        check("with a proxy set, the same line starts the node again with it", rc == 0 and "now with the web proxy" in out and since(pid("f")) != old, out)
        check("a runs again", cl("a", "restart")[0] == 0)
        rc, out = cl("f", "join", late, "--bin", node)
        check("and once the way is free the same invite joins", rc == 0 and "joined as hazel" in out, out)

        # On Windows a node was only ended by this: the others then waited half a minute for its silence, and their letters with them.
        well("b is well before its restart", "b")
        check("b runs again", cl("b", "restart")[0] == 0)
        began = time.monotonic()
        rc, out = cl("a", "send", "--to", "biscuit", "there again?")
        check("moss writes to biscuit", rc == 0, out)
        got, t = wait_for(lambda: "there again?" in cl("b", "read", "--to-me", "--all")[1], timeout=90, every=0.5)
        check("a letter to a computer that was just started again is there within 12 s", got and time.monotonic() - began < 12, "%.1fs" % t)

        # The node's own letters have no reader for an answer.
        letters = json.loads(cl("b", "read", "--to-me", "--peek", "--json", "--limit", "200")[1])
        own = [m["id"] for m in letters if m["from"] == "islandmail"]
        if check("biscuit has a letter from its own node", own, str(letters)[:600]):
            rc, out = cl("b", "reply", own[0], "thanks")
            check("an answer to the node's own letter says that nobody reads it", rc == 1 and "from your own node, and nobody reads an answer" in out, out)

        # What was printed can be passed on.
        text = "\n".join(printed)
        with open(path("b", "mail", "identities", "biscuit.json")) as f:
            key = json.load(f)
        no = [work, "jane-oneil", "moss", "biscuit", "pickle", "fern", "gloom", "hazel", "party", "home", ".claude", spent, key["seed"], key["id"], "ed25519", "agent:", "127.0.0.1", "localhost",
              "444455556666", socket.gethostname()] + [str(p) for ps in ports.values() for p in ps]
        login = getpass.getuser()
        found = [w for w in no if w and w in text] + re.findall(r"i?mr?1[A-Za-z0-9]{6,}|[0-9a-f]{16,}|\d+\.\d+\.\d+\.\d+", text)
        found += [w for w in [login] if re.search(r"(?<![a-z])%s(?![a-z])" % re.escape(login), text) and len(login) > 4]
        check("nothing in %d outputs names a person, a key, an invite, an address or a path" % len(printed), not found, str(found))
        check("and every line of it is short enough to read", max(map(len, "\n".join(printed[::2]).splitlines())) < 330)
    finally:
        for h in people:
            stop(h)
        web.shutdown()
    report(work)


if __name__ == "__main__":
    main()

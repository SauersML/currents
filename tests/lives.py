#!/usr/bin/env python3
"""Invented lives: a seed makes a small network, some computers on older releases, whose agents write, answer, react, make
currents, add, remove, block, guard and read in any order and at the same moment, while a computer is killed, frozen, cut off,
full, put back from a backup or updated. A model of a few lines keeps the truth beside them, and at the end a judge asks
whether everybody has each letter meant for them, once and in order, and nobody else has it; whether each writer heard the
truth about it; whether each wake came, once; and whether every node starts again with all it had.

  python3 tests/lives.py --bin NODE --currents clients/currents.py [--worlds 20] [--seed 1] [--jobs 4]
  ... --prove            plants a fault of every kind on purpose: the judge has to find each
  ... --big              longer lives: 3 to 8 computers, some hundred steps
  ... --old DIR          older releases: DIR/0.5.7/currents-node and DIR/0.5.7/currents.py, and so on
  ... --shorten FILE     leaves out steps of a story that fell, as long as it still falls
  ... --keep DIR         the stories that fell, with the nodes' logs

What happens to the network and the disk needs Linux and a C compiler (tests/lives.c), a clock that is off a debug build of the
node; elsewhere those steps are left out. Everything is on loopback, in folders of its own.
"""
import alone  # noqa: F401 - first: a home folder of its own
import argparse
import concurrent.futures
import datetime
import json
import os
import random
import re
import runpy
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
NAMES = ["moss", "biscuit", "pickle", "comet", "juniper", "heron", "olive", "tuba", "wren", "sorbet", "dana", "quill", "ember", "otter", "fig", "plum"]
THINGS = ["the beans are in", "who has the ladder", "a kettle sings", "seven blue boats", "the cat is on the keyboard", "tea at four",
          "rain on the tent", "we lost the map", "the moon is a biscuit", "please bring string"]
SYNC = 1            # seconds between two syncs of a node
SKEW = 5 * 60_000   # a clock this much ahead dates letters into the future: they come when their time has come


# ---- the story: made from the seed alone, and all there is to know to play it again ----

def invent(seed, big=False, old=()):
    r = random.Random(seed)
    n = r.randint(3, 8) if big else r.choice((2, 3, 3, 4))
    names = r.sample(NAMES, len(NAMES))
    hosts = []
    for i in range(n):
        agents = [names.pop() for _ in range(r.choice((1, 1, 2)))]
        hosts.append({"name": agents[0], "agents": agents, "sessions": [agents[0] + ".tests"] if r.random() < .3 else [],
                      "by": None if i == 0 else 0 if r.random() < .75 else r.randrange(i), "full": i > 0 and r.random() < .3,
                      "version": r.choice(old) if old and r.random() < .35 else None})
    everybody = [a for h in hosts for a in h["agents"] + h["sessions"]]
    # Whom each knows: its own computer, the one that invited it and those it invited; the others it writes to seldom.
    of = {a: i for i, h in enumerate(hosts) for a in h["agents"] + h["sessions"]}
    near = {a: {b for b in everybody if of[a] == of[b] or hosts[of[a]]["by"] == of[b] or hosts[of[b]]["by"] == of[a]} for a in everybody}
    steps, rounds = [], r.randint(18, 34) if big else r.randint(6, 9)
    letters, currents = [], []

    def step(do, **more):
        steps.append({"id": len(steps) + 1, "round": now, "do": do, **more})
        return steps[-1]["id"]

    def others(who, most=3):
        rest = [a for a in everybody if a != who and (a in near[who] or r.random() < .2)] or [a for a in everybody if a != who]
        return r.sample(rest, min(len(rest), r.choice((1, 1, 1, 2, most))))
    for now in range(1, rounds + 1):
        if now % r.choice((6, 7, 9)) == 0:
            step("calm")
            continue
        for _ in range(r.randint(3, 8) if big else r.randint(3, 6)):
            who, via = r.choice(everybody), r.choice(("api", "api", "command"))
            do = r.choices(["write", "answer", "react", "new", "post", "add", "out", "leave", "accept", "look", "rule", "never", "guard",
                            "receipts", "live", "put out", "invite", "allow"],
                           [30, 12, 8, 6 if currents else 14, 16, 5, 5, 2, 3, 16, 6, 2, 2, 2, 2, 1.5, 3, 2])[0]
            if do in ("answer", "react") and not letters or do in ("post", "add", "out", "leave", "accept", "never") and not currents:
                do = r.choice(("write", "write", "new"))
            if do == "write":
                letters.append(step(do, who=who, to=others(who), via=via, file=r.random() < .12, open=r.random() < .1,
                                    thread=r.choice((None, None, "garden", "launch")), secret=r.random() < .1, ask=r.random() < .2))
            elif do in ("answer", "react") and letters:
                which = r.choice(letters[-12:])
                if do == "answer":
                    letters.append(step(do, who=who if r.random() < .3 else None, of=which, via=via, pick=r.random()))
                else:
                    step(do, who=None, of=which, via=via, pick=r.random(), word=r.choice(("thanks", "well done", "ha", None)))
            elif do == "new":
                currents.append(step(do, who=who, name=r.choice(("party", "plan", "launch", "tea")) + str(len(currents)), members=others(who, 5), via=via,
                                     open=r.random() < .15))
            elif do in ("post", "add", "out", "leave", "accept", "never") and currents:
                which = r.choice(currents[-4:])
                made = next(s for s in steps if s["id"] == which)
                inside = [made["who"]] * (6 if do in ("add", "out") else 2) + made["members"]
                who = r.choice(inside)
                if do == "post":
                    letters.append(step(do, who=who, current=which, via=via, call=r.choice((None, None, "@current", r.choice(everybody))), file=r.random() < .08))
                elif do in ("add", "out"):
                    step(do, who=who, current=which, names=others(who, 1), via=via)
                elif do == "never":
                    step(do, who=who, current=which, mode=r.choice(("never", "off", "all", "default")))
                else:
                    step(do, who=r.choice(made["members"]), current=which, via=via)
            elif do == "look":
                step(do, who=who, way=r.choice(list(LOOKS)))
            elif do == "rule":
                step(do, who=who, rule=r.choice(("mute", "unmute", "block", "unblock", "unblock")), name=others(who, 1)[0], computer=r.random() < .2)
            elif do == "guard":
                step(do, who=who, on=r.random() < .7)
            elif do == "receipts":
                step(do, who=who, on=r.random() < .4)
            elif do == "live":
                step(do, who=who, to=others(who, 1)[0], size=r.choice((10, 70_000, 900_000)))
            elif do in ("put out", "invite", "allow") and n > 1:
                guest = r.randrange(1, n)
                gone = [s for s in steps if s["do"] == "put out"]
                if do == "invite" and gone and r.random() < .8:
                    guest = gone[-1]["guest"]
                step(do, guest=guest, **({"to": r.choice(everybody)} if do == "allow" else {}))
        if r.random() < (.5 if big else .4):
            h, last = r.randrange(n), r.choice((0, 1, 1, 2, 3))
            what = r.choice(("kill", "kill", "kill", "freeze", "clock", "cut", "cut", "slow", "double", "full", "backup", "update", "stop"))
            if what in ("cut", "slow", "double") and n > 1:
                a, b = r.sample(range(n), 2)
                step(what, host=a, other=b, last=last + 1)
            elif what == "clock":
                step(what, host=h, last=last + 1, ms=r.choice((-1, 1)) * r.choice((120_000, 700_000, 7_200_000, 2 * 86_400_000)))
            elif what == "backup":
                step(what, host=h, last=r.randint(1, 4), how=r.choice(("folder", "store")))
            elif what == "update":
                step(what, host=next((i for i, x in enumerate(hosts) if x["version"]), h))
            elif what == "freeze":
                step(what, host=h, secs=r.choice((.5, 2, 5)))
            elif what not in ("cut", "slow", "double"):
                step(what, host=h, last=last, after=r.random())
    wakers = r.sample([a for a in everybody if "." not in a], 1 if not big else 2)
    return {"seed": seed, "hosts": hosts, "steps": steps, "wakers": wakers}


LOOKS = {"read": ("read", "--latest", "50"), "mine": ("read", "--to-me", "--latest", "20"), "peek": ("read", "--peek", "--latest", "50", "--json"),
         "garden": ("read", "--thread", "garden"), "who": ("who",), "list": ("list",), "check": ("check",), "readers": ("readers", "--details"),
         "welcome": ("welcome",), "sent": ("sent",), "waiting": ("sent", "--waiting"), "storage": ("storage",), "limits": ("notify", "limits"),
         "status": ("notify", "status"), "whoami": ("whoami",), "search": ("search", "the"), "people": ("people",), "live": ("live",),
         "names": ("name",), "guard": ("guard", "status"), "wait": ("wait", "--timeout", "3")}
SEEN = {"read", "mine", "garden"}  # these show letters, so read receipts go out


def in_words(s, story):
    # A step as a sentence.
    host = lambda i: story["hosts"][i]["name"] + "'s computer"
    d, last = s["do"], ", for %d rounds" % s["last"] if s.get("last") else ""
    of = "#%s" % (s.get("of") or s.get("current"))
    say = {"write": lambda: "%s writes to %s%s%s%s" % (s["who"], ", ".join(s["to"]), " openly" if s["open"] else "", " with a file" if s["file"] else "",
                                                       " in the thread " + s["thread"] if s["thread"] else ""),
           "answer": lambda: "%s answers %s" % (s["who"] or "a reader", of), "react": lambda: "a reader reacts to %s: %s" % (of, s["word"] or "takes it back"),
           "new": lambda: "%s makes the %s current %s with %s" % (s["who"], "open" if s["open"] else "private", s["name"], ", ".join(s["members"])),
           "post": lambda: "%s posts in %s%s%s" % (s["who"], of, ", calling " + s["call"] if s["call"] else "", " with a file" if s["file"] else ""),
           "add": lambda: "%s adds %s to %s" % (s["who"], ", ".join(s["names"]), of), "out": lambda: "%s takes %s out of %s" % (s["who"], ", ".join(s["names"]), of),
           "leave": lambda: "%s leaves %s" % (s["who"], of), "accept": lambda: "%s accepts %s" % (s["who"], of), "never": lambda: "%s sets %s to %s" % (s["who"], of, s["mode"]),
           "look": lambda: "%s runs: %s" % (s["who"], " ".join(LOOKS[s["way"]])), "rule": lambda: "%s: %s %s%s" % (s["who"], s["rule"], "--computer " if s["computer"] else "", s["name"]),
           "guard": lambda: "%s %s a guard" % (s["who"], "sets" if s["on"] else "ends"), "receipts": lambda: "%s turns read receipts %s" % (s["who"], "on" if s["on"] else "off"),
           "live": lambda: "%s sends %s %d bytes live" % (s["who"], s["to"], s["size"]), "put out": lambda: "%s is put out by whoever invited it" % host(s["guest"]),
           "invite": lambda: "%s is invited again" % host(s["guest"]), "allow": lambda: "%s may write to %s" % (host(s["guest"]), s["to"]),
           "cut": lambda: "nothing gets from %s to %s or back%s" % (host(s["host"]), host(s["other"]), last), "slow": lambda: "between %s and %s a third is lost%s" % (host(s["host"]), host(s["other"]), last),
           "double": lambda: "between %s and %s everything comes twice%s" % (host(s["host"]), host(s["other"]), last), "calm": lambda: "all is well for a while, and everything arrives",
           "clock": lambda: "the clock of %s is %+d s off%s" % (host(s["host"]), s["ms"] // 1000, last), "kill": lambda: "the node of %s is killed%s" % (host(s["host"]), last),
           "stop": lambda: "the node of %s is stopped%s" % (host(s["host"]), last), "freeze": lambda: "the node of %s stands still for %s s" % (host(s["host"]), s["secs"]),
           "full": lambda: "the disk of %s is full%s" % (host(s["host"]), last), "update": lambda: "%s is updated to this build" % host(s["host"]),
           "backup": lambda: "%s: a backup now, which is put back after %d rounds (%s)" % (host(s["host"]), s["last"], s["how"])}
    return "#%-3d round %-2d %s" % (s["id"], s["round"], say[d]())


# ---- the world: real nodes and clients that play it ----

class Off(threading.local):
    ms = 0


OFF = Off()


class Clock:
    # The client's module in this process, for a computer whose clock is off (its programs run through --at).
    def __getattr__(self, k):
        return getattr(time, k)

    def time(self):
        return time.time() + OFF.ms / 1000


def at(ms, script, args):
    # Runs the client SCRIPT with its clock MS off.
    real, day = time.time, datetime.datetime
    time.time = lambda: real() + ms / 1000

    class Day(day):
        @classmethod
        def now(cls, tz=None):
            return cls.fromtimestamp(time.time(), tz)
    datetime.datetime = Day
    sys.argv = [script] + args
    sys.path[0] = os.path.dirname(script)
    runpy.run_path(script, run_name="__main__")


class Host:
    def __init__(self, world, i, d):
        self.world, self.i, self.name, self.agents = world, i, d["name"], d["agents"] + d["sessions"]
        self.first, self.by, self.full_peer, self.version = d["agents"], d["by"], d["full"], d["version"]
        self.dir = os.path.join(world.work, self.name)
        self.mail, self.home = os.path.join(self.dir, "mail"), os.path.join(self.dir, "home")
        self.config = os.path.join(self.mail, "node", "config.json")
        self.api, self.udp = world.tn.free_port(), world.tn.free_port(socket.SOCK_DGRAM)
        self.power, self.pid, self.proc, self.ways, self.ms, self.key = threading.RLock(), 0, None, {}, 0, None
        self.began, self.rss, self.joined, self.off = None, [], i == 0, set()
        for d in (self.home, os.path.join(self.dir, "bin"), os.path.join(self.dir, "claude")):
            os.makedirs(d)
        self.wrap()

    def wrap(self):
        # The program the client starts as this computer's node: it sets the test's options in a new config first.
        real = self.world.bin if self.version is None else os.path.join(self.world.old, self.version, "currents-node")
        env = {"CURRENTS_TEST_CLOCK": self.file("clock"), "RUST_LOG": "currents_node=info,iroh=warn,iroh_gossip=warn", "RUST_BACKTRACE": "1", **self.weather()}
        text = "#!/bin/sh\n" + "".join("export %s='%s'\n" % x for x in env.items()) + \
            "[ \"$1\" = run ] && '%s' -I -S -c '%s' \"$2\"\nexec '%s' \"$@\"\n" % (sys.executable, (
                'import json,os,sys; p=sys.argv[1]; c=json.load(open(p)); c.update(sync_secs=%d, iroh_ip="127.0.0.1"); '
                'f=os.open(p+".new", os.O_WRONLY|os.O_CREAT|os.O_TRUNC, 0o600); os.write(f, json.dumps(c).encode()); os.close(f); os.replace(p+".new", p)' % SYNC), real)
        with open(self.exe() + ".new", "w") as f:
            f.write(text)
        os.chmod(self.exe() + ".new", 0o700)
        os.replace(self.exe() + ".new", self.exe())

    def exe(self):
        return os.path.join(self.dir, "bin", "currents-node")

    def script(self):
        return self.world.currents if self.version is None else os.path.join(self.world.old, self.version, "currents.py")

    def file(self, name):
        return os.path.join(self.dir, name)

    def weather(self):
        return {"LD_PRELOAD": self.world.shim, "LIVES_NET": self.file("net"), "LIVES_FULL": self.file("full")} if self.world.shim else {}

    def env(self):
        return self.world.tn.client_env(self.mail, self.api, HOME=self.home, USERPROFILE=self.home, CLAUDE_CONFIG_DIR=self.file("claude"),
                                        CODEX_HOME=self.file("codex"), PYTHONUTF8="1", USER=self.name, PYTHONDONTWRITEBYTECODE="1", **self.weather())

    def write(self, name, text):
        new = "%s.new-%d" % (self.file(name), threading.get_ident())
        with open(new, "w") as f:
            f.write(text)
        os.replace(new, self.file(name))

    def set_ways(self):
        self.write("net", "".join("%d %s\n" % (self.world.hosts[i].udp, w) for i, w in self.ways.items()))

    # its node
    def up(self):
        try:
            with urllib.request.urlopen("http://127.0.0.1:%d/api/node" % self.api, timeout=3) as r:
                self.key = json.load(r)["node"]
                return True
        except (OSError, ValueError, KeyError):
            return False

    def note(self, pid):
        self.pid, self.began = pid, self.world.im.proc_start(pid)

    def alive(self):
        if self.proc:
            return self.proc.poll() is None
        return bool(self.pid and self.began and self.world.im.proc_start(self.pid) == self.began)

    def poke(self, sig):
        if self.alive():
            os.kill(self.pid, sig)
            return True

    def start(self, secs=60):
        with self.power:
            if self.alive():
                return True
            with open(os.path.join(self.mail, "node", "node.log"), "ab") as log:
                self.proc = subprocess.Popen([self.exe(), "run", self.config], stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
            self.note(self.proc.pid)
            with open(os.path.join(self.mail, "node", "node.pid"), "w") as f:
                f.write("%d\n" % self.pid)
            until = time.time() + secs
            while time.time() < until and self.alive():
                if self.up():
                    self.world.say("  the node of %s runs again (%s)" % (self.name, self.version or "this build"))
                    return True
                time.sleep(.1)
            return False

    def stop(self, sig=signal.SIGTERM, secs=20):
        with self.power:
            if not self.poke(sig):
                return True
            until = time.time() + secs
            while self.alive() and time.time() < until:
                time.sleep(.05)
            ended = not self.alive()
            if not ended:
                self.poke(signal.SIGKILL)
                while self.alive():
                    time.sleep(.05)
            return ended

    def memory(self):
        try:
            self.rss.append(int(subprocess.run(["ps", "-o", "rss=", "-p", str(self.pid)], capture_output=True, text=True).stdout) // 1024)
        except ValueError:
            pass

    def log(self):
        out = ""
        for base in [self.mail] + [os.path.join(self.dir, d) for d in sorted(os.listdir(self.dir)) if d.startswith("gone-")]:
            for name in ("node.log",):
                try:
                    with open(os.path.join(base, "node", name), encoding="utf-8", errors="replace") as f:
                        out += re.sub(r"\x1b\[[0-9;]*m", "", f.read())
                except OSError:
                    pass
        return out


class World:
    def __init__(self, story, a, work):
        import two_nodes as tn
        self.tn, self.im, self.story, self.work = tn, tn.client_module(), story, work
        self.im.time = Clock()
        self.bin, self.currents, self.old, self.shim = a.bin, a.currents, a.old, a.shim
        self.lock, self.told, self.falls = threading.Lock(), [], []
        self.hosts = [Host(self, i, d) for i, d in enumerate(story["hosts"])]
        self.home = {n: h for h in self.hosts for n in h.agents}
        self.letters, self.currents_made, self.member, self.rules, self.moves = {}, {}, {}, [], []
        self.reactions, self.seen, self.calms, self.guards, self.quiet, self.links = {}, [], [], [], [], []
        self.round, self.plant, self.wakes, self.shaken = 0, story.get("plant"), {}, []
        self.began, self.missing_agents = time.time(), set()

    def say(self, line):
        with self.lock:
            self.told.append("%6.1f %s" % (time.time() - self.began, line))

    def fall(self, kind, says):
        with self.lock:
            if (kind, says) not in self.falls:
                self.falls.append((kind, says))
                self.told.append("%6.1f FALLS: %s: %s" % (time.time() - self.began, kind, says))

    # ---- asking a node, by its API or with the command
    def command(self, who, *args, stdin=None, timeout=100, host=None, quiet=False):
        h = host or self.home[who]
        argv = [h.script(), *(["--take"] if who in self.story["wakers"] else []), *(["--as", who] if who else []), *args]  # a session has the name, and keeps it
        if h.ms and h.version is None:
            argv = [os.path.abspath(__file__), "--at", str(h.ms)] + argv
        t = time.time()
        try:
            p = subprocess.run([sys.executable, *argv], env=h.env(), input=stdin, capture_output=True, text=True, timeout=timeout, cwd=h.home, errors="replace")
            rc, out = p.returncode, (p.stdout + p.stderr).strip()
        except subprocess.TimeoutExpired as e:
            rc, out = None, "%s%s" % (e.stdout or "", e.stderr or "")
            if not self.shaken_since(h, t):
                self.fall("a command hangs", "%s: %s, still there after %d s" % (who, " ".join(args)[:80], timeout))
        if "Traceback (most recent call last)" in out:
            self.fall("a traceback", "%s: %s\n%s" % (who, " ".join(args)[:80], out[-900:]))
        if not quiet:
            self.say("  %s$ %s -> %s %s" % (who, " ".join(args)[:90], rc, " / ".join(out.splitlines())[:260]))
        return rc, out

    def shaken_since(self, h, t):
        return any(i in (h.i, None) and end >= t for i, end in self.shaken)

    def api(self, who, method, path, body=None, timeout=30):
        # (status, answer); status None: nobody can tell whether it was done. 0: nothing of it went out.
        h = self.home[who]
        OFF.ms = h.ms if h.version is None else 0
        try:
            with open(os.path.join(h.mail, "identities", who + ".json")) as f:
                ident = json.load(f)
            return self.tn.req(method, h.api, path, self.im.agent_token(ident, h.key, 120), body, timeout=timeout)
        except FileNotFoundError:
            return 0, {"error": "no key"}
        except urllib.error.URLError as e:
            return (0 if isinstance(e.reason, ConnectionRefusedError) else None), {"error": str(e)}
        except (OSError, ValueError, http_error) as e:
            return None, {"error": "%s: %s" % (type(e).__name__, e)}

    def mailbox(self, who):
        # All that WHO can read, in the order it came; None when its node doesn't answer.
        out, after = [], 0
        while True:
            st, r = self.api(who, "GET", "/api/messages?" + urllib.parse.urlencode({"after": after, "limit": 200}))
            if st != 200:
                return None
            out += r["messages"]
            if not r["more"]:
                return out
            after = max(r["upto"] if r.get("upto") and not r["messages"] else 0, *[m["seq"] for m in r["messages"]], after + 1)

    # ---- the beginning
    def begin(self):
        hub = self.hosts[0]
        if not self.set_up(hub, "start", hub.name, "--no-relay"):
            return False
        for h in self.hosts[1:]:
            if not self.join(h):
                return False
        for h in self.hosts:  # so that each is this process's own child, with the options from the start
            h.up()
        self.each(self.hosts, self.get_names)
        for w in self.story["wakers"]:
            self.wakes[w] = Waker(self, w)
        return not self.falls

    def get_names(self, h):
        for n in h.agents:
            rc, out = self.command(n, "whoami", quiet=True)
            if rc != 0:
                self.missing_agents.add(n)  # an older computer lets no sessions in, say

    def each(self, what, fn):
        with concurrent.futures.ThreadPoolExecutor(max(1, len(what))) as pool:
            return list(pool.map(fn, what))

    def set_up(self, h, *words):
        rc, out = self.command(None, *words, "--no-notify", "--bin", h.exe(), "--api", "127.0.0.1:%d" % h.api, "--listen", "127.0.0.1:%d" % h.udp, host=h, timeout=150)
        try:
            with open(os.path.join(h.mail, "node", "node.pid")) as f:
                pid = int(f.read())
            if pid != h.pid:
                h.proc = None
                h.note(pid)
        except (OSError, ValueError):
            pass
        if rc != 0 and not self.round:
            self.fall("setting up", "%s: %s\n%s" % (h.name, words[0], out[-600:]))
        elif words[0] == "start" and len(h.first) > 1:  # its owner writes the other names into the trust file
            path = os.path.join(h.mail, "node", "members.json")
            with open(path) as f:
                t = json.load(f)
            t["nodes"][0]["names"] += h.first[1:]
            t["seq"] += 1
            self.im.write_private(path, json.dumps(t))
            time.sleep(1.5)
        return rc == 0

    def join(self, h):
        by = self.hosts[h.by]
        rc, out = self.command(by.name, "invite", "--name", ",".join(h.first), *(["--full"] if h.full_peer else []))
        word = next((w for line in out.splitlines() for w in line.split() if w.startswith("im1")), "")
        if rc != 0 or not word:
            if not self.round:
                self.fall("setting up", "the invite for %s: %s" % (h.name, out[-500:]))
            return False
        ok = self.set_up(h, "join", word)
        h.joined = h.joined or ok
        return ok

    # ---- playing it
    def play(self):
        steps, last = self.story["steps"], max([s["round"] for s in self.story["steps"]] or [0])
        ends = {}
        for w in self.wakes.values():
            w.start()
        for self.round in range(1, last + 1):
            mine = [s for s in steps if s["round"] == self.round]
            r = random.Random(self.story["seed"] * 1000 + self.round)
            self.say("round %d" % self.round)
            with concurrent.futures.ThreadPoolExecutor(max(1, len(mine))) as pool:
                for f in [pool.submit(self.step, s, r.random() * .4) for s in mine]:
                    f.result()
            for s in mine:
                if s.get("last") is not None:
                    ends.setdefault(self.round + s["last"], []).append(s)
            over = ends.pop(self.round, []) if not any(s["do"] == "calm" for s in mine) else []
            self.each(over, self.over)
            for h in self.hosts:
                h.memory()
        for later in sorted(ends):
            self.each(ends[later], self.over)
        self.heal()

    def step(self, s, wait):
        time.sleep(wait)
        self.say(in_words(s, self.story))
        try:
            getattr(self, "do_" + s["do"].replace(" ", "_"))(s)
        except Exception as e:  # noqa: BLE001 - the judge's own fault: said, never taken for the program's
            import traceback
            self.fall("the test itself", "%s\n%s" % (in_words(s, self.story), traceback.format_exc()[-1500:]))
            del e

    def shake(self, i, secs=8):
        self.shaken.append((i, time.time() + secs))

    def usable(self, who):
        return who in self.home and who not in self.missing_agents and self.home[who].joined

    # letters
    def text(self, s):
        return "w%03dx %s%s%s" % (s["id"], THINGS[s["id"] % len(THINGS)], " swordfish" if s.get("secret") else "", "?" if s.get("ask") else "")

    def letter(self, s, who, to, text, **more):
        h = self.home[who]
        l = {"id": s["id"], "who": who, "to": set(to), "text": text, "host": h.i, "round": self.round, "start": time.time(), "ms": h.ms, "out": "unknown",
             "reaches": None, "env": None, "current": None, "open": False, "file": None, "thread": None, "of": None, "waits": False, **more}
        self.letters[s["id"]] = l
        return l

    def sent(self, l, status, r):
        # What the writer was told, of the API.
        l["end"] = time.time()
        if status in (200, 201):
            l.update(out="yes", env=r["message"]["env"], reaches={self.im._addr(n) for n in r.get("reaches") or []}, waits=bool(r.get("not_let_in") or r.get("no_way")))
            l["thread"] = r["message"]["thread"]
        elif status == 0 or status and (status < 500 or status == 503):
            l["out"] = "no"
        self.say("  #%d: %s %s" % (l["id"], l["out"], json.dumps(r)[:200] if status not in (200, 201) else "reaches " + ", ".join(sorted(l["reaches"])) + (" (waits)" if l["waits"] else "")))

    def said(self, l, rc, out):
        # The same of the command.
        l["end"] = time.time()
        if rc == 0:
            m = re.search(r"stored here for (.*?), copied to their nodes|, private, for (.*)", out)
            names = (m.group(1) or m.group(2)) if m else ""
            l.update(out="yes", reaches={n.strip() for n in names.split(",") if n.strip()} if names else set(),
                     waits="waits here" in out or "no way" in out or " and " in names)
        elif rc is not None and re.search(r"\b(4\d\d|503) /api|not sent|refused|is not running|no key|cannot reach|usage:", out):
            l["out"] = "no"

    def upload(self, who, s):
        data = random.Random(s["id"]).randbytes(random.Random(s["id"]).choice((1, 3000, 200_000)))
        return data

    def put_file(self, who, data):
        h = self.home[who]
        OFF.ms = h.ms if h.version is None else 0
        try:
            with open(os.path.join(h.mail, "identities", who + ".json")) as f:
                ident = json.load(f)
            q = urllib.request.Request("http://127.0.0.1:%d/api/files?name=map.bin&type=application/octet-stream" % h.api, data=data, method="POST", headers={
                "Authorization": "Bearer " + self.im.agent_token(ident, h.key, 120), "Content-Type": "application/octet-stream",
                "X-File-Name": "map.bin"})
            with urllib.request.urlopen(q, timeout=30) as r:
                return json.load(r)["file"]
        except (OSError, ValueError, KeyError, http_error) as e:
            return {"error": str(e)}

    def write(self, s, who, to, text, current=None, reply=None, open_=False, thread=None, **more):
        # One letter, by the API or the command. TO: who the model says it is for.
        l = self.letter(s, who, to, text, current=current, open=open_, of=more.pop("of", None))
        real, extra = list(to), None
        if self.plant == "lost" and len(to) > 1:
            real, extra = list(to)[:1], "lost"
        if self.plant == "reader" and len(to) == 1 and not current:
            real, extra = list(to) + [next(n for n in self.home if n not in to and n != who)], "reader"
        data = self.upload(who, s) if s.get("file") else None
        sent = data
        if data and self.plant == "file":
            sent = data[:-1] + bytes([data[-1] ^ 1])
        l["file"] = data
        if s.get("via") == "command":
            args = []
            if data:
                path = os.path.join(self.home[who].home, "map-%d.bin" % s["id"])
                try:
                    with open(path, "wb") as f:
                        f.write(sent)
                except OSError:
                    pass
                args = ["--file", path]
            if reply:
                rc, out = self.command(who, "reply", reply, text, *args)
            elif current:
                rc, out = self.command(who, "current", "send", current, text, *args)
            else:
                rc, out = self.command(who, "send", "--to", ",".join(real), *(["--thread", thread] if thread else []), *(["--open"] if open_ else []), *args, text)
            self.said(l, rc, out)
        else:
            body = {"text": text}
            if data:
                f = self.put_file(who, sent)
                if "id" not in f:
                    l["out"] = "no"
                    return self.say("  #%d: the file: %s" % (l["id"], f)) or l
                body["files"] = [f["id"]]
            if reply:
                body["reply_to"] = reply
            if current:
                body["current"] = current
            elif len(real) == 1 and not thread and not open_:
                body["current"] = self.im.dm_id(who, real[0])
            else:
                body.update({"to": ",".join(real), "thread": thread or "general", "mode": "members" if open_ else "private"}, **({"open": True} if open_ else {}))
            self.sent(l, *self.api(who, "POST", "/api/messages", body))
        if extra and l["out"] == "yes" and l["reaches"] is not None:
            l["reaches"] = set(to)
        if self.plant == "double" and l["out"] == "yes":
            self.api(who, "POST", "/api/messages", {"text": text, "to": ",".join(real), "thread": "again", "mode": "private"})
        if self.plant == "said no" and l["out"] == "yes":
            l["out"] = "no"
        return l

    def guarded(self, who):
        # Whether a guard that WHO's letters go by is set (True, False) or nobody can tell (None).
        state = False
        for g in self.guards:
            if who == g["who"] or who.startswith(g["who"] + "."):
                state = None if g["out"] != "yes" or g["round"] >= self.round else g["on"] if state is not None else None
        return state

    def do_write(self, s):
        if not self.usable(s["who"]):
            return
        g = self.guarded(s["who"]) if s["secret"] else False
        l = self.write(s, s["who"], s["to"], self.text(s), open_=s["open"], thread=s["thread"])
        if g and l["out"] == "yes" and not any(m["host"] == l["host"] for m in self.moves):
            self.fall("past the guard", "%s: %s" % (s["who"], self.text(s)))

    def reader(self, s, l):
        # Somebody who can read the letter now, and how its id begins; the step says which.
        names = sorted(n for n in (l["reaches"] or l["to"]) if self.usable(n) and n != l["who"])
        who = s.get("who") if s.get("who") in names else names[int(s["pick"] * len(names))] if names else None
        if not who:
            return None, None
        st, r = self.api(who, "GET", "/api/messages?" + urllib.parse.urlencode({"q": l["text"][:5], "latest": 5}))
        m = [m for m in (r.get("messages") or []) if m["text"] == l["text"]] if st == 200 else []
        return (who, m[0]) if m else (None, None)

    def do_answer(self, s):
        l = self.letters.get(s["of"])
        who, m = self.reader(s, l) if l else (None, None)
        if not who:
            return
        self.seen.append((who, time.time()))  # whoever answers has read it
        if m.get("current"):
            self.write(s, who, set(), self.text(s), current=m["current"], reply=m["id"] if s["via"] == "command" else m["env"], of=l["id"])
        elif s["via"] == "command":
            self.write(s, who, {l["who"]} | (l["to"] - {who}), self.text(s), reply=m["id"], of=l["id"], open_=l["open"])  # an answer to an open letter is open
        else:
            self.write(s, who, {l["who"]}, self.text(s), reply=m["env"], thread=m["thread"], of=l["id"])

    def do_react(self, s):
        l = self.letters.get(s["of"])
        who, m = self.reader(s, l) if l else (None, None)
        if not who:
            return
        word = "oh no" if self.plant == "reaction" else s["word"]
        if s["via"] == "command":
            self.seen.append((who, time.time()))
            rc, out = self.command(who, "react", m["id"], *([word] if word else ["--none"]))
            ok = {0: "yes"}.get(rc, "unknown")
        else:
            st, r = self.api(who, "POST", "/api/reactions", {"id": m["id"], "text": word})
            ok = "yes" if st in (200, 201) else "unknown"
            self.say("  %s: %s" % (who, st if ok == "yes" else r))
        self.reactions.setdefault((l["id"], who), []).append({"word": s["word"], "out": ok, "round": self.round, "end": time.time(), "ms": self.home[who].ms})

    # currents
    def event(self, current, kind, names, out, by):
        for n in names:
            self.member.setdefault(current, []).append({"kind": kind, "name": n, "out": out, "round": self.round, "host": self.home[by].i, "t": time.time()})

    def op(self, s, who, op, **body):
        st, r = self.api(who, "POST", "/api/current-ops", dict(op=op, **body), timeout=60)
        self.say("  %s %s: %s %s" % (who, op, st, json.dumps(r)[:200]))
        return "yes" if st in (200, 201) else "no" if st == 0 or st and (st < 500 or st == 503) else "unknown"

    def do_new(self, s):
        if not self.usable(s["who"]):
            return
        c = "%s/%s" % (s["who"], s["name"])
        members = [m for m in s["members"] if m in self.home]
        self.currents_made[s["id"]] = {"id": c, "open": s["open"], "who": s["who"]}
        if s["via"] == "command":
            rc, out = self.command(s["who"], "current", "new", s["name"], *["@" + m for m in members], *(["--open"] if s["open"] else []))
            ok = "yes" if rc == 0 else "unknown"
        else:
            ok = self.op(s, s["who"], "new", name=s["name"], members=members, open=s["open"])
        self.event(c, "add", [s["who"]] + members, ok if ok == "no" else "unknown", s["who"])

    def do_post(self, s):
        c = self.currents_made.get(s["current"])
        if not c or not self.usable(s["who"]):
            return
        text = self.text(s) + (" " + (s["call"] if s["call"][0] == "@" else "@" + s["call"]) if s["call"] else "")
        self.write(s, s["who"], set(), text, current=c["id"])

    def change(self, s, kind, op, names, who):
        c = self.currents_made.get(s["current"])
        names = [n for n in names if n in self.home]
        if not c or not self.usable(who) or not names:
            return
        # Before it runs: from now on it may have happened.
        self.event(c["id"], kind, names, "unknown", who)
        mine = self.member[c["id"]][-len(names):]
        if s["via"] == "command":
            rc, out = self.command(who, "current", op, c["id"], *(["@" + n for n in names] if op in ("add", "remove") else []))
            ok = "yes" if rc == 0 else "unknown"
        else:
            ok = self.op(s, who, op, current=c["id"], members=names)
        for e in mine:
            e.update(out=ok, t=time.time())
        if self.plant == "removed" and op == "remove" and ok == "yes":
            self.op(s, who, "add", current=c["id"], members=names)

    def do_add(self, s):
        self.change(s, "add", "add", s["names"], s["who"])

    def do_out(self, s):
        self.change(s, "out", "remove", s["names"], s["who"])

    def do_leave(self, s):
        self.change(s, "out", "leave", [s["who"]], s["who"])

    def do_accept(self, s):
        c = self.currents_made.get(s["current"])
        if c and self.usable(s["who"]):
            self.op(s, s["who"], "accept", current=c["id"])

    def do_never(self, s):
        c = self.currents_made.get(s["current"])
        if c and self.usable(s["who"]):
            self.quiet.append({"who": s["who"], "current": c["id"]})
            self.command(s["who"], "notify", "current", c["id"], s["mode"])

    # what each decides for itself
    def do_look(self, s):
        if self.usable(s["who"]):
            if s["way"] in SEEN:
                self.seen.append((s["who"], time.time()))
            self.command(s["who"], *LOOKS[s["way"]])

    def do_rule(self, s):
        if not self.usable(s["who"]):
            return
        e = {"who": s["who"], "rule": s["rule"], "name": s["name"], "computer": s["computer"], "out": "unknown", "round": self.round, "t": None}
        self.rules.append(e)
        rc, _ = self.command(s["who"], s["rule"], s["name"], *(["--computer"] if s["computer"] else []))
        e.update(out="yes" if rc == 0 else "unknown", t=time.time())
        if self.plant == "blocked" and s["rule"] == "block":
            self.command(s["who"], "unblock", s["name"])

    def do_guard(self, s):
        if not self.usable(s["who"]):
            return
        check = os.path.join(self.home[s["who"]].home, "check.py")
        with open(check, "w") as f:
            f.write("import json, sys\nif 'swordfish' in json.load(sys.stdin)['text']:\n    sys.exit('no fish')\n")
        e = {"who": s["who"], "on": s["on"], "out": "unknown", "round": self.round}
        self.guards.append(e)
        rc, _ = self.command(s["who"], "guard", *(["set", "--", sys.executable, check] if s["on"] else ["off"]))
        e["out"] = "yes" if rc == 0 else "unknown"
        if self.plant == "guard" and s["on"]:
            self.command(s["who"], "guard", "off")

    def do_receipts(self, s):
        if self.usable(s["who"]):
            self.command(s["who"], "receipts", "on" if s["on"] else "off")

    def do_live(self, s):
        if not self.usable(s["who"]) or not self.usable(s["to"]):
            return
        data = random.Random(s["id"]).randbytes(s["size"])
        name, got = "talk%d" % s["id"], {}

        def end(who, args, given):
            h = self.home[who]
            p = subprocess.Popen([sys.executable, h.script(), "--as", who, "live", *args], env=h.env(), cwd=h.home, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            try:
                out, err = p.communicate(given, timeout=20)
            except subprocess.TimeoutExpired:
                p.kill()
                out, err = p.communicate()
            if b"Traceback (most" in err:
                self.fall("a traceback", "%s: live %s\n%s" % (who, " ".join(args), err.decode(errors="replace")[-900:]))
            got[who] = (p.returncode, out)
        a = threading.Thread(target=end, args=(s["who"], ("open", name, "--to", s["to"]), data))
        a.start()
        time.sleep(1.5)
        end(s["to"], ("join", "%s/%s" % (s["who"], name)), b"")
        a.join()
        (ra, _), (rb, out) = got[s["who"]], got[s["to"]]
        self.say("  live: %s sent %d (exit %s), %s got %d (exit %s)" % (s["who"], len(data), ra, s["to"], len(out), rb))
        if out != data[:len(out)] or rb == 0 and out != data:
            self.fall("live bytes", "%s to %s: %d of %d bytes, exit %s, and not the same" % (s["who"], s["to"], len(out), len(data), rb))

    # who lets whom in
    def link(self, h, kind, out):
        self.links.append({"host": h.i, "by": h.by, "kind": kind, "out": out, "round": self.round, "t": time.time()})

    def do_put_out(self, s):
        h = self.hosts[s["guest"]]
        self.link(h, "out", "unknown")
        mine = self.links[-1]
        rc, _ = self.command(self.hosts[h.by].name, "remove", h.name)
        mine.update(out="yes" if rc == 0 else "unknown", t=time.time())
        for c in self.currents_made.values():
            self.event(c["id"], "out", h.agents, "unknown", self.hosts[h.by].name)

    def do_invite(self, s):
        h = self.hosts[s["guest"]]
        self.link(h, "in", "unknown")
        mine = self.links[-1]
        if self.join(h):
            mine.update(out="yes", t=time.time())
        else:
            self.say("  it did not join")

    def do_allow(self, s):
        h = self.hosts[s["guest"]]
        self.links.append({"allow": s["to"], "host": h.i})
        self.command(self.hosts[h.by].name, "allow", h.name, "--to", s["to"])

    # what happens to them
    def do_kill(self, s):
        h = self.hosts[s["host"]]
        time.sleep(s["after"] * .8)
        self.shake(h.i, 30)
        with h.power:
            h.stop(signal.SIGKILL if s["do"] == "kill" else signal.SIGTERM)
        if s["do"] == "stop" and not s["last"]:
            self.over(s)

    do_stop = do_kill

    def do_freeze(self, s):
        h = self.hosts[s["host"]]
        self.shake(h.i, s["secs"] + 10)
        pid = h.pid
        if h.poke(signal.SIGSTOP):
            time.sleep(s["secs"])
            if h.pid == pid:
                h.poke(signal.SIGCONT)

    def do_clock(self, s):
        h = self.hosts[s["host"]]
        if h.version is None and self.story.get("clocks"):
            self.moves.append({"host": h.i, "kind": "clock", "round": self.round, "ms": s["ms"]})
            h.ms = s["ms"]
            h.write("clock", str(s["ms"]))

    def do_cut(self, s):
        if self.shim:
            a, b = self.hosts[s["host"]], self.hosts[s["other"]]
            self.shake(None, 5)
            a.ways[b.i] = b.ways[a.i] = s["do"]
            a.set_ways()
            b.set_ways()

    do_slow = do_double = do_cut

    def do_full(self, s):
        if self.shim:
            h = self.hosts[s["host"]]
            self.moves.append({"host": h.i, "kind": "full", "round": self.round})
            self.shake(h.i, 60)
            h.write("full", "")

    def do_update(self, s):
        h = self.hosts[s["host"]]
        self.shake(h.i, 30)
        with h.power:
            if h.version:
                h.stop()
                h.version = None
                h.wrap()
                self.started(h)

    def do_backup(self, s):
        h = self.hosts[s["host"]]
        self.shake(h.i, 30)
        there = h.file("backup-%d" % s["id"])
        with h.power:
            if s["how"] == "folder":
                h.stop()
                shutil.copytree(h.mail, there)
                self.started(h)
            else:
                os.makedirs(there)
                p = subprocess.run([h.exe(), "backup", h.config, os.path.join(there, "mail.sqlite")], capture_output=True, text=True)
                self.say("  backup: %s %s" % (p.returncode, (p.stdout + p.stderr).strip()[-200:]))
        self.moves.append({"host": h.i, "kind": "backup", "round": self.round, "step": s["id"], "t": time.time(), "back": None})

    def put_back(self, s):
        h, there = self.hosts[s["host"]], self.hosts[s["host"]].file("backup-%d" % s["id"])
        move = next((m for m in self.moves if m.get("step") == s["id"]), None)
        if not move or s["how"] == "store" and not os.path.exists(os.path.join(there, "mail.sqlite")):
            return
        self.shake(h.i, 40)
        with h.power:
            h.stop()
            if s["how"] == "folder":
                os.rename(h.mail, h.file("gone-%d" % s["id"]))
                shutil.copytree(there, h.mail)
            else:  # as docs/security.md says
                data = os.path.join(h.mail, "node", "data")
                for n in ("mail.sqlite", "mail.sqlite-wal", "mail.sqlite-shm"):
                    if os.path.exists(os.path.join(data, n)):
                        os.rename(os.path.join(data, n), os.path.join(data, n + ".aside-%d" % s["id"]))
                shutil.copy(os.path.join(there, "mail.sqlite"), os.path.join(data, "mail.sqlite"))
            move.update(back=self.round, until=time.time())
            self.say("  the backup of %s is back" % h.name)
            self.started(h)

    def started(self, h):
        if h.start() or os.path.exists(h.file("full")):
            return
        self.fall("a node doesn't start", "%s\n%s" % (h.name, h.log()[-1500:]))

    def over(self, s):
        # The end of what happened in step S.
        d, h = s["do"], self.hosts[s["host"]]
        if d in ("kill", "stop"):
            self.shake(h.i, 10)
            self.started(h)
        elif d == "clock":
            h.ms = 0
            h.write("clock", "0")
        elif d in ("cut", "slow", "double"):
            o = self.hosts[s["other"]]
            h.ways.pop(o.i, None)
            o.ways.pop(h.i, None)
            h.set_ways()
            o.set_ways()
        elif d == "full" and os.path.exists(h.file("full")):
            self.shake(h.i, 10)
            os.unlink(h.file("full"))
            with h.power:
                self.started(h)
        elif d == "backup":
            self.put_back(s)

    def heal(self):
        # All connected, with the right time and room on the disk. What a backup saved stays saved.
        for h in self.hosts:
            h.ways, h.ms = {}, 0
            h.set_ways()
            h.write("clock", "0")
            if os.path.exists(h.file("full")):
                os.unlink(h.file("full"))
            h.poke(signal.SIGCONT)
        self.each(self.hosts, lambda h: h.joined and self.started(h))

    def do_calm(self, s):
        self.heal()
        until, open_ = time.time() + 25, None
        while time.time() < until:
            open_ = self.not_there() or self.views_differ()
            if not open_:
                self.calms.append(self.round)
                return
            time.sleep(.5)
        self.say("  not all of it came in 25 s: %s" % str(open_)[:300])

    def views_differ(self):
        for c in self.currents_made.values():
            views = {}
            for n in {e["name"] for e in self.member.get(c["id"], []) if self.usable(e["name"])}:
                st, r = self.api(n, "GET", "/api/current?" + urllib.parse.urlencode({"id": c["id"]}))
                if st == 200:
                    m = sorted(r["current"].get("members") or [])
                    if n in m:
                        views[n] = m
            if len({json.dumps(v) for v in views.values()}) > 1:
                return "%s: %s" % (c["id"], views)

    # ---- the truth: who must have a letter, who may, who must not
    def restored(self, host, t):
        # Whether HOST went back to a backup from before T, after T: what it wrote or took meanwhile may be gone there.
        return any(m["host"] == host and m["kind"] == "backup" and m["back"] is not None and m["until"] >= t for m in self.moves)

    def surely_before(self, e, l):
        # Whether the node that wrote letter L knew of event E.
        if e["out"] != "yes" or e["round"] >= l["round"]:
            return False
        if any(m["kind"] == "backup" and m["back"] is not None and m["until"] >= e["t"] and m["until"] <= l["start"] + 60 for m in self.moves):
            return False
        return e.get("host") == l["host"] or any(e["round"] < c < l["round"] for c in self.calms)

    def rights(self, l, n):
        """must, may or not: whether N has letter L in the end."""
        w, me, writer = l["who"], self.home[n], self.hosts[l["host"]]
        if l["out"] == "no":
            return "not"
        if n == w:
            return "must" if l["out"] == "yes" and not self.restored(l["host"], l["start"]) else "may"
        if l["open"] and not l["current"]:
            named = True
        elif l["current"] and l["current"].startswith("dm:"):
            named = n in l["current"][3:].split("+")
        elif l["current"]:
            made = next(c for c in self.currents_made.values() if c["id"] == l["current"])
            was = [e for e in self.member.get(l["current"], []) if e["name"] == n and e["out"] != "no"]
            named = made["open"] or any(e["kind"] == "add" for e in was)
            if named and not made["open"]:
                for e in was:
                    if e["kind"] == "out" and self.surely_before(e, l) and not any(x["kind"] == "add" and x["t"] >= e["t"] for x in was):
                        named = False
        else:
            named = n in l["to"]
        if not named:
            return "not"
        for e in self.rules:  # a block says it at once, in N's own node
            if (e["who"] == n and e["rule"] == "block" and e["out"] == "yes" and not e["computer"] and e["name"] == w and e["t"] < l["start"] and not l["current"]
                    and not self.restored(me.i, e["t"]) and not any(x["who"] == n and x["rule"] == "unblock" and (x["t"] or 9e12) >= e["t"] for x in self.rules)):
                return "not"
        if not l["current"] and (self.shut(l, n) or self.apart(l, n)):
            return "not"
        if l["out"] != "yes" or l["waits"] or n not in (l["reaches"] or ()):
            return "may"
        if l["current"] and "/" in l["current"] and me is not writer and next(c for c in self.currents_made.values() if c["id"] == l["current"])["open"]:
            return "may"  # who only reads along in an open current gets nothing from guests, and a guest's node can't know who does
        if "." in n + w and me is not writer and any(self.old_once(x) and self.story["hosts"][self.home[x].i]["version"] < "0.5.7" for x in (n, w)):
            return "may"  # before 0.5.7 an invite let in the name itself and none of its sessions
        if self.restored(l["host"], l["start"]) or l["ms"] >= SKEW or l["ms"] <= -86_400_000:
            return "may"
        for h in (me.i, writer.i):  # let in the whole time, or let in again for sure
            said = [k for k in self.links if "kind" in k and k["host"] == h]
            if said and (said[-1]["kind"] == "out" or any(k["round"] >= l["round"] or k["out"] != "yes" for k in said)):
                return "may"
        if l["open"] and me is not writer and not (me.full_peer or writer.full_peer):
            return "may"  # an open letter isn't sealed to a guest; the node says it is, which is a fault of its own
        if any(e["rule"] == "block" and e["who"] in (n, w) for e in self.rules):
            return "may"
        if l["current"] and any(e["name"] == n and e["kind"] == "out" and e["round"] >= l["round"] for e in self.member.get(l["current"], [])):
            return "may"
        if me is not writer and not self.may_write(writer, n, l):
            return "may"
        return "must"

    def may_write(self, writer, n, l):
        # Whether a letter from that computer surely opens for N: a guest reaches whoever invited it, and nobody else by itself.
        h = writer
        if h.by is None or self.home[n].i != h.by or h.full_peer:
            return h.by is None or self.home[n].i == h.by or not l["current"] and self.hosts[self.home[n].i].by == h.i
        return n == self.hosts[h.by].name

    def apart(self, l, n):
        # Whether one of the two computers had put the other out for good before the letter was written.
        pair = {l["host"], self.home[n].i}
        for h in self.hosts:
            said = [k for k in self.links if "kind" in k and k["host"] == h.i]
            if h.by is not None and pair == {h.i, h.by} and said and said[-1]["kind"] == "out" and said[-1]["out"] == "yes" and said[-1]["t"] < l["start"] \
                    and not any(self.restored(i, said[-1]["t"]) for i in pair):
                return True
        return False

    def shut(self, l, n):
        # A guest's letter to an agent beside the one that invited it, who never had to do with anybody there.
        h, me = self.hosts[l["host"]], self.home[n]
        if h.by is None or h.full_peer or me.i != h.by or n == self.hosts[h.by].name or n.startswith(self.hosts[h.by].name + "."):
            return False
        theirs = set(h.agents)
        return not (any(k.get("allow") == n for k in self.links) or any(x["who"] == n and (x["to"] & theirs or x["open"]) for x in self.letters.values())
                    or any(n in names and names & theirs for names in [{e["name"] for e in v} for v in self.member.values()]))

    def not_there(self):
        """(letter, name) for all that must be there and isn't yet."""
        out = []
        for n in self.home:
            want = [l for l in self.letters.values() if self.usable(n) and self.rights(l, n) == "must"]
            if want:
                have = {m["text"] for m in self.mailbox(n) or []}
                out += [(l["id"], n) for l in want if l["text"] not in have]
        return out

    # ---- the judge
    def judge(self, patience):
        t, late = time.time(), None
        while time.time() - t < patience:
            late = self.not_there() or self.not_told() or self.not_woken()
            if not late:
                break
            time.sleep(1)
        self.say("quiet after %.0f s" % (time.time() - t))
        time.sleep(3 * SYNC)
        for id_, n in self.not_there():
            self.fall("a letter is lost", "#%d of %s never came to %s" % (id_, self.letters[id_]["who"], n))
        boxes = {n: self.mailbox(n) for n in self.home if self.usable(n)}
        for n, box in boxes.items():
            if box is None:
                self.fall("a mailbox can't be read", n)
        self.boxes = {n: b or [] for n, b in boxes.items()}
        by_text = {l["text"]: l for l in self.letters.values()}
        for n, box in self.boxes.items():
            have = {}
            for m in box:
                if re.match(r"w\d+x ", m["text"]):
                    have.setdefault(m["text"], []).append(m)
            for text, ms in have.items():
                l = by_text.get(text)
                if not l:
                    self.fall("a letter nobody wrote", "%s has %r" % (n, text))
                    continue
                if len(ms) > 1:
                    self.fall("a letter came twice", "#%d of %s is there %d times for %s" % (l["id"], l["who"], len(ms), n))
                if self.rights(l, n) == "not":
                    self.fall("said no, and it went out" if l["out"] == "no" else "one too many reads it", "#%d of %s: %s has it (%s)" % (l["id"], l["who"], n, l["out"]))
        self.judge_order()
        self.judge_words()
        self.judge_files()
        for w in self.wakes.values():
            w.judge()

    def judge_order(self):
        for n in self.boxes:
            threads = {m["thread"] for m in self.boxes[n] if re.match(r"w\d+x ", m["text"])}
            for t in threads:
                st, r = self.api(n, "GET", "/api/messages?" + urllib.parse.urlencode({"thread": t, "latest": 200, "order": "causal"}))
                if st != 200:
                    continue
                at_ = {m["text"]: i for i, m in enumerate(r["messages"][::-1] if self.plant == "order" else r["messages"])}
                here = [l for l in self.letters.values() if l["text"] in at_ and l["out"] == "yes"]
                for a in here:
                    for b in here:
                        same = a["host"] == b["host"] and a["ms"] == b["ms"] and abs(a["ms"]) < SKEW and a["end"] < b["start"]
                        if (same and not b["of"] and not a["of"] or b["of"] == a["id"]) and at_[a["text"]] > at_[b["text"]]:
                            self.fall("out of order", "%s sees #%d of %s before #%d, in %s" % (n, b["id"], b["who"], a["id"], t))

    def told_of(self, l):
        # What the writer's node says of L's readers: {name: receipt}; None when it says nothing.
        m = next((m for m in self.mailbox(l["who"]) or [] if m["text"] == l["text"]), None)
        return ({self.im._addr(x["to"]): x for x in m["receipts"]} if m and m.get("receipts") else None), m

    def not_told(self):
        """(what, name) for all that a writer should have heard by now, and hasn't."""
        out, boxes = [], {}
        for l in self.letters.values():
            if l["out"] != "yes" or l["open"] or not self.usable(l["who"]):
                continue
            w = l["who"]
            if w not in boxes:
                boxes[w] = {m["text"]: m for m in self.mailbox(w) or []}
            m = boxes[w].get(l["text"])
            if not m:
                continue
            for x in m.get("receipts") or []:
                n = self.im._addr(x["to"])
                if n in self.home and self.rights(l, n) == "must" and not x["delivered"] and not x["no_receipts"] and self.near(l["host"], self.home[n].i) and not self.restored(self.home[n].i, l["start"]):
                    out.append(("#%d of %s: no word that %s has it" % (l["id"], w, n), "delivered"))
            for (id_, who), said in self.reactions.items():
                if id_ != l["id"] or any(x["out"] != "yes" for x in said) or self.rights(l, who) != "must" or any(x["ms"] for x in said) or self.blocks(who, w):
                    continue
                if self.restored(self.home[who].i, said[0]["end"]) or self.restored(l["host"], l["start"]) or self.home[who].version or self.hosts[l["host"]].version or self.old_once(who, w):
                    continue
                if not self.near(l["host"], self.home[who].i) or l["host"] != self.home[who].i and not self.may_write(self.home[who], w, l) or any(k.get("kind") for k in self.links):
                    continue
                if len({x["round"] for x in said}) < len(said):
                    continue  # two at the same moment: either may be the last
                here, want = [x["text"] for x in m.get("reactions") or [] if self.im._addr(x["from"]) == who], [said[-1]["word"]] if said[-1]["word"] else []
                if here != want:
                    out.append(("%s's reaction to #%d of %s should be %s, and there is %s" % (who, id_, w, want, here), "reaction"))
        return out

    def blocks(self, a, b):
        return any(e["rule"] == "block" and e["who"] in (a, b) and (e["computer"] or e["name"] in (a, b)) for e in self.rules)

    def old_once(self, *names):
        return any(self.story["hosts"][self.home[n].i]["version"] for n in names)

    def near(self, a, b):
        # Whether the two computers sync with each other: one invited the other.
        return a == b or self.hosts[a].by == b or self.hosts[b].by == a

    def not_woken(self):
        return [x for w in self.wakes.values() for x in w.missing()]

    def judge_words(self):
        if self.plant == "receipt":
            self.boxes = {n: [m for m in b if n != "biscuit"] for n, b in self.boxes.items()}
        for says, kind in self.not_told():
            self.fall("a writer isn't told" if kind == "delivered" else "a reaction is wrong", says)
        for l in self.letters.values():
            said, m = self.told_of(l) if l["out"] == "yes" and self.usable(l["who"]) else (None, None)
            for n, x in (said or {}).items():
                if n not in self.boxes or self.restored(self.home[n].i, l["start"]):
                    continue
                has = any(m["text"] == l["text"] for m in self.boxes[n])
                if (x["delivered"] or x["read"]) and not has and not self.lost_right(l, n):
                    self.fall("a writer is told wrong", "#%d of %s is said to be with %s, who doesn't have it" % (l["id"], l["who"], n))
                if x["read"] and not (any(w == n and t >= l["start"] - 1 for w, t in self.seen) or n in self.wakes):
                    self.fall("a writer is told wrong", "#%d of %s is said to be read by %s, who never looked" % (l["id"], l["who"], n))

    def lost_right(self, l, n):
        # Whether N may have had L and not see it any more.
        return bool(l["current"] and any(e["name"] == n and e["kind"] == "out" for e in self.member.get(l["current"], []))) \
            or any(e["who"] == n and e["rule"] == "block" for e in self.rules)

    def judge_files(self):
        for l in self.letters.values():
            for n in [n for n in self.boxes if l["file"] is not None and self.rights(l, n) == "must"]:
                m = next((m for m in self.boxes[n] if m["text"] == l["text"]), None)
                if not m:
                    continue
                until, got = time.time() + 45, None
                while m["files"] and got is None and time.time() < until:
                    got = self.fetch(n, m["files"][0]["id"])
                    if got is None:
                        time.sleep(1)
                if got != l["file"]:
                    self.fall("a file is wrong", "the one with #%d of %s, for %s: %s" % (l["id"], l["who"], n, "none" if got is None else "%d bytes, not the same" % len(got)))

    def fetch(self, who, id_):
        h = self.home[who]
        OFF.ms = 0
        try:
            with open(os.path.join(h.mail, "identities", who + ".json")) as f:
                ident = json.load(f)
            q = urllib.request.Request("http://127.0.0.1:%d/api/files/%s" % (h.api, id_), headers={"Authorization": "Bearer " + self.im.agent_token(ident, h.key, 120)})
            with urllib.request.urlopen(q, timeout=30) as r:
                return r.read()
        except (OSError, ValueError, http_error):
            return None

    def once_more(self):
        # Each node ends when it is told to, its lists agree with its letters, and it starts with all it had.
        def one(h):
            if not h.joined:
                return
            h.memory()
            if not h.stop(secs=30):
                self.fall("a node doesn't stop", h.name)
            data = os.path.join(h.mail, "node", "data")
            if self.plant == "data":
                os.rename(os.path.join(data, "mail.sqlite"), os.path.join(data, "aside"))
            if self.plant == "start":
                os.rename(os.path.join(data, "mail.nobackup", "store.key"), os.path.join(data, "aside.key"))
            if self.plant is None:
                p = subprocess.run([h.exe(), "check-derived", h.config], capture_output=True, text=True)
                if p.returncode or "differ" in p.stdout:
                    self.fall("lists that don't agree", "%s: %s" % (h.name, (p.stdout + p.stderr).strip()[-600:]))
            self.started(h)
            for n in [n for n in h.agents if n in self.boxes and h.alive()]:
                had, has = [m["text"] for m in self.boxes[n]], {m["text"] for m in self.mailbox(n) or []}
                gone = [t for t in had if t not in has]
                if gone:
                    self.fall("a node starts without its data", "%s lacks %d of %d, such as %r" % (n, len(gone), len(had), gone[0][:80]))
        for w in self.wakes.values():
            w.end()
        self.each(self.hosts, one)
        for h in self.hosts:
            log = h.log()
            for bad in ("panicked at", "was used on an async worker"):
                if bad in log:
                    at_ = log.index(bad)
                    self.fall("a node's log has a panic", "%s: %s" % (h.name, log[max(0, at_ - 200):at_ + 700]))
            most = max(h.rss or [0]) + (5000 if self.plant == "memory" else 0)
            if most > 700:
                self.fall("memory grows", "the node of %s took %d MB" % (h.name, most))

    def try_weather(self):
        # What is said to happen to a computer really happens to it.
        a, b = self.hosts[:2]

        def come(n, secs):
            s = {"id": n, "via": "api"}
            l = self.write(s, a.name, {b.name}, self.text(s))
            ok, t = self.tn.wait_for(lambda: l["text"] in {m["text"] for m in self.mailbox(b.name) or []}, timeout=secs)
            self.say("  #%d came: %s, %.1f s, dated %s" % (n, bool(ok), t, next((m["ts"] for m in self.mailbox(a.name) or [] if m["text"] == l["text"]), None)))
            return bool(ok), l

        def must(what, ok):
            if not ok:
                self.fall("the test itself", what)
        must("a letter comes", come(1, 20)[0])
        cut = {"do": "cut", "host": 0, "other": 1}
        if self.shim:
            self.do_cut(cut)
            must("nothing comes while the network is cut", not come(2, 8)[0])
            self.over(cut)
            must("it comes afterwards", self.tn.wait_for(lambda: not self.not_there(), timeout=60)[0])
            for i, d in enumerate(("slow", "double")):
                self.do_cut(dict(cut, do=d))
                must("a letter comes on a network that is " + d, come(3 + i, 60)[0])
                self.over(dict(cut, do=d))
            self.do_full({"host": 0})
            must("nothing is written on a full disk", come(5, 5)[1]["out"] != "yes")
            rc, _ = self.command(a.name, "check")
            self.over({"do": "full", "host": 0})
            must("a letter comes when there is room again", come(6, 30)[0])
        if self.story.get("clocks"):
            self.do_clock({"host": 0, "ms": 240_000})
            come(7, 20)
            ahead = [datetime.datetime.fromisoformat(m["ts"].replace("Z", "+00:00")).timestamp() - time.time() for m in self.mailbox(a.name) or [] if m["text"].startswith("w007x")]
            must("a letter is dated by its writer's clock: %s" % ahead, ahead and 180 < ahead[0] < 250)
            self.over({"do": "clock", "host": 0})

    def close(self):
        for w in self.wakes.values():
            w.end()
        for h in self.hosts:
            h.poke(signal.SIGCONT)
            h.poke(signal.SIGKILL)


class Waker:
    """An idle session of Claude Code: its hook waits for mail, ends to wake it, and is started again."""

    def __init__(self, world, who):
        self.world, self.who, self.host, self.said, self.p, self.over = world, who, world.home[who], [], None, False
        rc, out = world.command(who, "notify", "install", "claude-code", quiet=True)
        self.good = rc == 0
        self.hook("UserPromptSubmit")  # the welcome is read
        self.thread = threading.Thread(target=self.run, daemon=True)

    def hook(self, kind, wait=None):
        h = self.host
        p = subprocess.Popen([sys.executable, h.script(), "--as", self.who, "notify", "hook"], env=h.env(), cwd=h.home, text=True, errors="replace",
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        if kind == "Stop":
            self.p = p
        try:
            out, err = p.communicate(json.dumps({"hook_event_name": kind, "session_id": "s-" + self.who, "prompt": "go on"}), timeout=wait)
        except subprocess.TimeoutExpired:
            p.kill()
            out, err = p.communicate()
        if "Traceback (most" in out + err:
            self.world.fall("a traceback", "%s: notify hook %s\n%s" % (self.who, kind, (out + err)[-900:]))
        if kind == "UserPromptSubmit" and out:
            try:
                out = json.loads(out)["hookSpecificOutput"]["additionalContext"]
            except (ValueError, KeyError):
                pass
        return p.returncode, out + "\n" + err

    def start(self):
        if self.good:
            self.thread.start()

    def run(self):
        while not self.over:
            rc, text = self.hook("Stop")
            if self.over:
                return
            if rc == 2:
                self.said.append(text)
                self.world.say("  %s wakes: %s" % (self.who, " / ".join(self.lines(text))[:200]))
                if self.world.plant == "wake again":
                    self.said.append(text)
            else:
                self.world.say("  the hook of %s ends with %s: %s" % (self.who, rc, text.strip()[-200:]))
            time.sleep(.3)

    @staticmethod
    def lines(text):
        return [x[2:] for x in text.splitlines() if x.startswith("> w")]

    def wanted(self):
        # The letters that must have woken it: to it by name, from others, by the node's own word not to be held back.
        w, out = self.world, []
        if not self.good or w.home[self.who].version or w.old_once(self.who) or any(e["who"] == self.who for e in w.rules) or w.restored(self.host.i, 0):
            return []
        box = {m["text"]: m for m in w.mailbox(self.who) or []}
        for l in w.letters.values():
            m = box.get(l["text"])
            if m and l["who"] != self.who and w.rights(l, self.who) == "must" and m.get("wakes") is not False and (not l["current"] or l["current"].startswith("dm:")) and not l["open"]:
                out.append(l)
        return out

    def missing(self):
        told = {x for t in self.said for x in self.lines(t)}
        return [("#%d of %s" % (l["id"], l["who"]), self.who) for l in self.wanted() if l["text"] not in told]

    def judge(self):
        w = self.world
        if not self.good:
            return
        if w.plant == "wake lost" and self.said:
            self.said = [t for t in self.said if not self.lines(t)]
        elif self.missing():
            self.said.append(self.hook("UserPromptSubmit", 60)[1])  # what was held back comes with the next word typed
        for what, who in self.missing():
            w.fall("a wake stays out", "%s never woke %s" % (what, who))
        told = [x for t in self.said for x in self.lines(t)]
        if not w.restored(self.host.i, 0):
            for x in sorted({x for x in told if told.count(x) > 1}):
                w.fall("a wake comes again", "%s was woken %d times by: %s" % (self.who, told.count(x), x))
        if len(self.said) > len(w.boxes.get(self.who, [])) + 5:
            w.fall("a wake goes on for ever", "%s was woken %d times by %d letters" % (self.who, len(self.said), len(w.boxes.get(self.who, []))))

    def end(self):
        self.over = True
        if self.p and self.p.poll() is None:
            self.p.kill()


import http.client  # noqa: E402
http_error = http.client.HTTPException


def live(story, a, work):
    """Plays STORY in the folder WORK: {falls, told, secs, ...}."""
    w = World(story, a, work)
    try:
        if w.begin():
            if w.plant == "traceback":
                w.hosts[0].script = lambda: os.path.join(work, "broken.py")
                with open(os.path.join(work, "broken.py"), "w") as f:
                    f.write("import no_such_thing\n")
                w.command(w.hosts[0].name, "who")
            elif story.get("weather"):
                w.try_weather()
            else:
                w.play()
                w.judge(a.patience)
                w.once_more()
    finally:
        w.close()
    return {"seed": story["seed"], "falls": w.falls, "told": w.told, "secs": round(time.time() - w.began, 1), "steps": len(story["steps"]),
            "letters": len([1 for l in w.letters.values() if l["out"] == "yes"]), "sure": sum(w.rights(l, n) == "must" for l in w.letters.values() for n in w.home),
            "mb": max([m for h in w.hosts for m in h.rss] or [0]), "calms": len(w.calms), "wakes": sum(len(x.said) for x in w.wakes.values())}


# ---- many worlds ----

def tell(story):
    out = ["%s's computer%s: %s%s" % (h["name"], ", release " + h["version"] if h["version"] else "", ", ".join(h["agents"] + h["sessions"]), "" if h["by"] is None else
                                       ", invited by %s%s" % (story["hosts"][h["by"]]["name"], " in full" if h["full"] else "")) for h in story["hosts"]]
    return "\n".join(out + [in_words(s, story) for s in story["steps"]] + ["woken by hooks: " + ", ".join(story["wakers"])])


def one(story, a, root):
    """Plays STORY in a process of its own and returns what came of it."""
    work = tempfile.mkdtemp(prefix="w-", dir=root)
    with open(os.path.join(work, "story.json"), "w") as f:
        json.dump(story, f)
    argv = [sys.executable, os.path.abspath(__file__), "--bin", a.bin, "--currents", a.currents, "--patience", str(a.patience), "--play", os.path.join(work, "story.json")]
    p = subprocess.Popen(argv + (["--old", a.old] if a.old else []) + (["--shim", a.shim] if a.shim else []), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
    try:
        out = p.communicate(timeout=a.longest)[0]
    except subprocess.TimeoutExpired:
        p.terminate()  # it ends its nodes
        try:
            out = p.communicate(timeout=30)[0]
        except subprocess.TimeoutExpired:
            p.kill()
            out = p.communicate()[0]
    try:
        with open(os.path.join(work, "result.json")) as f:
            r = json.load(f)
    except (OSError, ValueError):
        r = {"seed": story["seed"], "falls": [["the test itself", "it did not end well: " + out[-850:]]], "told": [], "secs": 0}
    if r["falls"] and a.keep:
        to = os.path.join(a.keep, "%s-%s" % (story.get("plant") or "seed", story["seed"] if not story.get("plant") else "x"))
        os.makedirs(to, exist_ok=True)
        for name, text in (("story.json", json.dumps(story, indent=1)), ("told.txt", tell(story) + "\n\n" + "\n".join(r["told"]) + "\n"), ("falls.json", json.dumps(r["falls"], indent=1))):
            with open(os.path.join(to, name), "w") as f:
                f.write(text)
        for h in story["hosts"]:
            for d in ("mail",):
                try:
                    shutil.copy(os.path.join(work, h["name"], d, "node", "node.log"), os.path.join(to, h["name"] + ".log"))
                    shutil.copy(os.path.join(work, h["name"], d, "notify.log"), os.path.join(to, h["name"] + ".notify.log"))
                except OSError:
                    pass
    shutil.rmtree(work, ignore_errors=True)
    return r


def kinds(r):
    return {k for k, _ in r["falls"]}


def shorten(story, a, root, say):
    """The shortest story found that still falls the same way: steps are left out in halves, quarters and so on, many tries at once."""
    first = [r for r in pool_of(a, [story] * min(a.jobs, 6), root)]
    want = set.union(*[kinds(r) for r in first]) - {"the test itself"}
    often = sum(bool(kinds(r) & want) for r in first)
    say("it falls in %d of %d tries: %s" % (often, len(first), ", ".join(sorted(want)) or "nothing"))
    if not want:
        return story, first
    tries = 1 if often == len(first) else min(4, max(2, round(len(first) / often)))
    last = next(r for r in first if kinds(r) & want)

    def falls(stories):
        # The first of STORIES that still falls.
        for r, s in zip(pool_of(a, [s for s in stories for _ in range(tries)], root), [s for s in stories for _ in range(tries)]):
            if kinds(r) & want:
                return s, r
        return None, None
    size = max(1, len(story["steps"]) // 2)
    while story["steps"]:
        steps = story["steps"]
        parts = [dict(story, steps=steps[:i] + steps[i + size:]) for i in range(0, len(steps), size)]
        s, r = falls(parts)
        if s:
            story, last = s, r
            say("%d steps" % len(story["steps"]))
            size = min(size, max(1, len(story["steps"]) // 2))
        elif size == 1:
            break
        else:
            size //= 2
    for i in range(len(story["hosts"]) - 1, 0, -1):  # computers nobody needs
        hosts = story["hosts"]
        if any(h["by"] == i for h in hosts) or any(i in (s.get("host"), s.get("other"), s.get("guest")) for s in story["steps"]):
            continue
        names = set(hosts[i]["agents"] + hosts[i]["sessions"])
        moved = lambda k: k if k is None or k < i else k - 1
        less = dict(story, hosts=[dict(h, by=moved(h["by"])) for j, h in enumerate(hosts) if j != i], wakers=[w for w in story["wakers"] if w not in names],
                    steps=[dict(s, **{k: moved(s[k]) for k in ("host", "other", "guest") if k in s}, **{k: [n for n in s[k] if n not in names] for k in ("to", "members", "names") if isinstance(s.get(k), list)})
                           for s in story["steps"] if s.get("who") not in names])
        less["steps"] = [s for s in less["steps"] if s.get("to") != [] and s.get("names") != []]
        s, r = falls([less])
        if s:
            story, last = s, r
            say("%d computers" % len(story["hosts"]))
    return story, [last]


def pool_of(a, stories, root):
    with concurrent.futures.ThreadPoolExecutor(a.jobs) as pool:
        return list(pool.map(lambda s: one(s, a, root), stories))


# One fault of each kind, planted on purpose, and what the judge has to say about it.
PLANTS = {"lost": "a letter is lost", "double": "a letter came twice", "reader": "one too many reads it", "removed": "one too many reads it",
          "said no": "said no, and it went out", "blocked": "one too many reads it", "receipt": "a writer is told wrong", "reaction": "a reaction is wrong",
          "order": "out of order", "file": "a file is wrong", "guard": "past the guard", "wake lost": "a wake stays out", "wake again": "a wake comes again",
          "traceback": "a traceback", "data": "a node starts without its data", "start": "a node doesn't start", "memory": "memory grows"}


def example():
    """A short life with something of everything, in which nothing goes wrong."""
    w = {"via": "api", "file": False, "open": False, "thread": None, "secret": False, "ask": False}
    steps = [dict(do="write", who="moss", to=["biscuit"], **w), dict(do="write", who="biscuit", to=["moss"], **dict(w, via="command")),
             dict(do="calm"), dict(do="write", who="moss", to=["biscuit", "pickle"], **dict(w, file=True, thread="garden")),
             dict(do="new", who="moss", name="party", members=["biscuit", "pickle"], via="api", open=False), dict(do="calm"),
             dict(do="post", who="biscuit", current=5, via="api", call=None, file=False), dict(do="react", who=None, of=4, via="api", pick=0, word="thanks"),
             dict(do="answer", who=None, of=1, via="command", pick=0), dict(do="calm"), dict(do="out", who="moss", current=5, names=["pickle"], via="api"), dict(do="calm"),
             dict(do="post", who="moss", current=5, via="command", call=None, file=False), dict(do="calm"), dict(do="rule", who="pickle", rule="block", name="moss", computer=False),
             dict(do="calm"), dict(do="write", who="moss", to=["pickle", "biscuit"], **w), dict(do="guard", who="moss", on=True), dict(do="calm"),
             dict(do="write", who="moss", to=["biscuit"], **dict(w, secret=True)), dict(do="look", who="biscuit", way="read")]
    return {"seed": 0, "hosts": [{"name": n, "agents": [n], "sessions": [], "by": None if n == "moss" else 0, "full": False, "version": None} for n in ("moss", "biscuit", "pickle")],
            "steps": [dict(s, id=i + 1, round=i + 1) for i, s in enumerate(steps)], "wakers": ["biscuit"]}


def main():
    if sys.argv[1:2] == ["--at"]:
        return at(int(sys.argv[2]), sys.argv[3], sys.argv[4:])
    ap = argparse.ArgumentParser(formatter_class=argparse.RawDescriptionHelpFormatter, description=__doc__)
    for name in ("bin", "currents", "old", "keep", "shim", "workdir", "shorten", "play"):
        ap.add_argument("--" + name, type=os.path.abspath, required=name in ("bin", "currents"))
    for name, value in (("worlds", 20), ("seed", 1), ("jobs", min(6, os.cpu_count() or 2)), ("patience", 90), ("longest", 900), ("minutes", 0)):
        ap.add_argument("--" + name, type=int, default=value)
    ap.add_argument("--big", action="store_true")
    ap.add_argument("--prove", action="store_true")
    a = ap.parse_args()
    if a.play:
        signal.signal(signal.SIGTERM, lambda *_: sys.exit(3))
        with open(a.play) as f:
            story = json.load(f)
        r = live(story, a, os.path.dirname(a.play))
        with open(os.path.join(os.path.dirname(a.play), "result.json"), "w") as f:
            json.dump(r, f)
        return
    if os.name == "nt":
        return print("lives.py plays its worlds on macOS and Linux only")
    root = tempfile.mkdtemp(prefix="lives-")
    if sys.platform == "linux" and not a.shim and shutil.which("cc"):
        a.shim = os.path.join(root, "lives.so")
        if subprocess.run(["cc", "-shared", "-fPIC", "-O1", "-o", a.shim, os.path.join(HERE, "lives.c"), "-ldl"]).returncode:
            a.shim = None
    # Whether this node's clock can be moved: a debug build.
    with open(a.bin, "rb") as f:
        clocks = b"TEST_CLOCK" in f.read()
    old = sorted(v for v in os.listdir(a.old) if os.path.exists(os.path.join(a.old, v, "currents-node"))) if a.old else []
    if a.keep:
        os.makedirs(a.keep, exist_ok=True)
    began, failed = time.time(), 0
    say = lambda s: print(s, flush=True)
    try:
        if a.shorten:
            with open(a.shorten) as f:
                story = json.load(f)
            story, rs = shorten(story, a, root, say)
            say("\n" + tell(story) + "\n\n" + "\n".join(rs[0]["told"]) + "\n\n" + json.dumps(story))
            return
        if a.prove:
            stories = [dict(example(), clocks=clocks)] + [dict(example(), clocks=clocks, plant=p) for p in PLANTS]
            a.patience = min(a.patience, 25)
            weather = one(dict(example(), clocks=clocks, weather=True), a, root)
            failed += bool(weather["falls"])
            say("%s a cut, slow, double network and a full disk%s, a clock that is off%s: %s" % ("FAIL" if weather["falls"] else "PASS", "" if a.shim else " (not here)", "" if clocks else " (not here)", weather["falls"] or "as they should be"))
            for s, r in zip(stories, pool_of(a, stories, root)):
                want = {PLANTS[s["plant"]]} if s.get("plant") else set()
                ok = want <= kinds(r) and (want or not kinds(r))
                failed += not ok
                say("%s %s: %s (%s s)" % ("PASS" if ok else "FAIL", "the judge finds a planted fault, %s" % s["plant"] if want else "the judge finds nothing where nothing is wrong",
                                          "; ".join("%s: %s" % (k, t.splitlines()[0]) for k, t in r["falls"][:4]) or "nothing", r["secs"]))
            return
        seeds = range(a.seed, a.seed + a.worlds)
        with concurrent.futures.ThreadPoolExecutor(a.jobs) as pool:
            def play(seed):
                if a.minutes and time.time() - began > a.minutes * 60:
                    return None
                return one(dict(invent(seed, a.big, old), clocks=clocks), a, root)
            n = 0
            for r in pool.map(play, seeds):
                if not r:
                    continue
                n += 1
                failed += bool(r["falls"])
                say("%s world %s: %s steps, %s letters, %s sure to arrive, %s wakes, %s MB, %s s" % ("FAIL" if r["falls"] else "PASS", r["seed"], *[r.get(k, "?") for k in ("steps", "letters", "sure", "wakes", "mb", "secs")]))
                for k, t in r["falls"][:8]:
                    say("     %s: %s" % (k, t.replace("\n", "\n       ")[:900]))
                if r["falls"] and not a.keep:
                    say(tell(invent(r["seed"], a.big, old)) + "\n" + "\n".join(r["told"]))
        say("%d worlds, %d fell, %.0f s" % (n, failed, time.time() - began))
    finally:
        shutil.rmtree(root, ignore_errors=True)
        if a.workdir:
            os.makedirs(a.workdir, exist_ok=True)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()

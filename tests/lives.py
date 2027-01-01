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
import suite_end
import argparse
import concurrent.futures
import datetime
import json
import math
import os
import random
import re
import shlex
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

def talk(r, everybody, who, to, midst=True):
    """A live connection, as a step: who opens it to whom, what flows, and what happens in the middle of it."""
    way = r.choice(("to", "to", "from", "with", "with", "hold", "again"))
    what = r.choice((None, "kill a", "kill b", "sleep a", "sleep b", "node a", "node b", "node down b", "cut", "long cut", "close a", "close b", "block", "put out")) if midst else None
    if way == "again" and what in ("kill a", "kill b", "block", "put out", "close a", "close b"):
        what = r.choice(("node a", "node b", "long cut"))
    if way == "hold" and what in ("kill a", "kill b"):
        what = r.choice((None, "node a", "node b"))
    strangers = [n for n in everybody if n not in (who, to)]
    return dict(do="live", who=who, to=to, way=way, flow="paced" if what in ("block", "put out") else r.choice(("paced", "burst", "burst")), size=r.choice((1, 3000, 40_000)),
                midst=what, after=r.choice((.1, .7, 2)), long=r.random() < .3, stranger=r.choice(strangers) if strangers and r.random() < .5 else None, twice=r.random() < .3)


def invent_live(seed, old=()):
    """A world of live connections: several at once, with a letter now and then."""
    r = random.Random(seed)
    n = r.randint(2, 4)
    names = r.sample(NAMES, len(NAMES))
    hosts = [{"name": names[2 * i], "agents": names[2 * i:2 * i + r.choice((1, 2))], "sessions": [], "by": None if i == 0 else 0, "full": i > 0 and r.random() < .6,
              "version": r.choice(old) if old and r.random() < .3 else None} for i in range(n)]
    everybody, steps = [a for h in hosts for a in h["agents"]], []
    pairs = [(a, b) for i, h in enumerate(hosts) for j, o in enumerate(hosts) if j != i for a in h["agents"] for b in o["agents"]
             if (h["full"] or i == 0 or b == hosts[0]["name"]) and (o["full"] or j == 0 or a == hosts[0]["name"])] + [(h["agents"][0], h["agents"][1]) for h in hosts if len(h["agents"]) > 1]
    rounds = r.randint(3, 5)
    for now in range(1, rounds + 1):
        for _ in range(r.randint(1, 3)):
            who, to = r.choice(pairs)
            t = talk(r, everybody, who, to)
            while t["midst"] in ("block", "put out") and now < rounds:  # nothing comes after these
                t = talk(r, everybody, who, to)
            steps.append(dict(t, round=now))
        if r.random() < .4:
            who, to = r.choice(pairs)
            steps.append(dict(do="write", who=who, to=[to], via="api", file=False, open=False, thread=None, secret=False, ask=False, round=now))
    return {"seed": seed, "hosts": hosts, "steps": [dict(s, id=i + 1) for i, s in enumerate(steps)], "wakers": []}


def invent_circle(seed):
    """A world of currents whose members come and go, by the hands of people whose clocks are up to ten minutes apart."""
    r = random.Random(seed)
    n = r.randint(3, 5)
    names = r.sample(NAMES, len(NAMES))
    hosts = [{"name": names[2 * i], "agents": names[2 * i:2 * i + r.choice((1, 1, 2))], "sessions": [], "by": None if i == 0 else 0, "full": i > 0 and r.random() < .8, "version": None} for i in range(n)]
    everybody, steps = [a for h in hosts for a in h["agents"]], []

    def step(do, **more):
        steps.append({"id": len(steps) + 1, "round": now, "do": do, **more})
        return steps[-1]["id"]
    now = 1
    made = []
    for k in range(r.choice((1, 1, 2))):
        who = r.choice(everybody)
        rest = [a for a in everybody if a != who]
        made.append((step("new", who=who, name="circle%d" % k, members=r.sample(rest, r.randint(1, len(rest))), via="api", open=False), who))
    for i in range(n):
        step("clock", host=i, last=None, ms=r.randint(-290_000, 290_000))
    now = 2
    step("calm")
    for now in range(3, r.randint(9, 16)):
        if r.random() < .25 and steps[-1]["do"] != "calm":
            step("calm")
            continue
        for _ in range(r.randint(1, 4)):
            which, creator = r.choice(made)
            do, who, name = r.choice(("out", "out", "add", "add", "add", "leave", "post", "accept")), r.choice(everybody), r.choice(everybody)
            if do == "out":
                step(do, who=creator, current=which, names=[r.choice([a for a in everybody if a != creator])], via=r.choice(("api", "command")))
            elif do == "add":
                step(do, who=r.choice((creator, who)), current=which, names=[name], via=r.choice(("api", "command")))
            elif do == "post":
                step(do, who=who, current=which, via="api", call=None, file=False)
            elif do == "leave" and who != creator or do == "accept":
                step(do, who=who, current=which, via="api")
        what, h = r.choice((None, "cut", "cut", "cut", "stop", "kill", "clock")), r.randrange(n)
        if what == "cut":
            step(what, host=h, other=r.choice([i for i in range(n) if i != h]), last=r.randint(1, 4))
        elif what == "clock":
            step(what, host=h, last=None, ms=r.randint(-290_000, 290_000))
        elif what:
            step(what, host=h, last=r.randint(0, 2), after=r.random())
    return {"seed": seed, "hosts": hosts, "steps": steps, "wakers": [], "circle": True}


def world(seed, kind, big, old):
    if kind == "all":
        kind = ("life", "life", "circle", "life", "live")[seed % 5]
    return invent_live(seed, old) if kind == "live" else invent_circle(seed) if kind == "circle" else invent(seed, big, old)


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
                           [30, 12, 8, 6 if currents else 14, 16, 5, 5, 2, 3, 16, 6, 2, 2, 2, 9, 1.5, 3, 2])[0]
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
                step(**talk(r, everybody, who, others(who, 1)[0], midst=r.random() < .3))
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
    say = {"next key": lambda: "%s gets one more new key" % s["who"], "held": lambda: "what of the current lies on each computer", "ask": lambda: "%s: %s" % (s["who"], " ".join(s["words"])), "hello": lambda: "%s writes %s a private letter" % (s["who"], s["name"]), "asked": lambda: "%s is refused, and the refusal names what %s has to run" % (s["who"], s["other"]), "ran": lambda: "%s runs what the refusal named" % s["other"], "mark": lambda: "the days are over", "older": lambda: "%s sends by the client of %s" % (s["who"], s["version"]), "notices": lambda: "what %s was told, and what lies where" % s["who"], "word": lambda: "%s sends, and again with the word of the refusal" % s["who"], "sealed": lambda: "whether %s's letters go to %s" % (s["who"], s["to"]), "come": lambda: "%s joins the network now" % s["who"], "wait": lambda: "nothing for %d s" % s["secs"], "show": lambda: "%s looks what is to be done again" % s["who"], "build": lambda: "%s builds a new key" % s["who"],
           "stand": lambda: "the new key of %s is signed by its rotation key, and stands" % s["who"], "rotate": lambda: "%s gets a new key" % s["who"], "write": lambda: "%s writes to %s%s%s%s" % (s["who"], ", ".join(s["to"]), " openly" if s["open"] else "", " with a file" if s["file"] else "",
                                                       " in the thread " + s["thread"] if s["thread"] else ""),
           "answer": lambda: "%s answers %s" % (s["who"] or "a reader", of), "react": lambda: "a reader reacts to %s: %s" % (of, s["word"] or "takes it back"),
           "new": lambda: "%s makes the %s current %s with %s" % (s["who"], "open" if s["open"] else "private", s["name"], ", ".join(s["members"])),
           "post": lambda: "%s posts in %s%s%s" % (s["who"], of, ", calling " + s["call"] if s["call"] else "", " with a file" if s["file"] else ""),
           "add": lambda: "%s adds %s to %s" % (s["who"], ", ".join(s["names"]), of), "out": lambda: "%s takes %s out of %s" % (s["who"], ", ".join(s["names"]), of),
           "leave": lambda: "%s leaves %s" % (s["who"], of), "accept": lambda: "%s accepts %s" % (s["who"], of), "never": lambda: "%s sets %s to %s" % (s["who"], of, s["mode"]),
           "look": lambda: "%s runs: %s" % (s["who"], " ".join(LOOKS[s["way"]])), "rule": lambda: "%s: %s %s%s" % (s["who"], s["rule"], "--computer " if s["computer"] else "", s["name"]),
           "guard": lambda: "%s %s a guard" % (s["who"], "sets" if s["on"] else "ends"), "receipts": lambda: "%s turns read receipts %s" % (s["who"], "on" if s["on"] else "off"),
           "live": lambda: "%s opens %s a live connection (%s), %s%s%s%s%s" % (s["who"], s["to"], s["way"], s["flow"], " of %d kB" % (s["size"] // 10) if s["flow"] == "burst" else ", long" if s["long"] else "",
                                                     "; %s tries to join" % s["stranger"] if s["stranger"] else "", "; joined twice at once" if s["twice"] else "", "; in the middle: " + s["midst"] if s["midst"] else ""), "put out": lambda: "%s is put out by whoever invited it" % host(s["guest"]),
           "invite": lambda: "%s is invited again" % host(s["guest"]), "allow": lambda: "%s may write to %s" % (host(s["guest"]), s["to"]),
           "meet": lambda: "%s invites %s, whose computer is in the network already" % (s["who"], s["name"]),
           "cut": lambda: "nothing gets from %s to %s or back%s" % (host(s["host"]), host(s["other"]), last), "slow": lambda: "between %s and %s a third is lost%s" % (host(s["host"]), host(s["other"]), last),
           "double": lambda: "between %s and %s everything comes twice%s" % (host(s["host"]), host(s["other"]), last), "calm": lambda: "all is well for a while, and everything arrives",
           "members": lambda: "who is in #%d, for %s" % (s["current"], ", ".join(s["names"])),
           "time": lambda: "%d s go by for all" % (s["ms"] // 1000), "known": lambda: "%s looks whether #%d is known there, for %d s" % (s["who"], s["current"], s["secs"]),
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
        self.power, self.pid, self.proc, self.ways, self.key = threading.RLock(), 0, None, {}, None
        self.ms = self.skew = 0  # how far its clock is from this computer's, and from the right time in the story
        self.began, self.rss, self.joined, self.off = None, [], i == 0, set()
        for d in (self.home, os.path.join(self.dir, "bin"), os.path.join(self.dir, "claude")):
            os.makedirs(d)
        self.wrap()

    def wrap(self):
        # The program the client starts as this computer's node: it sets the test's options in a new config first.
        real = self.world.bin if self.version is None else os.path.join(self.world.old, self.version, "currents-node")
        env = {"CURRENTS_TEST_CLOCK": self.file("clock"), "ISLANDMAIL_TEST_CLOCK": self.file("clock"), "RUST_LOG": "currents_node=info,currents_node::net=debug,iroh=warn,iroh_gossip=warn", "RUST_BACKTRACE": "1", **self.weather(),
               **({"LIVES_CLOCK": self.file("clock")} if self.version else {})}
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

    def set_clock(self, skew=None):
        self.skew = self.skew if skew is None else skew
        self.ms = self.world.drift + self.skew
        self.write("clock", str(self.ms))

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
            # A process is given out as ended while its last threads still hold the store.
            return self.world.im.store_free(self.config, 15) and ended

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
        self.lock, self.told, self.falls, self.slow = threading.Lock(), [], [], []
        self.hosts = [Host(self, i, d) for i, d in enumerate(story["hosts"])]
        self.home = {n: h for h in self.hosts for n in h.agents}
        self.letters, self.currents_made, self.member, self.rules, self.moves = {}, {}, {}, [], []
        self.keys = {}
        self.reactions, self.seen, self.calms, self.guards, self.quiet, self.links = {}, [], [], [], [], []
        self.round, self.plant, self.wakes, self.shaken = 0, story.get("plant"), {}, []
        self.began, self.missing_agents = time.time(), set()
        self.drift, self.circle, self.talks, self.net_lock = 0, bool(story.get("circle")), [], threading.Lock()
        self.astray = self.circle and bool(story.get("clocks"))  # a circle whose clocks go apart; without the test clock all are right, and it is judged the same

    def say(self, line):
        with self.lock:
            self.told.append("%6.1f %s" % (time.time() - self.began, line))

    def fall(self, kind, says):
        with self.lock:
            if (kind, says) not in self.falls:
                self.falls.append((kind, says))
                self.told.append("%6.1f FALLS: %s: %s" % (time.time() - self.began, kind, says))

    # ---- asking a node, by its API or with the command
    def command(self, who, *args, stdin=None, timeout=100, host=None, quiet=False, script=None):
        h = host or self.home[who]
        argv = [script or h.script(), *(["--take"] if who in self.story["wakers"] else []), *(["--as", who] if who else []), *args]  # a session has the name, and keeps it
        if h.ms:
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
        OFF.ms = h.ms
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
        if self.story.get("shut"):
            hub.write("clock", "240000")
        if not self.set_up(hub, "start", hub.name, "--no-relay"):
            return False
        here = [h for i, h in enumerate(self.hosts) if not self.story["hosts"][i].get("late")]
        for h in here[1:]:
            if not self.join(h):
                return False
        for h in here:  # so that each is this process's own child, with the options from the start
            h.up()
        self.each(here, self.get_names)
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
            return None if rc else False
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
                if s.get("last") is not None and s["do"] != "live":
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
        l = {"id": s["id"], "who": who, "to": set(to), "text": text, "host": h.i, "round": self.round, "start": time.time(), "ms": h.skew, "out": "unknown",
             "reaches": None, "env": None, "current": None, "open": False, "file": None, "thread": None, "of": None, "waits": False, **more}
        self.letters[s["id"]] = l
        return l

    def sent(self, l, status, r):
        # What the writer was told, of the API.
        l["end"] = time.time()
        if status in (200, 201):
            l.update(out="yes", env=r["message"]["env"], reaches={self.im._addr(n) for n in r.get("reaches") or []}, waits=bool(r.get("not_let_in") or r.get("no_way")))
            l["thread"] = r["message"]["thread"]
            l["besides"] = json.dumps({k: v for k, v in r.items() if k not in ("message", "reaches", "sealed", "repeated")})  # such as who can't have it yet
        elif status == 0 or status and (status < 500 or status == 503):
            l["out"] = "no"
        self.say("  #%d: %s %s" % (l["id"], l["out"], "%s %s" % (status, json.dumps(r)[:1500]) if status not in (200, 201) else "reaches " + ", ".join(sorted(l["reaches"])) + (" (waits)" if l["waits"] else "")))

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
        OFF.ms = h.ms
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
        self.reactions.setdefault((l["id"], who), []).append({"word": s["word"], "out": ok, "round": self.round, "end": time.time(), "ms": self.home[who].skew})

    # currents
    def event(self, current, kind, names, out, by):
        for n in names:
            self.member.setdefault(current, []).append({"kind": kind, "name": n, "out": out, "round": self.round, "host": self.home[by].i, "by": by, "t": time.time()})

    def op(self, s, who, op, **body):
        st, r = self.api(who, "POST", "/api/current-ops", dict(op=op, **body), timeout=60)
        self.say("  %s %s: %s %s" % (who, op, st, json.dumps(r)[:200]))
        s["said"] = json.dumps(r)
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
            ok, s["said"] = "yes" if rc == 0 else "unknown", out
        else:
            ok = self.op(s, who, op, current=c["id"], members=names)
        for e in mine:
            e.update(out=ok, t=time.time(), said="" if self.plant == "adder" else s.get("said", ""))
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
        if self.usable(s["who"]) and self.usable(s["to"]):
            self.talks.append(Talk(self, s))
            self.talks[-1].play()

    def judge_live(self):
        # When all is over nothing of a live connection is left, and nobody else ever had a line of it.
        if self.plant == "live left":
            who = self.hosts[0].name
            End(self, who, "open", "left", "--with", next(n for n in self.home if n != who)).says("is open", OPENS_IN)
        for n in [n for n in self.home if self.usable(n)] if self.talks else []:
            rows = lambda: (self.api(n, "GET", "/api/live")[1].get("connections"))  # noqa: E731,B023
            ok, _ = self.tn.wait_for(lambda: not rows(), timeout=15)  # noqa: B023
            if not ok:
                self.fall("a live connection stays", "%s: %s" % (n, json.dumps(rows())[:400]))
            if any(re.search(r"\blv\d+[ab] ", m["text"]) for m in self.boxes.get(n) or []):
                self.fall("live words elsewhere", "in the mailbox of %s" % n)
        for h in self.hosts if self.talks else []:
            for folder, _, files in os.walk(h.mail):
                for f in files:
                    try:
                        with open(os.path.join(folder, f), "rb") as x:
                            if re.search(rb"\blv\d+[ab] \d+ ", x.read()):
                                self.fall("live words elsewhere", "%s's computer has some in %s" % (h.name, f))
                    except OSError:
                        pass

    # who lets whom in
    def link(self, h, kind, out):
        self.links.append({"host": h.i, "by": h.by, "kind": kind, "out": out, "round": self.round, "from": time.time(), "t": math.inf})

    def last_link(self, host):
        """(the last invite or removal of that computer, whether it began after all others had ended). Two that ran at the same
        moment may have been taken in either order. An invite that was refused did nothing and doesn't count."""
        said = [k for k in self.links if "kind" in k and k["host"] == host and k["out"] != "no"]
        last = max(said, key=lambda k: k["t"], default=None)
        return last, all(k is last or k["t"] <= last["from"] for k in said)

    def do_put_out(self, s):
        h = self.hosts[s["guest"]]
        self.link(h, "out", "unknown")
        mine = self.links[-1]
        rc, _ = self.command(self.hosts[h.by].name, "remove", h.name)
        mine.update(out="yes" if rc == 0 else "unknown", t=math.inf if rc is None else time.time())
        if self.plant == "put out" and rc == 0:
            self.join(h)
        for c in self.currents_made.values():
            self.event(c["id"], "out", h.agents, "unknown", self.hosts[h.by].name)

    def do_invite(self, s):
        h = self.hosts[s["guest"]]
        self.link(h, "in", "unknown")
        mine = self.links[-1]
        ok = self.join(h)
        mine.update(out="yes" if ok else "no" if ok is None else "unknown", t=time.time())
        if not ok:
            self.say("  it did not join" if ok is False else "  the invite was refused")

    def do_meet(self, s):
        # The step that is offered: WHO invites NAME, whose computer is in the network already, and NAME joins with that.
        h, by = self.home[s["name"]], self.home[s["who"]]
        self.links.append({"meet": s["name"], "host": h.i, "by": by.i, "out": "unknown", "round": self.round, "t": time.time()})
        mine = self.links[-1]
        rc, out = self.command(s["who"], "invite", "--name", s["name"], *(["--full"] if s.get("full") else []))
        word = next((w for line in out.splitlines() for w in line.split() if w.startswith("im1")), "")
        ok = rc == 0 and word and self.set_up(h, "join", word)
        mine.update(out="yes" if ok else "unknown", t=time.time())
        if not ok:
            self.fall("the step that is offered doesn't work", "currents invite --name %s by %s: %s" % (s["name"], s["who"], out[-300:]))

    def do_allow(self, s):
        h = self.hosts[s["guest"]]
        self.links.append({"allow": s["to"], "host": h.i})
        self.command(self.hosts[h.by].name, "allow", h.name, "--to", s["to"])

    def do_rotate(self, s):
        # A new key for this agent: its log is begun, and then goes on to the next key.
        self.note_keys()
        h, next_ = self.home[s["who"]], [self.home[s["who"]].file("next-%d-%d" % (s["id"], i)) for i in range(2)]
        h.last_next = next_[1]
        for words in (("incept", "--next-out", next_[0], "--no-witnesses", "--bin", h.exe()), ("rotate", "--rotation-key", next_[0], "--next-out", next_[1], "--no-witnesses", "--bin", h.exe())):
            rc, out = self.command(s["who"], "identity", *words)
            if rc != 0:
                self.fall("the test itself", "identity %s of %s: %s" % (words[0], s["who"], out[-400:]))

    def do_come(self, s):
        # A computer that joins only now.
        h = self.home[s["who"]]
        ok = self.join(h)
        h.up()
        self.get_names(h)
        self.say("  COME %s: %s" % (s["who"], ok))

    def do_next_key(self, s):
        # One more ordinary rotation, after do_rotate.
        self.note_keys()
        h = self.home[s["who"]]
        new = h.file("next-%d" % s["id"])
        rc, out = self.command(s["who"], "identity", "rotate", "--rotation-key", h.last_next, "--next-out", new, "--no-witnesses", "--bin", h.exe())
        h.last_next = new
        if rc != 0:
            self.fall("the test itself", "the second rotation of %s: %s" % (s["who"], out[-400:]))

    def do_held(self, s):
        # Of all that the maker's computer has of the current: what lies here, open or sealed, and what the log says of it.
        c = self.currents_made[s["current"]]
        maker = self.home[c["who"]]
        ids = self.store(maker, "SELECT env_id, kind FROM messages WHERE thread = '%s' ORDER BY ts" % c["id"])
        for h in self.hosts:
            if not h.joined:
                continue
            log, here = h.log(), []
            self.say("  KEL #%d %s: bound %s, objects %s, revocations %s" % (s["id"], h.name, self.store(h, "SELECT lname FROM kel_bind"),
                     self.store(h, "SELECT sn, kind FROM kel_objects ORDER BY aid, sn"), self.store(h, "SELECT count(*) FROM revocations")))
            for line in sorted({re.sub(r"^\S+ ", "", l)[:330] for l in log.splitlines() if "refused a key event log object" in l or "refused a certificate, revocation" in l})[:4]:
                self.say("  KEL #%d %s says: %s" % (s["id"], h.name, line))
            for i, kind in ids:
                row = self.store(h, "SELECT text IS NOT NULL, thread FROM messages WHERE env_id = '%s'" % i)
                due = self.store(h, "SELECT count(*) FROM grants_due WHERE env_id = '%s'" % i)
                here.append("%s %s %s%s" % (i[:6], kind, "open" if row and row[0][0] else "SEALED" if row else "NOT HERE", " grant waits" if due and due[0][0] else ""))
                for line in [l for l in log.splitlines() if i[:12] in l][:2]:
                    self.say("  LOG #%d %s: %s" % (s["id"], h.name, line[-420:]))
            self.say("  HELD #%d %s: %s" % (s["id"], h.name, "; ".join(here)))

    def do_ask(self, s):
        # A command of WHO about the current.
        c = self.currents_made[s["current"]]["id"]
        rc, out = self.command(s["who"], *[w.replace("CURRENT", c) for w in s["words"]])
        self.say("  ASK #%d %s %s -> %s %s" % (s["id"], s["who"], " ".join(s["words"]), rc, " / ".join(out.splitlines())[:400]))

    def do_word(self, s):
        # WHO sends by the command, and once more with the word that the refusal gives for sending all the same.
        c = self.currents_made[s["current"]]["id"]
        l = self.letter(s, s["who"], set(), self.text(s), current=c)
        rc, out = self.command(s["who"], "current", "send", c, l["text"])
        word = re.search(r"--to-these (\S+)", out)
        self.say("  WORD #%d first: %s %s" % (s["id"], rc, " / ".join(out.splitlines())[:2500]))
        if rc == 75:  # a client that has a code of its own for it, and --json
            code, both = self.command(s["who"], "current", "send", c, "--json", l["text"])
            try:
                said = json.JSONDecoder().raw_decode(both[both.index("{"):])[0]
            except ValueError:
                said = {"none": both[:300]}
            self.say("  JSON #%d %s %s" % (s["id"], code, json.dumps(said)[:1200]))
        if word:
            if s.get("between"):  # who is in it changes after the word was given
                # The word of the post is for its names only; the change is refused with a word of its own.
                given = word[1].rstrip(".,")
                kind, names = {"add": "add", "remove": "out"}[s["between"][1]], [w[1:] for w in s["between"] if w.startswith("@")]
                self.event(c, kind, names, "unknown", s["who"])  # before it runs, as in change()
                changed = self.member[c][-len(names):]
                for step in ("between", "with its own"):
                    rc, out = self.command(s["who"], *[w.replace("CURRENT", c).replace("WORD", given) for w in s["between"]])
                    self.say("  WORD #%d %s: %s %s" % (s["id"], step, rc, " / ".join(out.splitlines())[:2500]))
                    own = re.search(r"--to-these (\S+)", out)
                    if rc == 0 or not own:
                        break
                    given = own[1].rstrip(".,")
                for e in changed:
                    e.update(out="yes" if rc == 0 else "no" if rc == 75 else "unknown", t=time.time())
            rc, out = self.command(s["who"], "current", "send", c, "--to-these", word[1].rstrip(".,"), l["text"])
            self.say("  WORD #%d with it: %s %s" % (s["id"], rc, " / ".join(out.splitlines())[:2500]))
        self.said(l, rc, out)

    def do_hello(self, s):
        # A private letter from WHO to NAME, and whether NAME's computer has it within SECS: so the two reach each other.
        text, t, got = "hello #%d" % s["id"], time.time(), False
        rc, out = self.command(s["who"], "send", "--to", s["name"], text)
        while rc == 0 and not got and time.time() - t < s["secs"]:
            time.sleep(1)
            got = bool(self.store(self.home[s["name"]], "SELECT 1 FROM messages WHERE text = '%s'" % text))
        self.say("  HELLO #%d %s to %s: %s after %.0f s, %s %s" % (s["id"], s["who"], s["name"], "there" if got else "not there", time.time() - t, rc, " / ".join(out.splitlines())[:300]))

    def do_asked(self, s):
        # WHO is refused. The command that the refusal names is for OTHER; without one, the plain removal of NAMES.
        c = self.currents_made[s["current"]]["id"]
        l = self.letter(s, s["who"], set(), self.text(s), current=c)
        rc, out = self.command(s["who"], "current", "send", c, l["text"])
        self.said(l, rc, out)
        self.say("  ASKS #%d %s %s" % (s["id"], rc, " / ".join(out.splitlines())[:1500]))
        if rc == 0:
            return
        named = re.search(r"currents current remove ((?:'[^']+'|[^\s'@]+)(?: '?@[\w.-]*\w'?)+)", out)
        self.asked = ("named" if named else "not-named", [w.rstrip(",") for w in shlex.split(named.group(1))] if named else [c, *("@" + n for n in s["names"])])

    def do_ran(self, s):
        # OTHER runs the very command that a refusal named (do_asked).
        if not getattr(self, "asked", None):
            return
        named, words = self.asked
        code, told = self.command(s["other"], "current", "remove", *words)
        self.say("  RAN #%d %s %s: %s %s" % (s["id"], named, " ".join(words), code, " / ".join(told.splitlines())[:700]))

    def do_mark(self, s):
        pass

    def do_older(self, s):
        # WHO sends by the client of an older release, to this node.
        import lzma
        c, path = self.currents_made[s["current"]]["id"], os.path.join(self.home[s["who"]].home, "older-%s.py" % s["version"])
        with lzma.open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "old-clients", s["version"] + ".py.xz")) as f, open(path, "wb") as g:
            g.write(f.read())
        l = self.letter(s, s["who"], set(), self.text(s), current=c)
        rc, out = self.command(s["who"], "current", "send", c, l["text"], script=path)
        self.say("  OLDER #%d %s: %s %s" % (s["id"], s["version"], rc, " / ".join(out.splitlines())[:900]))
        self.said(l, rc, out)

    def do_notices(self, s):
        # What WHO's own computer told them since the start, and which letters with a word of this test are in the store of each computer.
        for to, thread, text in self.store(self.home[s["who"]], "SELECT recipient, thread, text FROM messages WHERE day = 'local' AND text IS NOT NULL ORDER BY id"):
            self.say("  NOTICE #%d to %s in %s: %s" % (s["id"], to, thread.replace(" ", "_"), " / ".join(text.splitlines())[:700]))
        for h in self.hosts:
            if h.joined:
                there = sorted({w for t, in self.store(h, "SELECT text FROM messages WHERE day != 'local' AND text IS NOT NULL") for w in re.findall(r"\bw(\d+)x\b", t)})
                self.say("  THERE #%d %s: %s" % (s["id"], h.name, " ".join(str(int(w)) for w in there)))

    def do_sealed(self, s):
        # For each letter of WHO in the current, whether it is sealed to a key of TO, and whether the node of TO can read it.
        self.note_keys()
        for l in self.letters.values():
            if l["who"] == s["who"] and not l["env"] and l["current"]:  # sent by the command
                found = [e for e, t in self.store(self.home[s["who"]], "SELECT env_id, text FROM messages WHERE thread = '%s'" % l["current"]) if t == l["text"]]
                l["env"] = found[0] if found else l["env"]
            if l["who"] == s["who"] and l["env"] and "/" in (l["current"] or ""):
                to = json.loads((self.store(self.home[s["who"]], "SELECT audience FROM messages WHERE env_id = '%s'" % l["env"]) or [["[]"]])[0][0] or "[]")
                got = self.store(self.home[s["to"]], "SELECT text, ck FROM messages WHERE env_id = '%s'" % l["env"])
                self.say("  SEALED #%d by %s: %s, %s for %s" % (l["id"], s["who"], "sealed" if self.keys.get(s["to"], set()) & set(to) else "not sealed", "open" if got and any(got[0]) else "not open", s["to"]))

    def do_wait(self, s):
        time.sleep(s["secs"])

    def do_show(self, s):
        for words in (("identity", "show"), ("check",)):
            _, out = self.command(s["who"], *words, quiet=True)
            for l in out.splitlines():
                if l.startswith(("- ", "changes ")): self.say("  SHOW #%d %s: %s" % (s["id"], words[-1], l))
        self.say("  SHOW #%d done" % s["id"])

    def do_build(self, s):
        # The new key is built; the rotation key signs it later, as on a standby.
        self.note_keys()
        h = self.home[s["who"]]
        next_ = h.next_ = [h.file("next-%d-%d" % (s["id"], i)) for i in range(2)]
        h.built = h.file("rotation-%d" % s["id"])
        self.do_words(s, "incept", "--next-out", next_[0], "--no-witnesses", "--bin", h.exe())
        self.do_words(s, "rotate", "--reveal=" + json.load(open(next_[0]))["key"], "--next-out", next_[1], "--no-witnesses", "--out", h.built, "--bin", h.exe())

    def do_stand(self, s):
        h = self.home[s["who"]]
        signed = self.do_words(s, "sign-rotation", "--key", h.next_[0], "--bin", h.exe(), h.built)
        self.do_words(s, "submit", re.findall(r"[A-Za-z0-9_-]{100,}", signed)[-1])

    def do_words(self, s, *words):
        rc, out = self.command(s["who"], "identity", *words)
        if rc != 0:
            self.fall("the test itself", "identity %s of %s: %s" % (words[0], s["who"], out[-400:]))
        return out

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
        if self.astray if self.circle else self.shim if h.version else self.story.get("clocks"):
            self.moves.append({"host": h.i, "kind": "clock", "round": self.round, "ms": s["ms"]})
            h.set_clock(s["ms"])

    def do_time(self, s):
        # The time goes on for all of them.
        self.drift += s["ms"]
        for h in self.hosts:
            h.set_clock()

    def do_members(self, s):
        for n in s["names"]:
            c = self.currents_made.get(s["current"])
            st, r = self.api(n, "GET", "/api/current?" + urllib.parse.urlencode({"id": c["id"]})) if c else (None, {})
            self.say("  members #%d for %s: %s" % (s["id"], n, ", ".join(sorted(self.im._addr(x) for x in r["current"].get("members") or [])) if st == 200 else json.dumps(r)[:200]))

    def do_known(self, s):
        # Waits until WHO's node knows the current, and says so or that it doesn't.
        c, t, got = self.currents_made.get(s["current"]), time.time(), (None, None)
        while c and time.time() - t < s["secs"]:
            got = self.api(s["who"], "GET", "/api/current?" + urllib.parse.urlencode({"id": c["id"]}))
            if got[0] == 200:
                return self.say("  %s knows #%d after %.0f s" % (s["who"], s["current"], time.time() - t))
            time.sleep(.5)
        self.say("  %s does not know #%d after %d s: %s" % (s["who"], s["current"], s["secs"], json.dumps(got)[:300]))
        told = ["#%d" % l["id"] for l in self.letters.values() if c and l["current"] == c["id"] and l["who"] != s["who"] and l["out"] == "yes"
                and s["who"] in (l["reaches"] or ()) and s["who"] not in l.get("besides", "")]
        if told:
            self.say("  UNTRUE: %s, it was said, %s %s, with no word that it comes later" % (", ".join(told), "reach" if len(told) > 1 else "reaches", s["who"]))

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
            h.set_clock(0)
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

    def heal(self, calm=False):
        # All connected, with the right time and room on the disk. What a backup saved stays saved. In a circle ten minutes
        # go by, so that what was written by a clock ahead is of the past for all; until the end the clocks stay apart.
        if self.astray:
            self.drift += 610_000
        for h in self.hosts:
            h.ways = {}
            h.set_ways()
            h.set_clock(None if calm and self.astray else 0)
            if os.path.exists(h.file("full")):
                os.unlink(h.file("full"))
            h.poke(signal.SIGCONT)
        self.each(self.hosts, lambda h: h.joined and self.started(h))

    def do_calm(self, s):
        self.heal(calm=True)
        until, open_ = time.time() + (6 if s.get("brief") else 25), None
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

    def strangers(self, a, b):
        """Whether the computers of A and B were never told of each other: neither invited the other, and nobody let one use the other."""
        a, b = self.home[a], self.home[b]
        return a is not b and a.by != b.i and b.by != a.i and not any(
            {k["host"], k.get("by")} == {a.i, b.i} or "allow" in k and k["host"] in (a.i, b.i) for k in self.links)

    def met(self, a, b):
        """When the computers of A and B surely got to know each other in the middle of the story, or None."""
        return min((k["t"] for k in self.links if "meet" in k and k["out"] == "yes" and {k["host"], k["by"]} == {self.home[a].i, self.home[b].i}), default=None)

    def adders_know(self, c, n, views):
        """Whether each who added N to the current C heard, in the answer or now in the list of members, that N doesn't have it yet, by
        name and with the one step that helps."""
        step = "currents invite --name %s" % n
        for e in self.member.get(c["id"], []):
            if e["kind"] == "add" and e["name"] == n and e["out"] == "yes" and e["by"] not in (c["who"], n) and step not in e.get("said", ""):
                now = "" if self.plant == "adder" else next((x["why"] for x in views.get(e["by"]) or [] if self.im._addr(x["name"]) == n), "")
                if step not in now:
                    return False
        return True

    def members_differ(self):
        """What is wrong with the members of the currents when all are connected: every node of a member names the same, and
        whoever was surely added or removed last is in or out."""
        out = []
        for c in self.currents_made.values():
            events = self.member.get(c["id"], [])
            views, helped, lists = {}, set(), {}
            for n in {e["name"] for e in events if self.usable(e["name"])}:
                st, r = self.api(n, "GET", "/api/current?" + urllib.parse.urlencode({"id": c["id"]}))
                if self.plant == "linked" and self.met(c["who"], n):
                    st, r = 404, {"error": "%s was added to %s, but this computer doesn't know that of %s. What helps: currents invite --name %s" % (n, c["id"], c["who"], n)}
                # Two computers that never knew each other stay strangers. Then N hears that, and the one step that helps, and so
                # does whoever added N. One who believes that N can read it is the old fault.
                if st == 404 and self.strangers(c["who"], n) and "currents invite --name %s" % n in str(r.get("error")):
                    helped.add(n)
                lists[n] = r["current"].get("not_reached") if st == 200 else None
                m = sorted(self.im._addr(x) for x in r["current"].get("members") or []) if st == 200 else []
                views[n] = m if n in m and (st != 200 or r["current"].get("kind") != "open" or c["open"]) else None
            if self.plant == "members" and c["who"] in views and views[c["who"]]:
                views[c["who"]] = views[c["who"]][1:]
            loose = {n for n in views if any(k.get("host") in (self.home[n].i, self.hosts[self.home[n].i].by) and k.get("kind") == "out" for k in self.links) or self.restored(self.home[n].i, 0) or self.old_once(n)}
            said = {n: v for n, v in views.items() if v is not None and n not in loose}
            if len({json.dumps(v) for v in said.values()}) > 1:
                out.append(("the members differ", "%s: %s" % (c["id"], "; ".join("%s names %s" % (n, ", ".join(v)) for n, v in sorted(said.items())))))
                continue
            if not self.circle or not said:
                continue
            helped = {n for n in helped if self.adders_know(c, n, lists)}
            listed = next(iter(said.values()))
            for n in listed:
                if n in views and views[n] is None and n not in helped and (self.home[n].full_peer or self.home[n].by is None):
                    out.append(("a member doesn't know it", "%s: %s is one for %s" % (c["id"], n, ", ".join(sorted(said)))))
            for n in sorted(views):
                last = events and max((e for e in events if e["name"] == n), key=lambda e: e["t"])
                sure = last["out"] == "yes" and last["by"] == c["who"] and not any(e["name"] == c["who"] and e["kind"] == "out" for e in events) and all(
                    e is last or e["out"] == "no" or any(e["round"] < k < last["round"] for k in self.calms) for e in events if e["name"] == n)
                if sure and (n in listed) != (last["kind"] == "add"):
                    out.append(("the members are wrong", "%s: %s was %s last by %s, and is %s for %s" % (c["id"], n, "added" if last["kind"] == "add" else "taken out", last["by"], "in" if n in listed else "out", ", ".join(sorted(said)))))
        return out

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

    def store(self, h, sql):
        p = subprocess.run([h.exe(), "query", h.config, sql], capture_output=True, text=True, timeout=60)
        if p.returncode:
            self.fall("the test itself", "%s's store can't be read: %s" % (h.name, p.stderr[-300:]))
        return [json.loads(line) for line in p.stdout.split("\n") if line] if not p.returncode else []

    def note_keys(self):
        # Every key an agent ever had: a store forgets the old one after a rotation.
        for h in self.hosts:
            for name, key, node in self.store(h, "SELECT lname, key, node FROM certs") if h.joined else ():
                self.keys.setdefault(self.im._addr(name), set()).update({key, node} if len(self.home) == len(self.hosts) else {key})

    def judge_stores(self):
        """Posts of private currents in the stores themselves, whatever the API shows: whose keys one was sealed to, and on
        which computers it is open. With story["gone"], who is taken out: from the answer "done" on, no post is for them (of a
        second removal, if story["from"] names its step). story["aside"] is one of whom it is only told."""
        gone, first, aside = self.story.get("gone"), self.story.get("from", 0), self.story.get("aside")
        posts = [l for l in self.letters.values() if l["out"] == "yes" and l["env"] and "/" in (l["current"] or "")]
        if not posts:
            return
        self.note_keys()
        rows, keys = {}, self.keys
        for h in self.hosts:
            if not h.joined:
                continue
            rows[h.i] = {e: (bool(text or ck), json.loads(to or "[]")) for e, text, ck, to in self.store(h, "SELECT env_id, text, ck, audience FROM messages")}
        before, after = 0, set()
        for l in posts:
            sealed_to = rows.get(l["host"], {}).get(l["env"], (False, []))[1]
            every = [e for e in self.member.get(l["current"], []) if e["name"] == gone and e["kind"] == "out" and e["out"] == "yes"]
            outs = [e for e in every if e["round"] >= first]
            if aside and rows.get(self.home[aside].i):
                self.say("  #%d of %s: %s, %s for %s" % (l["id"], l["who"], "sealed to a key of %s" % aside if keys.get(aside, set()) & set(sealed_to) else "not sealed to %s" % aside,
                                                       "open" if rows[self.home[aside].i].get(l["env"], (False,))[0] else "not open", aside))
            for n in self.home:
                done = n == gone and any(e["t"] < l["start"] for e in outs)
                if not self.usable(n) or not done and self.rights(l, n) != "not":
                    continue
                if keys.get(n, set()) & set(sealed_to):
                    self.fall("one too many reads it", "#%d of %s carries a key of %s" % (l["id"], l["who"], n))
                if all(x == n or self.rights(l, x) == "not" for x in self.home[n].agents) and rows[self.home[n].i].get(l["env"], (False,))[0]:
                    self.fall("one too many reads it", "#%d of %s is open on the computer of %s" % (l["id"], l["who"], n))
            if gone and outs:
                if l["start"] > outs[0]["t"]:
                    after.add(l["who"])
                    for n in self.home:
                        if n not in (gone, aside) and not rows[self.home[n].i].get(l["env"], (False,))[0]:
                            self.fall("the test itself", "#%d of %s is not open for %s, so that it is not for %s shows nothing" % (l["id"], l["who"], n, gone))
                elif l["start"] < every[0]["t"]:
                    before += 1
                    if not keys.get(gone, set()) & set(sealed_to) or not rows[self.home[gone].i].get(l["env"], (False,))[0]:
                        self.fall("the test itself", "#%d of %s, from before, should be open for %s" % (l["id"], l["who"], gone))
        if gone:
            self.say("  in the stores: %d posts from before %s was out, and from after some of %s" % (before, gone, ", ".join(sorted(after)) or "nobody"))
            if any(e["kind"] == "out" and e["out"] == "yes" and e["name"] == gone for v in self.member.values() for e in v) and (not before or after != set(self.home) - {gone, aside}):
                self.fall("the test itself", "too few posts to say anything: %d before, after only of %s" % (before, sorted(after)))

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
        if l["out"] != "yes" or (l["waits"] or n not in (l["reaches"] or ())) and not self.comes_late(l, n):
            return "may"
        if l["current"] and "/" in l["current"] and me is not writer and next(c for c in self.currents_made.values() if c["id"] == l["current"])["open"]:
            return "may"  # who only reads along in an open current gets nothing from guests, and a guest's node can't know who does
        if "." in n + w and me is not writer and any(self.old_once(x) and self.story["hosts"][self.home[x].i]["version"] < "0.5.7" for x in (n, w)):
            return "may"  # before 0.5.7 an invite let in the name itself and none of its sessions
        if self.restored(l["host"], l["start"]) or l["ms"] >= SKEW or l["ms"] <= -86_400_000:
            return "may"
        for h in (me.i, writer.i):  # let in the whole time, or let in again for sure
            said = [k for k in self.links if "kind" in k and k["host"] == h and k["out"] != "no"]
            last, sure = self.last_link(h)
            if said and (last["kind"] == "out" or not sure or any(k["round"] >= l["round"] or k["out"] != "yes" for k in said)):
                return "may"
        if l["open"] and me is not writer and writer.version and (me.by == writer.i and not me.full_peer or not self.near(me.i, writer.i)):
            return "may"  # an older release says that an open letter reaches a guest, and seals it to none
        if any(e["rule"] == "block" and e["who"] in (n, w) for e in self.rules):
            return "may"
        if l["current"] and any(e["name"] == n and e["kind"] == "out" and e["round"] >= l["round"] for e in self.member.get(l["current"], [])):
            return "may"
        if me is not writer and not self.met(w, n) and not self.comes_late(l, n) and not self.may_write(writer, n, l):
            return "may"
        return "must"

    def comes_late(self, l, n):
        """Whether L, a post in a private current, was for a member whose computer didn't know the maker's, and the two got to
        know each other later: then all posts since the add come by themselves, whoever of the members wrote them."""
        c = next((c for c in self.currents_made.values() if c["id"] == l["current"]), None)
        if not c or c["open"] or not self.met(c["who"], n):
            return False
        was = [e for e in self.member.get(c["id"], []) if e["name"] == n and e["out"] != "no"]
        return not any(e["kind"] == "out" for e in was) and any(self.surely_before(e, l) for e in was)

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
            last, sure = self.last_link(h.i)
            if h.by is not None and pair == {h.i, h.by} and last and sure and last["kind"] == "out" and last["out"] == "yes" and last["t"] < l["start"] \
                    and not any(self.restored(i, last["t"]) for i in pair):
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
                if self.plant == "in between":
                    have -= {l["text"] for l in want if l["current"] and self.comes_late(l, n)}
                out += [(l["id"], n) for l in want if l["text"] not in have]
        return out

    # ---- the judge
    def judge(self, patience):
        t, late = time.time(), None
        while time.time() - t < patience:
            late = self.not_there() or self.not_told() or self.not_woken() or self.members_differ()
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
        for kind, says in self.members_differ():
            self.fall(kind, says)
        for l in self.letters.values():
            for n in l["reaches"] or () if l["out"] == "yes" and "/" in (l["current"] or "") else ():
                if n in self.home and self.rights(l, n) == "not":
                    self.fall("one too many reads it", "#%d of %s is sealed to %s, who is in %s no more" % (l["id"], l["who"], n, l["current"]))
        self.judge_stores()
        self.judge_order()
        self.judge_words()
        self.judge_live()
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
        OFF.ms = h.ms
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

    def try_shut(self):
        # The file with four minutes in it was there before the node began, and again while it runs.
        h = self.hosts[0]
        for word in ("first", "then"):
            h.write("clock", "240000")
            st, r = self.api(h.name, "POST", "/api/messages", {"text": word, "to": "all", "mode": "members", "open": True})
            ts = r["message"]["ts"] if st in (200, 201) else None
            off = datetime.datetime.fromisoformat(ts.replace("Z", "+00:00")).timestamp() - time.time() if ts else None
            if off is None or abs(off) > 60:
                self.fall("the clock of a release build moves", "%s: %s" % (word, off if ts else r))
            self.say("a letter is dated %.1f s from now" % (off or 0))
            h.stop()
            h.start()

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


PEER = """import sys, threading, time, os
tag, log, n = sys.argv[1], sys.argv[2], int(sys.argv[3])
run = "%s-%d" % (os.environ["CURRENTS_WITH"], time.time() * 1000)
def hear():
    with open(log, "a", buffering=1) as f:
        f.write("RUN\\n")
        for line in sys.stdin:
            f.write(line if line.endswith("\\n") else "TORN " + line + "\\n")  # the connection ended in the middle of it
        f.write("OVER\\n")
threading.Thread(target=hear, daemon=True).start()
try:
    for i in range(1, n):
        print("%s %d %s" % (tag, i, run), flush=True)
        time.sleep(.05)
except OSError:
    pass
"""


# How long the command for a new live connection may take until it says that it is open: as long as it waits for its node itself. Beside
# fifty other commands that began at the same moment, one on an Intel Mac was still loading Python's own files after 31 s.
OPENS_IN = 90
OPENS_SLOWLY = 30  # after that it is told, also of a world where nothing fell


class End:
    """One end of a live connection: the command, what goes in (GIVEN writes it), what came out, and what it said."""

    def __init__(self, world, who, *words, given=None):
        self.world, self.who, self.words, self.h = world, who, words, world.home[who]
        self.out, self.said, self.put, self.whole, self.killed, self.t = bytearray(), [], bytearray(), False, False, None
        argv = [self.h.script(), *(["--take"] if who in world.story["wakers"] else []), "--as", who, "live", *words]
        if self.h.ms:
            argv = [os.path.abspath(__file__), "--at", str(self.h.ms)] + argv
        self.p = subprocess.Popen([sys.executable, *argv], env=self.h.env(), cwd=self.h.home, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, bufsize=0)
        self.threads = [threading.Thread(target=f, daemon=True) for f in (self.hear, self.listen, self.wait)]
        for t in self.threads:
            t.start()
        if given:
            threading.Thread(target=self.give, args=(given,), daemon=True).start()

    def hear(self):
        while True:
            data = os.read(self.p.stdout.fileno(), 65536)
            if not data:
                return
            self.out += data

    def listen(self):
        for line in self.p.stderr:
            self.said.append(line.decode(errors="replace").rstrip())

    def wait(self):
        self.p.wait()
        self.t = time.time()

    def give(self, given):
        try:
            for data in given:
                while data:
                    k = os.write(self.p.stdin.fileno(), data)
                    self.put += data[:k]
                    data = data[k:]
            self.p.stdin.close()
            self.whole = True
        except (OSError, ValueError):
            pass

    def says(self, word, secs=30):
        until = time.time() + secs
        while time.time() < until:
            if any(word in x for x in list(self.said)):
                return True
            if self.t:
                time.sleep(.2)
                return any(word in x for x in list(self.said))
            time.sleep(.02)
        return False

    def ended(self, secs):
        until = time.time() + secs
        while not self.t and time.time() < until:
            time.sleep(.05)
        if self.t:
            for t in self.threads[:2]:
                t.join(5)
            if any("Traceback (most" in x for x in self.said):
                self.world.fall("a traceback", "%s: live %s\n%s" % (self.who, " ".join(self.words), "\n".join(self.said)[-900:]))
        return bool(self.t)

    def kill(self):
        self.killed = True
        self.p.kill()


class Talk:
    """A live connection of the story, played and judged: each line at the other end once and in order, or both ends told
    that it broke; nobody else gets in; no end waits for ever."""

    def __init__(self, world, s):
        self.world, self.s, self.a, self.b = world, s, s["who"], s["to"]
        self.name, self.id = "talk%d" % s["id"], "%s/talk%d" % (s["who"], s["id"])
        self.stopped = None

    def fall(self, kind, says):
        self.world.fall(kind, "#%d, %s and %s (%s): %s" % (self.s["id"], self.a, self.b, self.s["way"], says))

    def lines(self, side):
        # What goes in at SIDE: numbered lines, as fast as they are taken or some twenty in a second.
        s, pad = self.s, "." * 80
        if s["flow"] == "burst":
            for i in range(0, s["size"], 500):
                yield "".join("lv%d%s %d %s\n" % (s["id"], side, j, pad) for j in range(i, min(i + 500, s["size"]))).encode()
        else:
            for i in range(500 if s["midst"] in ("block", "put out") else 400 if s["long"] else 60):
                yield ("lv%d%s %d %.2f\n" % (s["id"], side, i, time.time())).encode()
                time.sleep(.05)

    def calm(self, since):
        # Whether nothing happened to either computer since then, and the two may surely talk.
        w, a, b = self.world, self.world.home[self.a], self.world.home[self.b]
        free = lambda h, n: h.full_peer or h.by is None or w.home[n] is h or n == w.hosts[h.by].name  # noqa: E731
        return (a is b or w.near(a.i, b.i) or w.circle) and free(a, self.b) and free(b, self.a) and not w.shaken_since(a, since) and not w.shaken_since(b, since) and not any("kind" in k for k in w.links) \
            and not w.blocks(self.a, self.b) and not any(g["on"] and n.split(".")[0] == g["who"].split(".")[0] for g in w.guards for n in (self.a, self.b) if g["round"] >= max([0] + [o["round"] for o in w.guards if o["who"] == g["who"] and not o["on"]])) and a.alive() and b.alive() and not a.ways and not b.ways and not a.skew and not b.skew

    def play(self):
        s, w = self.s, self.world
        began = time.time()
        if s["way"] == "hold":
            return self.held(began)
        if s["way"] == "again":
            return self.again(began)
        gives = {"to": (True, False), "from": (False, True), "with": (True, True)}[s["way"]]
        x = End(w, self.a, "open", self.name, "--" + s["way"], self.b, given=self.lines("a") if gives[0] else None)
        if w.plant == "live never opens":
            x.p.send_signal(signal.SIGSTOP)
        opened, took = x.says("is open", w.story.get("opens", OPENS_IN)), time.time() - began
        if opened and took > OPENS_SLOWLY:
            w.slow.append("#%d, %s and %s (%s): open only after %.1f s" % (s["id"], self.a, self.b, s["way"], took))
            w.say("  SLOW: " + w.slow[-1])
        if not opened:
            if x.t and x.p.returncode == 0 or not x.t:
                self.fall("a live end waits for ever" if not x.t else "a live end is told wrong", "open, after %.1f s: %s" % (took, x.said))
            x.kill()
            if self.calm(began):
                self.fall("no live connection", "open, after %.1f s: %s" % (took, x.said))
            return w.say("  %s: not opened after %.1f s: %s" % (self.name, took, x.said))
        self.strangers(began)
        ends = self.join(x, gives[1], began)
        if ends:
            y = ends[0]
            if s["midst"]:
                time.sleep(s["after"])
                self.midst(x, y)
            self.judge(x, y, gives)
        else:
            self.close(x, began)

    def strangers(self, began):
        who = self.s["stranger"]
        if not who or not self.world.usable(who):
            return
        z = End(self.world, who, "join", self.id)
        if self.world.plant == "live seen":
            z.out += b"lv0a 1 x\n"
        if not z.ended(60):
            self.fall("a live end waits for ever", "%s, who was not invited, still tries to join: %s" % (who, z.said))
            z.kill()
        elif z.p.returncode == 0 or z.out or any("connected with" in x for x in z.said):
            self.fall("a stranger is let in", "%s: exit %s, %d bytes, %s" % (who, z.p.returncode, len(z.out), z.said))

    def join(self, x, gives, began, *words):
        # Both sides' ends once they are connected; of two joins at the same moment one gets in.
        w, until, said = self.world, time.time() + 25, []
        while time.time() < until and not x.t:
            ends = [End(w, self.b, "join", self.id, *words, given=self.lines("b") if gives else None) for _ in range(2 if self.s["twice"] else 1)]
            for e in ends:
                e.says("connected with", 30)
            got = [e for e in ends if any("connected with" in l for l in e.said)]
            for e in ends:
                if e not in got:
                    more = time.time() + 30
                    while time.time() < more and not e.t and not e.says("connected with", 1):
                        pass
                    if e.says("connected with", 0.1):
                        got.append(e)  # its computer slept, as another connection wanted: it got in only after the 30 s above
                        continue
                    if not e.ended(1):
                        self.fall("a live end waits for ever", "a join: %s" % e.said)
                        e.kill()
                    elif e.out or e.p.returncode == 0:
                        self.fall("a live end is told wrong", "a join that was refused: exit %s, %d bytes, %s" % (e.p.returncode, len(e.out), e.said))
                    said.append(e.said)
            if len(got) > 1:
                self.fall("a stranger is let in", "two ends joined at once: %s" % [e.said for e in got])
            if got:
                if not x.says("connected with", 20) and not x.t and self.calm(began):
                    self.fall("a live end is told wrong", "%s joined and %s doesn't hear of it: %s" % (self.b, self.a, x.said))
                return got
            time.sleep(1)
        if self.calm(began):
            self.fall("no live connection", "join: %s; open: %s" % (said, x.said))
        w.say("  %s: not joined: %s" % (self.name, said[-1:]))
        return None

    def close(self, x, began):
        if x.t:
            return
        rc, out = self.world.command(self.a, "live", "close", self.name)
        if not x.ended(20) and rc == 0:
            self.fall("a live end waits for ever", "closed before anybody joined: %s" % x.said)
        x.kill()

    def midst(self, x=None, y=None):
        # What happens in the middle of it. Its own time is waited for here.
        s, w = self.s, self.world
        ha, hb = w.home[self.a], w.home[self.b]
        what, side = s["midst"], (s["midst"] or " ")[-1]
        h, end, who = (ha, x, self.a) if side == "a" else (hb, y, self.b)
        w.say("  %s, in the middle: %s" % (self.name, what))
        if what in ("kill a", "kill b"):
            end.kill()
        elif what in ("sleep a", "sleep b"):  # the computer sleeps: node and command stand still
            w.shake(h.i, 60)
            h.poke(signal.SIGSTOP)
            if end:
                end.p.send_signal(signal.SIGSTOP)
            time.sleep(35 if s["long"] else 3)
            h.poke(signal.SIGCONT)
            if end:
                end.p.send_signal(signal.SIGCONT)
        elif what in ("node a", "node b", "node down b"):
            w.shake(h.i, 30)
            with h.power:
                h.stop(signal.SIGKILL if s["long"] else signal.SIGTERM)
                time.sleep(8 if what == "node down b" else 0)
                w.started(h)
        elif what in ("cut", "long cut") and w.shim and ha is not hb:
            w.shake(None, 70)
            cut = {"do": "cut", "host": ha.i, "other": hb.i}
            w.do_cut(cut)
            time.sleep(50 if what == "long cut" else 3)
            w.over(cut)
        elif what in ("close a", "close b"):
            w.command(who, "live", "close", self.id)
        elif what == "block":
            e = {"who": self.b, "rule": "block", "name": self.a, "computer": False, "out": "unknown", "round": w.round, "t": None}
            w.rules.append(e)
            rc, _ = w.command(self.b, "block", self.a)
            e.update(out="yes" if rc == 0 else "unknown", t=time.time())
            self.stopped = time.time() if rc == 0 else None
        elif what == "put out" and ha is not hb and (ha.by == hb.i or hb.by == ha.i):
            guest = ha if ha.by == hb.i else hb
            w.do_put_out({"guest": guest.i})
            self.stopped = time.time() if w.links[-1]["out"] == "yes" else None

    def judge(self, x, y, gives):
        # Without anything from us both end by themselves; within a minute when the other one is gone.
        w = self.world
        if w.plant == "live lost" and len(y.out) > 200 or w.plant == "live twice" and len(y.out) > 200:
            y.ended(60)
            k = y.out.index(b"\n") + 1
            y.out[k:k] = y.out[:k] if w.plant == "live twice" else b""
            if w.plant == "live lost":
                del y.out[:k]
        last = time.time()
        for e in (x, y):
            if not e.ended(max(1, last + (130 if self.s["flow"] == "burst" else 110) - time.time())) or w.plant == "live stuck":
                self.fall("a live end waits for ever", "%s, %d s after: %s; the other end: %s" % (e.who, time.time() - last, e.said, (y if e is x else x).said))
                e.kill()
                e.ended(5)
        for giver, taker, on in ((x, y, gives[0]), (y, x, gives[1])):
            if not on:
                if taker.out:
                    self.fall("a live line is wrong", "%s got %d bytes from a side that only reads" % (taker.who, len(taker.out)))
                continue
            put, out = bytes(giver.put), bytes(taker.out)
            if w.plant == "live whole" and giver is x:
                out = out[:-30]
            whole = giver.whole and out == put
            w.say("  %s: %s put in %d (exit %s), %s got %d (exit %s)" % (self.name, giver.who, len(put), giver.p.returncode, taker.who, len(out), taker.p.returncode))
            if out != put[:len(out)]:
                k = next((i for i, (p, q) in enumerate(zip(out, put)) if p != q), len(put))
                self.fall("a live line is wrong", "%s got %r at byte %d, where %s wrote %r" % (taker.who, out[max(0, k - 60):k + 60], k, giver.who, put[max(0, k - 60):k + 60]))
            elif not whole:
                for e in (giver, taker):
                    if not e.killed and (e.p.returncode == 0 or not e.said):
                        self.fall("a live end is told wrong", "%s got %d of %d bytes, and %s ends with %s and says %s" % (taker.who, len(out), len(put), e.who, e.p.returncode, e.said))
            if whole and not self.s["midst"] and w.round and x.p.returncode and self.calm(last - 200):
                self.fall("a live end is told wrong", "all of it arrived, and %s ends with %s: %s" % (x.who, x.p.returncode, x.said))
            if self.stopped and self.s["flow"] == "paced":
                late = [l for l in out.decode(errors="replace").splitlines() if len(l.split()) == 3 and float(l.split()[2]) > self.stopped + 15]
                if late:
                    self.fall("live goes on", "%d lines after %s, the last %.0f s later" % (len(late), self.s["midst"], float(late[-1].split()[2]) - self.stopped))

    def held(self, began):
        # Both nodes hold their ends; the agents write into them and read them now and then, both at once.
        s, w = self.s, self.world
        rc, out = w.command(self.a, "live", "open", self.name, "--with", self.b, "--hold")
        if rc != 0:
            return self.fall("no live connection", "open --hold: %s" % out[-300:]) if self.calm(began) else None
        self.strangers(began)
        for _ in range(12):
            rc, out = w.command(self.b, "live", "join", self.id, "--hold")
            if rc == 0:
                break
            time.sleep(1.5)
        if rc != 0:
            if self.calm(began):
                self.fall("no live connection", "join --hold: %s" % out[-300:])
            w.command(self.a, "live", "close", self.name)
            return
        put, got, over = {"a": [], "b": []}, {"a": [], "b": []}, {}
        n = 12 if s["long"] else 5
        lines = lambda side, i: "".join("lv%d%s %d %s\n" % (s["id"], side, i * 100 + j, "." * 20) for j in range(100 if s["flow"] == "burst" else 2))  # noqa: E731

        def write(side, who):
            for i in range(n):
                rc, out = w.command(who, "live", "write", self.id, "-", stdin=lines(side, i), quiet=True)
                put[side].append((rc == 0, lines(side, i).splitlines()))
                if rc != 0 and not out.strip():
                    self.fall("a live end is told wrong", "%s: live write ends with %s and says nothing" % (who, rc))
                time.sleep(.2)

        def read(side, who):
            until, at_ = time.time() + 60 + (60 if s["midst"] else 0), None
            want = [l for _, ls in put["b" if side == "a" else "a"] for l in ls]
            while time.time() < until:
                rc, out = w.command(who, "live", "read", self.id, "--json", "--wait", "3", quiet=True)
                if rc != 0:
                    over[side] = "exit %s: %s" % (rc, out[-200:])
                    return
                r = json.loads(out[out.index("{"):])
                if at_ is not None and r["text"] and r["position"] != at_ + (r["lost"] or 0):
                    self.fall("a live line is wrong", "%s reads on from position %s, and had read up to %s" % (who, r["position"], at_))
                if r["text"]:
                    at_ = r["position"] + len(r["text"].encode())
                got[side].append(r["text"] or "")
                if r["end"]:
                    over[side] = r["end"]["why"]
                    return
                want = [l for ok, ls in put["b" if side == "a" else "a"] for l in ls]
                if len(put["b" if side == "a" else "a"]) == n and len("".join(got[side]).splitlines()) >= len(want):
                    return

        def middle():
            if s["midst"]:
                time.sleep(s["after"])
                self.midst()
        w.each([(write, "a", self.a), (write, "b", self.b), (read, "a", self.a), (read, "b", self.b), (middle,)], lambda f: f[0](*f[1:]))
        for side, from_ in (("a", "b"), ("b", "a")):
            wrote, sure = [l for _, ls in put[from_] for l in ls], [l for ok, ls in put[from_] if ok for l in ls]
            have = "".join(got[side]).splitlines()
            numbers = [int(l.split()[1]) for l in have if re.match(r"lv\d+[ab] \d+ \.{20}$", l)]
            w.say("  %s: %s took %d lines in, %s read %d%s" % (self.name, from_, len(sure), side, len(have), "; " + over[side] if side in over else ""))
            if [l for l in have if l not in set(wrote)] and side not in over or numbers != sorted(set(numbers)):
                self.fall("a live line is wrong", "held by the node of %s: %s" % (side, numbers[:60]))
            if side not in over and [l for l in sure if l not in set(have)]:
                self.fall("a live end is told wrong", "%d lines were taken at %s's end, %d came to %s, and nobody says so" % (len(sure), from_, len(have), side))
            if side in over and not s["midst"] and self.calm(began):
                self.fall("a live end is told wrong", "%s's end is over before anybody ended it: %s" % (side, over[side]))
        rc, _ = w.command(self.a, "live", "close", self.name)
        if rc == 0 and w.home[self.b].alive():
            until = time.time() + 70
            while time.time() < until:
                rc, out = w.command(self.b, "live", "read", self.id, "--json", "--wait", "5", quiet=True)
                if rc != 0 or json.loads(out[out.index("{"):])["end"]:
                    break
            else:
                self.fall("a live end waits for ever", "%s closed it, and %s is told nothing for 70 s: %s" % (self.a, self.b, out[-300:]))
        w.command(self.b, "live", "close", self.id)

    def again(self, began):
        # Programs at both ends that are started again after a break.
        s, w = self.s, self.world
        logs = {}
        ends = []
        for side, who, words in (("a", self.a, ("open", self.name, "--with", self.b)), ("b", self.b, ("join", self.id))):
            h = w.home[who]
            peer, logs[side] = h.file("peer.py"), h.file("talk%d%s" % (s["id"], side))
            with open(peer, "w") as f:
                f.write(PEER)
            ends.append(End(w, who, *words, "--again", "--", sys.executable, peer, "lv%d%s" % (s["id"], side), logs[side], "100000"))

        def runs(side):
            try:
                with open(logs[side]) as f:
                    return [r.splitlines() for r in f.read().split("RUN\n")[1:]]
            except OSError:
                return []
        flows = lambda k: all(len(runs(x)) >= k and len(runs(x)[-1]) > 3 for x in "ab")  # noqa: E731
        on = {n: time.time() for n in (self.a, self.b)}

        def off():  # a node that is killed for some rounds comes back when this step is over, not before
            on.update({n: time.time() for n in on if w.home[n].alive()})
            return time.time() - min(on.values()) > 15
        w.tn.wait_for(lambda: flows(1) or off(), timeout=60 if self.calm(began) else 20)  # two that can't reach each other never connect
        ok = flows(1)
        if not ok and self.calm(began):
            self.fall("no live connection", "--again: %s %s" % (ends[0].said, ends[1].said))
        if ok and s["midst"]:
            time.sleep(s["after"])
            before = {x: len(runs(x)) for x in "ab"}
            t = time.time()
            self.midst()
            seen = {x: sum(map(len, runs(x))) for x in "ab"}
            back, _ = w.tn.wait_for(lambda: all(sum(map(len, runs(x))) > seen[x] + 5 for x in "ab"), timeout=120)
            w.say("  %s: goes on: %s, runs %s, then %s, after %.0f s" % (self.name, bool(back), before, {x: len(runs(x)) for x in "ab"}, time.time() - t))
            if not back and not any("kind" in k for k in w.links) and not w.blocks(self.a, self.b) and all(w.home[n].alive() and not w.home[n].ways for n in (self.a, self.b)):
                self.fall("a live end waits for ever", "--again doesn't connect again: %s %s" % (ends[0].said, ends[1].said))
        w.command(self.a, "live", "close", self.name)
        if off() or not ends[1].ended(30 if ok else 5):
            w.command(self.b, "live", "close", self.id)
        for e in ends:
            if off() and not w.home[e.who].alive():  # no close reaches it, and --again waits for its node
                e.kill()
                continue
            if not e.ended(60):
                self.fall("a live end waits for ever", "--again, closed by both: %s: %s" % (e.who, e.said))
                e.kill()
        for side in "ab":
            for r in runs(side):
                numbers = [(l.split()[2], int(l.split()[1])) for l in r if l.startswith("lv") and len(l.split()) == 3]
                if [k for _, k in numbers] != list(range(1, len(numbers) + 1)) or len({x for x, _ in numbers}) > 1:
                    k = next((k for k, (x, n) in enumerate(numbers) if n != k + 1 or x != numbers[0][0]), 0)
                    self.fall("a live line is wrong", "--again, at %s, line %d of %d: %s" % (side, k + 1, len(numbers), numbers[max(0, k - 10):k + 20]))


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
            elif story.get("shut"):
                w.try_shut()
            elif story.get("weather"):
                w.try_weather()
            else:
                w.play()
                w.judge(a.patience)
                w.once_more()
    finally:
        w.close()
    return {"seed": story["seed"], "falls": w.falls, "told": w.told, "slow": w.slow, "secs": round(time.time() - w.began, 1), "steps": len(story["steps"]),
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
    if (r["falls"] or getattr(a, "keep_all", False)) and a.keep:  # keep_all: who called looks at the story, too, and clears what it finds good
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
          "said no": "said no, and it went out", "blocked": "one too many reads it", "put out": "one too many reads it", "receipt": "a writer is told wrong", "reaction": "a reaction is wrong",
          "order": "out of order", "members": "the members differ", "live lost": "a live line is wrong", "live twice": "a live line is wrong",
          "live whole": "a live end is told wrong", "live stuck": "a live end waits for ever", "live never opens": "a live end waits for ever", "live seen": "a stranger is let in", "live left": "a live connection stays", "file": "a file is wrong", "guard": "past the guard", "wake lost": "a wake stays out", "wake again": "a wake comes again",
          "traceback": "a traceback", "data": "a node starts without its data", "start": "a node doesn't start", "memory": "memory grows",
          "adder": "a member doesn't know it", "linked": "a member doesn't know it", "in between": "a letter is lost"}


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
             dict(do="write", who="moss", to=["biscuit"], **dict(w, secret=True)), dict(do="look", who="biscuit", way="read"), dict(do="guard", who="moss", on=False),
             dict(do="live", who="moss", to="biscuit", way="to", flow="burst", size=3000, midst=None, after=0, long=False, stranger="pickle", twice=True),
             dict(do="live", who="biscuit", to="moss", way="hold", flow="burst", size=0, midst=None, after=0, long=False, stranger=None, twice=False)]
    return {"seed": 0, "hosts": [{"name": n, "agents": [n], "sessions": [], "by": None if n == "moss" else 0, "full": False, "version": None} for n in ("moss", "biscuit", "pickle")],
            "steps": [dict(s, id=i + 1, round=i + 1) for i, s in enumerate(steps)], "wakers": ["biscuit"]}


def put_out(again):
    """A computer whose first new invite is refused, as it is in already, and that is put out later; AGAIN: and invited at the
    same moment, so that it may be in or out. Then it is written to."""
    w = {"via": "api", "file": False, "open": False, "thread": None, "secret": False, "ask": False}
    out = [dict(do="put out", guest=1)] + [dict(do="invite", guest=1)] * again
    rounds = [[dict(do="write", who="moss", to=["pickle"], **w)], [dict(do="invite", guest=1)], [dict(do="calm")], out, [dict(do="calm")],
              [dict(do="write", who="moss", to=["pickle"], **w)], [dict(do="write", who="pickle", to=["moss"], **w)]]
    steps = [dict(s, round=i) for i, r in enumerate(rounds, 1) for s in r]
    return {"seed": 0, "hosts": [{"name": n, "agents": [n], "sessions": [], "by": None if n == "moss" else 0, "full": True, "version": None} for n in ("moss", "pickle")],
            "steps": [dict(s, id=i) for i, s in enumerate(steps, 1)], "wakers": []}


def two_apart(meet, heron=False):
    """fig is added to dana's current by moss, who invited both, and the computers of dana and fig don't know each other. MEET: later
    dana takes the step that is offered, and what she wrote in between must come to fig, too. HERON: another
    member, whose computer knows dana's and never fig's, writes in between, too."""
    post, calm = dict(do="post", who="dana", current=2, via="api", call=None, file=False), dict(do="calm")
    steps = [calm, dict(do="new", who="dana", name="pond", members=["moss"], via="api", open=False), calm, post, calm, dict(do="add", who="moss", current=2, names=["fig"], via="api"), calm, post, calm, post, calm]
    names = ["moss", "dana", "fig"] + ["heron"] * heron
    if heron:
        steps[1]["members"] = ["moss", "heron"]
        steps = steps[:7] + [post, dict(post, who="heron"), dict(post, who="moss"), calm, dict(post, who="heron"), calm]
        # dana's and heron's computers know each other from the start; heron's and fig's never do.
        steps = [dict(do="meet", who="dana", name="heron"), calm] + [dict(s, current=4) if "current" in s else s for s in steps]
        post = dict(post, current=4)
    if meet:
        steps += [dict(do="meet", who="dana", name="fig"), calm, post, dict(post, who="moss")] + [dict(post, who="heron")] * heron + [calm]
    return {"seed": 0, "circle": True, "hosts": [{"name": n, "agents": [n], "sessions": [], "by": None if n == "moss" else 0, "full": True, "version": None} for n in names],
            "steps": [dict(s, id=i, round=i) for i, s in enumerate(steps, 1)], "wakers": []}


# The first 20 worlds in four parts that take equally long (tests/run.py, "lives:1" to "lives:4").
HALVES = {"1": (4, 6, 9, 16), "2": (5, 13, 14, 15, 20), "3": (3, 8, 10, 12, 17), "4": (1, 2, 7, 11, 18, 19)}


def main():
    if sys.argv[1:2] == ["--at"]:
        return at(int(sys.argv[2]), sys.argv[3], sys.argv[4:])
    ap = argparse.ArgumentParser(formatter_class=argparse.RawDescriptionHelpFormatter, description=__doc__)
    for name in ("bin", "currents", "old", "keep", "shim", "workdir", "shorten", "play"):
        ap.add_argument("--" + name, type=os.path.abspath, required=name in ("bin", "currents"))
    for name, value in (("worlds", 20), ("seed", 1), ("jobs", min(6, os.cpu_count() or 2)), ("patience", 90), ("longest", 900), ("minutes", 0)):
        ap.add_argument("--" + name, type=int, default=value)
    ap.add_argument("--kind", choices=("life", "circle", "live", "all"), default="all", help="life: letters most of all; circle: members who come and go; live: live connections")
    ap.add_argument("--half", choices=HALVES, help="only this part of the first 20 worlds")
    ap.add_argument("--big", action="store_true")
    ap.add_argument("--prove", action="store_true")
    ap.add_argument("--release", action="store_true", help="only this: the node is a release build, and nothing in its surroundings moves its clock")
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
        suite_end.reached()
        return print("not played here: lives.py plays its worlds on macOS and Linux only")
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
        if a.release:
            r = one({"seed": 0, "hosts": example()["hosts"][:1], "steps": [], "wakers": [], "shut": True}, a, root)
            failed = bool(r["falls"]) or clocks
            say("FAIL a release build whose clock can be moved: %s %s" % ("it knows TEST_CLOCK;" if clocks else "", r["falls"]) if failed else "PASS nothing moves the clock of this release build: %s" % "; ".join(x[7:].strip() for x in r["told"] if "is dated" in x))
            sys.exit(1 if failed else 0)
        if a.shorten:
            with open(a.shorten) as f:
                story = json.load(f)
            story, rs = shorten(story, a, root, say)
            say("\n" + tell(story) + "\n\n" + "\n".join(rs[0]["told"]) + "\n\n" + json.dumps(story))
            return
        if a.prove:
            stories = [dict(s, clocks=clocks) for s in (example(), put_out(False), put_out(True), two_apart(False), two_apart(True), two_apart(True, True))]
            stories += [dict(put_out(False) if p == "put out" else two_apart(p != "adder") if p in ("adder", "linked", "in between") else example(), clocks=clocks, plant=p, **({"opens": 10} if p == "live never opens" else {})) for p in PLANTS]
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
            sys.exit(1 if failed else 0)
        seeds = HALVES[a.half] if a.half else range(a.seed, a.seed + a.worlds)
        printed, a.keep = not a.keep, a.keep or a.workdir  # in a round of the suites a fallen world's logs are kept with those of the others
        with concurrent.futures.ThreadPoolExecutor(a.jobs) as pool:
            def play(seed):
                if a.minutes and time.time() - began > a.minutes * 60:
                    return None
                return one(dict(world(seed, a.kind, a.big, old), clocks=clocks), a, root)
            n = 0
            for r in pool.map(play, seeds):
                if not r:
                    continue
                n += 1
                failed += bool(r["falls"])
                say("%s world %s: %s steps, %s letters, %s sure to arrive, %s wakes, %s MB, %s s" % ("FAIL" if r["falls"] else "PASS", r["seed"], *[r.get(k, "?") for k in ("steps", "letters", "sure", "wakes", "mb", "secs")]))
                for k, t in r["falls"][:8]:
                    say("     %s: %s" % (k, t.replace("\n", "\n       ")[:900]))
                for t in r.get("slow", []):
                    say("     slow: " + t)
                if r["falls"] and printed:
                    say(tell(world(r["seed"], a.kind, a.big, old)) + "\n" + "\n".join(r["told"]))
        say("%d worlds, %d fell, %.0f s" % (n, failed, time.time() - began))
    finally:
        shutil.rmtree(root, ignore_errors=True)
        if a.workdir:
            os.makedirs(a.workdir, exist_ok=True)
    suite_end.reached()
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()

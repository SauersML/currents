#!/usr/bin/env python3
"""A computer's folder is put back from a copy, and somebody was taken out of a private current since: what is written there
then must not go to them, and the computer learns by itself who is in. Clocks move on Linux only, by tests/lives.c."""
import json, os, re, shutil, subprocess, sys, threading, time
from two_nodes import Network, check, report, suite_args, wait_for

HOUR = 3_600_000
MOSS_EVERY = float(os.environ.get("CURRENTS_BUSY_EVERY", "3"))  # seconds between moss's letters to others
WHO = {"a": "moss", "b": "fern", "c": "wren", "d": "dana"}
HOST = {**{v: k for k, v in WHO.items()}, "lark": "e"}
P, OUT = "moss/plum", ("wren", "dana")
a, work = suite_args("currents")
# The program of an earlier release, for a computer that hasn't been updated: given in the environment, else that scene isn't played.
OLD, OLDEST = os.environ.get("CURRENTS_OLD_NODE"), os.environ.get("CURRENTS_OLDEST_NODE")
# A folder that gets the logs and stores of each scene with a red check, whole: of the work folder only 40 MB stay.
KEEP = os.environ.get("CURRENTS_PUT_BACK_KEEP")
# A third one, which most have beside a new one: the scenes with a computer that hasn't been updated are played with it as well.
RECENT = os.environ.get("CURRENTS_RECENT_NODE")


def version(node):
    v = subprocess.run([node, "--version"], capture_output=True, text=True, timeout=60).stdout.split()[-1:]
    n = tuple(int(x) for x in re.findall(r"\d+", v[0])[:3]) if v else ()
    return n if len(n) == 3 else sys.exit("%s doesn't say its version" % node)


# 0.5.17 and later can tell a computer that was put back who was taken out, earlier ones can't: what is right in a scene goes by that.
VERSION = {node: version(node) for node in (OLD, OLDEST, RECENT) if node}
for node, v in VERSION.items():
    print("an earlier release: %s, %s who was taken out" % (".".join(map(str, v)), "can tell" if v >= (0, 5, 17) else "can't tell"), flush=True)
CLOCKS, SHIM = sys.platform == "linux", os.path.join(work, "lives.so")
if CLOCKS:
    subprocess.run(["cc", "-shared", "-fPIC", "-O1", "-o", SHIM, os.path.join(os.path.dirname(os.path.abspath(__file__)), "lives.c"), "-ldl"], check=True)


class Scene:
    """moss, fern, wren and dana, a computer each. KEYS: the copy has fern's key files. HOURS: from the copy to the removal.
    OPEN: the current is open, wren and dana are guests at the other two. OLD: the computers with the earlier release.
    LARK: a fifth one, who is in no current. VOUCHED: wren's and dana's computers aren't in fern's trust file, moss vouches for them.
    TWO: whoever that names is at home on a second computer, too. KEY: how moss gets a new key: "rotate", "revoke" (after it), "compromised"."""

    def __init__(self, name, keys=False, hours=0, open=False, old="", lark=False, release=None, vouched=False, two="", key=""):
        self.name, self.keys, self.hours, self.open, self.old, self.vouched, self.key = name, keys, hours, open, old, vouched, key
        self.who = dict(WHO, **({"e": "lark"} if lark else {}), **({"f": two} if two else {}))
        self.red, self.began = False, time.monotonic()
        self.dir = os.path.join(work, name.replace(" ", "-").replace(",", ""))
        os.makedirs(os.path.join(self.dir, "home")); os.makedirs(os.path.join(self.dir, "n"))
        self.clock, now = os.path.join(self.dir, "clock"), int(time.time() * 1000)
        self.off = (now // (6 * HOUR) + 1) * 6 * HOUR + HOUR // 2 - now if CLOCKS else 0  # half an hour into a stretch
        self.move(0)
        self.net = Network(a.bin, os.path.join(self.dir, "n"), {h: [n] for h, n in self.who.items()}, 2, a.currents)
        self.env = {"HOME": os.path.join(self.dir, "home"), **({"LD_PRELOAD": SHIM, "LIVES_CLOCK": self.clock} if CLOCKS else {})}
        for h, n in self.who.items():
            self.net.agent(h, n, HOST[n] if h == "f" else None)
            self.net.nodes[h].env = self.env
        if vouched:
            self.net.trust("b", ["a", "b"], seq=2)
        for h in old:
            self.net.nodes[h].bin = release or OLD
        self.untold = bool(old) and VERSION[release or OLD] < (0, 5, 17)  # the computers of OLD can't say who was taken out
        for h in ("a" if vouched else "ab") if open else "":  # wren's and dana's computers are trusted for their own names only
            self.net.trust(h, self.net.names, seq=2, scoped=("c", "d"),
                           change=lambda b: b["scoped"].__setitem__(slice(None), [dict(x, share=["moss", "fern"]) for x in b["scoped"]]))
        self.data, self.copy = os.path.join(self.net.work, "data-b"), os.path.join(self.dir, "copy")

    def move(self, hours):
        self.off += hours * HOUR
        with open(self.clock + ".new", "w") as f:
            f.write(str(self.off))
        os.replace(self.clock + ".new", self.clock)

    def check(self, what, ok, *more):
        now, self.red = time.time(), self.red or not ok
        at = [time.strftime("%H:%M:%SZ", time.gmtime(x)) for x in (now, now + self.off / 1000)]
        return check("%s: %s" % (self.name, what), ok, " ".join(["[%s, second %.0f, %s in the nodes' logs]" % (at[0], time.monotonic() - self.began, at[1]), *map(str, more)]))

    def cl(self, who, *w):
        return self.net.client(HOST[who], *w, timeout=150, **self.env)

    def send(self, t, *more):
        return self.cl("fern", "current", "send", *(["--open"] if self.open else []), *more, P, t)

    def told(self, who, t):
        return t in self.cl(who, "read", "--peek", "--latest", "60")[1]

    def told_all(self, who):
        return self.cl(who, "read", "--peek", "--latest", "60")[1]

    def has(self, who, t):
        return t in self.cl(who, "current", "read", "--latest", "90", P)[1] or t in self.cl(who, "read", "--peek", "--latest", "60")[1]

    def members(self, who, h=None):
        out = self.net.client(h or HOST[who], "current", "info", P, timeout=150, **self.env)[1]
        return {n for n in HOST if n in out.split("members:")[-1].split("new members")[0]}

    def begin(self):
        ok = self.net.start() and wait_for(lambda: all(n in self.cl("moss", "who")[1] for n in ("fern", "wren", "dana"))
                                           and (self.vouched or "wren" in self.cl("fern", "who")[1]), timeout=90, every=1)[0]
        if ok and "f" in self.who:  # a current is sealed to the computers known by then: one that is heard of later doesn't get it
            knows = lambda h: self.query(h, "SELECT count(*) FROM certs WHERE node = '%s'" % self.net.pub["f"])[0] > 0
            ok = self.check("moss's and fern's computers know %s's second one" % self.who["f"], *wait_for(lambda: knows("a") and knows("b"), timeout=60, every=1))
        rc, out = self.cl("moss", "current", "new", "plum", *(["--open"] if self.open else []), "@fern", "@wren", "@dana")
        ok = ok and rc == 0 and wait_for(lambda: self.members("fern") == set(WHO.values()), timeout=60, every=1)[0]
        if ok and "f" in self.who:  # the second computer of one of them has to have it as well, before anybody writes there
            n = self.who["f"]
            there, secs = wait_for(lambda: self.members(n, "f") == set(WHO.values()), timeout=60, every=1)
            ok = self.check("%s's second computer knows who is in" % n, there, "after %.0f s%s" % (secs, "" if there else ": " + self.net.client("f", "current", "info", P, timeout=150, **self.env)[1]))
        self.send("words for all four")
        return self.check("all four read each other", ok and wait_for(lambda: all(self.has(n, "words for all four") for n in OUT), timeout=60, every=1)[0], out)

    def take_copy(self, on=True):
        b = self.net.nodes["b"]
        b.stop()
        shutil.copytree(self.data, self.copy, ignore=shutil.ignore_patterns(*([] if self.keys else ["encryption-keys"]), "*.lock"))
        if on:
            b.start()

    def epoch(self):
        return int(time.time() * 1000 + self.off) // (6 * HOUR)

    def pass_time(self, hours):
        for _ in range(hours // 6):  # one stretch after the other, as on computers that are on all day
            self.move(6)
            # A node looks every 30 seconds whether it needs a new key.
            lacks = lambda: [h for h, n in self.net.nodes.items() if n.proc
                             and not os.path.exists(os.path.join(self.net.work, "data-" + h, "encryption-keys", "%d.seed" % self.epoch()))]
            if not wait_for(lambda: not lacks(), timeout=60, every=1)[0]:
                self.check("every node has its key of the new stretch", False, "not: %s" % lacks())
        time.sleep(4)  # the others hear of it

    def query(self, h, sql):
        p = subprocess.run([self.net.nodes[h].bin, "query", os.path.join(self.net.work, h + ".json"), sql], capture_output=True, text=True, timeout=60)
        if p.returncode:
            raise RuntimeError("query at %s: %s" % (h, p.stderr[-300:]))
        return [json.loads(x)[0] for x in p.stdout.splitlines() if x]

    def knows_key(self, h, of):
        """Whether H's computer has OF's key of now."""
        return self.query(h, "SELECT epoch FROM node_hybrid_keys WHERE node = '%s'" % self.net.pub[of]) == [self.epoch()]

    def notes(self, who):
        return self.told_all(who).count("may stay shut here for good")

    def take_out(self, fern_on=True):
        for n in OUT:
            self.cl("moss", "current", "remove", P, "@" + n)
        ok = self.members("moss") == {"moss", "fern"} and (not fern_on or wait_for(lambda: self.members("fern") == {"moss", "fern"}, timeout=60, every=1)[0])
        self.check("wren and dana are out", ok)

    def between(self):  # a letter of fern's that the copy lacks: that it comes back is a sign, so it has to have left before the node is stopped
        t = "between the copy and now"
        self.check("a letter after the copy reaches moss", self.send(t)[0] == 0 and wait_for(lambda: self.has("moss", t), timeout=60, every=1)[0])

    def put_back(self, on=True, store_only=False):
        b = self.net.nodes["b"]
        b.stop()
        if store_only:  # as docs/security.md says it: the store alone, beside the key files of today
            for n in os.listdir(self.data):
                if n.startswith("mail.sqlite"):
                    os.rename(os.path.join(self.data, n), os.path.join(self.dir, "lost-" + n))
            for n in os.listdir(self.copy):
                if n.startswith("mail.sqlite"):
                    shutil.copy2(os.path.join(self.copy, n), self.data)
        else:
            os.rename(self.data, self.data + "-lost")
            shutil.copytree(self.copy, self.data)
        if on:
            b.start()

    def taken_back(self):
        """What fern was told of letters that went to those who are out."""
        return "".join(x + "\n" for x in self.told_all("fern").splitlines() if "can't be taken back: " in x)

    def nobody_else_reads(self, letters):
        # A held letter is written again, as `send` asks for it, until moss has it.
        for t in letters:
            wait_for(lambda: self.send(t)[0] == 0, timeout=120, every=3)
            self.check("moss reads %r" % t, wait_for(lambda: self.has("moss", t), timeout=60, every=2)[0])
        time.sleep(10)
        for n in OUT:
            got = [t for t in letters if self.has(n, t)]
            self.check("%s reads nothing of it" % n, not got, "read: %s%s" % (got, "\n" + self.taken_back() + self.cl("fern", "current", "read", "--latest", "6", P)[1] if got else ""))
        self.check("fern's computer knows who is in", self.members("fern") == {"moss", "fern"}, sorted(self.members("fern")))

    def run(self, story):
        self.began = time.monotonic()
        try:
            if self.begin():
                story(self)
        except BaseException as e:  # in a thread: without this the suite would end green
            self.check("played to its end", False, repr(e))
            raise
        finally:
            self.net.stop()
            if self.red and KEEP:
                shutil.copytree(self.net.work, os.path.join(KEEP, os.path.basename(self.dir)), ignore=shutil.ignore_patterns("*.lock", "*.sock"), dirs_exist_ok=True)


def came_back(s):
    s.take_copy()
    s.pass_time(s.hours)
    s.take_out()
    s.between()
    s.put_back()
    s.nobody_else_reads(["letter one", "letter two", "letter three"])
    if s.hours or not s.keys:
        time.sleep(5)
        n = s.notes("fern")
        s.check("fern hears once that letters stay shut, and until when", n == 1, "%d notes" % n)
        s.check("fern hears who is out", s.told("fern", "No longer in it: dana, wren"), s.cl("fern", "read", "--peek", "--latest", "4")[1][-900:])


def later(s):  # the keys change once more between the putting back and the first word
    s.take_copy()
    s.take_out()
    s.put_back()
    time.sleep(8)
    s.pass_time(6)
    s.nobody_else_reads(["letter one, later", "letter two, later"])


def again(s):  # taken out only after the putting back, in the same stretch
    s.take_copy()
    s.between()
    s.put_back()
    time.sleep(8)
    s.take_out(fern_on=False)
    time.sleep(6)  # as long as any change takes to come
    s.nobody_else_reads(["letter one, taken out since"])


def only_off(s):  # not put back: off for a day. It must not be held up.
    s.net.nodes["b"].stop()
    s.pass_time(s.hours)
    s.take_out(fern_on=False)
    s.net.nodes["b"].start()
    wait_for(lambda: s.members("fern") == {"moss", "fern"}, timeout=60, every=1)
    t = time.monotonic()
    rc, out = s.send("back from a day off")
    s.check("nobody hears of a lost key", not s.told("fern", "may stay shut here for good"))
    s.check("a computer that was only off sends at once", rc == 0 and time.monotonic() - t < 15, "%.0f s: %s" % (time.monotonic() - t, out[-300:]))
    s.nobody_else_reads(["and one more"])


def each_anew(s):  # the node runs for one command at a time: what was written before it was in touch with the others can go to wren
    s.take_copy()
    s.pass_time(s.hours)
    s.take_out()
    s.between()
    s.put_back(on=False)
    b, log, after, sent = s.net.nodes["b"], os.path.join(s.net.work, "b.log"), [], []

    def noticed():
        with open(log, encoding="utf-8", errors="replace") as f:
            return "put back from an earlier copy" in f.read()
    for i in range(10):
        b.start()
        knew, t = noticed(), "start %d of ten" % i
        if s.send(t)[0] == 0:
            sent.append(t)
            if knew:
                after.append(t)
        b.stop()
    s.check("a node that runs for one command at a time notices it", noticed())
    b.start()
    wait_for(lambda: s.members("fern") == {"moss", "fern"}, timeout=90, every=2)
    time.sleep(10)
    got = [t for t in sent if s.has("wren", t) or s.has("dana", t)]
    print("%s: sent %s; after it was noticed: %s; read by wren or dana: %s" % (s.name, sent, after, got), flush=True)
    s.check("nothing written after that goes to wren or dana", not set(got) & set(after), got)
    s.check("one start is enough", len(got) <= 1, got)
    if got and not s.untold:
        s.check("fern hears which one went to them", s.told("fern", "What was written on this computer after that went to their computers"))


def waits(s):  # a letter with a delay was in the copy
    s.net.nodes["b"].stop()
    s.net.nodes["b"].cfg["send_delay_s"] = 45
    s.net.nodes["b"].start()
    time.sleep(6)
    rc, out = s.send("written before, still waiting")
    s.check("it waits", rc == 0, out)
    s.take_copy(on=False)
    s.take_out(fern_on=False)
    s.put_back()
    time.sleep(75)
    s.check("it goes to nobody", not any(s.has(n, "still waiting") for n in ("moss",) + OUT))
    s.check("fern hears that it did not go", s.told("fern", "has not left this computer and won't: " + ("this computer's mail was put back" if s.untold else "dana, wren are")), s.cl("fern", "read", "--peek", "--latest", "5")[1][-900:])


def to_an_old_one(s):  # moss's computer has the earlier release: it can't give the changes, so the word is the way out
    s.take_copy()
    s.pass_time(s.hours)
    s.take_out()
    s.between()
    s.put_back()
    s.check("fern's own later letter comes back and is a sign", wait_for(lambda: s.send("a try")[0] != 0, timeout=60, every=3)[0])
    rc, out = s.send("letter by the word")
    s.check("it says whose answer is missing and names all four", rc != 0 and "--to-these " in out and "computer of" in out and "moss" in out and all((n in out) == (s.old == "acd") for n in OUT), out)
    word = out.split("--to-these ")[-1][:8]
    s.check("a wrong word is refused", s.send("letter by a wrong word", "--to-these", "00000000")[0] != 0)
    rc, more = s.send("letter by the word", "--to-these", word)
    s.check("with the word it goes out", rc == 0 and wait_for(lambda: s.has("moss", "letter by the word"), timeout=60, every=2)[0], more)
    s.check("the word was for one", s.send("one more without it")[0] != 0)
    rc, out = s.cl("fern", "current", "add", P, "@lark")
    s.check("an add is held, too, and has a word", rc != 0 and "--to-these " in out and "lark" in out, out)
    s.check("lark got nothing", not s.has("lark", "words for all four"))
    rc, more = s.cl("fern", "current", "add", P, "@lark", "--to-these", out.split("--to-these ")[-1][:8])
    s.check("with it lark is in", rc == 0 and wait_for(lambda: s.has("lark", "words for all four"), timeout=60, every=2)[0], more)


def beside_an_old_one(s):  # moss's computer has an earlier release that can tell who was taken out: nothing is held for long, and no word is needed
    came_back(s)
    rc, out = s.cl("fern", "current", "add", P, "@lark")
    s.check("an add needs no word", rc == 0 and wait_for(lambda: s.has("lark", "words for all four"), timeout=60, every=2)[0], out)


def noticed(s, h="b"):
    with open(os.path.join(s.net.work, h + ".log"), encoding="utf-8", errors="replace") as f:
        return "put back from an earlier copy" in f.read()


def store_alone(s):
    s.take_copy()
    s.pass_time(s.hours)
    s.take_out()
    s.between()
    s.put_back(store_only=True)
    s.nobody_else_reads(["letter one", "letter two"])


def nobody_there(s, first="acd"):  # fern writes before its computer has reached any other: that letter can go to wren, and fern hears of it
    s.take_copy()
    s.pass_time(s.hours)
    s.take_out()
    s.put_back(on=False)
    for h in "acd":
        s.net.nodes[h].stop()
    s.net.nodes["b"].start()
    rc, out = s.send("while the others were off")
    print("%s: %s" % (s.name, out), flush=True)
    tries = []  # other words each time: one from before this computer has noticed anything can go to wren, none after that

    def held():
        t = "only wren is there, try %d;" % (len(tries) + 1)
        tries.append((t, *s.send(t)))
        return tries[-1][1] != 0
    if first != "acd":  # two that surely go before: nobody is there yet who could show this computer anything
        s.check("two more go out before anybody is there", not held() and not held(), tries[-1][2])
    for h in first:
        s.net.nodes[h].start()
    if first != "acd":  # wren's computer is there a minute before the others
        s.check("wren gets that letter", wait_for(lambda: s.has("wren", "while the others were off"), timeout=60, every=2)[0])
        s.check("the next one is held", wait_for(held, timeout=30, every=1)[0], tries[-1][2])
        before = len(tries) - 1
        for _ in range(3):
            s.check("and so is each after it", held(), tries[-1][2])
        for h in "acd".replace(first, ""):
            s.net.nodes[h].start()
    s.nobody_else_reads(["letter one", "letter two"])
    if first != "acd":
        read = [t for t, *_ in tries[before:] if any(s.has(n, t) for n in OUT)]
        s.check("wren and dana get none of those that were held", not read, read)
        told = s.taken_back()
        # "posted ID in moss/plum, private, for dana, moss, wren"
        untold = [t for t, rc, out in tries[:before] if (any(n in out.split("posted ")[-1] for n in OUT) or any(s.has(n, t) for n in OUT))
                  and out.split("posted ")[-1][:8] not in told]
        s.check("fern hears of each that went before", not untold, "%d went before; not told of: %s\n%s" % (before, untold, told))
    got = [n for n in OUT if s.has(n, "while the others were off")]
    print("%s: sent %s, read by %s" % (s.name, rc == 0, got), flush=True)
    s.check("fern hears of the letter that went to them", rc == 0 and got and s.told("fern", "can't be taken back: " + out.split("posted ")[-1][:8]), s.cl("fern", "read", "--peek", "--latest", "4")[1][-1200:])


def wren_first(s):
    nobody_there(s, "c")


def own_lost(s):  # fern made a current after the copy, and took wren out of it: both are lost with the folder, and wren's computer knows only of the first
    a_, c, own, t = s.net.nodes["a"], s.net.nodes["c"], "fern/pear", "while moss is off"
    s.take_copy()
    s.cl("fern", "current", "new", "pear", "@moss", "@wren")
    s.cl("fern", "current", "send", own, "words for three")
    ok = wait_for(lambda: all("words for three" in s.cl(n, "current", "read", own)[1] for n in ("wren", "moss")), timeout=60, every=1)[0]
    c.stop()
    s.net.nodes["d"].stop()
    rc, out = s.cl("fern", "current", "remove", own, "@wren")
    s.cl("fern", "current", "send", own, "words for two")
    s.check("wren is in and out again", ok and rc == 0 and wait_for(lambda: "words for two" in s.cl("moss", "current", "read", own)[1], timeout=60, every=1)[0], out)
    a_.stop()
    s.put_back(on=False)
    c.start()
    s.net.nodes["b"].start()
    s.check("the lost current is there again", wait_for(lambda: s.cl("fern", "current", "info", own)[0] == 0, timeout=90, every=1)[0])
    rc, out = s.cl("fern", "current", "send", own, t)
    s.check("held while moss's computer hasn't answered", rc != 0 and "--to-these " in out, out)
    a_.start()
    s.check("fern can write there again", wait_for(lambda: s.cl("fern", "current", "send", own, "moss is there")[0] == 0, timeout=90, every=2)[0])
    time.sleep(8)
    out = s.cl("wren", "current", "read", own)[1]
    s.check("wren reads neither", t not in out and "moss is there" not in out, out[-300:])


def vouched_alone(s):  # fern's computer knows wren's and dana's only by moss's word for them, and is alone when it is back
    a_, t = s.net.nodes["a"], "while moss is off"
    s.take_copy()
    s.take_out()
    a_.stop()
    s.put_back()
    time.sleep(5)
    rc, out = s.send(t)
    s.check("held while moss's computer hasn't answered", rc != 0 and "--to-these " in out, out)
    a_.start()
    s.nobody_else_reads(["moss is there"])
    s.check("wren and dana got nothing", not any(s.has(n, t) for n in OUT))


def ended_key(s):  # wren adds lark after the copy, and wren's key is ended then: where it came before, it counts, and on fern's computer never
    s.take_copy()
    s.between()
    rc, out = s.cl("wren", "current", "add", P, "@lark")
    s.check("lark is in", rc == 0 and wait_for(lambda: all("lark" in s.members(n) for n in ("moss", "dana", "fern")), timeout=60, every=1)[0], out)
    p = subprocess.run([s.net.nodes["c"].bin, "revoke", os.path.join(s.net.work, "c.json"), "wren"], capture_output=True, text=True, timeout=60, env={**os.environ, **s.env})
    s.check("wren's key is ended", p.returncode == 0 and "revoked wren" in p.stdout, p.stdout + p.stderr)
    ended = lambda h: s.query(h, "SELECT count(*) FROM revocations WHERE node = '%s'" % s.net.pub["c"])[0] == 1
    s.check("the others know of it", wait_for(lambda: ended("a") and ended("d"), timeout=60, every=1)[0])
    s.put_back()
    s.check("noticed, and fern's computer knows of it", wait_for(lambda: noticed(s) and ended("b"), timeout=60, every=1)[0])
    ok, took = wait_for(lambda: s.send("after a change that doesn't count")[0] == 0, timeout=120, every=3)
    s.check("fern is free by itself", ok, s.send("is it held")[1][-600:])
    s.check("that change counts for nothing here", "lark" not in s.members("fern"), sorted(s.members("fern")))
    time.sleep(10)
    s.check("lark got nothing", not s.has("lark", "after a change that doesn't count"))


def makers_key(s):  # moss takes wren out after the copy, and has a new key then: on fern's computer that removal can count or not
    own, k = "fern/pear", lambda n: os.path.join(s.dir, "moss-%d.json" % n)
    moss = lambda *w: s.net.client("a", *w, timeout=150, PATH=os.path.dirname(os.path.abspath(a.bin)) + os.pathsep + os.environ["PATH"], **s.env)
    rc, out = moss("identity", "incept", "--next-out", k(1), "--no-witnesses")
    log = lambda h: s.query(h, "SELECT count(*) FROM kel_objects")[0]
    s.check("moss has a log of its keys, and fern's computer knows it", rc == 0 and wait_for(lambda: log("b") >= 1, timeout=60, every=1)[0], out)
    s.cl("fern", "current", "new", "pear", "@moss", "@dana")
    s.cl("fern", "current", "send", own, "words for three")
    s.check("fern has a current, too", wait_for(lambda: "words for three" in s.cl("moss", "current", "read", own)[1], timeout=60, every=1)[0])
    s.take_copy()
    s.between()
    rc, out = s.cl("moss", "current", "remove", P, "@wren")
    s.check("wren is out", rc == 0 and wait_for(lambda: all("wren" not in s.members(n) for n in ("moss", "dana", "fern")), timeout=60, every=1)[0], out)
    rc, out = moss("identity", "rotate", *(["--compromised"] if s.key == "compromised" else []), "--rotation-key", k(1), "--next-out", k(2), "--wait", "90")
    s.check("moss has a new key", rc == 0 and "rotated to" in out, out)
    if s.key == "revoke":
        p = subprocess.run([s.net.nodes["a"].bin, "revoke", os.path.join(s.net.work, "a.json"), "moss"], capture_output=True, text=True, timeout=60, env={**os.environ, **s.env})
        s.check("the one before is ended", p.returncode == 0 and "revoked moss" in p.stdout, p.stdout + p.stderr)
    s.check("dana's computer knows of it", wait_for(lambda: log("d") >= 2 and (s.key != "revoke" or s.query("d", "SELECT count(*) FROM revocations")[0]), timeout=60, every=1)[0])
    s.put_back()
    s.check("noticed", wait_for(lambda: noticed(s), timeout=60, every=1)[0])
    s.check("another current of fern's is free", wait_for(lambda: s.cl("fern", "current", "send", own, "in the other one")[0] == 0, timeout=90, every=2)[0])
    t = ["words %d after it" % i for i in range(6)]
    if s.key == "rotate":  # the key before counts for some time, so the removal does
        s.check("fern is free, and wren is out", wait_for(lambda: s.send(t[0])[0] == 0, timeout=90, every=2)[0] and "wren" not in s.members("fern"), s.send(t[1])[1][-700:])
    else:
        time.sleep(15)  # more than two questions to each computer
        rc, out = s.send(t[0])
        s.check("held, and it says what to do", rc != 0 and "current remove %s @wren" % P in out and "--to-these " in out, out)
        s.net.nodes["b"].stop()
        s.net.nodes["b"].start()
        time.sleep(15)
        rc, out = s.send(t[1])
        s.check("held also after a new start", rc != 0 and "current remove %s @wren" % P in out, out)
        s.check("the other one is still free", s.cl("fern", "current", "send", own, "in the other one, again")[0] == 0)
        rc, out = s.cl("moss", "current", "remove", P, "@wren")
        s.check("moss takes wren out once more", rc == 0, out)
        s.check("fern is free by itself", wait_for(lambda: s.send(t[2])[0] == 0, timeout=90, every=2)[0], s.send(t[3])[1][-700:])
        s.check("wren is out on fern's computer", "wren" not in s.members("fern"), sorted(s.members("fern")))
    s.check("dana reads fern", s.send(t[4])[0] == 0 and wait_for(lambda: s.has("dana", t[4]), timeout=60, every=2)[0])
    got = [x for x in t if s.has("wren", x)]
    s.check("wren got nothing", not got, got)


def leavers_key(s):  # wren leaves after the copy, and gives up the key it did that with: on fern's computer that never counts
    k = lambda n: os.path.join(s.dir, "wren-%d.json" % n)
    wren = lambda *w: s.net.client("c", *w, timeout=150, PATH=os.path.dirname(os.path.abspath(a.bin)) + os.pathsep + os.environ["PATH"], **s.env)
    rc, out = wren("identity", "incept", "--next-out", k(1), "--no-witnesses")
    log = lambda h: s.query(h, "SELECT count(*) FROM kel_objects")[0]
    s.check("wren has a log of its keys, and fern's computer knows it", rc == 0 and wait_for(lambda: log("b") >= 1, timeout=60, every=1)[0], out)
    s.take_copy()
    s.between()
    rc, out = s.cl("wren", "current", "leave", P)
    s.check("wren left", rc == 0 and wait_for(lambda: all("wren" not in s.members(n) for n in ("moss", "dana", "fern")), timeout=60, every=1)[0], out)
    rc, out = wren("identity", "rotate", "--compromised", "--rotation-key", k(1), "--next-out", k(2), "--wait", "90")
    s.check("wren has a new key", rc == 0 and "rotated to" in out, out)
    s.check("dana's computer knows of it", wait_for(lambda: log("d") >= 2, timeout=60, every=1)[0])
    s.put_back()
    s.check("noticed", wait_for(lambda: noticed(s), timeout=60, every=1)[0])
    time.sleep(15)  # more than two questions to each computer
    t = ["words %d after it" % i for i in range(4)]
    rc, out = s.send(t[0])
    s.check("held, and it says what to do", rc != 0 and "wren left " + P in out and "current remove %s @wren" % P in out and "--to-these " in out, out)
    rc, out = s.cl("moss", "current", "remove", P, "@wren")
    s.check("moss takes wren out", rc == 0, out)
    s.check("fern is free by itself", wait_for(lambda: s.send(t[1])[0] == 0, timeout=90, every=2)[0], s.send(t[2])[1][-700:])
    s.check("dana reads fern", s.send(t[3])[0] == 0 and wait_for(lambda: s.has("dana", t[3]), timeout=60, every=2)[0])
    got = [x for x in t if s.has("wren", x)]
    s.check("wren got nothing", not got, got)


def vouched_adds(s):  # wren, for whom only moss vouches, adds lark after the copy
    s.take_copy()
    rc, out = s.cl("wren", "current", "add", P, "@lark")
    s.check("lark is in", rc == 0 and wait_for(lambda: all("lark" in s.members(n) for n in ("moss", "fern")), timeout=90, every=1)[0], out)
    s.put_back()
    s.check("fern is free by itself", wait_for(lambda: s.send("after that add")[0] == 0, timeout=120, every=3)[0], s.send("is it held")[1][-600:])
    s.check("lark is in there, too", wait_for(lambda: "lark" in s.members("fern"), timeout=30, every=2)[0], sorted(s.members("fern")))
    s.check("lark reads fern", wait_for(lambda: s.send("for lark, too")[0] == 0 and s.has("lark", "for lark, too"), timeout=60, every=5)[0], s.send("for whom is this")[1][-600:])


def own_first(s):  # fern's second computer took wren out of a current of fern's, nobody else has heard of it, and it is off
    own, b, f, t = "fern/pear", s.net.nodes["b"], s.net.nodes["f"], "while only fern's second one knows"
    s.cl("fern", "current", "new", "pear", "@moss", "@wren")
    s.cl("fern", "current", "send", own, "words for three")
    s.check("all three are in it", wait_for(lambda: all("words for three" in s.cl(n, "current", "read", own)[1] for n in ("moss", "wren")), timeout=60, every=1)[0])
    s.check("the second one, too", wait_for(lambda: "words for three" in s.net.client("f", "current", "read", own, timeout=150, **s.env)[1], timeout=60, every=1)[0])
    s.take_copy(on=False)
    for h in "acd":
        s.net.nodes[h].stop()
    rc, out = s.net.client("f", "current", "remove", own, "@wren", timeout=150, **s.env)
    s.check("fern's second one takes wren out", rc == 0, out)
    f.stop()
    s.put_back(on=False)
    for h in "acdb":
        s.net.nodes[h].start()
    went, end, said = [], time.monotonic() + 45, ""
    while time.monotonic() < end and not went:  # moss's and wren's computers answer meanwhile
        no, said = s.cl("fern", "current", "send", own, t)
        went += [t] * (no == 0)
        time.sleep(2)
    s.check("held until fern's second one has answered", not went and "The computer of fern" in said, said)
    f.start()
    s.check("free when it is back", wait_for(lambda: s.cl("fern", "current", "send", own, "it is back")[0] == 0, timeout=90, every=2)[0])
    time.sleep(8)
    got = s.cl("wren", "current", "read", own)[1]
    s.check("wren reads neither", t not in got and "it is back" not in got, got[-300:])


def one_home(s):  # moss's second computer missed the removal, and is the only one there
    s.take_copy()
    s.net.nodes["f"].stop()
    s.take_out()
    s.put_back(on=False)
    for h in "acd":
        s.net.nodes[h].stop()
    s.net.nodes["f"].start()
    s.net.nodes["b"].start()
    time.sleep(20)
    rc, out = s.send("only one of moss's is there")
    s.check("held while moss's other computer hasn't answered", rc != 0 and "--to-these " in out, out)
    for h in "acd":
        s.net.nodes[h].start()
    s.nobody_else_reads(["both are there"])
    s.check("wren and dana got nothing", not any(s.has(n, "only one of moss's") for n in OUT))


def shut_and_late(s):  # moss takes them out with the lost key and goes off; fern's computer is off, too, and gets that letter 13 hours later
    s.take_copy()
    s.put_back()
    s.check("fern is free again", wait_for(lambda: s.send("free again")[0] == 0, timeout=90, every=2)[0])
    time.sleep(5)
    s.net.nodes["b"].stop()
    s.take_out(fern_on=False)
    time.sleep(5)
    s.net.nodes["a"].stop()
    s.pass_time(12)
    s.move(1)
    time.sleep(5)
    s.net.nodes["b"].start()
    time.sleep(45)
    t = "while moss is off"
    s.check("held, as moss doesn't answer", s.send(t)[0] != 0)
    s.net.nodes["b"].stop()
    s.net.nodes["b"].start()
    rc, out = s.cl("fern", "current", "send", P, t)
    s.check("held from the first post on after a new start", rc != 0, out)
    s.net.nodes["a"].start()
    s.nobody_else_reads(["moss is back"])
    s.check("wren and dana got nothing", not any(s.has(n, t) for n in OUT))


def second_home(s):  # moss's second computer takes them out with the lost key and goes off; only that one's answer counts then
    f = s.net.nodes["f"]
    s.take_copy()
    s.put_back()
    s.check("fern is free again", wait_for(lambda: s.send("free again")[0] == 0, timeout=90, every=2)[0])
    time.sleep(5)
    s.net.nodes["b"].stop()
    s.net.nodes["a"].stop()
    ok = [s.net.client("f", "current", "remove", P, "@" + n, timeout=150, **s.env)[0] == 0 for n in OUT]
    time.sleep(8)  # wren's and dana's computers have it, to pass it on
    f.stop()
    s.net.nodes["b"].start()
    time.sleep(45)
    t = "while that one is off"
    rc, out = s.send(t)
    s.check("held for moss's second computer", all(ok) and rc != 0 and "The computer of moss" in out, out)
    s.net.nodes["a"].start()
    f.start()
    s.nobody_else_reads(["both of moss's are back"])
    s.check("wren and dana got nothing", not any(s.has(n, t) for n in OUT))


def second_only(s):  # only fern had got the removal of moss's second computer, and lost it: learned when that one is back
    f, t = s.net.nodes["f"], "while only the second one knows"
    s.take_copy()
    for h in "acd":
        s.net.nodes[h].stop()
    rc, out = s.net.client("f", "current", "remove", P, "@wren", timeout=150, **s.env)
    s.check("fern gets the removal", rc == 0 and wait_for(lambda: "wren" not in s.members("fern"), timeout=60, every=1)[0], out)
    f.stop()
    s.put_back(on=False)
    for h in "acd":
        s.net.nodes[h].start()
    s.net.nodes["b"].start()
    s.check("free when the others have answered", wait_for(lambda: s.send(t)[0] == 0, timeout=90, every=2)[0])
    out = s.cl("fern", "current", "read", "--latest", "3", P)[1]
    s.check("wren is still in it, as far as anybody there knows", wait_for(lambda: s.has("wren", t), timeout=60, every=2)[0])
    f.start()
    s.check("wren is out when it is back", wait_for(lambda: "wren" not in s.members("fern"), timeout=90, every=2)[0], sorted(s.members("fern")))
    s.check("fern hears of wren and of that post", wait_for(lambda: s.told("fern", "No longer in it: wren. What was written on this computer after that went to them as well"), timeout=30, every=2)[0],
            out + s.cl("fern", "read", "--peek", "--latest", "4")[1][-900:])
    rc, out = s.send("wren is out now")
    time.sleep(8)
    s.check("the next one doesn't go to wren", rc == 0 and not s.has("wren", "wren is out now"), out)


def by_another(s):  # moss's second computer stays silent from the putting back on, and dana's hands its removal on
    f, d, t = s.net.nodes["f"], s.net.nodes["d"], "while nobody else is there"
    s.take_copy()
    s.check("words since the copy", s.send("between the copy and now")[0] == 0 and wait_for(lambda: s.has("dana", "between the copy and now"), timeout=60, every=1)[0])
    f.stop()
    s.put_back()
    s.check("noticed, and free without the second one", wait_for(lambda: noticed(s) and s.send("free")[0] == 0, timeout=90, every=2)[0])
    if not s.keys:
        s.pass_time(6)  # from now on letters to fern open again
        s.check("dana's computer has fern's new key", wait_for(lambda: s.knows_key("d", "b"), timeout=60, every=1)[0])
    s.check("dana reads fern", s.send("before the removal")[0] == 0 and wait_for(lambda: s.has("dana", "before the removal"), timeout=60, every=2)[0])
    for h in "abc":
        s.net.nodes[h].stop()
    f.start()
    if not s.keys:  # from dana's computer: with the one before, the removal would be sealed to the lost key
        s.check("moss's second computer has fern's new key", wait_for(lambda: s.knows_key("f", "b"), timeout=90, every=1)[0])
    time.sleep(5)
    rc, out = s.net.client("f", "current", "remove", P, "@wren", timeout=150, **s.env)
    s.check("dana's computer has the removal", rc == 0 and wait_for(lambda: "wren" not in s.members("dana"), timeout=60, every=1)[0], out)
    f.stop()
    d.stop()
    s.net.nodes["b"].start()
    rc, out = s.send(t)
    s.check("fern writes before it can know", rc == 0, out)
    d.start()
    ok = wait_for(lambda: "wren" not in s.members("fern"), timeout=90, every=2)[0]
    shut = s.query("b", "SELECT count(*) FROM messages WHERE mode = 'sealed' AND text IS NULL AND node = '%s'" % s.net.pub["f"])[0]
    s.check("wren is out by dana's computer", ok, "%d letters of the second one are shut here" % shut if ok else "%d letters of the second one are shut here\n%s\n%s\n%s" % (shut, s.cl("fern", "current", "info", P)[1], s.send("is it held")[1], s.cl("fern", "check")[1][-1500:]))
    s.check("fern hears of wren and of that post, though the second one never answers",
            wait_for(lambda: s.told("fern", "No longer in it: wren. What was written on this computer after that went to them as well"), timeout=30, every=2)[0],
            s.cl("fern", "read", "--peek", "--latest", "4")[1][-900:])


def own_second(s):  # fern is at home on a second computer, too, and takes wren out there of a current of its own
    own, f = "fern/pear", s.net.nodes["f"]
    s.cl("fern", "current", "new", "pear", "@moss", "@wren")
    s.cl("fern", "current", "send", own, "words for three")
    s.check("all three are in it", wait_for(lambda: all("words for three" in s.cl(n, "current", "read", own)[1] for n in ("moss", "wren")), timeout=60, every=1)[0])
    s.take_copy()
    s.put_back()
    s.check("fern is free again", wait_for(lambda: s.cl("fern", "current", "send", own, "free again")[0] == 0, timeout=90, every=2)[0])
    time.sleep(5)
    s.net.nodes["b"].stop()
    rc, out = s.net.client("f", "current", "remove", own, "@wren", timeout=150, **s.env)
    time.sleep(8)
    f.stop()
    s.net.nodes["b"].start()
    time.sleep(45)
    t = "while fern's second one is off"
    no, said = s.cl("fern", "current", "send", own, t)
    s.check("held for fern's second computer", rc == 0 and no != 0, "%s | %s" % (out, said))
    f.start()
    s.check("free when it is back", wait_for(lambda: s.cl("fern", "current", "send", own, "it is back")[0] == 0, timeout=90, every=2)[0])
    time.sleep(8)
    got = s.cl("wren", "current", "read", own)[1]
    s.check("wren reads neither", t not in got and "it is back" not in got, got[-300:])


def busy(s):  # moss writes to others all the time: that holds nothing up, and a removal among it is heard of
    s.take_copy()
    s.put_back()
    s.check("the first letter goes out", wait_for(lambda: s.send("the first one")[0] == 0, timeout=90, every=2)[0])
    stop, wrote = threading.Event(), []

    def writes():
        while not stop.is_set() and len(wrote) < 50:
            wrote.append(s.cl("moss", "send", "--to", "wren", "--thread", "other-things", "number %d" % len(wrote))[0])
            stop.wait(MOSS_EVERY)
    w = threading.Thread(target=writes)
    w.start()
    held, slow, after = [], [], []
    for i in range(20):
        if i == 10:
            s.cl("moss", "current", "remove", P, "@dana")
            time.sleep(6)
        t = time.monotonic()
        rc, out = s.send("fern's number %d of twenty" % i)
        if rc != 0 or "put back from an earlier copy" in out:
            held.append(i)
        slow.append(time.monotonic() - t)
        stop.wait(max(0, MOSS_EVERY * 2.5 - slow[-1]))
    stop.set()
    w.join()
    print("%s: moss wrote %d letters, %d refused; of fern's 20 posts held: %s; the slowest took %.1f s" % (s.name, len(wrote), sum(r != 0 for r in wrote), held, max(slow)), flush=True)
    s.check("no post is held for moss's letters to others", not held, held)
    time.sleep(8)
    s.check("dana reads none after the removal", not any(s.has("dana", "fern's number %d of twenty" % i) for i in range(10, 20)))
    s.check("wren reads them all", all(s.has("wren", "fern's number %d of twenty" % i) for i in range(20)))


def fern_too(s):  # fern itself was taken out as well
    s.take_copy()
    s.take_out()
    s.cl("moss", "current", "remove", P, "@fern")
    wait_for(lambda: s.send("a try")[0] != 0, timeout=60, every=2)
    s.put_back()
    s.check("fern can't write there", wait_for(lambda: "no longer in" in s.told_all("fern") or "fern" not in s.members("fern"), timeout=90, every=3)[0], s.cl("fern", "current", "info", P)[1])
    rc, out = s.send("fern is out")
    s.check("its letter is refused and read by nobody", rc != 0 and not any(s.has(n, "fern is out") for n in ("moss",) + OUT), out)


def both(s):  # the maker's computer was put back as well: neither can say what was changed, and the word is the way out
    a_, data, copy = s.net.nodes["a"], os.path.join(s.net.work, "data-a"), os.path.join(s.dir, "copy-a")
    a_.stop()
    shutil.copytree(data, copy, ignore=shutil.ignore_patterns("encryption-keys", "*.lock"))
    a_.start()
    s.take_copy()
    s.take_out()
    a_.stop()
    os.rename(data, data + "-lost")
    shutil.copytree(copy, data)
    s.put_back()
    a_.start()
    time.sleep(15)
    rc, out = s.send("after both")
    s.check("fern's letter is held", rc != 0 and "--to-these " in out, out)
    s.check("wren and dana read nothing of it", not any(s.has(n, "after both") for n in OUT))
    # What is sealed to the lost key never opens there: the program says so, and until when.
    s.check("moss hears that letters stay shut, and until when", s.told("moss", "may stay shut here for good"), s.cl("moss", "read", "--peek", "--latest", "4")[1][-900:])
    rc, more = s.send("after both", "--to-these", out.split("--to-these ")[-1][:8])
    s.check("with the word it goes out", rc == 0, more)
    if CLOCKS:  # until then it is sealed to the key that moss's computer lost, too
        s.pass_time(6)
        s.check("fern's computer has moss's new key", wait_for(lambda: s.knows_key("b", "a"), timeout=60, every=1)[0])
        rc, out = s.send("after both and new keys")
        s.check("the next letter is held as well", rc != 0 and "--to-these " in out, out)
        rc, more = s.send("after both and new keys", "--to-these", out.split("--to-these ")[-1][:8])
        s.check("after a change of keys moss reads what goes out", rc == 0 and wait_for(lambda: s.has("moss", "after both and new keys"), timeout=60, every=2)[0], more)
    rc, out = s.cl("moss", "current", "send", P, "moss after both")
    s.check("moss's letter is held, too", rc != 0 and "--to-these " in out, out)
    time.sleep(10)
    got = [(n, t) for n in OUT for t in ("after both", "after both and new keys") if s.has(n, t)]
    s.check("wren and dana read neither of the two that went out with the word", not got, got)


def two_at_once(s):  # somebody else runs the copy, and fern's own computer runs on
    b, other, own = s.net.nodes["b"], s.data + "-other", s.data + "-own"
    s.take_copy()
    s.take_out()
    shutil.copytree(s.copy, other)

    def run(this, that):  # one of the two at a time, as both have one address here
        b.stop()
        os.rename(s.data, that)
        os.rename(this, s.data)
        b.start()
        time.sleep(15)
    run(other, own)
    first = s.members("fern")
    run(own, other)
    s.check("moss hears of two computers", wait_for(lambda: s.told("moss", "two computers seem to use the key of"), timeout=60, every=3)[0], s.cl("moss", "read", "--peek", "--latest", "3")[1][-900:])
    s.check("fern's own computer goes on", s.send("from fern's own")[0] == 0 and wait_for(lambda: s.has("moss", "from fern's own"), timeout=60, every=2)[0])
    s.cl("moss", "current", "remove", P, "@fern")  # what the copy must not learn of
    run(other, own)
    print("%s: the copy lists first %s, then %s" % (s.name, sorted(first), sorted(s.members("fern"))), flush=True)
    rc, out = s.send("from the copy")
    s.check("the copy's letter is held or refused", rc != 0, out)
    rc, out = s.cl("moss", "one-computer", "b")
    s.check("moss ends it with one command", rc == 0, out)
    s.check("then the copy is told who is in", wait_for(lambda: "fern" not in s.members("fern") or s.members("fern") == {"moss"}, timeout=90, every=3)[0], sorted(s.members("fern")))


def not_covered(s):  # what docs/security.md says of it: nobody else can tell, the key files are there, no letter was written since
    s.take_copy()
    s.pass_time(s.hours)
    s.take_out()
    s.put_back()
    time.sleep(10)
    if not s.untold:
        s.check("it is noticed", wait_for(lambda: noticed(s), timeout=60, every=1)[0])
        return s.nobody_else_reads(["covered"])
    s.send("not covered")
    time.sleep(10)
    s.check("docs/security.md is right that this is not noticed", not noticed(s) and s.has("wren", "not covered"))


def updated(s):  # an older store goes on without a hold, and back to the older release
    was = s.net.nodes["b"].bin
    for h in "abcd":
        s.net.nodes[h].stop()
        s.net.nodes[h].bin = a.bin
        s.net.nodes[h].start()
    t = time.monotonic()
    rc, out = s.send("after the update")
    s.check("after the update a letter goes out at once", rc == 0 and time.monotonic() - t < 15 and wait_for(lambda: s.has("moss", "after the update"), timeout=60, every=2)[0], out)
    s.check("nothing counts as put back", not any(noticed(s, h) for h in "abcd"))
    s.take_out()
    s.nobody_else_reads(["after the update, without the two"])
    s.pass_time(6)
    s.nobody_else_reads(["and after a change of keys"])
    s.check("still nothing counts as put back", not any(noticed(s, h) for h in "abcd"))
    for h in "abcd":
        s.net.nodes[h].stop()
        s.net.nodes[h].bin = was
        s.net.nodes[h].start()
    s.nobody_else_reads(["back on the earlier release"])


def beside(release, name=""):  # the scenes in which others have an earlier release
    story = to_an_old_one if VERSION[release] < (0, 5, 17) else beside_an_old_one
    return [(story, dict(name="moss not updated" + name, keys=True, hours=24, old="a", lark=True, release=release)),
            (story, dict(name="only fern updated" + name, keys=True, hours=24, old="acd", lark=True, release=release)),
            (waits, dict(name="a letter that waits, only fern updated" + name, old="acd", release=release)),
            (not_covered, dict(name="not covered" + name, keys=True, hours=24, old="acd", release=release))]


stories = [(came_back, dict(name="no key files")), (came_back, dict(name="with key files", keys=True)), (again, dict(name="taken out afterwards")),
           (came_back, dict(name="an open one with guests", open=True)), (waits, dict(name="a letter that waits")),
           (fern_too, dict(name="fern taken out as well")), (both, dict(name="the maker put back as well")), (two_at_once, dict(name="two at once")),
           (own_lost, dict(name="a current of fern's own")), (own_lost, dict(name="a current of fern's own with key files", keys=True)), (one_home, dict(name="moss at home on two", two="moss")), (second_home, dict(name="moss's second computer", two="moss")), (own_second, dict(name="fern's second computer", two="fern")),
           (vouched_alone, dict(name="vouched members and moss off", open=True, vouched=True)), (own_first, dict(name="only fern's second one knows", two="fern")),
           (ended_key, dict(name="a change under an ended key", lark=True)), (ended_key, dict(name="a change under an ended key with key files", keys=True, lark=True)),
           *((makers_key, dict(name="moss's new key by %s%s" % (key, " with key files" if keys else ""), key=key, keys=keys))
             for key in ("rotate", "revoke", "compromised") for keys in (False, True)),
           (leavers_key, dict(name="wren left and has a new key")), (leavers_key, dict(name="wren left and has a new key, with key files", keys=True)),
           (vouched_adds, dict(name="a vouched member adds", lark=True, vouched=True)),
           (second_only, dict(name="only moss's second one knows", two="moss")), (busy, dict(name="moss writes to others")),
           (came_back, dict(name="an open one with vouched members", open=True, vouched=True))]
if CLOCKS:
    stories += [(by_another, dict(name="the removal by dana's computer", two="moss")), (by_another, dict(name="the removal by dana's computer with key files", keys=True, two="moss")), (came_back, dict(name="a day old, no key files", hours=24)), (came_back, dict(name="a day old, with key files", keys=True, hours=24)),
                (later, dict(name="after a change of keys")), (only_off, dict(name="only off for a day", hours=24)),
                (each_anew, dict(name="a start for each letter", keys=True, hours=24)),
                (store_alone, dict(name="the store alone", keys=True, hours=24)), (nobody_there, dict(name="nobody there yet", keys=True, hours=24)),
                (shut_and_late, dict(name="shut and thirteen hours late")),
                (wren_first, dict(name="wren there first", keys=True, hours=24))]
    if RECENT:
        stories += beside(RECENT, " " + ".".join(map(str, VERSION[RECENT])))
    if OLD:
        stories += [*beside(OLD),
                    (updated, dict(name="updated and back", old="abcd")),
                    *([(updated, dict(name="updated from the oldest and back", old="abcd", release=OLDEST))] if OLDEST else []),
                    (each_anew, dict(name="a start for each letter, moss not updated", keys=True, hours=24, old="a")),
                    (each_anew, dict(name="a start for each letter, only fern updated", keys=True, hours=24, old="acd"))]
else:
    print("the clock of this build can't be moved: only what happens within six hours is played")
ONLY = os.environ.get("CURRENTS_PUT_BACK_ONLY")
stories = [x for x in stories if not ONLY or x[1]["name"] in ONLY.split(",")]
threads = [threading.Thread(target=Scene(**how).run, args=(story,)) for story, how in stories]
for t in threads:
    t.start()
    time.sleep(1)
for t in threads:
    t.join()
report(work)

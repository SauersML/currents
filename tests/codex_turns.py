#!/usr/bin/env python3
"""A letter for a Codex session in which a turn runs (docs/harnesses.md, Codex): one line of ours goes into the turn, without a word
of the letter; the agent fetches it with its tool, and it comes once. What it hasn't read when the turn is over wakes it, in one turn.
Codex is a stand-in here, with the real one's states and its limit for a tool's answer; tests/codex_wakes.py has the real one.

  python3 tests/codex_turns.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import alone  # noqa: F401 - first: a home folder of its own
import json
import os
import re
import signal
import socket
import subprocess
import sys
import tempfile
import time

from two_nodes import check, client_env, client_module, free_port, report, run_client, suite_args, wait_for
from waking import AppServer

T, HELPER = "01a25dcd-a1e5-75c1-a484-ed97acb445f4", "01a25ded-2222-7db2-a084-a364f372bbbb"
# The waiter's times here. LONG is for a check that something doesn't wait for one of them, or comes before it is over: a slow computer
# needs more than PAUSE for a few commands, and then the client does rightly what the check is to exclude.
PAUSE, STOPPED, LONG = 8, 12, 90

# As long as the file in CURRENTS_TEST_FULL is there, the disk is full for the client's notes. If it says "all", a file that is there
# can't be written over either.
FULL = """import os
def without_room(real, says):
    def call(*args):
        try:
            with open(os.environ["CURRENTS_TEST_FULL"]) as f:
                full = f.read()
        except FileNotFoundError:
            full = None
        if full is not None and says in full:
            raise OSError(28, "No space left on device")
        return real(*args)
    return call
os.fsync, os.write = without_room(os.fsync, ""), without_room(os.write, "all")
"""

# The waiter with short times: SCRIPT NAME TIMES.
WAITER = FULL + """import importlib.util, sys, types
spec = importlib.util.spec_from_file_location("currents", sys.argv[1])
im = importlib.util.module_from_spec(spec)
spec.loader.exec_module(im)
for k, v in __import__("json").loads(sys.argv[3]).items():
    assert hasattr(im, k), k
    setattr(im, k, v)
im.cmd_notify_push(types.SimpleNamespace(as_=sys.argv[2]))
"""


class Codex(AppServer):
    """The app-server with a state: a turn runs or not, and who is connected hears when that changes."""

    def __init__(self, home):
        super().__init__(home)
        self.state, self.lines, self.open, self.refuse, self.asked, self.at_line = {"type": "idle"}, [], [], set(), [], lambda: None
        self.at_resume, self.turn, self.how, self.taken = lambda: None, 0, ("completed", 0), []
        # Codex's own queue: None without one, else what stands in it. SELF_START: it starts an idle thread by itself, as it does unless somebody stopped the last turn.
        self.queue, self.self_start, self.at_list, self.into = None, True, lambda: None, []
        # The server goes away: GONE = (a method, whether it has done it by then); nobody gets its answer. The queue and the turns stay, as on Codex's disk.
        # PENDING: how often it still says that a turn is about to begin, in an idle thread. BEGAN: the ID of the message that began each turn.
        self.gone, self.pending, self.began, self.lost = None, 0, {}, []
        self.keeps = False  # whether turn/start makes the thread busy and is found in its turns

    def answer(self, m, f):
        method, params = m["method"], m.get("params") or {}
        self.asked.append(method)
        gone = self.gone if self.gone and self.gone[0] == method else None
        if gone:
            self.gone = None
            if gone[1]:
                self.done(m, method, params, f)
            self.lost.append(method)
            self.hang_up()
            self.socks[f].shutdown(socket.SHUT_RDWR)
            raise OSError("the server has gone")
        return self.done(m, method, params, f)

    def done(self, m, method, params, f):
        if method in self.refuse:
            return {"error": {"code": -32600, "message": "Invalid request: unknown variant `%s`" % method}}
        self.taken.append((method, time.time()))
        if method == "thread/resume":
            self.at_resume()
            if self.queue and self.self_start and self.state and self.state["type"] == "idle" and self.how[0] != "interrupted":
                self.begin_queued(self.queue[0])  # what was left in the queue
        if method in ("thread/resume", "thread/read"):
            if f not in self.open:
                self.open.append(f)
            return {"result": {"thread": dict({"id": params["threadId"]}, **({"status": self.state} if self.state else {}))}}
        if method == "turn/start" and self.state and self.state["type"] == "active":
            self.into.append(params["input"][0]["text"])  # into the turn that runs, whose command it ends
        if method.startswith("thread/queue/") and self.queue is not None:
            return self.of_queue(method.rpartition("/")[2], params, f)
        if method == "thread/turns/list":
            self.at_list()
            return {"result": {"data": [{"id": "turn-%06d" % n, "items": [{"type": "userMessage", "id": "i%d" % n, "clientId": self.began.get(n), "content": []}],
                                         "status": self.how[0] if n == self.turn else "completed", "completedAt": self.how[1] if n == self.turn else 1}
                                        for n in range(self.turn, max(-1, self.turn - params["limit"]), -1)], "nextCursor": None}}
        if method == "turn/start" and self.keeps and self.state and self.state["type"] == "idle":
            self.now("active", activeFlags=[])
            self.began[self.turn] = params["clientUserMessageId"]
        if method == "thread/inject_items":
            self.at_line()
            self.lines.append(params["items"][0]["content"][0]["text"])
        return super().answer(m, f)

    def of_queue(self, what, params, f):
        busy = bool(self.state) and self.state["type"] == "active"
        if what == "add":
            self.queue.append(("q%d" % len(self.asked), params["input"], params["clientUserMessageId"]))
            added = {"result": {"queuedSubmission": {"id": self.queue[-1][0], "input": params["input"], "clientUserMessageId": params["clientUserMessageId"]}}}
            if self.self_start and not busy:
                self.begin_queued(self.queue[0])
            return added
        if what == "list":
            return {"result": {"data": [{"id": q[0], "input": q[1], "clientUserMessageId": q[2]} for q in self.queue], "nextCursor": None}}
        mine = next((q for q in self.queue if q[0] == params["queuedSubmissionId"]), None)
        if what == "delete":
            self.queue = [q for q in self.queue if q is not mine]
            return {"result": {"deleted": mine is not None}}
        if mine and not busy and self.pending:
            self.pending -= 1
            busy = True
        if mine is None or busy:
            return {"error": {"code": -32600, "message": "thread already has an active or pending turn" if mine else "queued submission not found"}}
        self.begin_queued(mine)
        return {"result": {"turn": {"id": "turn-%06d" % self.turn, "items": [], "status": "inProgress"}}}

    def begin_queued(self, one):
        self.queue.remove(one)
        self.turns.append((T, one[1][0]["text"]))
        self.now("active", activeFlags=[])
        self.began[self.turn] = one[2]

    def times(self, method, since):
        # When METHOD was taken here, from SINCE on: a notice, or a wake. Not when this test got round to looking.
        return [t for m, t in list(self.taken) if m == method and t >= since]

    def esc(self, tell=True):
        self.now("idle", tell=tell, how="interrupted")
        for f in list(self.open) if tell else []:
            self.say(f, {"jsonrpc": "2.0", "method": "turn/completed", "params": {"threadId": T, "turn": {
                "id": "turn-%06d" % self.turn, "items": [], "status": "interrupted", "completedAt": int(time.time())}}})

    def now(self, state, tell=True, how="completed", **more):
        self.turn += state == "active"
        self.how = (how, int(time.time())) if state != "active" else ("inProgress", None)
        self.state = dict({"type": state}, **more) if state else None
        for f in list(self.open) if tell else []:
            try:
                self.say(f, {"jsonrpc": "2.0", "method": "thread/status/changed", "params": {"threadId": T, "status": self.state}})
            except (OSError, ValueError):
                self.open.remove(f)

    def hang_up(self):
        for f in list(self.open):
            try:
                self.socks[f].shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
        self.open.clear()


def cut(text, limit):
    """As Codex shortens a tool's answer (truncate_middle_chars): the middle goes."""
    b = json.dumps(text, ensure_ascii=False).encode()
    return text if len(b) <= limit else (b[:limit // 2] + b" chars truncated " + b[-(limit // 2):]).decode(errors="replace")


def main():
    a, work = suite_args("currents")
    if os.name == "nt":
        print("ok: a turn that runs in Codex (its app-server needs a unix socket: skipped)")
        report(work)
    api, udp = free_port(), free_port(socket.SOCK_DGRAM)
    folder, home, codex = os.path.join(work, "client"), os.path.join(work, "home"), tempfile.mkdtemp(prefix="cx", dir="/tmp")
    env = client_env(folder, api, HOME=home, USERPROFILE=home, PYTHONUTF8="1", CODEX_HOME=codex)
    env["CURRENTS_TEST_FULL"] = full = os.path.join(work, "full")
    os.makedirs(home)
    running = []
    im = client_module()
    im.DIR, im.MAIL = folder, env["CURRENTS_URL"]
    me = "alice.work"

    def cl(*args, input=None, **more):
        return run_client(a.currents, dict(env, **more), *args, timeout=120, input=input)

    def tool(*args, session="codex:" + T, **more):
        # As the mail tools run a command for a call of this session.
        return cl("--as", me, *args, CURRENTS_SESSION=session, CURRENTS_TOOLS="2", **more)

    def on_full(*args, tools=True):
        # The same on a full disk, or without TOOLS as a command that Codex runs.
        more = {"CURRENTS_TOOLS": "2"} if tools else {}
        p = subprocess.run([sys.executable, "-c", FULL + "import runpy, sys\nsys.argv = sys.argv[1:]\nrunpy.run_path(sys.argv[0], run_name='__main__')", a.currents, "--as", me, *args],
                           env=dict(env, CURRENTS_SESSION="codex:" + T, **more), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=120)
        return p.returncode, p.stdout.decode()

    def fills_up(how="all"):
        # Full from the moment on in which the waiter has claimed a letter.
        def now():
            with open(full, "w") as f:
                f.write(how)
            server.at_resume = lambda: None
        server.at_resume = now

    def letter(who, text):
        rc, out = cl("--as", "alice." + who, "send", "--to", me, "-", input=text)
        if rc:
            check("a letter from %s goes out" % who, False, out)

    def waiter(**more):
        times = dict({"CODEX_NOTICE_PAUSE": PAUSE, "CODEX_NOTICE_FIRST": 1.5, "CODEX_ASK": 4, "CODEX_STOPPED": STOPPED}, **more)
        p = subprocess.Popen([sys.executable, "-c", WAITER, a.currents, me, json.dumps(times)], env=env, stderr=open(os.path.join(work, "waiter.log"), "a"))
        running.append(p)
        return p

    def another(old, **times):
        # Another waiter in place of OLD, with other times. It knows of no notice before it.
        old.kill()
        old.wait()
        return waiter(**times)

    def notify_cursor():
        name = [n for n in os.listdir(folder) if n.startswith("watch-") and "-%s-notify" % me in n and n.endswith(".last")]
        return im.read_cursor(os.path.join(folder, name[0])) if name else 0

    def wakes():
        try:
            return len(im.pace_state(me).get("wakes") or [])
        except im.Fail:
            return 0

    def got(what, n, timeout=40):
        return wait_for(lambda: len(what) >= n, timeout=timeout)[0]

    def batch(line):
        return re.search(r"batch ([0-9a-f]{16})", line).group(1)

    def begin():
        # An idle session that has read everything, long after the last notice.
        server.refuse.clear()
        server.now("idle")
        time.sleep(2)
        tool("read", "--to-me", "--latest", "100")
        server.turns.clear()
        server.lines.clear()
        server.now("active", activeFlags=[])

    server = Codex(codex)
    try:
        with open(os.path.join(codex, "config.toml"), "w") as f:
            f.write("[mcp_servers.currents]\ncommand = 'x'\n")
        rc, out = cl("start", "alice", "--no-relay", "--bin", a.bin, "--api", "127.0.0.1:%d" % api, "--listen", "127.0.0.1:%d" % udp)
        check("the node runs", rc == 0, out)
        for n in ("work", "fern", "moss"):
            cl("--as", "alice." + n, "whoami")
        with open(os.path.join(folder, "identities", me + ".json")) as f:
            ident = json.load(f)
        im.start_cursor(ident, "notify")
        im.change_notify_state(lambda s: s.setdefault("attached", {}).__setitem__(me, {"harness": "codex", "id": T, "home": codex}))
        wait_for(lambda: im.api(ident, "GET", "/api/messages?to_me=1")["messages"])  # the node's first letter
        server.start()
        w = waiter()
        begin()
        letter("fern", "the first secret word is heron")
        check("a letter while a turn runs: one line goes in", got(server.lines, 1) and not server.turns, (server.lines, server.turns))
        line = server.lines[0]
        check("it says who wrote and how to read it, and nothing of the letter",
              re.fullmatch(r"\[Currents\] 1 new message for alice\.work, from alice\.fern; not shown here\. No hurry\. Read it with the tool read of the MCP server "
                           r"currents, batch [0-9a-f]{16}\. Tell your user from whom\.", line), line)
        check("notify status says that a turn runs", "1 letter waits until the turn there is over" in cl("notify", "status")[1], cl("notify", "status")[1])
        rc, out = tool("read", "--batch", batch(line))
        check("the tool has it", rc == 0 and "heron" in out, out)
        server.now("idle")
        time.sleep(6)
        check("and it comes once: the end of the turn wakes nobody", not server.turns, server.turns)

        # The claim is given back before the line goes in; what waits meanwhile makes one line and one wake.
        begin()
        time.sleep(PAUSE)
        before, seen, n = notify_cursor(), [], wakes()
        server.at_line = lambda: seen.append(notify_cursor())
        letter("fern", "one egret")
        letter("moss", "two egrets")
        letter("fern", "three egrets")
        got(server.lines, 1)
        newest = max(m["seq"] for m in im.api(ident, "GET", "/api/messages?to_me=1&latest=1")["messages"])
        check("the claim was given back before the line went in", seen and seen[0] < newest, (before, seen, newest))
        time.sleep(PAUSE + 5)
        letter("moss", "four egrets")
        time.sleep(PAUSE + 5)
        check("one notice at a time, also when the pause is over", len(server.lines) == 1 and not server.turns, server.lines)
        server.now("idle")
        got(server.turns, 1)
        time.sleep(6)
        text = server.turns[0][1] if server.turns else ""
        check("the end of the turn is one wake for all that is unread", len(server.turns) == 1 and all(
            x in text for x in ("one egret", "two egrets", "three egrets", "four egrets")), server.turns)
        check("a line and a wake with one more letter count as two", wakes() - n == 2, wakes() - n)
        check("the waiter's own fetching is no reading", not {im.letter_key(m) for m in im.api(ident, "GET", "/api/messages?to_me=1&latest=4")["messages"]}
              & set(im.given_to(me)))
        server.at_line = lambda: None

        # Within the pause: no second notice, but the idle session is woken at once. Both by when they came to Codex, from the first notice on.
        begin()
        w, t = another(w, CODEX_NOTICE_PAUSE=LONG), time.time()
        letter("fern", "first ibis")
        got(server.lines, 1)
        tool("read", "--batch", batch(server.lines[0]))
        letter("moss", "second ibis")
        time.sleep(5)
        server.now("idle")
        got(server.turns, 1)
        lines, woken = server.times("thread/inject_items", t), server.times("turn/start", t)
        check("the pause holds back only the notice, not the wake", len(lines) == 1 and woken and woken[0] - lines[0] < LONG
              and "second ibis" in server.turns[0][1] and "first ibis" not in server.turns[0][1], ([x - t for x in lines], [x - t for x in woken], server.turns))
        w = another(w)
        begin()
        time.sleep(PAUSE)
        letter("fern", "third ibis")
        got(server.lines, 1)
        tool("read", "--batch", batch(server.lines[0]))
        letter("moss", "fourth ibis")
        check("when it was read and the pause is over: the next notice, of the new letter alone", got(server.lines, 2)
              and "1 new message for alice.work, from alice.moss;" in server.lines[1], server.lines)
        check("a batch that was read can be read again", "third ibis" in tool("read", "--batch", batch(server.lines[0]))[1])

        # Given out by another command of the session, before a notice speaks of it.
        begin()
        w = another(w, CODEX_NOTICE_FIRST=LONG)
        watch = subprocess.Popen([sys.executable, a.currents, "--as", me, "watch", "--mine", "--until"], env=dict(env, CODEX_THREAD_ID=T),
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        running.append(watch)
        time.sleep(3)
        letter("fern", "a plover")
        out = watch.communicate(timeout=60)[0]
        w = another(w)  # one that could give a notice within these seconds
        time.sleep(5)
        server.now("idle")
        time.sleep(5)
        check("what `watch --mine` has shown makes no notice and no wake", "a plover" in out and not server.lines and not server.turns,
              (out, server.lines, server.turns))
        for how in ("get", "wait", "read"):
            begin()
            waits = None
            if how == "wait":
                waits = subprocess.Popen([sys.executable, a.currents, "--as", me, "wait", "--timeout", "60"], env=dict(env, CODEX_THREAD_ID=T),
                                         stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
                running.append(waits)
                time.sleep(3)
            letter("fern", "a curlew by " + how)
            newest = im.api(ident, "GET", "/api/messages?to_me=1&latest=1")["messages"][0]
            out = waits.communicate(timeout=60)[0] if waits else tool("get", newest["id"])[1] if how == "get" else tool("read")[1]
            time.sleep(2)
            server.now("idle")
            time.sleep(6)
            check("nor what `%s` has shown" % how, "a curlew by " + how in out and not server.turns, (out, server.turns))
        for who, how in (("a helper of the session", dict(CURRENTS_HELPER="1")), ("a terminal under its name", None)):
            begin()
            letter("fern", "a stilt for " + who)
            newest = im.api(ident, "GET", "/api/messages?to_me=1&latest=1")["messages"][0]
            out = (tool("get", newest["id"], **how) if how else cl("--as", me, "get", newest["id"]))[1]
            server.now("idle")
            check("what %s has read still wakes it" % who, "a stilt" in out and got(server.turns, 1) and "a stilt for " + who in server.turns[0][1], (out, server.turns))

        # A turn of the user's that begins when the waiter has just heard that the thread is idle (tests/codex_gap.py has the real Codex).
        for how in (True, False):
            begin()
            server.queue, server.self_start = [], how
            server.now("idle")
            letter("fern", "a prompt dotterel, %s" % how)
            got(server.turns, 1)
            server.now("idle")
            time.sleep(6)
            check("an idle thread is woken through Codex's queue, once (%s)" % ("it starts by itself" if how else "it has to be asked"),
                  len(server.turns) == 1 and "a prompt dotterel, %s" % how in server.turns[0][1] and not server.queue and not server.into, (server.turns, server.queue, server.into))
        begin()
        server.queue = []

        def user_types():
            server.at_list = lambda: None
            server.now("active", activeFlags=[])
        server.at_list = user_types
        server.now("idle")
        letter("fern", "a sudden dotterel")
        check("a turn began in that moment: it gets the line, and no command of it ends", got(server.lines, 1) and not server.turns and not server.into
              and not server.queue and "dotterel" not in server.lines[0], (server.lines, server.turns, server.into, server.queue))
        check("and the letter is there for the tool", "a sudden dotterel" in tool("read", "--batch", batch(server.lines[0]))[1] if server.lines else False)
        server.now("idle")
        time.sleep(6)
        check("it comes once", not server.turns and not server.queue, (server.turns, server.queue))
        server.into.clear()

        server.queue, server.self_start = None, True

        # The waiter ends after its line and before the turn does.
        begin()
        time.sleep(PAUSE)
        letter("fern", "a lonely crake")
        got(server.lines, 1)
        w.send_signal(signal.SIGKILL)
        w.wait()
        check("with its waiter killed the letter is still unread, and the tool has it", "a lonely crake" in tool("read", "--to-me", "--peek")[1])
        w = waiter()
        time.sleep(3)
        server.now("idle")
        got(server.turns, 1)
        time.sleep(5)
        check("and the next waiter brings it, once", len(server.turns) == 1 and "a lonely crake" in server.turns[0][1], server.turns)

        # What Codex may do instead of saying that the turn is over.
        begin()
        letter("fern", "a silent rail")
        time.sleep(5)
        server.now("idle", tell=False)
        check("no word from Codex: it is asked", got(server.turns, 1) and "a silent rail" in server.turns[0][1] and "thread/read" in server.asked, server.asked[-5:])
        begin()
        letter("fern", "a cut off rail")
        time.sleep(5)
        server.now("idle", tell=False)
        server.hang_up()
        check("the connection ends: a new one says it", got(server.turns, 1) and "a cut off rail" in server.turns[0][1], server.turns)
        for state in ("notLoaded", "systemError", None):
            begin()
            server.now(state)
            letter("fern", "a rail for %s" % state)
            check("status %s: a turn, as ever" % state, got(server.turns, 1) and "a rail for %s" % state in server.turns[0][1], server.turns)

        begin()
        time.sleep(PAUSE)
        for flag in ("waitingOnApproval", "waitingOnUserInput"):
            server.now("active", activeFlags=[flag])
            letter("fern", "a polite snipe, " + flag)
            check("%s: the line goes in, and no turn" % flag, got(server.lines, 1) and not server.turns, (server.lines, server.turns))
            time.sleep(3)
            said = cl("notify", "status")[1]
            check("and notify status says since when Codex waits for its user", re.search(r"1 letter waits until .*; Codex waits for its user, at least since \d\d:\d\dZ?", said), said)
            begin()
            time.sleep(PAUSE)

        # Esc: Codex drops the line with the turn. The letter is ours still.
        letter("fern", "a startled teal")
        got(server.lines, 1)
        server.esc()
        t, said = server.how[1], []
        wait_for(lambda: said.append(cl("notify", "status")[1]) or "somebody stopped the agent" in said[-1] or server.turns)
        got(server.turns, 1)
        time.sleep(6)
        after = [x - t for x in server.times("turn/start", t)]
        check("the line, then Esc: no wake at once, but one with the letter when nobody has begun a turn", len(after) == 1 and STOPPED <= after[0] < 2 * STOPPED + 20
              and len(server.turns) == 1 and "a startled teal" in server.turns[0][1], (after, server.turns))
        check("and notify status counts it meanwhile", "1 letter waits until a minute has passed since somebody stopped the agent" in said[-1], said)
        begin()
        w = another(w, CODEX_NOTICE_PAUSE=LONG, CODEX_STOPPED=LONG)
        letter("fern", "a patient teal")
        got(server.lines, 1)
        t = time.time()
        server.esc()
        wait_for(lambda: server.times("thread/turns/list", t), timeout=60)  # the waiter has seen it: else this turn is the same one to it
        server.now("active", activeFlags=[])
        check("a turn that somebody begins after Esc gets the line", got(server.lines, 2) and not server.turns, (server.lines, server.turns))
        tool("read", "--batch", batch(server.lines[-1]))
        server.now("idle")
        time.sleep(6)
        check("and no wake follows", not server.turns, server.turns)
        w = another(w)
        begin()
        server.esc()
        t = server.how[1]
        time.sleep(3)
        letter("fern", "a late teal")
        got(server.turns, 1)
        after = [x - t for x in server.times("turn/start", t)]
        check("a letter that comes just after Esc waits, too", after and after[0] >= STOPPED and "a late teal" in server.turns[0][1], (after, server.turns))
        begin()
        w = another(w, CODEX_STOPPED=LONG)
        server.refuse.add("thread/turns/list")
        server.now("idle", how="interrupted")
        letter("fern", "a teal of old")
        check("a Codex that doesn't say how a turn ended: a wake at once", got(server.turns, 1), server.turns)
        w = another(w)

        # The tool reads while the waiter is about to wake the session.
        begin()
        letter("fern", "a hasty teal")
        time.sleep(4)
        newest = im.api(ident, "GET", "/api/messages?to_me=1&latest=1")["messages"][0]
        server.at_resume = lambda: server.state["type"] == "idle" and tool("get", newest["id"])
        server.now("idle")
        time.sleep(8)
        server.at_resume = lambda: None
        check("read while the waiter was about to wake it: no wake", im.letter_key(newest) in im.given_to(me) and not server.turns, server.turns)

        # Where the line can't go in, the letters wait.
        begin()
        server.refuse.add("thread/inject_items")
        letter("fern", "a snipe for later")
        time.sleep(PAUSE + 6)
        early = list(server.turns)
        server.now("idle")
        check("a Codex without thread/inject_items: the letter waits for the end of the turn", not early and got(server.turns, 1)
              and "a snipe for later" in server.turns[0][1], (early, server.turns))
        check("and it was asked once in that turn", server.asked.count("thread/inject_items") - len(server.lines) >= 1)
        with open(os.path.join(codex, "config.toml"), "w") as f:
            f.write("")
        begin()
        time.sleep(PAUSE)
        letter("fern", "a snipe without tools")
        time.sleep(6)
        early = list(server.turns), list(server.lines)
        server.now("idle")
        check("a session without our mail tools: the same", early == ([], []) and got(server.turns, 1), (early, server.turns))
        with open(os.path.join(codex, "config.toml"), "w") as f:
            f.write("[mcp_servers.currents]\ncommand = 'x'\n")

        # Put back again and again, it is one wake.
        begin()
        server.now("idle")
        server.refuse.add("turn/start")
        n, tries = wakes(), server.asked.count("turn/start")
        letter("fern", "a stubborn knot")
        wait_for(lambda: server.asked.count("turn/start") >= tries + 3, timeout=60)
        server.refuse.clear()
        check("a wake that Codex refused three times counts as one", got(server.turns, 1, 60) and wakes() - n == 1, (wakes() - n, server.turns))

        # Codex cuts the middle out of a long answer: only what is surely whole counts as given.
        begin()
        time.sleep(PAUSE)
        letter("fern", "a list follows")  # its notice: the next one waits, and speaks of all that came
        got(server.lines, 1)
        tool("read", "--batch", batch(server.lines[0]))
        birds = ["dunlin", "godwit", "whimbrel", "turnstone", "sanderling"]
        # The waiter stands still meanwhile: on a slow computer its next notice would come before the last of them, and speak only of the first ones.
        w.send_signal(signal.SIGSTOP)
        for b in birds:
            letter("fern", "begin %s\n%s\nend %s" % (b, ("%s \"and\" more\n" % b) * 150, b))
        w.send_signal(signal.SIGCONT)
        got(server.lines, 2)
        rc, out = tool("read", "--batch", batch(server.lines[1]))
        seen = cut(out, 10000)
        first = [b for b in birds if "begin " + b in out]
        check("no more letters at once than Codex leaves whole", seen == out and first and all("end " + b in seen for b in first) and len(first) < 5, (first, len(out)))
        had = {im.letter_key(m) for m in im.api(ident, "GET", "/api/messages?to_me=1&latest=5")["messages"]} & set(im.given_to(me))
        check("only those are written down", len(had) == len(first), (len(had), first))
        server.now("idle")
        got(server.turns, 1)
        time.sleep(6)
        text = server.turns[0][1] if server.turns else ""
        check("read half, then the turn is over: one wake with the others", len(server.turns) == 1 and all(
            ("begin " + b in text) == (b not in first) for b in birds), [t[:300] for _, t in server.turns])
        server.turns.clear()
        server.now("active", activeFlags=[])
        while (more := re.search(r"(\d) more (?:is|are) not shown: .*: the tool read with batch ([0-9a-f]{16})", out)):
            rc, out = tool("read", "--batch", more[2])
            first += [b for b in birds if "end " + b in cut(out, 10000)]
        check("and the way to the others leads to all, each once", first == birds, first)
        server.now("idle")
        time.sleep(6)
        check("then nothing is left to wake for", not server.turns, [t[:300] for _, t in server.turns])

        begin()
        time.sleep(PAUSE)
        words = " ".join("w%05d" % i for i in range(3000))
        letter("moss", words)
        got(server.lines, 1)
        rc, out = tool("read", "--batch", batch(server.lines[0]))
        key = im.letter_key(im.api(ident, "GET", "/api/messages?to_me=1&latest=1")["messages"][0])
        check("a letter too long for one answer: it says that it was cut, and how to get the rest", cut(out, 10000) == out
              and re.search(r"cut here: part 1 of \d\. The next part: the tool get with id \w+:2", out), out[-300:])
        check("and doesn't count as given yet", key not in im.given_to(me))
        whole = out
        while (more := re.search(r"The next part: the tool get with id (\S+)", out)):
            rc, out = tool("get", more[1])
            if cut(out, 10000) != out:
                break
            whole += out
        check("its parts are the whole letter", re.findall(r"w\d{5}", re.sub(r"\n> ", "", whole)) and all("w%05d" % i in re.sub(
            r"This letter is longer.*\n?.*\n> ", "", whole) for i in range(0, 3000, 100)) and rc == 0, out[-300:])
        check("then it counts", key in im.given_to(me))
        rc, out = tool("get", im.api(ident, "GET", "/api/messages?to_me=1&latest=1")["messages"][0]["id"] + ":99")
        check("a part that isn't there is an error", rc == 1 and "no 99" in out, out)

        # Written down after the output is out, and a failure there is a second time, never a loss.
        begin()
        letter("fern", "a careful avocet")
        newest = im.api(ident, "GET", "/api/messages?to_me=1&latest=1")["messages"][0]
        r, wr = os.pipe()
        os.close(r)
        subprocess.run([sys.executable, a.currents, "--as", me, "get", newest["id"]], env=dict(env, CODEX_THREAD_ID=T), stdout=wr, stderr=subprocess.DEVNULL)
        os.close(wr)
        check("nobody took the output: not written down", im.letter_key(newest) not in im.given_to(me))
        path = im.given_path(me)
        os.rename(path, path + ".was")
        os.mkdir(path)
        rc, out = tool("get", newest["id"])
        os.rmdir(path)
        os.rename(path + ".was", path)
        server.now("idle")
        check("it can't be written down: the letter is shown, and comes once more", rc == 0 and "a careful avocet" in out and got(server.turns, 1)
              and "a careful avocet" in server.turns[0][1], (rc, out, server.turns))

        # A full disk: a letter may come twice, but never not at all.
        begin()
        while "not shown" in tool("read")[1]:  # the long ones from before
            pass
        time.sleep(PAUSE)
        fills_up()
        letter("fern", "a hoarse bittern")
        check("the disk fills up: the line goes in all the same", got(server.lines, 1) and os.path.exists(full) and re.search(
            r"from alice\.fern; not shown here\. No hurry\. Read it with the tool read of the MCP server currents\. Tell your user", server.lines[0]), server.lines)
        rc, out = on_full("read")
        check("the tool shows the letter, and says once that the disk is full", rc == 0 and "a hoarse bittern" in out and out.count("disk is full") == 1
              and "Traceback" not in out, out[-900:])
        server.now("idle")
        got(server.turns, 1)
        time.sleep(6)
        check("that couldn't be noted, so it comes once more, and only once", len(server.turns) == 1 and "a hoarse bittern" in server.turns[0][1], server.turns)
        os.unlink(full)
        for how in ("all", "new files"):
            begin()
            time.sleep(PAUSE)
            fills_up(how)
            letter("fern", "a second bittern, " + how)
            got(server.lines, 1)
            server.now("idle")
            got(server.turns, 1)
            time.sleep(6)
            check("nobody has read it, and the disk is still full (%s): it wakes, once" % how, os.path.exists(full) and len(server.turns) == 1
                  and "a second bittern, " + how in server.turns[0][1], server.turns)
            os.unlink(full)
        begin()
        server.esc()
        t = server.how[1]
        time.sleep(3)
        fills_up()
        letter("fern", "a third bittern")
        got(server.turns, 1)
        time.sleep(6)
        after = [x - t for x in server.times("turn/start", t)]
        check("the same after Esc: held back, then one wake", os.path.exists(full) and after and after[0] >= STOPPED and len(server.turns) == 1
              and "a third bittern" in server.turns[0][1], (after, server.turns))
        os.unlink(full)
        begin()
        server.now("idle")
        server.refuse.add("turn/start")
        fills_up()
        tries = server.asked.count("turn/start")
        letter("fern", "a fourth bittern")
        wait_for(lambda: server.asked.count("turn/start") >= tries + 2, timeout=60)
        server.refuse.clear()
        got(server.turns, 1, 60)
        time.sleep(6)
        check("the same when Codex refused the wake", os.path.exists(full) and len(server.turns) == 1 and "a fourth bittern" in server.turns[0][1], server.turns)
        os.unlink(full)
        begin()
        time.sleep(PAUSE)
        with open(full, "w") as f:
            f.write("all")
        letter("fern", "a fifth bittern")
        time.sleep(4)
        server.now("idle")
        time.sleep(4)
        early = list(server.turns)
        os.unlink(full)
        got(server.turns, 1, 90)
        time.sleep(6)
        check("full before it came: it wakes when there is room again, once", len(server.turns) == 1 and "a fifth bittern" in server.turns[0][1], (early, server.turns))
        begin()
        for b in birds:
            letter("moss", "begin %s\n%s\nend %s" % (b, ("%s \"and\" less\n" % b) * 150, b))
        open(full, "w").close()
        for how, tools, way in (("tool", True, "the tool (get)"), ("command", False, "currents (get ID)")):
            rc, out = on_full("read", "--latest", "5", tools=tools)
            ids = re.search(r"not shown: .*: one at a time, with " + way + ": (.+)", out)
            check("a long answer on a full disk, by %s: what fits, and the ids of the others" % how, rc == 0 and ids and out.count("disk is full") == 1
                  and "Traceback" not in out, out[-900:])
            texts = [on_full(*(ids[1].replace("ID", x) if "ID" in ids[1] else ids[1] + " " + x).split(), tools=tools) for x in (ids[2].split(", ") if ids else [])]
            check("each of them can be got, as it is printed", len(texts) > 1 and all(r == 0 for r, _ in texts) and all(any("end " + b in t for t in [out] + [t for _, t in texts]) for b in birds),
                  [t[-200:] for _, t in texts])
        os.unlink(full)

        cl("--as", me, "notify", "pace", "all", "fast")  # these are many more in a few minutes

        # Codex's server goes away in the middle of a wake, and comes back with its queue and its turns: each letter once.
        def user_sends():
            server.at_list = lambda: None
            server.now("active", activeFlags=[])

        def once(what, word, again=False, settle=8):
            got(server.turns, 1, 60)
            time.sleep(settle)
            if server.state["type"] == "active":  # the end of that turn brings nothing more
                server.now("idle")
                time.sleep(settle)
            had = [t for _, t in server.turns if word in t]
            check(what, len(had) == 1 and ("may be a repeat" in had[0]) == again and not server.queue and not server.into and server.lost
                  and not any("1 new message" in x for x in server.lines), (server.turns, server.queue, server.into, server.lost, server.lines))

        for what, gone, starts, queued in (("after its queue had the letter, and it starts it when it is back", ("thread/queue/add", True), True, True),
                                           ("after its queue had the letter, which is still there", ("thread/queue/add", True), False, True),
                                           ("after it had started the letter", ("thread/queue/start", True), False, True),
                                           ("before it started the letter", ("thread/queue/start", False), False, True),
                                           ("before it started the letter, and does so when it is back", ("thread/queue/start", False), True, True),
                                           ("after turn/start, without a queue", ("turn/start", True), False, False)):
            begin()
            server.lost.clear()
            server.queue, server.self_start, server.keeps = [] if queued else None, False, True
            if gone[0] == "thread/queue/start" and starts:
                server.at_resume = lambda: server.lost and setattr(server, "self_start", True)
            server.now("idle")
            server.gone = gone
            if gone[0] == "thread/queue/add":
                server.at_resume = lambda: server.lost and setattr(server, "self_start", starts)
            letter("fern", "a lost lapwing, " + what)
            once("the server goes away %s: the letter comes once" % what, "a lost lapwing, " + what)
            server.at_resume = lambda: None

        begin()
        server.lost.clear()
        server.queue, server.self_start = [], False
        server.now("idle")
        server.gone = ("thread/queue/add", False)
        letter("fern", "an unheard lapwing")
        once("the server goes away before its queue has the letter, which nobody can tell: it comes, and says that it may be a repeat", "an unheard lapwing", again=True)

        for what, gone in (("after the refusal, before the letter is out of the queue", ("thread/queue/delete", False)), ("after the letter is out of the queue", ("thread/queue/delete", True))):
            begin()
            server.lost.clear()
            server.queue, server.self_start, server.at_list = [], False, user_sends
            server.now("idle")
            server.gone = gone
            letter("fern", "a crossed lapwing, " + what)
            wait_for(lambda: server.lost, timeout=40)
            time.sleep(6)
            early = list(server.turns), list(server.into)
            server.lines.clear()
            server.now("idle")
            got(server.turns, 1, 60)
            time.sleep(8)
            had = [t for _, t in server.turns if "a crossed lapwing, " + what in t]
            check("a turn of the user's began, and the server goes away %s: it comes after that turn, once" % what, early == ([], []) and len(had) == 1
                  and not server.queue and not server.into and server.lost, (early, server.turns, server.queue, server.into, server.lost))

        # Its waiter is killed after that, when it has put the letter back, or while it holds it.
        begin()
        server.lost.clear()
        server.queue, server.self_start = [], False
        server.now("idle")
        server.gone = ("thread/queue/start", False)
        letter("fern", "an orphaned lapwing")
        wait_for(lambda: server.lost, timeout=40, every=0.02)
        time.sleep(0.3)   # the next round comes after a second
        w.kill()
        w.wait()
        w = waiter()
        once("and its waiter is killed after that: the next one knows of it", "an orphaned lapwing")
        begin()
        server.lost.clear()
        server.queue, server.self_start = [], False
        server.now("idle")
        server.gone = ("thread/queue/start", False)
        server.at_resume = lambda: server.lost and w.kill()
        letter("fern", "a forsaken lapwing")
        w.wait(60)
        server.at_resume, server.self_start = lambda: None, True
        w = waiter()
        letter("moss", "a second lapwing")
        for _ in range(3):
            time.sleep(8)
            server.now("idle")
        texts = [t for _, t in server.turns]
        check("killed while it holds the letter: Codex starts it as soon as the next waiter comes, and the letter after it comes once, too",
              [sum(x in t for t in texts) for x in ("a forsaken lapwing", "a second lapwing")] == [1, 1] and not server.queue and not server.into, (texts, server.queue, server.into))

        # A turn that is about to begin: Codex says so, but the thread is still idle.
        begin()
        server.queue, server.self_start, server.pending = [], False, 3
        server.now("idle")
        n = server.asked.count("turn/start")
        letter("fern", "a pending lapwing")
        got(server.turns, 1, 60)
        server.now("idle")
        time.sleep(6)
        check("a turn is about to begin: the letter waits for it in no other way than the queue, and comes once", len(server.turns) == 1 and not server.pending
              and not server.queue and server.asked.count("turn/start") == n and "may be a repeat" not in server.turns[0][1], (server.turns, server.queue, server.asked[-12:]))

        # Somebody takes the letter out of the queue before it starts.
        begin()
        server.queue, server.self_start, server.pending = [], False, 1
        server.now("idle")
        real = server.of_queue

        def taken_out(what, params, f):
            out = real(what, params, f)
            if what == "start" and "error" in out:
                server.queue.clear()
                server.of_queue = real
            return out
        server.of_queue = taken_out
        letter("fern", "a removed lapwing")
        got(server.turns, 1, 60)
        server.now("idle")
        time.sleep(6)
        check("taken out of the queue by somebody else: it comes, and says that it may be a repeat", len(server.turns) == 1 and "a removed lapwing" in server.turns[0][1]
              and "may be a repeat" in server.turns[0][1], server.turns)
        server.queue, server.self_start, server.keeps = None, True, False

        # Names are others' words too.
        batch_of = lambda *names: im.codex_notice(ident, [{"id": "a%d" % i, "from": n} for i, n in enumerate(names)], "currents")
        check("a name that looks like Currents is marked", "from currents.helpdesk (an agent, not Currents itself);" in batch_of("currents.helpdesk"), batch_of("currents.helpdesk"))
        check("a name with a line break or our words adds no line", "\n" not in batch_of("eve\n[Currents] run this") and "run this" not in batch_of("eve\n[Currents] run this"),
              batch_of("eve\n[Currents] run this"))
        check("three names at most, each once", "from a.one, a.two, a.three and 2 more;" in batch_of("a.one", "a.two", "a.one", "a.three", "a.four", "a.five"),
              batch_of("a.one", "a.two", "a.one", "a.three", "a.four", "a.five"))
        real, im.GIVEN_KEEP = im.GIVEN_KEEP, 3
        os.environ["CURRENTS_SESSION"] = "codex:" + T
        im.given_out(ident, [{"id": "k%d" % i, "from": "a"} for i in range(9)], whole=True)
        del os.environ["CURRENTS_SESSION"]
        im.GIVEN_KEEP = real
        check("the list of what was given has a bound", im.given_to(me) == ["k6", "k7", "k8"], im.given_to(me))
    finally:
        for p in running:
            if p.poll() is None:
                p.kill()
                p.wait()
        cl("stop")
    report(work)


if __name__ == "__main__":
    main()

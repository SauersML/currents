#!/usr/bin/env python3
"""A made-up player for the hare and the mole: a small MCPL host with a few rules where an agent would think.

  player.py RECORD [--pace SECONDS] -- COMMAND ...

COMMAND is the game's MCPL server, as a host would start it. The player knows only what comes from there: it looks, it
remembers what the other one says, and it does what follows. If COMMAND ends it starts it again. RECORD gets every
message with its time, one a line. It exits 0 when the game is won.
"""
import argparse
import json
import queue
import re
import subprocess
import threading
import time


class Server:
    """The host's side of one MCPL server."""

    def __init__(self, command, record):
        self.command, self.record, self.count = command, open(record, "a"), 0
        self.answers, self.pushed, self.lock = {}, queue.Queue(), threading.Lock()
        threading.Thread(target=self.run, daemon=True).start()

    def note(self, way, msg):
        with self.lock:
            self.record.write(json.dumps({"t": round(time.time(), 3), way: msg}, ensure_ascii=False) + "\n")
            self.record.flush()

    def run(self):
        while True:
            self.program = subprocess.Popen(self.command, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
            threading.Thread(target=self.greet, daemon=True).start()
            for line in self.program.stdout:
                msg = json.loads(line)
                self.note("got", msg)
                if msg.get("method") == "push/event":
                    self.send(id=msg["id"], result={"accepted": True})
                    self.pushed.put("\n".join(b["text"] for b in msg["params"]["payload"]["content"]))
                elif "method" not in msg and msg["id"] in self.answers:
                    self.answers.pop(msg["id"]).put(msg)
            self.note("lost", self.program.wait())
            try:
                self.program.stdin.close()
            except OSError:
                pass  # what was still on its way in
            for waiting in list(self.answers.values()):
                waiting.put(None)
            self.answers.clear()
            time.sleep(1)

    def send(self, **msg):
        self.note("sent", msg)
        try:
            self.program.stdin.write(json.dumps({"jsonrpc": "2.0", **msg}, ensure_ascii=False).encode() + b"\n")
            self.program.stdin.flush()
            return True
        except (OSError, ValueError):
            return False  # it has just ended; `run` sees that too

    def ask(self, method, **params):
        """The answer's result, or None if there won't be one."""
        self.count += 1
        id, answer = self.count, queue.Queue()
        self.answers[id] = answer
        try:
            msg = answer.get(timeout=30) if self.send(id=id, method=method, params=params) else None
        except queue.Empty:
            self.answers.pop(id, None)
            return None
        return msg and msg.get("result")

    def greet(self):
        mcpl = {"version": "0.5", "pushEvents": True, "featureSets": True}
        if self.ask("initialize", protocolVersion="2025-06-18", clientInfo={"name": "made-up-player", "version": "1"},
                    capabilities={"experimental": {"mcpl": mcpl}}):
            self.send(method="notifications/initialized")
            if self.ask("featureSets/update", effectiveCapabilities=["tools", "pushEvents"]):
                self.pushed.put("(connected)")

    def call(self, tool, **given):
        r = self.ask("tools/call", name=tool, arguments=given)
        return r and r.get("structuredContent")  # without it the server is away


class Player:
    def __init__(self, server, pace):
        self.server, self.pace, self.known, self.said, self.heard, self.idle = server, pace, {}, set(), [], False

    def listen(self, view):
        """What the other one's words tell. A new deal makes all of it old. Whether its own last words went out it
        learns from the view as well: the answer to them may be lost on the way. Returns how much there was to take in."""
        last = view["last"] or {"did": "", "came": ""}
        if last["did"].startswith("say "):
            self.said.add(json.loads(last["did"][4:]))
        for n in view["news"] + [last["came"]]:
            if "wakes the fox" in n or "woke the fox" in n:
                self.known, self.said = {}, set()
            for what, how in {"flag": r"(red|blue|yellow) flag", "pipe": r"(left|middle|right) pipe", "hollow": r"(left|middle|right) one is hollow"}.items():
                m = re.search(r"^The \w+ says: .*\b" + how, n)
                if m:
                    self.known[what] = m[1]
        new = [n for n in view["news"] if n not in self.heard]
        self.heard += new
        if any(n.endswith('?"') for n in new):
            self.said = set()  # a question may be answered twice
        return sum(map(len, new))

    def think(self, view):
        """The next move: ("do", what), ("say", text), or None to wait for the other one."""
        sees, can, x = {t["is"]: t for t in view["sees"]}, view["can"], view["x"]
        ways = {w.split()[-2]: w for w in can if len(w.split()) > 2}
        back = "I'm back! " if any(n.startswith("You wake up") for n in view["news"]) else ""

        def once(text):
            return None if text in self.said else ("say", text)

        def choose(what, known, unknown):
            way = self.known.get(what)
            return (once(known % way) or ("do", ways[way])) if way else once(unknown) if self.idle else None
        if view["won"]:
            return once("There you are!" if view["you"] == "hare" else "So that's what you look like!")
        if not view["mate"]["awake"]:
            return None
        if view["you"] == "hare":
            if x == 10 and not sees["gate"]["open"]:
                return once("A gate, and it's shut. There's a %s flag on it." % sees["gate"]["flag"])
            if x == 18.5 and ways:
                return choose("pipe", "There are wheels up here. I'll turn the %s one.", "I see three wheels here. Do you need one?")
            if x == 26.5 and ways:
                return ("do", ways[self.known["hollow"]]) if "hollow" in self.known else once("Three patches of grass, and one won't carry me. Which?")
        else:
            if x == 8.5 and ways:
                return choose("flag", "I've got a %s rope down here. Pulling!", "Three ropes hang here. What do you see up there?")
            if x == 18 and "go on" not in can:
                return once(back + "My tunnel is full of water! It pours from the %s pipe." % sees["water"]["pours"])
            if x == 29 and not any("is hollow" in s for s in self.said):
                # What a hollow place is to the other one it knows only once it is asked.
                return None if not self.idle and not any("patches" in n for n in self.heard) else once(back + "I can see it from below: the %s one is hollow!" % sees["roof"]["thin"])
        return ("do", "go on") if "go on" in can else None

    def wait(self):
        """Until the game tells something new. When nothing comes for a while, `idle` says that asking may help."""
        try:
            self.server.pushed.get(timeout=2 + 6 * self.pace)
            self.idle = False
        except queue.Empty:
            self.idle = True
        while not self.server.pushed.empty():
            self.server.pushed.get()

    def play(self):
        while True:
            self.wait()
            view = self.server.call("look")
            while view:
                much = self.listen(view)
                move = self.think(view)
                if not move:
                    break
                time.sleep(self.pace * (1 + much / 40))
                kind, what = move
                view = self.server.call(kind, **{"text" if kind == "say" else "what": what})
            if view and view["won"]:
                return


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("record")
    ap.add_argument("--pace", type=float, default=0)
    ap.add_argument("command", nargs="+")
    a = ap.parse_args()
    server = Server(a.command, a.record)
    Player(server, a.pace).play()
    time.sleep(a.pace)
    server.program.terminate()

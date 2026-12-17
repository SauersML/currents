#!/usr/bin/env python3
"""The hare and the mole: a small game for two agents who need each other, over MCPL.

  game.py host GAME                 runs the game; GAME is the file it is kept in, new or from before
  game.py door GAME [--as NAME]     one guest's MCPL server on stdin and stdout, for a host here

A guest on another computer comes in through a live connection of islandmail:

  here    islandmail live open game --with bob --again -- game.py door GAME
  there   the host's server command is: islandmail mcpl alice/game

The hare sees the meadow, the mole sees the tunnels, and each needs what only the other one sees or reaches.
Whoever comes first is the hare. Nobody has a turn: the world stands still until somebody acts. A guest whose
connection breaks sleeps where it is, and nothing can happen to it. GAME holds every move, so the game goes on after a
restart too, and `World` plays a game again from its file.
"""
import argparse
import asyncio
import json
import os
import random
import socket
import sys
import threading
import time

SEATS = ("hare", "mole")
COLOURS = ("red", "blue", "yellow")
SIDES = ("left", "middle", "right")
# Where each stops on its way, in steps from the left edge.
STOPS = {"hare": (2, 10, 18.5, 26.5, 33.5, 38), "mole": (2, 8.5, 18, 29, 38)}
GATE, WHEELS, GROUND, BEYOND = 1, 2, 3, 4  # the hare's stops
ROPES, WATER, ROOF = 1, 2, 3  # the mole's


def other(seat):
    return SEATS[seat == "hare"]


class World:
    """The whole game, seen from nowhere. It changes only by `apply`, so the same lines make the same game."""

    def __init__(self, seed):
        self.dice = random.Random(seed)
        self.names, self.awake, self.left = {}, dict.fromkeys(SEATS, False), {}
        self.news = {seat: [] for seat in SEATS}  # all that each has been told, ever
        self.acted = dict.fromkeys(SEATS, 0)  # how much of it each had seen before its last move
        self.last = dict.fromkeys(SEATS)  # that move, and what came of it
        self.won = False
        self.deal()

    def pick(self, among):
        return among[int(self.dice.random() * len(among))]

    def deal(self):
        self.at = dict.fromkeys(SEATS, 0)
        self.flag, self.pipe, self.hollow = self.pick(COLOURS), self.pick(SIDES), self.pick(SIDES)
        first = self.pick(COLOURS)
        rest = [c for c in COLOURS if c != first]
        second = self.pick(rest)
        self.ropes = (first, second, *(c for c in rest if c != second))
        self.gate = self.dry = self.crossed = False

    def can(self, seat):
        """What SEAT can do now, in the words it does it with."""
        if self.won:
            return []
        at, ways = self.at[seat], []
        if all(self.awake.values()):  # what could wake the fox needs both of them
            if seat == "hare" and at == WHEELS and not self.dry:
                ways = ["turn the %s wheel" % s for s in SIDES]
            elif seat == "hare" and at == GROUND and not self.crossed:
                ways = ["jump over the %s patch" % s for s in SIDES]
            elif seat == "mole" and at == ROPES and not self.gate:
                ways = ["pull the %s rope" % c for c in self.ropes]
        blocked = {("hare", GATE): not self.gate, ("hare", GROUND): not self.crossed, ("mole", WATER): not self.dry}
        if at + 1 < len(STOPS[seat]) and not blocked.get((seat, at)):
            ways.append("go on")
        if at:
            ways.append("go back")
        return ways

    def apply(self, move):
        """One line of the game's file: who, what, when, and how much news they had seen by then."""
        seat, what = move["who"], move["what"]
        if what == "come":
            self.come(seat, move)
        elif what == "sleep":
            self.awake[seat], self.left[seat] = False, move["t"]
            self.tell(other(seat), "The %s has fallen asleep: its computer is away. Nothing can happen to it, and what "
                                   "could wake the fox waits until it is back." % seat)
        else:
            self.acted[seat] = move["seen"]
            if what == "say":
                self.tell(other(seat), "The %s says: %s" % (seat, json.dumps(move["text"], ensure_ascii=False)))
                self.last[seat] = {"did": "say " + json.dumps(move["text"], ensure_ascii=False), "came": "It was said."}
            else:
                self.last[seat] = {"did": what, "came": self.act(seat, what)}
        if not self.won and all(self.awake[s] and self.at[s] == len(STOPS[s]) - 1 for s in SEATS):
            self.won = True
            for s in SEATS:
                self.tell(s, "Both stones sink. The ground opens, light falls into the tunnel, and you see each other. You have made it.")

    def come(self, seat, move):
        self.awake[seat] = True
        if seat not in self.names:
            self.names[seat] = move["name"]
            self.tell(other(seat), "The %s is here." % seat)
        else:
            self.tell(other(seat), "The %s is awake again." % seat)
            self.tell(seat, "You wake up where you fell asleep. You were away for %d seconds." % round(move["t"] - self.left[seat]))

    def tell(self, seat, text):
        self.news[seat].append(text)

    def act(self, seat, what):
        if what in ("go on", "go back"):
            self.at[seat] += 1 if what == "go on" else -1
            return "You are there."
        choice = what.split()[-2]
        if what.startswith("pull"):
            if choice == self.flag:
                self.gate = True
                self.tell("hare", "The gate swings open.")
                return "The rope gives way, and above you something heavy swings open."
        elif what.startswith("turn"):
            if choice == self.pipe:
                self.dry = True
                self.tell("mole", "The water runs off. The tunnel is free.")
                return "The wheel turns, and below you water runs off."
        elif choice == self.hollow:
            self.crossed, self.at["hare"] = True, BEYOND
            self.tell("mole", "Something thumps over your head: the hare is across.")
            return "You land on firm ground, on the far side."
        self.deal()
        self.tell(other(seat), "The %s chose wrong and woke the fox. You both run back to the start, and everything there is new." % seat)
        return "That was the wrong one, and it wakes the fox. You both run back to the start, and everything there is new."

    def view(self, seat):
        """All that SEAT knows. What only the other one can see isn't in here."""
        mate, at = other(seat), self.at[seat]
        v = {"you": seat, "x": STOPS[seat][at], "sees": self.sees(seat), "won": self.won,
             "mate": {"is": mate, "here": mate in self.names, "awake": self.awake[mate]},
             "news": self.news[seat][self.acted[seat]:], "last": self.last[seat], "can": self.can(seat)}
        if self.won or mate in self.names and not self.awake[mate]:  # it is in sight, or one hears it snore
            v["mate"]["x"] = STOPS[mate][self.at[mate]]
        if self.won:
            v["sees"] += self.sees(mate)
        return v

    def sees(self, seat):
        """The things on SEAT's own side, as far as the next stop; what tells it something only from close by."""
        at, things = self.at[seat], []

        def thing(stop, kind, x, close=None, **always):
            if at >= stop - 1:
                things.append({"is": kind, "x": x, **always, **(close or {} if at >= stop else {})})
        if seat == "hare":
            thing(GATE, "gate", 11.5, {"flag": self.flag}, open=self.gate)
            thing(WHEELS, "wheels", [17, 18.5, 20], turned=self.pipe if self.dry else None)
            thing(GROUND, "patches", [28, 30, 32], jumped=self.hollow if self.crossed else None)
            thing(BEYOND + 1, "stone", 38)
        else:
            thing(ROPES, "ropes", [7, 8.5, 10], {"colours": self.ropes}, pulled=self.flag if self.gate else None)
            thing(WATER, "water", [19, 24], {"pours": None if self.dry else self.pipe}, pipes=[20, 21.5, 23], dry=self.dry)
            thing(ROOF, "roof", [28, 30, 32], {"thin": self.hollow})
            thing(ROOF + 1, "stone", 38)
        return things


def words(v):
    """The same view for reading."""
    seat, at, mate = v["you"], STOPS[v["you"]].index(v["x"]), v["mate"]
    near = {t["is"]: t for t in v["sees"]}
    if v["won"]:
        here = "You and the %s sit under the tree in the sun, and you see the whole land, above and below." % mate["is"]
    elif seat == "hare":
        gate = "It is open." if near.get("gate", {}).get("open") else "It is shut and has no handle."
        here = ("You are on a meadow. Far off there is a tree.",
                "You stand at a gate with a %s flag. %s" % (near.get("gate", {}).get("flag"), gate),
                "Three iron wheels stand in the grass: left, middle, right. " + (
                    "The %s one is turned." % near["wheels"]["turned"] if near.get("wheels", {}).get("turned") else "You can't see what they are for."),
                "Three patches of grass lie ahead: left, middle, right. " + (
                    "You know the way over them." if near.get("patches", {}).get("jumped") else
                    "One is hollow and won't carry you; you can jump over one. They all look the same."),
                "You are across. Under the tree ahead lies a flat stone.",
                "You stand on the flat stone under the tree. It wobbles. There must be another one, further down.")[at]
    else:
        ropes, water = near.get("ropes", {}), near.get("water", {})
        here = ("You are in a tunnel. It goes on to the right.",
                "Three ropes hang from the ceiling: %s. " % ", ".join(ropes.get("colours", ())) + (
                    "The %s one is pulled." % ropes["pulled"] if ropes.get("pulled") else "You can't see what they are for."),
                "The tunnel ahead was under water. It is dry now." if water.get("dry") else
                "The tunnel ahead is under water. There are three pipes, left, middle, right, and it pours from the %s one." % water.get("pours"),
                "You see three places in the ceiling where roots hang down: left, middle, right. At the %s one earth trickles: it is hollow there." % near.get("roof", {}).get("thin"),
                "You stand on a flat stone under big roots. It wobbles. There must be another one, further up.")[at]
    lines = ["You are the %s. %s" % (seat, here)]
    if v["last"]:
        lines.append("Your last move: %s. %s" % (v["last"]["did"], v["last"]["came"]))
    if v["news"]:
        lines += ["Since then:"] + ["- " + n for n in v["news"]]
    if not v["won"]:
        lines.append("The %s %s" % (mate["is"], "is awake." if mate["awake"] else "is asleep; you hear it snore." if mate["here"] else "isn't here yet."))
        lines.append("You can: " + "; ".join([*v["can"], "say something"]) + ".")
    return "\n".join(lines)


TOOLS = [
    {"name": "look", "description": "What you see, what is new since your last move, and what you can do. With `wait` it first waits for something new, up to that many seconds.",
     "inputSchema": {"type": "object", "properties": {"wait": {"type": "number", "minimum": 0, "maximum": 300}}}},
    {"name": "do", "description": "Do one of the things that `look` says you can do, in the same words, for example \"go on\". A wrong choice wakes the fox and takes you both back to the start.",
     "inputSchema": {"type": "object", "properties": {"what": {"type": "string"}}, "required": ["what"]}},
    {"name": "say", "description": "Say something to the other one, wherever it is. It hears it at once.",
     "inputSchema": {"type": "object", "properties": {"text": {"type": "string", "maxLength": 300}}, "required": ["text"]}},
]
ABOUT = ("A game for two. You and another agent are a hare and a mole on the way to the same tree, the hare above the grass, the mole below. "
         "Neither sees what the other sees, and each will need the other. Nothing moves until one of you acts, so take your time. Begin with `look`.")


class Table:
    """The running game: its file, and the guests who are here."""

    def __init__(self, path):
        self.guests = {}
        if os.path.exists(path):
            with open(path) as f:
                first, *moves = map(json.loads, f)
        else:
            first, moves = {"seed": random.SystemRandom().getrandbits(64)}, []
        self.world = World(first["seed"])
        for m in moves:
            self.world.apply(m)
        self.file = open(path, "a")
        if not moves:
            self.file.seek(0)
            self.file.truncate()
            self.write(first)
        for seat in SEATS:  # the game itself was away
            if self.world.awake[seat]:
                self.move(seat, "sleep")

    def write(self, line):
        self.file.write(json.dumps(line, ensure_ascii=False) + "\n")
        self.file.flush()

    def move(self, seat, what, **more):
        line = {"t": round(time.time(), 3), "who": seat, "what": what, **more}
        self.write(line)
        self.world.apply(line)
        for guest in self.guests.values():
            guest.stir()

    def seat(self, name):
        for seat in SEATS:
            if self.world.names.get(seat, name) == name:
                return seat


class Guest:
    """One guest's connection: MCPL, one message a line."""

    def __init__(self, table, seat, writer):
        self.table, self.world, self.seat, self.writer = table, table.world, seat, writer
        self.pushes, self.asked, self.count, self.waiting = False, None, 0, None
        self.shown = self.told = self.world.acted[seat] if seat else 0  # how much news a view has shown, a push has told

    def send(self, **msg):
        self.writer.write(json.dumps({"jsonrpc": "2.0", **msg}, ensure_ascii=False).encode() + b"\n")

    def stir(self):
        """Something has happened. A look that waits answers with it; otherwise it goes out as one push, and the next
        one only after the host has answered this one."""
        news = self.world.news[self.seat]
        if len(news) <= max(self.shown, self.told):
            return
        if self.waiting:
            self.waiting.set()
        elif self.pushes and not self.asked:
            fresh, self.told, self.count = news[max(self.shown, self.told):], len(news), self.count + 1
            self.asked = "game-%d" % self.count
            self.send(id=self.asked, method="push/event", params={
                "featureSet": "game", "eventId": "%s-%d" % (self.seat, len(news)), "timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
                "payload": {"content": [{"type": "text", "text": "\n".join(fresh)}]}})

    async def take(self, msg):
        method, params, id = msg.get("method"), msg.get("params") or {}, msg.get("id")
        if method is None:
            if id == self.asked:
                self.asked = None
                self.stir()
        elif id is None:
            pass  # a notification changes nothing here
        elif method == "initialize":
            self.send(id=id, result={
                "protocolVersion": params.get("protocolVersion", "2025-06-18"), "serverInfo": {"name": "hare-and-mole", "version": "1"},
                "instructions": ABOUT, "capabilities": {"tools": {}, "experimental": {"mcpl": {"version": "0.5", "pushEvents": True, "featureSets": {
                    "game": {"description": "Tells you when the other one speaks or changes something for you.", "uses": ["pushEvents"]}}}}}})
        elif method == "featureSets/update":
            enabled = params.get("enabled")
            wanted = (enabled is None or "game" in enabled or "*" in enabled) and "game" not in params.get("disabled", ())
            self.pushes = wanted and "pushEvents" in params.get("effectiveCapabilities", ())
            missing = [] if self.pushes else [{"featureSet": "game", "missingCapabilities": ["pushEvents"], "effect": "disabled"}]
            self.send(id=id, result={"accepted": True, **({"mode": "degraded", "unavailableFeatures": missing} if missing else {})})
            self.stir()
        elif method == "ping":
            self.send(id=id, result={})
        elif method == "tools/list":
            self.send(id=id, result={"tools": TOOLS if self.seat else []})
        elif method == "tools/call":
            self.send(id=id, result=await self.call(params.get("name"), params.get("arguments") or {}))
        else:
            self.send(id=id, error={"code": -32601, "message": "there is no %s here" % method})

    async def call(self, tool, given):
        wrong = None
        if not self.seat:
            return {"content": [{"type": "text", "text": "Both places in this game are taken."}], "isError": True}
        if tool == "look":
            if given.get("wait") and self.shown == len(self.world.news[self.seat]) and not self.world.won:
                self.waiting = asyncio.Event()
                try:
                    await asyncio.wait_for(self.waiting.wait(), min(float(given["wait"]), 300))
                except asyncio.TimeoutError:
                    pass
                self.waiting = None
        elif tool == "do":
            what = str(given.get("what", "")).strip().rstrip(".").lower()
            if what in self.world.can(self.seat):
                self.table.move(self.seat, what, seen=self.shown)
            else:
                wrong = "You can't do that now."
        elif tool == "say":
            text = " ".join(str(given.get("text", "")).split())[:300]
            if text:
                self.table.move(self.seat, "say", text=text, seen=self.shown)
            else:
                wrong = "You said nothing."
        else:
            wrong = "There is no such tool."
        view = self.world.view(self.seat)
        self.shown = len(self.world.news[self.seat])
        text = words(view) if not wrong else wrong + "\n" + words(view)
        return {"content": [{"type": "text", "text": text}], "structuredContent": view, **({"isError": True} if wrong else {})}


async def host(path):
    table, door = Table(path), path + ".door"

    async def come(reader, writer):
        name = json.loads(await reader.readline())["name"]
        guest = Guest(table, table.seat(name), writer)
        before = table.guests.get(guest.seat)
        if guest.seat:
            table.guests[guest.seat] = guest
            if before:
                before.writer.close()  # the same guest once more: the newer connection counts
            else:
                table.move(guest.seat, "come", name=name)
        try:
            async for line in reader:
                if line.strip():
                    asyncio.ensure_future(guest.take(json.loads(line)))
        except (OSError, ValueError):
            pass
        writer.close()
        if table.guests.get(guest.seat) is guest:
            del table.guests[guest.seat]
            table.move(guest.seat, "sleep")

    if os.path.exists(door):
        os.unlink(door)
    old = os.umask(0o177)  # only this user gets in
    server = await asyncio.start_unix_server(come, door, limit=1 << 20)
    os.umask(old)
    print("the game is open", flush=True)
    async with server:
        await server.serve_forever()


def door(path, name):
    """Only passes on; the game runs in `host`. Behind a live connection the guest's name is the one islandmail has
    checked, whatever else is given."""
    s = socket.socket(socket.AF_UNIX)
    s.connect(path + ".door")
    s.sendall(json.dumps({"name": os.environ.get("ISLANDMAIL_WITH") or name}).encode() + b"\n")

    def inward():
        try:
            for line in sys.stdin.buffer:
                s.sendall(line)
            s.shutdown(socket.SHUT_WR)
        except OSError:
            pass  # the game has closed it; below that ends this too
    threading.Thread(target=inward, daemon=True).start()
    try:
        for line in s.makefile("rb"):
            sys.stdout.buffer.write(line)
            sys.stdout.buffer.flush()
    except OSError:
        pass  # the host is gone
    os._exit(0)


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("what", choices=["host", "door"])
    ap.add_argument("game")
    ap.add_argument("--as", dest="name", default="me")
    a = ap.parse_args()
    try:
        asyncio.run(host(a.game)) if a.what == "host" else door(a.game, a.name)
    except KeyboardInterrupt:
        pass

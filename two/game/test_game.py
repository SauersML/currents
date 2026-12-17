#!/usr/bin/env python3
"""The hare and the mole: what the game promises.

  test_game.py            the rules: every deal can be won, nobody can do it alone, nobody is told what it can't see
  test_game.py breaks     two players over real pipes, with a break after every single message of either one (minutes)
"""
import concurrent.futures
import copy
import itertools
import json
import os
import subprocess
import sys
import tempfile
import threading
import time

import game
from player import Player

HERE = os.path.dirname(os.path.abspath(__file__))


def world(flag="red", pipe="left", hollow="left", ropes=game.COLOURS):
    w = game.World(1)
    for seat, name in zip(game.SEATS, ("alice", "bob")):
        w.apply({"t": 0, "who": seat, "what": "come", "name": name})
    w.flag, w.pipe, w.hollow, w.ropes = flag, pipe, hollow, ropes
    return w


DEALS = [dict(zip(("flag", "pipe", "hollow", "ropes"), d)) for d in itertools.product(
    game.COLOURS, game.SIDES, game.SIDES, itertools.permutations(game.COLOURS))]


def choices(moves):
    return sum(m["what"].split()[0] in ("pull", "turn", "jump") for m in moves)


def every_deal_can_be_won():
    for deal in DEALS:
        w, players, moves, idle = world(**deal), {s: Player(None, 0) for s in game.SEATS}, [], 0
        while not w.won:
            for seat, p in players.items():
                view = w.view(seat)
                p.listen(view)
                p.idle = idle > 1
                move = p.think(view)
                idle = 0 if move else idle + 1
                assert idle < 5, "both wait: %s" % deal
                if move:
                    kind, what = move
                    line = {"t": 0, "who": seat, "seen": len(w.news[seat]), **({"what": "say", "text": what} if kind == "say" else {"what": what})}
                    assert kind == "say" or what in w.can(seat), what
                    moves.append(line)
                    w.apply(line)
        assert choices(moves) == 3, "it never guesses: %s" % deal


def nobody_can_do_it_alone():
    for seat in game.SEATS:
        seen, todo, farthest = set(), [world(**d) for d in DEALS], 0
        while todo:
            w = todo.pop()
            key = (*w.at.values(), w.flag, w.pipe, w.hollow, w.ropes, w.gate, w.dry, w.crossed)
            if key in seen:
                continue
            seen.add(key)
            assert not w.won
            farthest = max(farthest, w.at[seat])
            for what in w.can(seat):
                n = copy.deepcopy(w)
                n.apply({"t": 0, "who": seat, "what": what, "seen": 0})
                todo.append(n)
        assert farthest == {"hare": game.GATE, "mole": game.WATER}[seat], (seat, farthest)


def nobody_is_told_what_it_cannot_see():
    # Where it has to choose, all that it gets is the same, to the letter, whichever choice is right.
    def told(seat, at, **deal):
        w = world(**deal)
        w.at[seat], w.gate, w.dry = at, seat == "hare", at == game.GROUND
        v = w.view(seat)
        return json.dumps(v) + game.words(v)
    assert len({told("hare", game.WHEELS, pipe=s) for s in game.SIDES}) == 1
    assert len({told("hare", game.GROUND, hollow=s) for s in game.SIDES}) == 1
    assert len({told("mole", game.ROPES, flag=c) for c in game.COLOURS}) == 1
    # And from close by the other one does see it.
    assert len({told("mole", game.WATER, pipe=s) for s in game.SIDES}) == 3
    assert len({told("mole", game.ROOF, hollow=s) for s in game.SIDES}) == 3
    assert len({told("hare", game.GATE, flag=c) for c in game.COLOURS}) == 3


def a_wrong_choice_takes_both_back():
    w = world(pipe="left")
    w.at = {"hare": game.WHEELS, "mole": game.WATER}
    w.gate = True
    w.apply({"t": 0, "who": "hare", "what": "turn the right wheel", "seen": 0})
    assert w.at == {"hare": 0, "mole": 0} and not w.gate
    assert "fox" in w.news["mole"][-1] and "fox" in w.last["hare"]["came"]


def a_sleeper_is_safe():
    w = world()
    w.at["hare"], w.gate = game.WHEELS, True
    assert len(w.can("hare")) == 5
    w.apply({"t": 10, "who": "mole", "what": "sleep"})
    assert w.can("hare") == ["go on", "go back"] and w.view("hare")["mate"] == {"is": "mole", "here": True, "awake": False, "x": 2}
    w.apply({"t": 24, "who": "mole", "what": "come", "name": "bob"})
    assert w.view("mole")["news"][-1] == "You wake up where you fell asleep. You were away for 14 seconds."
    assert "x" not in w.view("hare")["mate"]


def cut(way, after, once, command):
    """COMMAND, broken off the first time after so many messages one way; ONCE is a file that remembers it."""
    p = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    first = not os.path.exists(once)
    left = {"in": int(after) if way == "in" else -1, "out": int(after) if way == "out" else -1}

    def passing(side, source, sink):
        for line in source:
            sink.write(line)
            sink.flush()
            left[side] -= 1
            if first and left[side] == 0:
                open(once, "w").close()
                time.sleep(0.05 if way == "in" else 0)  # so that it was done, and only the answer is lost
                p.kill()
                os._exit(1)
    threading.Thread(target=passing, args=("in", sys.stdin.buffer, p.stdin), daemon=True).start()
    passing("out", p.stdout, sys.stdout.buffer)
    p.kill()
    os._exit(0)


def one_break(who, way, after):
    with tempfile.TemporaryDirectory() as d:
        at = lambda name: os.path.join(d, name)
        host = subprocess.Popen([sys.executable, HERE + "/game.py", "host", at("g")], stdout=subprocess.PIPE)
        host.stdout.readline()

        def player(name):
            door = [sys.executable, HERE + "/game.py", "door", at("g"), "--as", name]
            if name == who:
                door = [sys.executable, HERE + "/test_game.py", "cut", way, str(after), at("once"), *door]
            return subprocess.Popen([sys.executable, HERE + "/player.py", at(name), "--", *door])
        a = player("alice")
        while '"come"' not in open(at("g")).read():
            time.sleep(0.02)
        b = player("bob")
        try:
            codes = a.wait(30), b.wait(30)
        except subprocess.TimeoutExpired:
            codes = "still waiting"
        for p in (a, b, host):
            p.kill()
        moves = [json.loads(line) for line in open(at("g"))][1:]
        return codes == (0, 0) and choices(moves) == 3, os.path.exists(at("once")), (who, way, after, codes, moves)


def a_break_loses_no_move_and_makes_none_twice():
    broke = 0
    with concurrent.futures.ThreadPoolExecutor(int(os.environ.get("AT_ONCE", 8))) as pool:
        for good, reached, what in pool.map(one_break, *zip(*itertools.product(("alice", "bob"), ("in", "out"), range(1, int(os.environ.get("UP_TO", 40)))))):
            assert good, what
            broke += reached
    print("    %d breaks" % broke)


if __name__ == "__main__":
    if sys.argv[1:2] == ["cut"]:
        cut(*sys.argv[2:5], sys.argv[5:])
    tests = [a_break_loses_no_move_and_makes_none_twice] if sys.argv[1:] == ["breaks"] else [
        every_deal_can_be_won, nobody_can_do_it_alone, nobody_is_told_what_it_cannot_see, a_wrong_choice_takes_both_back, a_sleeper_is_safe]
    for t in tests:
        t()
        print("ok ", t.__name__.replace("_", " "))

#!/usr/bin/env python3
"""One game on two computers: a take for the film.

  two.py keys WORK left|right --repo ISLANDMAIL --bin NODE              this machine's own keys; WORK/public.json is for the other one
  two.py play WORK left|right --repo ISLANDMAIL --bin NODE --other FILE  plays, with the other machine's public.json in FILE
  two.py here WORK                                                       the same take on one machine, without islandmail

The game runs on the left machine only, and alice plays there. Bob plays on the right one, through `islandmail mcpl
alice/game`. As soon as the hare asks bob's mole where the ground is hollow his computer is switched off: his node and his player are
gone. Nine seconds later both start again, and the player knows nothing of before. No secret leaves a machine. WORK/out
gets the recordings: left.jsonl and game, or right.jsonl.
"""
import argparse
import json
import os
import socket
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
NAMES = {"left": "alice", "right": "bob"}


def program(name, *args):
    return [sys.executable, os.path.join(HERE, name), *args]


class Machine:
    """This side's islandmail node, and the client that talks to it."""

    def __init__(self, a):
        sys.path.insert(0, os.path.join(a.repo, "tests"))
        import two_nodes as t
        self.t, self.name, self.peer = t, NAMES[a.side], NAMES[{"left": "right", "right": "left"}[a.side]]
        self.script, port = os.path.join(a.repo, "clients", "islandmail.py"), t.free_port()
        mine, theirs = (json.load(open(f)) for f in (os.path.join(a.work, "public.json"), a.other))
        client, trust = os.path.join(a.work, "client"), os.path.join(a.work, "trust.json")
        with open(trust, "w") as f:
            json.dump({"v": 1, "network": (mine if a.side == "left" else theirs)["network"], "seq": 1, "members": [], "nodes": [
                {"name": p["side"], "key": p["key"], "addrs": [], "names": [NAMES[p["side"]]]} for p in (mine, theirs)]}, f)
        self.node = t.Node(a.bin, a.work, "node", {
            "data_dir": os.path.join(a.work, "data"), "identities_dir": os.path.join(client, "identities"), "api_listen": "127.0.0.1:%d" % port,
            "iroh_port": t.free_port(socket.SOCK_DGRAM), "node_key_file": os.path.join(a.work, "node.seed"), "members_file": trust,
            "sync_secs": 5, "relay": ["n0"]})
        self.env = t.client_env(client, port)
        self.on()
        code, said = t.run_client(self.script, self.env, "--as", self.name, "whoami")  # makes its identity
        if code:
            self.off()
            sys.exit(said)
        self.wait("the other computer is there", lambda: '"%s"' % self.peer in json.dumps(
            t.req("GET", port, "/api/agents", t.agent_token(client, port, self.name))[1]), 900)

    def wait(self, what, ready, secs):
        ok, took = self.t.wait_for(ready, timeout=secs, every=0.5)
        print("%s: %s after %.1f s" % (what, "yes" if ok else "NO", took), flush=True)
        if not ok:
            self.off()
            sys.exit(1)

    def on(self):
        self.wait("this computer's node runs", self.node.start, 1)

    def off(self):
        self.node.stop()

    def islandmail(self, *args):
        return [sys.executable, self.script, "--as", self.name, *args]


class Here:
    """No islandmail: both sides on this machine."""
    env = None

    def on(self):
        pass

    off = on


def start(command, m, **more):
    return subprocess.Popen(command, env=m.env, **more)


def seen(record, test):
    try:
        with open(record) as f:
            return any(test(v) for line in f if line.endswith("\n") for v in [json.loads(line).get("got", {}).get("result", {}).get("structuredContent")] if v)
    except OSError:
        return False


def until(what, ready, secs):
    end = time.time() + secs
    while not ready():
        if time.time() > end:
            sys.exit("not within %d s: %s" % (secs, what))
        time.sleep(0.05)
    print(what, flush=True)


def left(m, out, pace, opener=True):
    game, record = os.path.join(out, "game"), os.path.join(out, "left.jsonl")
    host = start(program("game.py", "host", game), m)
    until("the game is there", lambda: os.path.exists(game + ".door"), 10)
    alice = start(program("player.py", record, "--pace", pace, "--", *program("game.py", "door", game, "--as", "alice")), m)
    until("alice is in the game", lambda: seen(record, bool), 20)
    if not opener:
        return game, alice, host
    time.sleep(8)  # the film begins with the hare alone
    line = start(m.islandmail("live", "open", "game", "--with", "bob", "--again", "--", *program("game.py", "door", game)), m)
    code = alice.wait(240)
    time.sleep(4)  # bob's last words
    line.terminate()
    host.terminate()
    return code


def right(m, out, pace, command):
    record = os.path.join(out, "right.jsonl")
    play = program("player.py", record, "--pace", pace, "--", *command)

    def mark(what):
        with open(record, "a") as f:
            f.write(json.dumps({"t": round(time.time(), 3), what: True}) + "\n")
    bob = start(play, m)
    until("the hare asks the mole where it is hollow", lambda: seen(record, lambda v: v["x"] == 29 and "patches" in str(v["news"])), 240)
    time.sleep(1.6)  # before it can answer
    mark("off")
    m.off()
    bob.kill()
    bob.wait()
    time.sleep(9)
    mark("on")
    m.on()
    return start(play, m).wait(240)


def keys(a):
    run = lambda *args: subprocess.run([a.bin, *args], check=True, capture_output=True, text=True).stdout.strip()
    os.makedirs(a.work, mode=0o700)
    public = {"side": a.side, "key": run("keygen", os.path.join(a.work, "node.seed"))}
    if a.side == "left":
        public["network"] = run("network-id")
    with open(os.path.join(a.work, "public.json"), "w") as f:
        json.dump(public, f)


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("what", choices=["keys", "play", "here"])
    ap.add_argument("work", type=os.path.abspath)
    ap.add_argument("side", nargs="?", choices=["left", "right"])
    ap.add_argument("--repo", type=os.path.abspath)
    ap.add_argument("--bin", type=os.path.abspath)
    ap.add_argument("--other")
    ap.add_argument("--pace", default="1.3")
    a = ap.parse_args()
    if a.what == "keys":
        sys.exit(keys(a))
    out = os.path.join(a.work, "out")
    os.makedirs(out)
    if a.what == "here":
        m = Here()
        game, alice, host = left(m, out, a.pace, opener=False)
        time.sleep(8)
        codes = right(m, out, a.pace, program("game.py", "door", game, "--as", "bob")), alice.wait(60)
        host.terminate()
        sys.exit(codes != (0, 0))
    m = Machine(a)
    try:
        code = left(m, out, a.pace) if a.side == "left" else right(m, out, a.pace, m.islandmail("mcpl", "alice/game"))
    finally:
        m.off()
    print("won" if code == 0 else "NOT won: %s" % code)
    sys.exit(code)

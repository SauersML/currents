#!/usr/bin/env python3
"""Live connections and mail between two different machines, with throwaway keys and made-up data only.

  two_machines.py keys DIR --bin B --islandmail C             once: both machines' keys and the network, into DIR
  two_machines.py run DIR left|right --bin B --islandmail C   on each machine, started within ten minutes of each other

DIR is a folder both machines see; without one, give each its own copy and --relay n0 (iroh's public relays, which see
only encrypted traffic). Everything else goes to a temporary folder of the machine. Every time is measured on one
machine's clock, there and back. --mb and --secs bound the speed part. Stops by itself.
"""
import argparse
import json
import os
import re
import signal
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
import time

ap = argparse.ArgumentParser()
ap.add_argument("what", choices=["keys", "run"])
ap.add_argument("dir", type=os.path.abspath)
ap.add_argument("me", nargs="?", choices=["left", "right"])
ap.add_argument("--bin", required=True, type=os.path.abspath)
ap.add_argument("--islandmail", required=True, type=os.path.abspath)
ap.add_argument("--relay")
ap.add_argument("--mb", type=int, default=2000)
ap.add_argument("--secs", type=int, default=60)
A = ap.parse_args()
sys.path.insert(0, os.path.join(os.path.dirname(A.islandmail), "..", "tests"))
from two_nodes import Node, check, client_env, free_port, agent_token, report, req, run, run_client, wait_for  # noqa: E402

BOTH = ("left", "right")


def keys():
    os.makedirs(A.dir, mode=0o700, exist_ok=True)
    pub = {h: run(A.bin, "keygen", os.path.join(A.dir, h + ".seed")) for h in BOTH}
    with open(os.path.join(A.dir, "net.json"), "w") as f:
        json.dump({"id": run(A.bin, "network-id"), "pub": pub}, f)


def shared(name, text=None, wait=600):
    # A small file in DIR: written in one step, or waited for.
    path = os.path.join(A.dir, name)
    if text is not None:
        with open(path + ".new", "w") as f:
            f.write(text)
        return os.replace(path + ".new", path)
    ok, _ = wait_for(lambda: os.path.exists(path), timeout=wait, every=0.5)
    return open(path).read() if ok else sys.exit("the other machine never wrote " + name)


class Side:
    def __init__(self, me):
        self.me, self.other = me, BOTH[me == "left"]
        self.work = tempfile.mkdtemp(prefix="islandmail-")
        self.dir, self.api, self.udp = os.path.join(self.work, "client"), free_port(), free_port(socket.SOCK_DGRAM)
        with open(os.path.join(A.dir, "net.json")) as f:
            net = json.load(f)
        addrs = {h: [] for h in BOTH}
        if not A.relay:
            ip = subprocess.run(["hostname", "-I"], capture_output=True, text=True).stdout.split()
            shared("addr-" + me, json.dumps(["%s:%d" % (i, self.udp) for i in ip if ":" not in i][:4]))
            addrs[self.other] = json.loads(shared("addr-" + self.other))
        trust = os.path.join(self.work, "trust.json")
        with open(trust, "w") as f:
            json.dump({"v": 1, "network": net["id"], "seq": 1, "members": [], "nodes": [
                {"name": h, "key": net["pub"][h], "addrs": addrs[h], "names": [h + ".test"]} for h in BOTH]}, f)
        seed = os.path.join(self.work, "node.seed")
        with open(os.path.join(A.dir, me + ".seed"), "rb") as f, open(os.open(seed, os.O_WRONLY | os.O_CREAT, 0o600), "wb") as g:
            g.write(f.read())
        self.node = Node(A.bin, self.work, me, {
            "data_dir": os.path.join(self.work, "data"), "identities_dir": os.path.join(self.dir, "identities"),
            "api_listen": "127.0.0.1:%d" % self.api, "iroh_port": self.udp, "node_key_file": seed, "members_file": trust,
            "sync_secs": 5, **({"relay": [A.relay]} if A.relay else {})})
        self.env, self.name = client_env(self.dir, self.api), me + ".test"

    def call(self, method, path, body=None):
        return req(method, self.api, path, agent_token(self.dir, self.api, self.name), body)[1]

    def live(self, *args):
        p = subprocess.Popen([sys.executable, A.islandmail, "--as", self.name, "live", *args], stdin=subprocess.PIPE,
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=self.env, cwd=self.work)
        p.said = []

        def listen():
            for line in p.stderr:
                p.said.append((time.time(), line.decode().strip()))
        threading.Thread(target=listen, daemon=True).start()
        return p

    def open(self, name, way):
        p = self.live("open", name, way, self.other + ".test")
        ok, _ = wait_for(lambda: any("connected" in s for _, s in list(p.said)) or p.poll() is not None, timeout=180, every=0.02)
        check("%s is connected" % name, ok and p.poll() is None, "" if ok and p.poll() is None else str(p.said))
        return p

    def join(self, name):
        end = time.time() + 180
        while time.time() < end:
            p = self.live("join", "left.test/" + name)
            wait_for(lambda: p.said or p.poll() is not None, timeout=60, every=0.02)
            if any("connected" in s for _, s in list(p.said)):
                return p
            p.wait(20)
            time.sleep(0.5)
        return check(name + " can be joined", False, str(p.said))


def ms(trips):
    s = sorted(trips) or [0]
    return "median %.1f ms, slowest %.1f, of %d" % (statistics.median(s), s[-1], len(trips))


def left(s):
    def trips(p, n):
        out = []
        for i in range(n):
            t = time.perf_counter()
            p.stdin.write(b"line %d\n" % i)
            p.stdin.flush()
            if p.stdout.readline() != b"line %d\n" % i:
                break
            out.append(1000 * (time.perf_counter() - t))
        return out

    def mail(tag, n):
        out = []
        for i in range(n):
            t = time.perf_counter()
            s.call("POST", "/api/messages", {"to": "right.test", "thread": "timing", "text": "ping %s %d" % (tag, i)})
            ok, _ = wait_for(lambda: "pong %s %d" % (tag, i) in str(s.call("GET", "/api/messages?latest=3")), timeout=20, every=0.002)
            out.append(1000 * (time.perf_counter() - t) if ok else 20_000)
        return out

    echo = s.open("echo", "--with")
    print(run_client(A.islandmail, s.env, "--as", s.name, "live")[1])
    t = trips(echo, 200)
    check("200 lines there and back", len(t) == 200, ms(t))
    t = mail("alone", 15)
    check("mail there and back", max(t) < 20_000, ms(t))
    flood, gone, start = s.open("flood", "--to"), [0], time.time()

    def pour():
        block = os.urandom(1 << 20)
        while gone[0] < A.mb * 1_000_000 and time.time() - start < A.secs:
            flood.stdin.write(block)
            gone[0] += len(block)
        flood.stdin.close()
    th = threading.Thread(target=pour, daemon=True)
    th.start()
    t, m = [], []
    while th.is_alive() and len(m) < 15:
        t, m = t + trips(echo, 10), m + mail("beside%d" % len(m), 1)
    th.join(120)
    code = flood.wait(120)
    took = time.time() - start
    check("the stream arrives whole", code == 0, "%d MB in %.1f s, %.0f MB/s" % (gone[0] / 1e6, took, gone[0] / 1e6 / took))
    check("lines there and back beside it", t, ms(t))
    check("mail there and back beside it", m and max(m) < 20_000, ms(m))
    echo.stdin.close()
    echo.wait(30)
    ticks, last = s.open("cut", "--from"), 0
    for _ in iter(ticks.stdout.readline, b""):
        last = time.time()
    ticks.wait(300)
    check("a machine that vanishes is noticed", ticks.returncode == 1, "after %.1f s: %s" % (time.time() - last, ticks.said[-1][1]))
    after = s.open("after", "--with")
    t = trips(after, 20)
    check("a new connection works once it is back", len(t) == 20, ms(t))
    after.stdin.close()
    after.wait(30)


def right(s):
    stop = threading.Event()

    def pongs():
        done = set()
        while not stop.is_set():
            try:
                for tag in re.findall(r"ping (\w+ \d+)", str(s.call("GET", "/api/messages?latest=3"))):
                    if tag not in done:
                        done.add(tag)
                        s.call("POST", "/api/messages", {"to": "left.test", "thread": "timing", "text": "pong " + tag})
            except (OSError, ValueError, KeyError):
                time.sleep(0.5)  # the node is down for the part that needs it
            time.sleep(0.002)
    threading.Thread(target=pongs, daemon=True).start()

    def echo(p):
        for line in iter(p.stdout.readline, b""):
            p.stdin.write(line)
            p.stdin.flush()
        p.stdin.close()
        p.wait(60)
    e = s.join("echo")
    threading.Thread(target=echo, args=(e,), daemon=True).start()
    f, n, start = s.join("flood"), 0, None
    for d in iter(lambda: f.stdout.read1(1 << 20), b""):
        start, n = start or time.time(), n + len(d)
    check("all of the stream is here", f.wait(60) == 0, "%d MB, %.0f MB/s" % (n / 1e6, n / 1e6 / (time.time() - start)))
    e.wait(120)
    c = s.join("cut")
    for i in range(20):
        c.stdin.write(b"tick\n")
        c.stdin.flush()
        time.sleep(0.1)
    s.node.proc.send_signal(signal.SIGKILL)
    s.node.proc.wait()
    check("this side's program is told at once", c.wait(30) == 1, str(c.said[-1:]))
    check("the node starts again", s.node.start())
    a = s.join("after")
    echo(a)
    time.sleep(3)
    stop.set()


def main():
    s = Side(A.me)
    try:
        check("the node starts", s.node.start())
        run_client(A.islandmail, s.env, "--as", s.name, "whoami")
        ok, t = wait_for(lambda: s.other + ".test" in str(s.call("GET", "/api/agents")), timeout=600, every=0.5)
        if check("the two machines know each other", ok, "%.1f s" % t):
            {"left": left, "right": right}[A.me](s)
    finally:
        s.node.stop()
        with open(os.path.join(s.work, A.me + ".log")) as f:
            for line in f.read().splitlines()[-25:]:
                print("  node:", line)
    report(s.work)


keys() if A.what == "keys" else main()

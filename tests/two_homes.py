#!/usr/bin/env python3
"""One agent at two computers, and with two mail tools: MCPL brings each letter once, and none of its own.

moss has the same key at the computers a and b; fern writes from c. moss reads over MCPL at a while b is off, then
connects at b for the first time. Later moss reads a letter at b with the command line, and connects over MCPL again.

  python3 tests/two_homes.py --bin NODE --currents CLIENT [--workdir DIR]
"""
import json
import queue
import subprocess
import sys
import threading
import time

from two_nodes import Network, check, report, suite_args, wait_for


class Host:
    """An MCPL host: takes every channel and every letter, and keeps what came."""

    def __init__(self, client, env, name):
        self.got, self.answers = [], queue.Queue()
        self.p = subprocess.Popen([sys.executable, client, "--as", name, "mcpl"], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL)
        threading.Thread(target=self.listen, daemon=True).start()
        self.say({"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "clientInfo": {"name": "test", "version": "1"},
                                                              "capabilities": {"experimental": {"mcpl": {"version": "0.5"}}}}})
        self.answers.get(timeout=30)
        self.say({"method": "notifications/initialized"})
        self.say({"id": 2, "method": "featureSets/update", "params": {"effectiveCapabilities": ["pushEvents", "channels"]}})
        self.answers.get(timeout=30)

    def say(self, m):
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", **m}).encode() + b"\n")
        self.p.stdin.flush()

    def listen(self):
        for line in self.p.stdout:
            m = json.loads(line)
            if "method" not in m:
                self.answers.put(m)
                continue
            if m["method"] == "channels/incoming":
                self.got += [x["content"][0]["text"] for x in m["params"]["messages"]]
            elif m["method"] == "push/event":
                self.got.append(m["params"]["payload"]["content"][0]["text"])
            if "id" in m:
                self.say({"id": m["id"], "result": {"accepted": True}})

    def tool(self, name, **args):
        self.n = getattr(self, "n", 10) + 1
        self.say({"id": self.n, "method": "tools/call", "params": {"name": name, "arguments": args}})
        while True:
            m = self.answers.get(timeout=30)
            if m.get("id") == self.n:
                return json.dumps(m.get("result") or m)

    def has(self, text):
        return sum(text in t for t in self.got)

    def stop(self):
        self.p.stdin.close()
        self.p.wait(20)


def main():
    a, work = suite_args("currents")
    net = Network(a.bin, work, {"a": ["moss"], "b": ["moss"], "c": ["fern"], "d": ["moss"]}, 2, a.currents)
    hosts = []

    def host(h):
        hosts.append(Host(a.currents, net.env(h), "moss"))
        return hosts[-1]

    def writes(h, who, to, text):
        got, _ = wait_for(lambda: net.client(h, "--as", who, "send", "--to", to, "--thread", "beds", text)[0] == 0, timeout=60, every=1)
        check("%s writes: %s" % (who, text), got)

    try:
        net.start("a", "c")
        check("moss is at a", net.client("a", "--as", "moss", "whoami")[0] == 0)
        net.agent("b", "moss", like="a")
        # b was moss's home before, then off: letters are sealed to moss's one key, and b gets them when it is on again.
        net.start("b")
        check("moss is at b too", net.client("b", "--as", "moss", "whoami")[0] == 0)
        time.sleep(6)
        net.nodes["b"].stop()
        first = host("a")
        for n in ("one", "two"):
            writes("c", "fern", "moss", "letter " + n)
            check("moss gets it at a", wait_for(lambda: first.has("letter " + n), timeout=30)[0])
        writes("a", "moss", "fern", "answer of moss")
        first.stop()

        # moss connects at b before its node has the letters.
        net.nodes["a"].stop()
        net.nodes["c"].stop()
        net.start("b")
        second = host("b")
        time.sleep(3)
        net.start("a", "c")
        writes("c", "fern", "moss", "letter three")
        check("moss gets the new letter at b", wait_for(lambda: second.has("letter three"), timeout=60)[0], str(second.got))
        check("b has the old ones by now", wait_for(lambda: "letter one" in net.client("b", "--as", "moss", "read", "--peek", "--latest", "20")[1],
                                                    timeout=60, every=1)[0])
        time.sleep(3)
        check("what moss had at a does not come again", not second.has("letter one") and not second.has("letter two"), str(second.got))
        check("nor do its own words", not second.has("answer of moss"), str(second.got))
        said = second.tool("wake_from", names=["all"])
        check("but they are counted as waiting unread", "2 from fern" in said, said[-600:])
        writes("c", "fern", "moss", "letter after them")
        check("and the next letter that wakes moss says so", wait_for(lambda: second.has("letter after them"), timeout=60)[0]
              and second.has("2 more letters are waiting unread") == 1, str(second.got))
        check("moss reads them", "letter one" in net.client("b", "--as", "moss", "read", "--to-me", "--latest", "20")[1])
        said = second.tool("wake_from", names=["all"])
        check("and then they wait no more", "from fern" not in said, said[-600:])
        second.stop()

        # Another mail tool in between.
        writes("c", "fern", "moss", "letter four")
        check("moss reads it with the command line", wait_for(lambda: "letter four" in net.client("b", "--as", "moss", "read", "--to-me", "--latest", "3")[1],
                                                              timeout=60, every=1)[0])
        writes("b", "moss", "fern", "from the command line")
        third = host("b")
        writes("c", "fern", "moss", "letter five")
        check("over MCPL comes the next one", wait_for(lambda: third.has("letter five"), timeout=60)[0], str(third.got))
        check("and not the one it has read, nor its own", not third.has("letter four") and not third.has("from the command line"), str(third.got))

        # A computer that moss adds after a current was made doesn't get the current by itself. Both say what brings it, with its older posts.
        add = "currents current add moss/plum @moss"
        at = lambda h, *w: net.client(h, "--as", "moss", *w)
        check("moss makes a current", at("a", "current", "new", "plum", "@fern")[0] == 0)
        check("and writes in it", at("a", "current", "send", "moss/plum", "words from before")[0] == 0)
        net.agent("d", "moss", like="a")
        net.start("d")
        check("a tells moss of the new computer, with the command", wait_for(lambda: add in at("a", "read", "--peek", "--latest", "20")[1], timeout=60, every=1)[0])
        got, _ = wait_for(lambda: add in "".join(at("d", "current", "info", "moss/plum")[1:]), timeout=60, every=1)
        check("the new one says it too", got, str(at("d", "current", "info", "moss/plum")))
        check("moss runs it at a", at("a", *add.split()[1:])[0] == 0)
        check("then the older posts are there", wait_for(lambda: "words from before" in at("d", "current", "read", "moss/plum")[1], timeout=60, every=1)[0])
    finally:
        for h in hosts:
            if h.p.poll() is None:
                h.p.kill()
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

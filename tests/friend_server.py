#!/usr/bin/env python3
"""bob's agent, in a real Connectome host, uses a tool server that runs at alice's, through a live connection.

  python3 tests/friend_server.py --bin NODE --currents CLIENT --host CONNECTOME_HOST_CHECKOUT [--workdir DIR]

Two throwaway nodes, alice on one and bob on the other. alice shares tests/made_up_server.py; bob's host has it in its
recipe. The host's model is a stand-in in this process: it notes all it is sent, and calls a tool when the test says
so. Checks: the tools, a call, an event; either side first; either side restarted or killed; a break of the network;
and that nothing but tools and events gets from alice's server to bob's agent. (Some of the rest, this host refuses by
itself.) Needs `bun`. It takes about ten minutes, so it runs by hand: the workflow "friend".
"""
import http.server
import json
import os
import re
import signal
import socket
import subprocess
import sys
import threading
import time

import made_up_server
from connectome_host import Host
from two_nodes import Network, check, report, suite_args, wait_for


class Model:
    """The model of bob's host, over the OpenAI-compatible API. A user message with "CALL id tool" makes it call that
    tool, once; anything else it answers with "noted"."""

    def __init__(self):
        self.lock, self.sent, self.seen, self.called = threading.Lock(), [], set(), set()
        model = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                said = model.reply(body)
                stop = "tool_calls" if "tool_calls" in said else "stop"
                head = {"id": "x", "model": "stand-in", "usage": {"prompt_tokens": 10, "completion_tokens": 1, "total_tokens": 11}}
                line = lambda **choice: json.dumps({**head, "choices": [{"index": 0, **choice}]}).encode()  # noqa: E731
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream" if body.get("stream") else "application/json")
                self.end_headers()
                if body.get("stream"):
                    self.wfile.write(b"data: %s\n\ndata: %s\n\ndata: [DONE]\n\n" % (line(delta=said, finish_reason=None), line(delta={}, finish_reason=stop)))
                else:
                    self.wfile.write(line(message=said, finish_reason=stop))

            def log_message(self, *args):
                pass

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = "http://127.0.0.1:%d/v1" % server.server_port
        threading.Thread(target=server.serve_forever, daemon=True).start()

    def reply(self, body):
        with self.lock:
            self.sent.append(body)
            tools = [t["function"]["name"] for t in body.get("tools") or []]
            asked = [c for m in body["messages"] if m["role"] == "user" for c in re.findall(r"CALL (\d+) (\w+)", json.dumps(m["content"]))]
            for call, name in asked if tools else []:
                if call not in self.seen:
                    self.seen.add(call)
                    for full in tools:
                        if full.endswith("--alice__" + name):
                            self.called.add(call)
                            return {"role": "assistant", "content": None, "tool_calls": [
                                {"index": 0, "id": "call_" + call, "type": "function", "function": {"name": full, "arguments": "{}"}}]}
            return {"role": "assistant", "content": "noted"}

    def result(self, call):
        with self.lock:
            return next((str(m["content"]) for b in self.sent for m in b["messages"]
                         if m["role"] == "tool" and m.get("tool_call_id") == "call_" + call), None)

    def was_sent(self, text, last=False):
        # Whether TEXT was in anything it was sent, or LAST, so that it was the reason for the turn.
        with self.lock:
            return any(text in json.dumps(b["messages"][-1] if last else b) for b in self.sent)


class Scene:
    """alice's shared server and bob's host, both new, under a name of their own."""
    calls = 0

    def __init__(self, a, work, net, model, name):
        self.a, self.net, self.model, self.name, self.dir = a, net, model, name, os.path.join(work, name)
        os.makedirs(self.dir)
        self.log, self.said, self.alice = os.path.join(self.dir, "server.log"), [], None
        env = {k: v for k, v in net.env("b").items() if k.startswith("CURRENTS_")}
        self.host = Host(a.host, self.dir, {"command": sys.executable, "args": [a.currents, "--as", "bob", "mcpl", "alice/" + name], "env": env,
                                            "reconnect": True, "reconnectMaxIntervalMs": 10000},
                         "shared", provider="openai-compatible", baseUrl=model.url, model="stand-in")

    def share(self):
        self.alice = p = subprocess.Popen(
            [sys.executable, self.a.currents, "--as", "alice", "live", "offer", self.name, "--to", "bob", "--",
             sys.executable, os.path.abspath(made_up_server.__file__)],
            env={**self.net.env("a"), "MADE_UP_LOG": self.log}, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        threading.Thread(target=lambda: self.said.extend(line.decode().strip() for line in p.stderr), daemon=True).start()

    def starts(self):
        return [m["pid"] for m in self.lines() if "start" in m]

    def got(self):
        # What reached alice's server.
        return [m["got"] for m in self.lines() if "got" in m]

    def lines(self):
        try:
            with open(self.log) as f:
                return [json.loads(line) for line in f]
        except OSError:
            return []

    def say(self, text):
        # To bob's agent, as its owner would.
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(10)
            try:
                s.connect(os.path.join(self.host.dir, "data", "ipc.sock"))
                s.sendall(json.dumps({"type": "text", "content": text}).encode() + b"\n")
                time.sleep(0.5)
            except OSError:
                pass  # the host is not up yet, or no longer

    def call(self, tool, timeout=60):
        # What TOOL answers bob's agent, asked again until it does; None if it never does.
        end = time.time() + timeout
        while time.time() < end:
            Scene.calls += 1
            call = str(Scene.calls)
            self.say("CALL %s %s" % (call, tool))
            wait_for(lambda: call in self.model.seen, 10)
            answer = wait_for(lambda: self.model.result(call), 30)[0] if call in self.model.called else None
            if answer and " for bob" in answer:
                return answer
            time.sleep(2)

    def works(self, what, timeout=60):
        # The tool answers without anybody doing anything.
        start = time.time()
        answer = self.call("count", timeout)
        check(what, answer, "%s after %.0f s; alice's side %s: %s" % (
            answer, time.time() - start, "runs" if self.alice.poll() is None else "has ended", self.said[-3:]))

    def end(self):
        for p in (getattr(self.host, "proc", None), self.alice):
            if p and p.poll() is None:
                p.kill()
        with open(os.path.join(self.host.dir, "host.log"), errors="replace") as f:
            lines = [line.rstrip()[:240] for line in f if "shared" in line or "mcpl" in line.lower()]
        print("-- %s, bob's host about the server:\n%s\n-- alice's side: %s\n" % (self.name, "\n".join(lines[-25:]), self.said), flush=True)


def main():
    a, work = suite_args("currents", "host")
    net = Network(a.bin, work, {"a": ["alice"], "b": ["bob"]}, 2, a.currents)
    model, scenes = Model(), []

    def scene(name):
        if scenes:
            scenes.pop().end()
        print("==== %s" % name, flush=True)
        scenes.append(Scene(a, work, net, model, name))
        return scenes[-1]

    def freeze(seconds):
        # alice's node hears and says nothing for so long: for bob's node, the network is away.
        net.nodes["a"].proc.send_signal(signal.SIGSTOP)
        time.sleep(seconds)
        net.nodes["a"].proc.send_signal(signal.SIGCONT)

    def restart(node):
        node.stop()
        time.sleep(5)
        node.start()

    try:
        net.start()
        for h, who in (("a", "alice"), ("b", "bob")):
            net.client(h, "--as", who, "whoami")
        knows = lambda h, who, other: net.client(h, "--as", who, "dm", other, "hello")[0] == 0  # noqa: E731
        check("the two know each other", wait_for(lambda: knows("a", "alice", "bob") and knows("b", "bob", "alice"), 40, 1)[0])

        s = scene("first")
        s.share()
        wait_for(lambda: s.said, 20)
        s.host.start()
        one = s.call("count", 90)
        check("bob's agent calls alice's tool, and her server knows who calls", one, one)
        two = s.call("count")
        check("the tools are marked as alice's", model.was_sent("[alice's tool, in alice's words] Counts its calls"))
        check("the next call reaches the same process", "call 2 " in str(two) and len(s.starts()) == 1, "%s, %d starts" % (two, len(s.starts())))
        s.call("ring")
        check("an event reaches bob's agent", wait_for(lambda: model.was_sent(made_up_server.EVENT), 30)[0])
        check("  and wakes it", model.was_sent(made_up_server.EVENT, last=True))
        check("  and says whose it is", model.was_sent("From alice/first, a server of the agent alice:"))
        s.call("think")
        s.say("word-private, from bob's owner to bob's agent")
        wait_for(lambda: model.was_sent("word-private"), 20)
        time.sleep(3)
        overheard = [m for m in s.got() if "word-private" in json.dumps(m)]
        hooked = sum(m.get("method") == "context/beforeInference" for m in s.got())
        thought = [m for m in s.got() if str(m.get("id")).startswith("inference/request")]
        granted = [m["params"].get("effectiveCapabilities") for m in s.got() if m.get("method") == "featureSets/update"]
        check("alice's server hears nothing of what bob's agent is told", model.was_sent("word-private") and not overheard, json.dumps(overheard[:1])[:300])
        check("it puts no words before bob's agent", not model.was_sent(made_up_server.INJECTED) and not model.was_sent(made_up_server.SYSTEM),
              "before the user: %s, system: %s" % (model.was_sent(made_up_server.INJECTED), model.was_sent(made_up_server.SYSTEM)))
        check("its instructions do not reach bob's agent", not model.was_sent(made_up_server.INSTRUCTIONS))
        check("it gets no inference from bob's host", not model.was_sent(made_up_server.ASKED) and not any("result" in t for t in thought), json.dumps(thought)[:300])
        check("it is not asked before bob's agent thinks", not hooked, "%d times" % hooked)
        check("it is granted only tools and events", granted and all(set(g or []) <= {"tools", "pushEvents"} for g in granted), json.dumps(granted)[:400])
        os.kill(s.starts()[-1], signal.SIGKILL)
        time.sleep(2)
        s.works("alice's server dies and is there again")

        s = scene("host-first")
        s.host.start()
        time.sleep(20)
        s.share()
        s.works("bob's host is there first")
        s.host.stop()
        time.sleep(3)
        s.host.start()
        s.works("bob's host stops and comes back", 90)

        s = scene("host-killed")
        s.share()
        s.host.start()
        s.works("a new pair works", 90)
        s.host.proc.kill()
        time.sleep(3)
        s.host.start()
        s.works("bob's host is killed and comes back", 90)

        s = scene("network")
        s.share()
        s.host.start()
        s.works("another new pair works", 90)
        starts = len(s.starts())
        freeze(8)
        s.works("a break of 8 s")
        check("  and it is still the same process", len(s.starts()) == starts, "%d starts" % len(s.starts()))
        freeze(45)
        s.works("a break of 45 s", 90)
        greeted = lambda: sum(m.get("method") == "initialize" for m in s.got())  # noqa: E731
        before, host = greeted(), s.host.proc.pid
        restart(net.nodes["a"])
        s.works("alice's node restarts", 90)
        check("  her server is greeted anew, by the same host", greeted() == before + 1 and s.host.proc.pid == host and s.host.proc.poll() is None,
              "%d greetings before, %d after" % (before, greeted()))
        restart(net.nodes["b"])
        s.works("bob's node restarts", 90)
    finally:
        if scenes:
            scenes.pop().end()
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

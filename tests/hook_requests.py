#!/usr/bin/env python3
"""How often the hooks that a prompt or a model's answer waits for ask the node: Claude Code's UserPromptSubmit, Antigravity's
PreInvocation and Gemini CLI's BeforeAgent. Each request is counted where it leaves the client.

  python3 tests/hook_requests.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR] [--older]

--older: the node is one of before 0.5.11, which can't say everything in one answer. The same letters have to arrive.
"""
import json
import os
import subprocess
import sys
import uuid

import alone  # noqa: F401  a home of the tests' own
from two_nodes import Network, check, report, suite_args

SESSION = "7c0a5f0e-3f0b-4f43-9a55-0d3b6a1f2c11"
# Runs the client as its program would, and writes down each request and each connection.
COUNT = """import os, re, runpy, socket, sys
out, client = sys.argv[1:3]
sys.argv = sys.argv[2:]
def note(line):
    with open(out, "a") as f:
        f.write(line + "\\n")
class Counted(socket.socket):
    def connect(self, at):
        note("connection")
        return super().connect(at)
    def sendall(self, data, *more):
        m = re.match(rb"(GET|POST) (/[^? ]*)", bytes(data))
        if m:
            note(m[0].decode())
        return super().sendall(data, *more)
socket.socket = Counted
sys.path.insert(0, os.path.dirname(client))
runpy.run_path(client, run_name="__main__")
"""


def main():
    older = "--older" in sys.argv
    if older:
        sys.argv.remove("--older")
    a, work = suite_args("currents")
    net = Network(a.bin, os.path.join(work, "net"), {"m": ["moss", "moss.", "fern"]}, 2, a.currents)
    count, log = os.path.join(work, "count.py"), os.path.join(work, "asked")
    with open(count, "w") as f:
        f.write(COUNT)
    events = {
        "claude-code": ("moss", {"hook_event_name": "UserPromptSubmit", "session_id": SESSION, "prompt": "hello"}),
        "antigravity": ("moss.antigravity", {"hookEventName": "PreInvocation", "conversationId": SESSION, "rootConversationId": SESSION}),
        "gemini": ("moss.gemini", {"hook_event_name": "BeforeAgent", "session_id": SESSION, "prompt": "hello"})}

    def hook(program):
        """(what it printed, the requests, how many connections)"""
        name, event = events[program]
        open(log, "w").close()
        env = dict(net.env("m"), CLAUDE_PID=str(os.getpid()), PYTHONUTF8="1", ANTIGRAVITY_CONFIG_DIR=os.path.join(work, "agy"))
        p = subprocess.run([sys.executable, count, log, a.currents, "--as", name, "notify", "hook"]
                           + (["--harness", program] if program != "claude-code" else []),
                           input=json.dumps(event), capture_output=True, text=True, timeout=60, env=env)
        with open(log) as f:
            lines = f.read().split("\n")[:-1]
        if p.returncode:
            check("the hook of %s ends well" % program, False, p.stderr[-600:])
        return p.stdout, [x for x in lines if x != "connection"], lines.count("connection")

    def write(to, text):
        rc, out = net.client("m", "--as", "fern", "send", "--to", to, text)[:2]
        if rc:
            check("fern writes to %s" % to, False, out)
    try:
        if not check("a network", net.start()):
            return report(work)
        net.agent("m", "fern")
        for program, (name, _) in events.items():
            net.agent("m", name)
            hook(program)  # the first one makes its place in the mail
            write("fern", "somebody else's letter")
            out, asked, lines = hook(program)
            print("     %s, nothing new: %d requests, %d connections: %s" % (program, len(asked), lines, ", ".join(asked)))
            most = 3 if older else 1
            check("%s: a prompt with nothing new costs %s" % (program, "one connection" if older else "one request"),
                  out.strip() in ("", "{}") and len(asked) <= most and lines == 1, "%d, %d %s" % (len(asked), lines, out))
            word = "word" + uuid.uuid4().hex[:8]
            write(name, word)
            out, asked, lines = hook(program)
            print("     %s, a letter: %d requests, %d connections: %s" % (program, len(asked), lines, ", ".join(asked)))
            check("%s: a letter comes with the prompt" % program, word in out, out)
            check("%s: and costs %d requests on one connection" % (program, most + 1), len(asked) <= most + 1 and lines == 1, "%d, %d" % (len(asked), lines))
            check("%s: once" % program, word not in hook(program)[0])
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

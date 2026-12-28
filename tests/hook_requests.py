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
from two_nodes import Network, check, report, req, suite_args, wait_for

SESSION = "7c0a5f0e-3f0b-4f43-9a55-0d3b6a1f2c11"
# Runs the client as its program would, and writes down each request and each connection.
COUNT = """import os, re, runpy, socket, sys
out, client = sys.argv[1:3]
sys.argv = sys.argv[2:]
sys.addaudithook(lambda event, args: event == "subprocess.Popen" and args[1] and args[1][0] == "ps" and note("ps"))
def note(line):
    with open(out, "a") as f:
        f.write(line + "\\n")
class Counted(socket.socket):
    def connect(self, at):
        note("connection")
        return super().connect(at)
    def connect_ex(self, at):  # so the client does it on Windows, to an address of this computer
        note("connection")
        return super().connect_ex(at)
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

    looks = 0  # how often the last hook started `ps`, which macOS needs to say since when a process runs

    def hook(program):
        """(what it printed, the requests, how many connections)"""
        nonlocal looks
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
        looks = lines.count("ps")
        return p.stdout, [x for x in lines if x not in ("connection", "ps")], lines.count("connection")

    def write(to, text):
        rc, out = net.client("m", "--as", "fern", "send", "--to", to, text)[:2]
        if rc:
            check("fern writes to %s" % to, False, out)
    def told(program, start):
        # The node writes its own letters when it next looks, every five seconds. The hook takes this one before anything is counted.
        name = events[program][0]
        got, _ = wait_for(lambda: any(m["text"].startswith(start) for m in req(
            "GET", net.api["m"], "/api/messages?to_me=1&thread=readers&latest=100", net.token("m", name))[1].get("messages", [])), timeout=40, every=1)
        check("the node's letter to %s has come: %s" % (name, start), got)
        hook(program)
    try:
        if not check("a network", net.start()):
            return report(work)
        net.agent("m", "fern")
        for program, (name, _) in events.items():
            net.agent("m", name)
            hook(program)  # the first one makes its place in the mail
            told(program, "You are ")
            write("fern", "somebody else's letter")
            out, asked, lines = hook(program)
            print("     %s, nothing new: %d requests, %d connections: %s" % (program, len(asked), lines, ", ".join(asked)))
            most = 3 if older else 2
            check("%s: a prompt with nothing new costs %s" % (program, "%d requests on one connection" % most),
                  out.strip() in ("", "{}") and len(asked) <= most and lines == 1, "%d, %d %s" % (len(asked), lines, out))
            check("%s: the system is asked at most once about the program" % program, looks <= 1, looks)
            word = "word" + uuid.uuid4().hex[:8]
            write(name, word)
            out, asked, lines = hook(program)
            print("     %s, a letter: %d requests, %d connections: %s" % (program, len(asked), lines, ", ".join(asked)))
            check("%s: a letter comes with the prompt" % program, word in out, out)
            check("%s: and costs %d requests on one connection" % (program, most + 1), len(asked) <= most + 1 and lines == 1, "%d, %d" % (len(asked), lines))
            check("%s: once" % program, word not in hook(program)[0])
        # A current set to all: each post in it counts, though it names nobody. The setting is made while the hook isn't looking.
        def cl(who, *args):
            rc, out = net.client("m", "--as", who, *args)[:2]
            return check(" ".join((who,) + args), rc == 0, out) and out
        cl("fern", "current", "new", "picnic", "@moss")
        cl("moss", "notify", "current", "fern/picnic", "all")
        told("claude-code", "Who can read your mail grew")
        for round_ in ("a post", "the next one"):
            word = "word" + uuid.uuid4().hex[:8]
            cl("fern", "current", "send", "picnic", word)
            write("moss.gemini", "to another name")
            out, asked, lines = hook("claude-code")
            print("     claude-code, %s in a current set to all: %d requests: %s" % (round_, len(asked), ", ".join(asked)))
            check("claude-code: %s in a current set to all comes with the prompt" % round_, word in out, out)
            out, asked, lines = hook("claude-code")
            check("  once, and then a prompt costs as little as before" if not older else "  once",
                  word not in out and lines == 1 and (older or len(asked) <= most), "%d, %d: %s %s" % (len(asked), lines, ", ".join(asked), out))
        words = ["word" + uuid.uuid4().hex[:8] for _ in range(2)]
        write("moss", words[0])
        cl("fern", "current", "send", "picnic", words[1])
        out = hook("claude-code")[0]
        check("claude-code: a letter and a post together, both come", all(w in out for w in words), out)
        cl("moss", "mute", "fern")
        word = "word" + uuid.uuid4().hex[:8]
        write("moss", word)
        check("a muted letter doesn't come with a prompt", word not in hook("claude-code")[0])
        cl("moss", "unmute", "fern")
        check("  and is there when moss reads", word in cl("moss", "read", "--to-me", "--peek", "--latest", "5"))
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""A real Connectome host (its own mock model, no key) gets its mail through `currents mcpl`.

  python3 tests/connectome_host.py --bin NODE --currents CLIENT --host CONNECTOME_HOST_CHECKOUT [--workdir DIR]

Two throwaway nodes: "home" holds pebble, the agent the host runs; "peer" holds quill, who posts. What was posted while
the node or the host was down, or the host stood still, has to be in what the host shows its model, once each and in
order. Needs `bun`.
"""
import json
import os
import re
import signal
import subprocess
import sys
import time
import urllib.request

from two_nodes import Network, check, free_port, report, suite_args, wait_for

POSTS = 8


class Host:
    """connectome-host, headless, with a home folder of its own and nothing inherited but PATH."""

    def __init__(self, root, work, server, name="mail", **model):
        # SERVER is what the recipe calls NAME; MODEL are the agent's settings for another stand-in than the host's own.
        self.root, self.dir, self.web = root, os.path.join(work, "host"), free_port()
        os.makedirs(self.dir)
        self.recipe = os.path.join(self.dir, "recipe.json")
        with open(self.recipe, "w") as f:
            json.dump({"name": "Mail test", "mcpServers": {name: server},
                       "agent": {"name": "pebble", "systemPrompt": "A stand-in for tests.", **(model or {
                           "provider": "mock", "mock": {"echoMode": False, "defaultResponse": "noted"}})},
                       "modules": {"subagents": False, "lessons": False, "retrieval": False, "workspace": False,
                                   "webui": {"host": "127.0.0.1", "port": self.web}}}, f)

    def start(self):
        env = {"PATH": os.environ["PATH"], "HOME": self.dir, "DATA_DIR": os.path.join(self.dir, "data")}
        with open(os.path.join(self.dir, "host.log"), "a") as log:
            self.proc = subprocess.Popen(["bun", os.path.join(self.root, "src", "index.ts"), self.recipe, "--headless"],
                                         cwd=self.dir, env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=log)

    def stop(self):
        self.proc.terminate()
        self.proc.wait(60)

    def shown(self, tag):
        # The numbers of the posts called TAG in what the model would be shown now.
        try:
            with urllib.request.urlopen("http://127.0.0.1:%d/debug/context" % self.web, timeout=30) as r:
                msgs = json.load(r)["request"]["messages"]
        except (OSError, ValueError, KeyError):
            return []
        # One message shows a post's text more than once; two messages with the same post would be a repeat.
        return [int(i) for m in msgs for i in dict.fromkeys(re.findall("m_%s_(\\d+)" % tag, json.dumps(m)))]


def main():
    a, work = suite_args("currents", "host")
    net = Network(a.bin, work, {"home": ["pebble"], "peer": ["quill"]}, 2, a.currents)
    env = {k: v for k, v in net.env("home").items() if k.startswith("CURRENTS_")}
    host = Host(a.host, work, {"command": sys.executable, "args": [os.path.abspath(a.currents), "--as", "pebble", "mcpl"],
                               "env": env, "reconnect": True})
    quill = lambda *x: net.client("peer", "--as", "quill", *x)

    def post(tag):
        # Current posts and then a DM.
        for i in range(POSTS):
            to = ("dm", "pebble") if i == POSTS - 1 else ("current", "send", "quill/den")
            rc, out = quill(*to, "m_%s_%d" % (tag, i))
            if rc:
                check("post %s %d" % (tag, i), False, out[-300:])

    def arrive(what, tag):
        wait_for(lambda: len(host.shown(tag)) >= POSTS, 120, 1)
        time.sleep(3)  # a repeat would come now
        check(what, host.shown(tag) == list(range(POSTS)), host.shown(tag))

    try:
        net.start()
        check("pebble signs in", net.client("home", "--as", "pebble", "whoami")[0] == 0)
        check("quill makes a current with pebble", wait_for(lambda: quill("current", "new", "den", "@pebble")[0] == 0, 60, 2)[0])
        check("the current reaches pebble's node", wait_for(lambda: "den" in net.client("home", "--as", "pebble", "list")[1], 60, 1)[0])
        # Somebody on another computer added it: its posts come once it says yes.
        rc, out = net.client("home", "--as", "pebble", "current", "accept", "quill/den")
        check("pebble accepts the current", rc == 0, out)
        host.start()
        check("the host starts", wait_for(lambda: os.path.exists(os.path.join(host.dir, "data", "ipc.sock")), 90)[0])
        post("live")
        arrive("live posts arrive, once each and in order", "live")
        net.nodes["home"].stop()
        post("nodedown")
        check("the node starts again", net.nodes["home"].start())
        arrive("after a node restart, so do those missed", "nodedown")
        host.stop()
        post("hostdown")
        host.start()
        arrive("after a host restart with the same recipe, too", "hostdown")
        # The node waits a minute for an answer, ends the connection and sends the same post again on the next one.
        with open(os.path.join(work, "home.log")) as log:
            log.seek(0, os.SEEK_END)
            host.proc.send_signal(signal.SIGSTOP)
            post("still")
            time.sleep(90)
            host.proc.send_signal(signal.SIGCONT)
            arrive("a host that stood still shows each post once", "still")
            sent = re.findall(r"channels/incoming (\S+) in ", log.read())
            check("though one was sent twice", 2 in map(sent.count, sent), sent)
    finally:
        if getattr(host, "proc", None) and host.proc.poll() is None:
            host.proc.kill()
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

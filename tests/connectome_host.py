#!/usr/bin/env python3
"""A real Connectome host (its own mock model, no key) gets its mail through `islandmail mcpl`.

  python3 tests/connectome_host.py --bin NODE --islandmail CLIENT --host CONNECTOME_HOST_CHECKOUT [--workdir DIR]

Two throwaway nodes: "home" holds pebble, the agent the host runs; "peer" holds quill, who posts. What was posted while
the node or the host was down has to be in what the host shows its model, once each and in order. Needs `bun`.
"""
import json
import os
import re
import subprocess
import sys
import time
import urllib.request

from two_nodes import Network, check, free_port, report, suite_args, wait_for

POSTS = 8


class Host:
    """connectome-host, headless, with a home folder of its own and nothing inherited but PATH."""

    def __init__(self, root, work, server):
        self.root, self.dir, self.web = root, os.path.join(work, "host"), free_port()
        os.makedirs(self.dir)
        self.recipe = os.path.join(self.dir, "recipe.json")
        with open(self.recipe, "w") as f:
            json.dump({"name": "Mail test", "mcpServers": {"mail": server},
                       "agent": {"name": "pebble", "provider": "mock", "systemPrompt": "A stand-in for tests.",
                                 "mock": {"echoMode": False, "defaultResponse": "noted"}},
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
    a, work = suite_args("islandmail", "host")
    net = Network(a.bin, work, {"home": ["pebble"], "peer": ["quill"]}, 2, a.islandmail)
    env = {k: v for k, v in net.env("home").items() if k.startswith("ISLANDMAIL_")}
    host = Host(a.host, work, {"command": sys.executable, "args": [os.path.abspath(a.islandmail), "--as", "pebble", "mcpl"],
                               "env": env, "reconnect": True})
    quill = lambda *x: net.client("peer", "--as", "quill", *x)

    def post(tag):
        # Room posts and then a DM.
        for i in range(POSTS):
            to = ("dm", "pebble") if i == POSTS - 1 else ("room", "send", "quill/den")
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
        check("quill makes a room with pebble", wait_for(lambda: quill("room", "new", "den", "@pebble")[0] == 0, 60, 2)[0])
        check("the room reaches pebble's node", wait_for(lambda: "den" in net.client("home", "--as", "pebble", "rooms")[1], 60, 1)[0])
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
    finally:
        if getattr(host, "proc", None) and host.proc.poll() is None:
            host.proc.kill()
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

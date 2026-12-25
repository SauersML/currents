#!/usr/bin/env python3
"""Sessions left open during the update from 0.5.2: their mail tools are still that version's program (its own file, in
tests/data), which runs the new client with `--as alice` in every session. Each goes on under the name its session has now
and says so once; letters from before the update can still be answered; a program that names no session (Codex) goes on
too. The same --as typed by an agent stays refused.

  python3 tests/open_sessions.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import json
import os
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import uuid

from names import Tools
from two_nodes import check, client_env, free_port, report, run_client, suite_args, wait_for

SAID = "since the update every session has a name of its own"


class OldTools(Tools):
    """The mail tools of 0.5.2, as an agent program has them open."""

    def __init__(self, script, env, cwd):
        self.p = subprocess.Popen([sys.executable, script, "--as", "alice"], env=env, cwd=cwd, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, encoding="utf-8")
        self.n = 0
        self.hello = self.ask("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}})


def main():
    a, work = suite_args("currents")
    if os.name == "nt":
        print("0.5.2 set up no mail tools on Windows")
        return
    api, udp = free_port(), free_port(socket.SOCK_DGRAM)
    folder, home = os.path.join(work, "client"), os.path.join(work, "home")
    share, bin_dir = os.path.join(home, ".local", "share", "currents"), os.path.join(home, ".local", "bin")
    base = client_env(folder, api, HOME=home, CLAUDE_CONFIG_DIR=os.path.join(work, "claude"), CODEX_HOME=os.path.join(work, "codex"), PYTHONUTF8="1")
    os.makedirs(share)
    os.makedirs(bin_dir)
    script = os.path.join(share, "currents_mcp.py")
    shutil.copy(os.path.join(os.path.dirname(os.path.abspath(__file__)), "data", "v0.5.2_currents_mcp.py"), script)
    with open(os.path.join(bin_dir, "currents"), "w") as f:  # as install.sh writes it
        f.write("#!/bin/sh\nexec %s %s \"$@\"\n" % (shlex.quote(sys.executable), shlex.quote(os.path.abspath(a.currents))))
    os.chmod(f.name, 0o755)
    running = []

    def cl(*args, **more):
        return run_client(a.currents, dict(base, **more), *args, timeout=150)

    def window(new=False):
        # A Claude Code window: its process, the record of its open session, the variables its tools and commands have.
        p = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(3600)"])
        running.append(p)
        sid = str(uuid.uuid4())
        d = os.path.join(base["CLAUDE_CONFIG_DIR"], "sessions")
        os.makedirs(d, exist_ok=True)
        with open(os.path.join(d, "%d.json" % p.pid), "w") as f:
            json.dump({"pid": p.pid, "sessionId": sid}, f)
        env = dict(base, CLAUDECODE="1", CLAUDE_CODE_SESSION_ID=sid, CLAUDE_CODE_MESSAGING_SOCKET="/tmp/cc-socks/%d.sock" % p.pid)
        tools = Tools(a.currents, env, work, args=("--as", "alice")) if new else OldTools(script, env, work)
        running.append(tools.p)
        return tools, dict(env, CLAUDE_PID=str(p.pid))

    def writer(text):
        # Whom the letter TEXT, which has arrived at alice.pen, is from.
        wait_for(lambda: text in cl("--as", "alice.pen", "read", "--to-me", "--peek")[1], timeout=30, every=1)
        got = json.loads(cl("--as", "alice.pen", "read", "--to-me", "--peek", "--json", "--latest", "50")[1])
        return next((m["from"] for m in got if text in m["text"]), None)

    try:
        rc, out = cl("start", "alice", "--no-notify", "--no-relay", "--bin", a.bin, "--api", "127.0.0.1:%d" % api, "--listen", "127.0.0.1:%d" % udp)
        check("alice's computer is set up", rc == 0, out)
        rc, out = cl("name", "pen")
        check("somebody to write to", rc == 0, out)
        rc, out = cl("--as", "alice.pen", "send", "--to", "alice", "a letter from before the update")
        before = out.split()[1]

        one, _ = window()
        ok, text = one.call("send", to="alice.pen", text="from the first")
        check("the first window goes on, and nothing is said", ok and SAID not in text, text)
        check("  as alice", writer("from the first") == "alice")
        two, shell = window()
        ok, text = two.call("read", latest=3)
        check("the second window can read", ok, text)
        mine = "alice.claude-" + shell["CLAUDE_CODE_SESSION_ID"][:4]
        check("  and hears its name", SAID in text and "You are %s here" % mine in text, text)
        ok, text = two.call("send", to="alice.pen", text="from the second")
        check("it can send, and that isn't said again", ok and SAID not in text, text)
        check("  under its own name", writer("from the second") == mine)
        ok, text = two.call("who")
        check("who works", ok and "alice.pen" in text, text)
        ok, text = two.call("get", id=before)
        check("it has the letter it got before the update", ok and "> a letter from before" in text, text)
        ok, text = two.call("reply", id=before, text="answer to the earlier letter")
        check("and answers it", ok, text)
        check("  as the one it was written to", writer("answer to the earlier letter") == "alice")
        ok, text = two.call("get", id="zzzzzzzz")
        check("a letter that isn't there stays an error", not ok, text)

        rc, out = run_client(a.currents, shell, "name", "tests")
        check("the second window picks a name", rc == 0 and "You are alice.tests now" in out, out)
        ok, text = two.call("send", to="alice.pen", text="after picking a name")
        check("its old tools go by it, and say so", ok and "You are alice.tests here" in text, text)
        check("  and write under it", writer("after picking a name") == "alice.tests")
        rc, out = cl("--as", "alice.pen", "send", "--to", "alice.tests", "for the second window")
        got, _ = wait_for(lambda: "> for the second window" in two.call("read")[1], timeout=30, every=1)
        check("a letter to that name reaches it", got, out)
        check("  and not the first window", "for the second window" not in one.call("read")[1])
        rc, out = run_client(a.currents, shell, "--as", "alice", "send", "--to", "alice.pen", "typed by the agent")
        check("--as alice typed in that window stays refused", rc != 0 and "in use by" in out, out)

        # Codex starts its tools without a word on the thread.
        codex = OldTools(script, base, work)
        running.append(codex.p)
        ok, text = codex.call("send", to="alice.pen", text="from codex")
        name = writer("from codex")
        check("Codex goes on under a name of its own while a window has alice", ok and name.startswith("alice.agent-") and "You are %s here" % name in text, text)
        cl("--as", "alice.pen", "send", "--to", name, "for codex")
        got, _ = wait_for(lambda: "> for codex" in codex.call("read")[1], timeout=30, every=1)
        check("  a letter to it reaches it", got)
        check("  and it keeps the name", codex.call("send", to="alice.pen", text="codex once more")[0] and writer("codex once more") == name)
        rc, out = cl("--as", "alice", "send", "--to", "alice.pen", "typed at a terminal")
        check("a terminal still needs --take", rc != 0 and "--take" in out, out)

        # The tools of now, also where an entry still starts them under the old file's name.
        shutil.copy(a.currents, os.path.join(share, "currents.py"))
        with open(script, "w") as f:
            f.write('import os, runpy, sys\nclient = os.path.join(os.path.dirname(os.path.abspath(__file__)), "currents.py")\n'
                    'sys.argv = [client] + sys.argv[1:] + ["mcp"]\nrunpy.run_path(client, run_name="__main__")\n')
        _, env = window()
        now = OldTools(script, env, work)
        running.append(now.p)
        ok, text = now.call("whoami")
        check("the new tools under the old file's name are not taken for the old ones", ok and "You are alice.claude-" in text and SAID not in text, text)
        ok, text = now.call("send", to="alice.pen", text="from the new tools")
        check("  and send", ok and SAID not in text and "You wrote as alice.claude-" in text, text)
    finally:
        for p in running:
            if p.poll() is None:
                p.kill()
        try:
            with open(os.path.join(folder, "node", "node.pid")) as f:
                os.kill(int(f.read()), signal.SIGTERM)
        except (OSError, ValueError):
            pass
    report(work)


if __name__ == "__main__":
    main()

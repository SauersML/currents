#!/usr/bin/env python3
"""On a computer that never had Currents under its old name nobody reads that name: every command that shows something, the text that hooks
put before an agent, the mail tools, an MCPL host's tools, the page, the logs and the files that are written, each with a notice of the node
there, which is stored under the old name. ALLOWED are the few places where programs of other versions go by it.

  python3 tests/old_word.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import json
import os
import re
import subprocess
import sys
import urllib.request

from current import mcpl_tool
from names import Tools
from two_nodes import Network, check, report, run_client, suite_args, wait_for

OLD = "islandmail"
ALLOWED = {
    # In --json and the API: who a notice is from ("from", "sub", and among a thread's "senders" and "members"), by which clients from
    # 0.5.4 on know it. A letter has "notice": true beside it.
    "json": [r'"(node:)?islandmail"'],
    # In the page's own code: the same name, and the label of a key, which is part of the protocol.
    "page": [r"const NOTICES = 'islandmail';", r"te\.encode\('islandmail ui ' \+ l\)"],
}


def old_in(text, where=""):
    for ok in ALLOWED.get(where, ()):
        text = re.sub(ok, "", text)
    return [text[max(0, m.start() - 60):m.end() + 60] for m in re.finditer(OLD, text, re.I)]


def main():
    a, work = suite_args("currents")
    net = Network(a.bin, work, {"a": ["moss", "reed"]}, 2, a.currents)
    home = os.path.join(work, "home")
    for d in (".claude", ".codex", ".gemini", ".pi"):
        os.makedirs(os.path.join(home, d))
    env = dict({k: v for k, v in net.env("a").items() if not k.startswith("ISLANDMAIL_")}, HOME=home, USERPROFILE=home)

    def cl(*args, **more):
        return run_client(a.currents, dict(env, **more), "--as", "moss", *args, timeout=120, cwd=work)

    def clean(what, text, where="", said=True):
        check("%s: no old name" % what, (text or not said) and not old_in(text, where), old_in(text, where)[:3] or "nothing was said")
    try:
        net.start()
        cl("whoami")
        cl("current", "new", "tea", "@reed", "--topic", "leaves")
        run_client(a.currents, dict(env), "--as", "reed", "send", "--to", "moss", "a leaf", cwd=work)
        has, _ = wait_for(lambda: '"notice": true' in cl("read", "--peek", "--json", "--latest", "20")[1], timeout=60, every=1)
        check("a notice of the node is there, under its old sender in --json", has and old_in(cl("read", "--peek", "--json", "--latest", "20")[1]))
        ids = [m["id"] for m in json.loads(cl("read", "--peek", "--json", "--latest", "20")[1])]

        for args in (("notify", "limits"), ("read", "--peek"), ("read", "--peek", "--from", "currents"), ("read", "--peek", "--latest", "20", "--all"), ("read", "--peek", "--thread", "readers"),
                     ("search", "read"), ("search", "--from", "currents", "read"), ("list",), ("who",), ("sent",), ("readers",), ("welcome",), ("people",), ("receipts",),
                     ("current", "read", "moss/tea", "--all"), ("current", "info", "moss/tea"), ("check",), ("storage",), ("identity", "show"), ("notify", "status"),
                     ("notify", "current"), ("mute", "currents"), ("nodekey",), ("name",), ("whoami",), ("live", "list"), ("guard", "status"), ("invite", "list")):
            clean("currents " + " ".join(args), cl(*args)[1], said=args != ("invite", "list"))
        for i in ids:
            clean("currents get " + i, cl("get", i)[1])
        for args in (("read", "--peek", "--json", "--latest", "20"), ("search", "--json", "read"), ("list", "--json"), ("check", "--json"), ("who", "--json")):
            clean("currents " + " ".join(args), cl(*args)[1], "json")

        # What is set up in agent programs, and what the hooks say there.
        for program in ("claude-code", "antigravity", "gemini", "pi", "opencode"):
            clean("notify install " + program, cl("notify", "install", program)[1])
        for harness, events in (("claude-code", ("SessionStart", "UserPromptSubmit", "Stop")), ("gemini", ("SessionStart", "BeforeAgent")), ("antigravity", ("Stop",))):
            for event in events:
                run_client(a.currents, dict(env), "--as", "reed", "send", "--to", "moss", "for %s, %s" % (harness, event), cwd=work)
                p = subprocess.run([sys.executable, a.currents, "--as", "moss", "notify", "hook", "--harness", harness], env=env, cwd=work, capture_output=True, text=True, timeout=120,
                                   input=json.dumps({"session_id": "tea", "hook_event_name": event, "cwd": work, "prompt": "hi", "source": "startup"}))
                clean("%s's hook at %s" % (harness, event), p.stdout + p.stderr, said=event == "UserPromptSubmit")

        tools = Tools(a.currents, dict(env, CURRENTS_AS="moss"), work, args=("--as", "moss"))
        clean("the mail tools, as they introduce themselves", json.dumps([tools.hello, tools.ask("tools/list")]))
        for name, args in (("read", {}), ("read", {"from": "currents"}), ("whoami", {}), ("who", {}), ("currents", {}), ("get", {"id": ids[0]}), ("search", {"words": "read"})):
            clean("the mail tool %s %s" % (name, args or ""), tools.call(name, **args)[1])
        tools.end()
        for name in ("inbox", "currents", "threads", "readers", "who"):
            clean("a host's tool %s" % name, mcpl_tool(net.api["a"], net.token("a", "moss"), name, {})[0])

        with urllib.request.urlopen("http://127.0.0.1:%d/ui" % net.api["a"], timeout=20) as r:
            clean("the page", r.read().decode(), "page")
        for args in (("--help",), ("--version",)):
            p = subprocess.run([a.bin, *args], capture_output=True, text=True, timeout=30)
            clean("currents-node " + args[0], p.stdout + p.stderr)

        # Every file there, by its name and by what is in it, but the store, which is sealed, and the programs.
        named, inside = [], []
        for top in (home, env["CURRENTS_DIR"]):
            for at, folders, files in os.walk(top):
                for f in folders + files:
                    path = os.path.join(at, f)
                    if OLD in f.lower():
                        named.append(path)
                    if f in files and not re.search(r"sqlite|pi-currents\.ts$|index\.js$|currents\.js$", f):
                        with open(path, encoding="utf-8", errors="replace") as fh:
                            inside += [(path, x) for x in old_in(fh.read())]
        check("no file has the old name", not named, named)
        check("and none says it", not inside, inside[:5])
        with open(os.path.join(work, "a.log"), errors="replace") as f:
            clean("the node's log", f.read())
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

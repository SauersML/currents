#!/usr/bin/env python3
"""What the hooks of the agent programs do when something is in their way: a node that takes a connection and says nothing, a
sub-agent, a settings file that can't be changed, entries under the old name. No node needed; `claude` is a stand-in.

  python3 tests/hooks.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import argparse
import contextlib
import http.server
import io
import json
import os
import socket
import subprocess
import sys
import threading
import time

import alone  # noqa: F401  a home of the tests' own
from two_nodes import check, client_module, report, suite_args

PARENT, CHILD = "9f3d2477-6e92-44fd-b702-627847ae3d62", "01a25dcd-a1e5-75c1-a484-ed97acb445f4"
CLAUDE = """import os, sys
here = os.path.dirname(os.path.abspath(__file__))
with open(os.path.join(here, "asked"), "a") as f:
    f.write(" ".join(sys.argv[1:]) + "\\n")
name = sys.argv[-1]
if os.path.exists(os.path.join(here, "broken")):
    sys.exit("EACCES: permission denied")
if name != "islandmail":  # as 2.1.358 says it, and as older ones did
    sys.exit('No MCP server named "%s" in user scope' % name if os.path.exists(os.path.join(here, "new")) else
             "No user-scoped MCP server found with name: " + name)
"""


def text_of(path):
    with open(path, encoding="utf-8") as f:
        return f.read()


def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


def main():
    a, work = suite_args("currents")
    im = client_module()
    im.DIR = os.path.join(work, "client")
    os.environ.update(CURRENTS_DIR=im.DIR, ANTIGRAVITY_CONFIG_DIR=os.path.join(work, "agy"))
    os.makedirs(im.DIR, mode=0o700)
    for name in ("moss", "moss.antigravity", "moss.gemini"):
        im.new_identity(name)

    # A node that takes the connection and never answers, as one does that is stopped or waits for its disk.
    silent = socket.create_server(("127.0.0.1", 0), backlog=128)
    taken = []

    def take():
        with contextlib.suppress(OSError):
            while True:
                taken.append(silent.accept()[0])
    threading.Thread(target=take, daemon=True).start()
    events = {
        "claude-code": ("moss", {"hook_event_name": "UserPromptSubmit", "session_id": PARENT, "prompt": "hello"}),
        "antigravity": ("moss.antigravity", {"hookEventName": "PreInvocation", "conversationId": PARENT, "rootConversationId": PARENT}),
        "gemini": ("moss.gemini", {"hook_event_name": "BeforeAgent", "session_id": PARENT, "prompt": "hello"})}

    # One that answers at once: no mail for anybody. What a hook takes with it is what starting it takes, here and now.
    class Answers(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            answered.append(self.path)
            self.rfile.read(int(self.headers.get("Content-Length") or 0))
            self.send_response(404)
            self.send_header("Content-Length", "2")
            self.end_headers()
            self.wfile.write(b"{}")
        do_POST = do_GET

        def log_message(self, *_):
            pass
    answered, answering = [], http.server.ThreadingHTTPServer(("127.0.0.1", 0), Answers)
    threading.Thread(target=answering.serve_forever, daemon=True).start()

    def hook(program, event=None, port=None):
        name, usual = events[program]
        env = dict(os.environ, CURRENTS_URL="http://127.0.0.1:%d" % (port or silent.getsockname()[1]), CLAUDE_PID=str(os.getpid()), PYTHONUTF8="1")
        began = time.monotonic()
        try:
            p = subprocess.run([sys.executable, a.currents, "--as", name, "notify", "hook"] + (["--harness", program] if program != "claude-code" else []),
                               input=json.dumps(event or usual), capture_output=True, text=True, timeout=25, env=env)
        except subprocess.TimeoutExpired:
            return 25, None, ""
        return time.monotonic() - began, p.returncode, p.stdout.strip()

    def forget_silence():
        with contextlib.suppress(AttributeError, FileNotFoundError):
            os.unlink(im.silence_path())
    for program in events:
        forget_silence()
        first, rc, out = hook(program)
        check("a node that doesn't answer keeps a prompt of %s waiting for less than the 10 seconds a hook may take" % program,
              rc == 0 and first < 9 and out in ("", "{}"), "%.1f s, %s %s" % (first, rc, out))
        # Beside one that is answered, because a busy Mac takes 3 s to start it. Twice over is too long.
        asked, said = len(taken), []
        for _ in range(2):
            usual = hook(program, port=answering.server_port)[0]
            again, rc, out = hook(program)
            limit = usual + im.HOOK_TIME / 2   # to ask the silent one takes HOOK_TIME more
            said.append("%.1f s, answered %.1f s, %s, %d connections" % (again, usual, rc, len(taken) - asked))
            if again < limit or rc or len(taken) != asked:
                break
        check("  and the next prompt hardly at all: it isn't asked again right away", rc == 0 and again < limit and len(taken) == asked and out in ("", "{}"), "; ".join(said))
        check("  one that does ask it waits the whole time, twice what is allowed here", first >= im.HOOK_TIME, "%.1f s" % first)
    with contextlib.suppress(AttributeError):
        os.utime(im.silence_path(), (time.time() - 3600,) * 2)
    asked = len(taken)
    hook("gemini")
    check("  later it is", len(taken) > asked)

    # agy's sub-agents: rootConversationId is the conversation they work for, conversationId their own.
    forget_silence()
    asked = len(taken)
    for kind in ("SessionStart", "PreInvocation", "Stop"):
        _, rc, out = hook("antigravity", {"hookEventName": kind, "conversationId": CHILD, "rootConversationId": PARENT,
                                          "terminationReason": "NO_TOOL_CALL"})
        check("a sub-agent of agy gets nothing at %s: the mail stays for its conversation" % kind, rc == 0 and out == "{}" and len(taken) == asked, out)
    silent.close()
    check("the one that answers was asked", len(answered) >= len(events), len(answered))
    answering.shutdown()

    # --separate goes past a file that can't be read or changed, for the mail tools as for the hooks.
    im.start_cursor = lambda *_: None
    said = io.StringIO()

    def quiet(fn, *args, **more):
        said.seek(0)
        said.truncate()
        with contextlib.redirect_stdout(said), contextlib.redirect_stderr(said):
            try:
                return fn(*args, **more)
            except (im.Fail, OSError, SystemExit) as e:
                return "%s: %s" % (type(e).__name__, e)
    agy = os.environ["ANTIGRAVITY_CONFIG_DIR"]
    main_tools, own_tools = os.path.join(agy, "mcp_config.json"), os.path.join(agy, "plugins", "currents", "mcp_config.json")
    commented = '// mine\n{"mcpServers": {}}\n'
    write(main_tools, commented)
    got = quiet(im.install_antigravity, {"name": "moss.antigravity"}, separate=True)
    check("agy, --separate, beside a file with a comment: hooks and mail tools", os.path.exists(own_tools) and im.tools_of(own_tools) == "moss.antigravity"
          and text_of(main_tools) == commented, got)
    quiet(im.cmd_notify_off, argparse.Namespace(as_="moss.antigravity", all=False))
    check("  and out again, all of it", not os.path.exists(os.path.dirname(own_tools)) and text_of(main_tools) == commented, said.getvalue())

    # Entries from before the new name.
    entry = {"command": "/x/python", "args": ["/x/islandmail.py", "--as", "moss.antigravity", "mcp"]}
    write(main_tools, json.dumps({"mcpServers": {"islandmail": entry, "other": {"command": "x"}}}))
    gemini = im.gemini_settings()
    write(gemini, json.dumps({"mcpServers": {"islandmail": dict(entry, args=["/x/islandmail.py", "--as", "moss.gemini", "mcp"]), "other": {"command": "x"}}}))
    bin_, config = os.path.join(work, "bin"), os.path.join(work, "claude")
    write(os.path.join(bin_, "claude.py"), CLAUDE)
    im.find_program = lambda name: None
    quiet(im.remove_programs)
    for what, path in (("agy", main_tools), ("Gemini CLI", gemini)):
        check("setup --remove takes the mail tools of %s out under the old name too" % what, json.loads(text_of(path)) == {"mcpServers": {"other": {"command": "x"}}},
              text_of(path))
    write(main_tools, json.dumps({"mcpServers": {"currents": {"command": "/their/own"}, "islandmail": entry}}))
    quiet(im.remove_programs)
    check("  also beside an entry `currents` of their own, which stays", json.loads(text_of(main_tools)) == {"mcpServers": {"currents": {"command": "/their/own"}}},
          text_of(main_tools))
    real_run, im.subprocess.run = im.subprocess.run, lambda argv, **more: real_run([sys.executable, *argv] if argv[0].endswith("claude.py") else argv, **more)
    try:
        claude = os.path.join(bin_, "claude.py")
        for words in ("older", "new"):
            write(os.path.join(bin_, words), "")
            got = quiet(im.claude_tools_out, claude, config)
            check("Claude Code: under both names, in the words of %s ones" % words, got is True and "islandmail" in text_of(os.path.join(bin_, "asked")), got)
            os.unlink(os.path.join(bin_, "asked"))
        write(os.path.join(bin_, "broken"), "")
        got = quiet(im.claude_tools_out, claude, config)
        check("  and when it can't, that is said", str(got).startswith("Fail: ") and "EACCES" in got, got)
    finally:
        im.subprocess.run = real_run
    got = quiet(im.claude_tools_out, os.path.join(bin_, "not-there"), config)
    check("  also when it can't be started", str(got).startswith("Fail: "), got)

    # A computer with one agent program: letters to the computer's name have to reach it. With two, each of these has its own.
    im.own_prefix, im.main_name = lambda book=None: "moss.", lambda book=None: "moss"
    im._load_identity, im.sync_skill = lambda name, create=True: {"name": name}, lambda *_, **__: None
    im.claude_code_here = lambda: False
    os.environ.update(CODEX_HOME=os.path.join(work, "no-codex"), PI_CODING_AGENT_DIR=os.path.join(work, "pi"))
    names = {"agy": im.antigravity_names, "gemini": im.gemini_names,
             "pi": lambda: [i["name"] for i in im.pi_config(im.pi_paths()[1]).get("identities", [])]}
    im.change_notify_state(lambda state: state.pop("agents", None))
    for program, here in names.items():
        for others, want in (((), "moss"), (("opencode",), "moss." + {"agy": "antigravity"}.get(program, program))):
            im.find_program = lambda name: "/x/" + name if name in (program, *others) else None
            quiet(im.set_up_programs, "moss")
            check("%s %s is set up as %s" % (program, "beside " + others[0] if others else "alone", want), here() == [want], here())
            quiet(im.remove_programs)
    im.write_private(im.book_path(), json.dumps({"main": "moss", "names": {"moss": {"session": "claude-code:" + PARENT, "own": True}}, "sessions": {
        "claude-code:" + PARENT: {"pids": {str(os.getpid()): im.proc_start(os.getpid())}, "seen": time.time()}}}))
    port = socket.create_server(("127.0.0.1", 0))
    port.settimeout(0.5)
    for program in ("gemini", "antigravity"):
        forget_silence()
        events[program] = ("moss", events[program][1])
        _, rc, out = hook(program, port=port.getsockname()[1])
        try:
            port.accept()[0].close()
            asked = True
        except (TimeoutError, socket.timeout):  # two of them before Python 3.10
            asked = False
        check("  a session of Claude Code has that name now: %s leaves it its mail" % program, rc == 0 and out == "{}" and not asked, out)
    port.close()
    im.load_identity = lambda name=None, **_: {"name": name}
    before = im.name_elsewhere("moss", "gemini")
    quiet(im.cmd_notify_install, argparse.Namespace(harness="gemini", as_="moss", print_=False, separate=False))
    check("  but set up by hand for that name, it shares the mail", before and not im.name_elsewhere("moss", "gemini"), before)

    # Several programs are set up at once, and a change of the trust file has the node asked anew meanwhile.
    real_info, answer = dict(im._node_info), {"node": "ed25519:x", "envelope_version": 1, "auth": ["agent-token"]}
    im.when_back, im.check_proof, im.known_nodes, im.proof_nonce = lambda ask: answer, lambda *_: None, lambda: {im.MAIL: "x"}, lambda at: "n"

    class Emptied(dict):  # between a look at it and the next one, another thread takes the answer out
        def __contains__(self, key):
            there = super().__contains__(key)
            super().pop(key, None)
            return there
    im._node_info = Emptied({im.MAIL: answer})
    try:
        got = im.node_info()
    except KeyError as e:
        got = "KeyError %s" % e
    check("the node's answer is taken out by another thread meanwhile: no error", got == answer, got)
    im._node_info = real_info

    if os.name != "nt":
        # Which agy this is, by its process: its folder may have a space in it, and the line may be long.
        folder = os.path.join(work, "a folder")
        os.makedirs(folder)
        agy_program = os.path.join(folder, "agy")
        os.symlink("/bin/sh", agy_program)
        probe = ("import importlib.util, sys; s = importlib.util.spec_from_file_location('c', %r); m = importlib.util.module_from_spec(s); "
                 "s.loader.exec_module(m); print(m.headless_agy())" % a.currents)
        for what, more, want in (("a window", [], "False"), ("a single turn", ["-p", "hi"], "True"),
                                 ("the turn that a letter starts", ["--input-format", "stream-json", "--output-format", "stream-json"], "True"),
                                 ("the same in one word", ["--input-format=stream-json"], "True"),
                                 ("a window with an option of no such turn", ["--input-format", "text", "--output-format", "stream-json"], "False"),
                                 ("one at the end of a long line", ["--conversation", "x" * 300, "-p", "hi"], "True")):
            # The stand-in is a shell under that name: what it runs is given to it first, the rest is for `ps` to see.
            p = subprocess.run([agy_program, "-c", '"$0" -c "$1"; exit $?', sys.executable, probe] + more, capture_output=True, text=True, timeout=60,
                               env=dict(os.environ, COLUMNS="80"))
            check("agy in a folder with a space: %s" % what, p.stdout.strip() == want, p.stdout + p.stderr[-300:])

        # join.sh shows what to add by hand, and nothing of what comes after it.
        with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "join.sh"), encoding="utf-8") as f:
            by_hand = f.read().partition("\nby_hand() {")[2].partition("\n}\n")[0]
        codex = os.path.join(work, "codex", "config.toml")
        write(codex, "mcp_servers = {}\n")  # refused also by a Python that can't read TOML (before 3.11)
        told = "currents: could not set up Codex: " + quiet(im.codex_tools_in, codex).partition(": ")[2].rstrip("\n") + "\n"
        shown = subprocess.run(["bash", "-c", "by_hand() {" + by_hand + "\n}\nby_hand"], capture_output=True, text=True, timeout=60,
                               input="currents: before\n" + told + "currents: after\nmore\n").stdout
        check("join.sh shows the part for Codex's config.toml, and nothing behind it", shown == told and "[mcp_servers.currents]" in told, shown)
    report(work)


if __name__ == "__main__":
    main()

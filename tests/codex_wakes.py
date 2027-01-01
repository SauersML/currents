#!/usr/bin/env python3
"""New mail wakes a real Codex: Currents is installed and set up as the README says, an ordinary Codex window is opened
(`codex`, no options, in a pseudo terminal), and a letter to its name starts a turn in it with nothing typed. A second window
has a name of its own, and a letter wakes only the one it is for. Codex's background server is stopped and started again,
and waking still works. An answer waits for Codex's question to its user, until sending was allowed for good. The model is a
stand-in on this computer: no login, no key.

  python3 tests/codex_wakes.py DIST [--waking-off]

DIST: a release's files, as the build lays them out. --waking-off turns waking off before the first letter: the test must
then fail, which shows that it measures something.

Only for a throwaway machine (GitHub's runners), with `codex` on PATH: it uses the real home folder, the usual port and
Codex's one background server per user, so it would meddle with the Currents and the Codex of whoever runs it elsewhere.
On Windows it needs pywinpty. There a letter comes as a line of our own words, by `codex queue`, and the model reads it with
the mail tool that the line names. Where Codex has no mail tools the line names a command, and Codex asks its user before its
shell runs it. Codex runs no background server for an administrator, which the runner is, so stopping it is left out.
"""
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
HOME, WINDOWS = os.path.expanduser("~"), os.name == "nt"
CURRENTS = os.path.join(HOME, ".local", "bin", "currents.exe" if WINDOWS else "currents")
CODEX = os.path.join(HOME, ".codex")
failed, asked, windows = [], [], []


def check(what, ok, detail=""):
    print("%s %s%s" % ("PASS" if ok else "FAIL", what, "" if ok else "  | %s" % (detail,)), flush=True)
    if not ok:
        failed.append(what)
    return bool(ok)


def until(fn, secs):
    end = time.time() + secs
    while True:
        got = fn()
        if got or time.time() > end:
            return got
        time.sleep(0.3)


def run(*argv, timeout=180):
    p = subprocess.run(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=timeout,
                       encoding="utf-8", errors="replace")
    return p.returncode, p.stdout


# ---- the stand-in model ----


def words(x):
    if isinstance(x, str):
        return x
    if isinstance(x, list):
        return "\n".join(map(words, x))
    if isinstance(x, dict):
        return words(x.get("text") or x.get("content") or x.get("output") or "")
    return ""


class Model(BaseHTTPRequestHandler):
    """Answers OpenAI's Responses API. To the user's text `CALL TOOL {JSON}`, or a letter with that line, it calls that mail
    tool once, to anything else it says ok. Each request is kept in `asked`: which thread asked, and what the thread holds."""
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def out(self, body, kind="application/json"):
        self.send_response(200)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.out(b'{"object": "list", "data": [], "models": []}')

    def do_POST(self):
        q = json.loads(self.rfile.read(int(self.headers.get("content-length") or 0)) or b"{}")
        items = q.get("input") or []
        call = None
        for i in items:
            output = i.get("type") in ("function_call_output", "custom_tool_call_output")
            if output:
                call = None
            if output or i.get("role") == "user":
                said = words(i.get("output") if output else i.get("content"))
                running = re.match(r"Script running with cell ID (\S+)", said) if output else None
                if running:  # a letter came meanwhile, and Codex hands the call back before it has ended
                    call = "wait", json.dumps({"cell_id": running[1]})
                line = READ_WITH.findall(said)
                if line and not output:
                    call = "read", json.dumps({"batch": line[-1]})
                command = READ_BY.findall(said)
                if command and not output:
                    call = "shell", json.dumps({"cmd": command[-1]})
                m = re.fullmatch(r"CALL (\w+) (\{.*\})\s*", said) or re.search(r"^> CALL (\w+) (\{.*\})$", said, re.M)
                if m:  # THIS is the letter with the line: its id is above it
                    ids = re.findall(r"^\W*(\w{8}) (?:\S+Z .*)?from alice\.writer ", said[:m.start()], re.M)
                    call = m[1], m[2].replace("THIS", ids[-1] if ids else "THIS")
        # Our line in a turn that runs stands before the output of the call that ran then.
        left = [b for i in items if i.get("role") == "user" for b in IN_A_TURN.findall(words(i.get("content")))
                if not any(b in str(j.get("input") or j.get("arguments") or "") for j in items)]
        if left and not call:
            call = "read", json.dumps({"batch": left[0]})
        text = words([i.get("content") if "content" in i else i.get("output") for i in items])
        asked.append({"thread": self.headers.get("thread-id"), "text": text})
        if not self.path.endswith("/responses"):
            return self.out(b"{}")
        item = {"type": "message", "id": "msg_" + uuid.uuid4().hex, "role": "assistant", "content": [{"type": "output_text", "text": "ok"}]}
        tools = (q.get("tools") or []) + [t for i in items if i.get("type") == "additional_tools" for t in i.get("tools") or []]
        flat = tools + [u for t in tools for u in t.get("tools") or []]
        if call and call[0] == "wait":
            item = {"type": "function_call", "id": "fc_" + uuid.uuid4().hex, "call_id": "call_" + uuid.uuid4().hex, "name": "wait", "arguments": call[1]}
            item.update(next(({"namespace": t["name"]} for t in tools if any(u.get("name") == "wait" for u in t.get("tools") or [])), {}))
        elif call and any(t.get("type") == "custom" and t.get("name") == "exec" for t in flat):  # tools are called from JavaScript
            item = {"type": "custom_tool_call", "id": "ctc_" + uuid.uuid4().hex, "call_id": "call_" + uuid.uuid4().hex, "name": "exec",
                    "namespace": "functions", "input": "const r = await tools.exec_command(%s); text(r.output)" % call[1] if call[0] == "shell" else
                    "const r = await tools.mcp__currents__%s(%s); text(r.content.map(c => c.text).join('\\n'))" % call}
        elif call:
            item = {"type": "function_call", "id": "fc_" + uuid.uuid4().hex, "call_id": "call_" + uuid.uuid4().hex,
                    "name": "mcp__currents__" + call[0], "arguments": call[1]}
            for t in tools:
                if "currents" in t.get("name", "") and any(u.get("name") == call[0] for u in t.get("tools") or []):
                    item.update(name=call[0], namespace=t["name"])
        rid, use = "resp_" + uuid.uuid4().hex, {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}
        events = [("response.created", {"response": {"id": rid}}), ("response.output_item.done", {"output_index": 0, "item": item}),
                  ("response.completed", {"response": {"id": rid, "usage": use}})]
        self.out("".join("event: %s\ndata: %s\n\n" % (n, json.dumps(dict(d, type=n))) for n, d in events).encode(), "text/event-stream")


READ_WITH = re.compile(r"^\[Currents\] \d+ new messages? for \S+; not shown here\. Read \w+ with the tool read of the MCP server currents, batch ([0-9a-f]{16})$", re.M)
IN_A_TURN = re.compile(r"^\[Currents\] \d+ new messages? for \S+, from [^;\n]+; not shown here\. No hurry\. Read \w+ with the tool read of the MCP server currents, "
                       r"batch ([0-9a-f]{16})\. Tell your user from whom\.$", re.M)
READ_BY = re.compile(r"^\[Currents\] .* with: (.+ read --batch [0-9a-f]{16})$", re.M)
WELCOME = "Whom to say hello to:"  # in the first letter of each name (crates/currents-node/src/welcome.rs)
ids = {}  # of the letters sent here, by their word


def threads_with(word):
    """The threads whose model was given the letter WORD."""
    return {a["thread"] for a in list(asked) if word in a["text"]}


def marked_read(word):
    """Whether the writer sees that the letter WORD was read."""
    sent = json.loads(run(CURRENTS, "--as", "alice.writer", "sent", "--latest", "50", "--json")[1])
    return any(r.get("read") for m in sent if m["id"] == ids[word] for r in m["receipts"])


# ---- a Codex window ----


class Window:
    """`codex`, as a person starts it, in a terminal of its own that nobody sees."""

    def __init__(self, folder, *more):
        os.makedirs(folder, exist_ok=True)
        self.raw, env = b"", dict(os.environ, TERM="xterm-256color")
        if WINDOWS:
            from winpty import PtyProcess
            self.p = PtyProcess.spawn([shutil.which("codex"), *more], cwd=folder, dimensions=(50, 160))
            self.write = lambda b: self.p.write(b.decode())
            self.more = lambda: self.p.read(65536).encode("utf-8", "replace")
            self.end = lambda: self.p.terminate(force=True)
        else:
            import fcntl
            import pty
            import termios
            fd, tty = pty.openpty()
            fcntl.ioctl(tty, termios.TIOCSWINSZ, struct.pack("HHHH", 50, 160, 0, 0))

            def own_terminal():
                os.setsid()
                fcntl.ioctl(0, termios.TIOCSCTTY, 0)
            self.p = subprocess.Popen(["codex", *more], cwd=folder, stdin=tty, stdout=tty, stderr=tty, preexec_fn=own_terminal, env=env)
            os.close(tty)
            self.write = lambda b: os.write(fd, b)
            self.more = lambda: os.read(fd, 65536)
            self.end = self.p.kill
        threading.Thread(target=self.read, daemon=True).start()
        windows.append(self)

    def read(self):
        while True:
            try:
                data = self.more()
            except (OSError, EOFError):
                return
            if not data:
                return
            self.raw += data
            # What Codex asks a terminal at its start: where the cursor is, what it can do, its colors.
            for q, a in ((b"\x1b[6n", b"\x1b[1;1R"), (b"\x1b[c", b"\x1b[?62;c"), (b"\x1b]10;?", b"\x1b]10;rgb:ffff/ffff/ffff\x07"),
                         (b"\x1b]11;?", b"\x1b]11;rgb:0000/0000/0000\x07")):
                if q in data and (not WINDOWS or q == b"\x1b[6n"):  # Windows' own terminal layer answers the others
                    self.write(a)

    def shown(self):
        text = re.sub(rb"\x1b(\[[0-9;?<>=]*[ -/]*[@-~]|\][^\x07\x1b]*(\x07|\x1b\\)|[()].|[=>78MDEHc])", b" ", self.raw)
        return " ".join(re.sub("[\u2500-\u257f\u2800-\u28ff]", "", text.decode("utf-8", "replace")).split())

    def say(self, line):
        """Types LINE and returns what the thread then holds, with the tool's answer."""
        until(lambda: "GPT-6 Sol" in self.shown(), 60)  # the line under the prompt once Codex has started
        time.sleep(2)
        others = {a["thread"] for a in asked}  # what they are given now isn't this window's answer
        self.write(line.encode())
        time.sleep(0.7)
        self.write(b"\r")
        # Codex 0.157 gives a letter to a thread of its own, too, for a title, and that says "You are" as well: the window's is the one with LINE.
        answer = lambda: [a for a in asked if a["thread"] not in others and line in a["text"] and re.search(r"You are \S+ in Currents", a["text"])]
        question = "Allow the currents MCP server"
        until(lambda: answer() or question in self.shown(), 60)
        if not check("Codex runs the tool without asking the user", question not in self.shown(), self.shown()[-400:]):
            self.write(b"\r")  # "Allow": the rest is tested all the same
        got = until(answer, 40)
        return got[-1] if got else None


def details():
    """What to look at when a check failed."""
    for i, w in enumerate(windows):
        print("--- window %d shows:\n%s" % (i + 1, w.shown()[-2500:]))
    print("--- the model was asked:\n" + "\n".join("%s %r" % (a["thread"], a["text"][-300:]) for a in asked[-12:]))
    for name in (os.path.join(HOME, ".currents", "notify.log"), os.path.join(CODEX, "app-server-daemon", "daemon.stderr.log")):
        if os.path.exists(name):
            with open(name, encoding="utf-8", errors="replace") as f:
                print("--- %s:\n%s" % (os.path.basename(name), f.read()[-3000:]))
    if os.path.exists(CURRENTS):
        print("--- notify status:\n" + run(CURRENTS, "notify", "status")[1], flush=True)


def set_up(dist, places, port, updates=False):
    os.makedirs(CODEX, exist_ok=True)  # `codex --version` makes it
    with open(os.path.join(CODEX, "config.toml"), "w") as f:  # the stand-in for a login, and the two folders are trusted
        f.write('model = "gpt-6-sol"\nmodel_provider = "standin"\ncheck_for_update_on_startup = false\n\n[model_providers.standin]\n'
                'name = "standin"\nbase_url = "http://127.0.0.1:%d/v1"\nwire_api = "responses"\n' % port
                + "".join("\n[projects.'%s']\ntrust_level = \"trusted\"\n" % p for p in places))
    # Codex's background server fetches the newest Codex five minutes after its start and goes on as that one: then this would play another
    # version than it says, and an older window refuses the server.
    state = os.path.join(CODEX, "app-server-daemon")
    if not updates:
        os.makedirs(state, mode=0o700, exist_ok=True)
        with open(os.path.join(state, "settings.json"), "w") as f:
            json.dump({"updater": {"autoUpdateEnabled": False}}, f)
    if WINDOWS:
        rc, out = run("powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", os.path.join(REPO, "install.ps1"), "-From", dist)
        check("install.ps1", rc == 0, out)
        rc, out = run(CURRENTS, "start", "alice")
        return check("currents start alice sets up Codex", rc == 0 and "done: you are alice" in out and "Codex: set up; " in out, out)
    rc, out = run("bash", os.path.join(dist, "install.sh"), "--from", dist)
    check("install.sh", rc == 0, out)
    rc, out = run("bash", os.path.join(dist, "join.sh"), "--start", "alice", "--from", dist)
    return check("join.sh --start alice sets up Codex", rc == 0 and "done: you are alice" in out and "Codex: set up; " in out, out)


def wakes(dist, off):
    model = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    threading.Thread(target=model.serve_forever, daemon=True).start()
    places = [os.path.join(HOME, "work-one"), os.path.join(HOME, "work-two")]
    if not set_up(dist, places, model.server_port):
        return
    one = Window(places[0])
    heard = one.say("CALL whoami {}")
    if not check("an ordinary window has the mail tools", heard and "You are alice in Currents" in heard["text"],
                 heard and heard["text"][-900:]):
        return
    check("and is told that new mail wakes it", "New mail starts a turn in this thread" in heard["text"], heard["text"][-900:])
    if not WINDOWS:
        check("Codex's background server runs, started by the window",
              os.path.exists(os.path.join(CODEX, "app-server-control", "app-server-control.sock")), os.listdir(CODEX))
    first = heard["thread"]
    two = Window(places[1])
    heard = two.say("CALL whoami {}")
    m = heard and re.findall(r"You are (alice\.\S+) in Currents", heard["text"])
    if not check("a second window has a name of its own", m and heard["thread"] != first, heard and heard["text"][-900:]):
        return
    other, second = m[-1], heard["thread"]
    rc, out = run(CURRENTS, "name", "writer")
    check("a name to write from", rc == 0, out)

    def letter(to):
        word = "letter" + uuid.uuid4().hex[:12]
        rc, out = run(CURRENTS, "--as", "alice.writer", "send", "--to", to, word)
        if check("a letter to %s is sent" % to, rc == 0, out):
            ids[word] = re.search(r"posted (\w+)", out)[1]
        return word, time.time()

    if off:
        print(run(CURRENTS, "--as", "alice", "notify", "off")[1])
    word, start = letter("alice")
    if not check("the letter starts a turn in the first window, nothing typed", until(lambda: first in threads_with(word), 60),
                 "no turn within 60 s"):
        return
    print("after %.1f s" % (time.time() - start))
    line = "1 new message for alice" if WINDOWS else word
    check("the open window shows it", until(lambda: line in one.shown(), 10), one.shown()[-900:])
    time.sleep(8)
    check("only that thread got it", threads_with(word) == {first} and word not in two.shown(), threads_with(word))
    if WINDOWS:
        check("its writer sees that it was read", until(lambda: marked_read(word), 20), run(CURRENTS, "--as", "alice.writer", "sent")[1])
    word, start = letter(other)
    check("a letter to the second name wakes the second window", until(lambda: second in threads_with(word), 60), "no turn within 60 s")
    time.sleep(8)
    check("and only that", threads_with(word) == {second} and word not in one.shown(), threads_with(word))

    if WINDOWS:  # Codex takes the window's waiter down with it
        two.end()
        time.sleep(5)
        two = Window(places[1], "resume", second)
        until(lambda: "GPT-6 Sol" in two.shown(), 60)
        word, start = letter(other)
        check("a thread opened anew is woken before it has used a mail tool", until(lambda: second in threads_with(word), 60), two.shown()[-900:])
    else:
        in_a_turn(letter)
        server_away(one, first, letter)
    answers(one, first, letter)


def in_a_turn(letter):
    """A letter while a command of the session runs: the command runs to its end, the agent fetches the letter, and it comes once.
    In a window of its own without Codex's sandbox: with it the command ended at once on GitHub's Linux machines. It is set in the file,
    since a window with `-c` has a server of its own, which nothing else can reach."""
    path = os.path.join(CODEX, "config.toml")
    with open(path) as f:
        had = f.read()
    with open(path, "w") as f:
        f.write('sandbox_mode = "danger-full-access"\n' + had)
    one = Window(os.path.join(HOME, "work-one"))
    heard = one.say("CALL whoami {}")
    with open(path, "w") as f:
        f.write(had)
    m = heard and re.findall(r"You are (\S+) in Currents", heard["text"])
    if not check("a window to run a command in", m, one.shown()[-900:]):
        return
    first = heard["thread"]
    # The first letter of a new name comes as a turn of its own. If the command were typed in the moment in which that turn begins, the letter would
    # go into the command's turn, and Codex would hand the command back: a gap that currents.py names at `codex_give`, and not what is asked here.
    if not check("the letter that says how mail works has come first", until(lambda: any(a["thread"] == first and WELCOME in a["text"] for a in list(asked)), 60),
                 one.shown()[-900:]):
        return
    time.sleep(3)  # that turn ends
    end = "end-" + uuid.uuid4().hex[:12]
    n = len(asked)
    one.write(('CALL shell {"cmd": "sleep 12; echo %s", "yield_time_ms": 25000}' % end.replace("-", "''-")).encode())
    time.sleep(0.5)
    one.write(b"\r")
    until(lambda: len(asked) > n, 30)
    time.sleep(3)
    word, start = letter(m[-1])
    came = until(lambda: next((a["text"] for a in asked[n:] if a["thread"] == first and end in a["text"]), None), 60)
    check("a letter during a command: the command is not handed back, and ends", came and "Script running with cell ID" not in came.rsplit("CALL shell", 1)[-1],
          (came or one.shown())[-900:])
    check("the turn has our line by then, and nothing of the letter", came and len(IN_A_TURN.findall(came)) == 1 and word not in came, (came or "")[-900:])
    check("the agent fetches the letter with its tool", until(lambda: threads_with(word), 30) == {first}, one.shown()[-900:])
    time.sleep(10)
    last = [a["text"] for a in asked if a["thread"] == first][-1]
    check("and it comes once", last.count("> " + word) == 1, last[-900:])
    one.end()


def server_away(one, first, letter):
    """Codex's background server is stopped and started again."""
    rc, out = run("codex", "app-server", "daemon", "stop")
    check("the background server is stopped", rc == 0, out)
    rc, out = run(CURRENTS, "notify", "status")
    check("notify status says so, and what to do", "codex app-server daemon start" in out, out)
    word, start = letter("alice")
    time.sleep(5)
    check("a letter waits while the server is away", not threads_with(word), threads_with(word))
    rc, out = run("codex", "app-server", "daemon", "start")
    check("the background server is started again", rc == 0, out)
    check("the letter that waited wakes the first thread", until(lambda: first in threads_with(word), 90), "no turn within 90 s")
    print("after %.1f s" % (time.time() - start))
    word, start = letter("alice")
    check("and so does the next one", until(lambda: first in threads_with(word), 90), "no turn within 90 s")
    check("which the open window shows again", until(lambda: word in one.shown(), 20), one.shown()[-900:])
    time.sleep(5)
    check("again only that thread", threads_with(word) == {first}, threads_with(word))


def answers(one, first, letter):
    """A turn that a letter started wants to answer, and nobody is at the window."""
    question = 'Allow the currents MCP server to run tool "send"'

    def ask(name, tool="send"):
        """A letter to NAME that makes the model answer with TOOL. Returns a look whether the answer has come."""
        call = {"send": 'CALL send {"to": "alice.writer", "text": "%s"}', "reply": 'CALL reply {"id": "THIS", "text": "%s"}'}[tool]
        text = "answer" + uuid.uuid4().hex[:12]
        rc, out = run(CURRENTS, "--as", "alice.writer", "send", "--to", name, call % text)
        check("a letter to %s that wants an answer is sent" % name, rc == 0, out)
        return lambda: text in run(CURRENTS, "--as", "alice.writer", "read", "--to-me", "--peek", "--latest", "50")[1]

    def new_window(folder):
        w = Window(os.path.join(HOME, folder))
        heard = w.say("CALL whoami {}")
        return w, re.findall(r"You are (\S+) in Currents", heard["text"])[-1] if heard else "nobody"

    def settings():
        with open(os.path.join(CODEX, "config.toml")) as f:
            return f.read()
    came = ask("alice")
    check("Codex asks its user before the answer goes out", until(lambda: question in one.shown(), 30), one.shown()[-900:])
    word, _ = letter("alice")
    time.sleep(10)
    check("the question waits: no answer is sent, and the next letter waits too", not came() and not threads_with(word))
    rc, out = run(CURRENTS, "notify", "status")
    check("notify status says that Codex asks, and what to do", "--may-send" in out, out)
    one.write(b"\r")
    check("after Allow the answer comes", until(came, 30), one.shown()[-900:])
    check("and the next letter is in the thread", until(lambda: first in threads_with(word), 90), one.shown()[-900:])

    rc, out = run(CURRENTS, "notify", "on", "codex", "--may-send")
    check("notify on codex --may-send", rc == 0 and settings().count("approve") == 2, out + settings())
    three, name = new_window("work-one")
    came = ask(name)
    check("a window opened after that answers by itself", until(came, 40) and question not in three.shown(), three.shown()[-900:])
    rc, out = run(CURRENTS, "notify", "off", "--may-send")
    check("notify off --may-send", rc == 0 and "approve" not in settings(), out + settings())
    four, name = new_window("work-two")
    came = ask(name)
    check("a window opened after that asks again", until(lambda: question in four.shown(), 40) and not came(), four.shown()[-900:])
    for tool in ("send", "reply"):  # Codex asks for each tool by itself
        asks = question.replace("send", tool)
        if tool == "reply":
            came = ask(name, tool)
            check("Always allow for send leaves the question before reply", until(lambda: asks in four.shown(), 40) and not came(), four.shown()[-900:])
        four.write(b"3")
        check("Always allow for %s: the answer comes" % tool, until(came, 30), four.shown()[-900:])
        n = four.shown().count(asks)
        came = ask(name, tool)
        check("and the next %s without a question" % tool, until(came, 40) and four.shown().count(asks) == n, four.shown()[-900:])
    check("Codex noted both", settings().count("approve") == 2, settings())
    rc, out = run(CURRENTS, "mcp", "--remove", "codex")
    check("the mail tools go out again, with what Codex noted", rc == 0 and "currents" not in settings(), out + settings())
    if WINDOWS:
        thread = [a["thread"] for a in asked if "You are %s in Currents" % name in a["text"]][-1]
        rc, out = run(CURRENTS, "--as", name, "notify", "attach", "codex", thread)  # without --queue: by the queue all the same
        check("a thread without them is attached by hand, without --queue", rc == 0 and "app-server" not in out, out)
        n = len(asked)
        word, _ = letter(name)
        check("there the line names the command", until(lambda: [a for a in asked[n:] if a["thread"] == thread and READ_BY.search(a["text"])], 60),
              four.shown()[-900:])
        check("and Codex asks before its shell runs that", until(lambda: "Would you like to run the following command?" in four.shown(), 30),
              four.shown()[-900:])
        time.sleep(10)
        check("so with nobody there it isn't read", not threads_with(word) and not marked_read(word), run(CURRENTS, "--as", "alice.writer", "sent")[1])
        four.write(b"\r")
        check("after Yes it is", until(lambda: thread in threads_with(word) and marked_read(word), 60), four.shown()[-900:])


def main():
    if os.environ.get("GITHUB_ACTIONS") != "true":
        sys.exit("only for a throwaway machine such as GitHub's runners: it uses the real home folder and Codex's one background server")
    if os.path.exists(os.path.join(CODEX, "config.toml")) or os.path.exists(os.path.join(HOME, ".currents")):
        sys.exit("there is a Codex or Currents folder here already: this needs a machine of its own")
    dist, off = os.path.abspath(sys.argv[1]), "--waking-off" in sys.argv[2:]
    print(run("codex.cmd" if WINDOWS else "codex", "--version")[1].strip(), flush=True)
    try:
        wakes(dist, off)
    finally:
        if failed or sys.exc_info()[0]:
            details()
        for w in windows:
            w.end()
    print("%d checks failed" % len(failed) if failed else "all passed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()

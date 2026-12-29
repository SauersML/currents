#!/usr/bin/env python3
"""Currents in the real agent programs: Claude Code, Codex, OpenCode, Antigravity (agy), Gemini CLI and Pi, whichever of them are on
this machine. Currents is installed and set up as the README says, with every program there already and with settings of its own; one
step sets them all up. Then in each program, opened as a person opens it, in a pseudo terminal:

- the program itself lists Currents, and what the person had set up there is still there,
- a session is asked for its name and sends a letter, with the mail tools,
- a letter to an idle session starts a turn, nothing typed; in Gemini CLI, which can't be woken, it comes with the next prompt,
- `currents setup --remove` leaves each settings file as it was.

The model is a stand-in on this computer (pretend_model.py): no account, no key.

  python3 tests/agent_programs.py DIST [PROGRAM ...]

DIST: a release's files, as the build lays them out. Only for a throwaway machine (GitHub's runners): it uses the real home folder and
the usual port. On Windows it needs pywinpty.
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

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pretend_model import Model, serve  # noqa: E402

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
HOME, WINDOWS = os.path.expanduser("~"), os.name == "nt"
CURRENTS = os.path.join(HOME, ".local", "bin", "currents.exe" if WINDOWS else "currents")
KEY = "sk-ant-pretend-0123456789abcdefghijklmnop"
failed, windows = [], []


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


def run(*argv, timeout=180, cwd=None, **env):
    p = subprocess.run([shutil.which(argv[0]) or argv[0], *argv[1:]], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                       timeout=timeout, cwd=cwd, encoding="utf-8", errors="replace", env=dict(os.environ, **env))
    return p.returncode, p.stdout


def home(*parts):
    return os.path.join(HOME, *parts)


def put(path, value):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.write(value if isinstance(value, str) else json.dumps(value, indent=2) + "\n")


def load(path):
    try:
        with open(path, "rb") as f:
            return f.read()
    except FileNotFoundError:
        return None


class Window:
    """A program as a person starts it, in a terminal of its own that nobody sees."""

    def __init__(self, folder, *argv):
        os.makedirs(folder, exist_ok=True)
        self.raw, self.argv, env = b"", argv, dict(os.environ, TERM="xterm-256color", COLUMNS="160", LINES="50")
        for k in ("CI", "GITHUB_ACTIONS", "CONTINUOUS_INTEGRATION"):  # with these some programs think that nobody is there
            env.pop(k, None)
        if WINDOWS:
            from winpty import PtyProcess
            self.p = PtyProcess.spawn([shutil.which(argv[0]), *argv[1:]], cwd=folder, dimensions=(50, 160), env=env)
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
            self.p = subprocess.Popen(argv, cwd=folder, stdin=tty, stdout=tty, stderr=tty, preexec_fn=own_terminal, env=env)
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
            for q, a in ((b"\x1b[6n", b"\x1b[1;1R"), (b"\x1b[c", b"\x1b[?62;c"), (b"\x1b]10;?", b"\x1b]10;rgb:ffff/ffff/ffff\x07"),
                         (b"\x1b]11;?", b"\x1b]11;rgb:0000/0000/0000\x07")):
                if q in data and (not WINDOWS or q == b"\x1b[6n"):
                    self.write(a)

    def shown(self):
        text = re.sub(rb"\x1b(\[[0-9;?<>=]*[ -/]*[@-~]|\][^\x07\x1b]*(\x07|\x1b\\)|[()].|[=>78MDEHc])", b" ", self.raw)
        return " ".join(re.sub("[\u2500-\u257f\u2800-\u28ff]", "", text.decode("utf-8", "replace")).split())

    def screen(self):
        """What stands there now, line by line."""
        import pyte
        s = pyte.Screen(160, 50)
        stream = pyte.ByteStream(s)
        for piece in re.split(rb"(\x1b\[[0-9;?]*[ -/]*[@-~])", re.sub(rb"\x1b\[[<>=?][0-9;]*[a-zA-Z]", b"", self.raw)):
            try:
                stream.feed(piece)
            except (TypeError, UnboundLocalError):  # it doesn't know every sequence: that one is left out
                stream = pyte.ByteStream(s)
        return "\n".join(line.rstrip() for line in s.display if line.strip())

    def still(self, secs=4, most=60):
        """Waits until nothing new was drawn for SECS: the program has started, or its turn has ended."""
        end, size, since = time.time() + most, -1, time.time()
        while time.time() < end and time.time() - since < secs:
            if len(self.raw) != size:
                size, since = len(self.raw), time.time()
            time.sleep(0.3)

    def type(self, line):
        for c in line:
            self.write(c.encode())
            time.sleep(0.01)
        until(lambda: line[:11] in self.screen(), 20)  # one that still starts something shows it later
        time.sleep(1)
        for _ in range(4):  # nor does it always take the first Enter then
            asked = len(Model.asked)
            self.write(b"\r")
            if until(lambda: len(Model.asked) > asked, 15):
                break


def seen(pattern, since=0):
    """The first request to the model since number SINCE whose words match PATTERN."""
    return next((m for a in list(Model.asked)[since:] for m in [re.search(pattern, a["text"])] if m), None)


# ---- the programs: what a person had there before, and how a session is opened ----


class Program:
    title = command = ""
    files, wakes, enter, lists = (), True, [], True
    folder = property(lambda self: home("work-" + self.command))

    def before(self, port):
        """Settings a person has: the stand-in for a login, and something of their own."""

    def listed(self):
        """(whether the program itself lists Currents, what it said)."""

    def window(self, *more):
        w = Window(self.folder, self.command, *self.enter, *more)
        w.still()
        return w


OTHER = {"command": "node", "args": ["-e", "0"]}  # an MCP server that somebody had before; it ends at once


class ClaudeCode(Program):
    title, command = "Claude Code", "claude"
    files = (home(".claude", "settings.json"),)
    enter = ["--allowedTools", "mcp__currents"]

    def before(self, port):
        os.environ.update(ANTHROPIC_BASE_URL="http://127.0.0.1:%d" % port, ANTHROPIC_API_KEY=KEY, CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
                          DISABLE_AUTOUPDATER="1", ENABLE_TOOL_SEARCH="false")
        put(home(".claude.json"), {"hasCompletedOnboarding": True, "customApiKeyResponses": {"approved": [KEY[-20:]], "rejected": []},
                                   "projects": {home("work-claude").replace("\\", "/"): {"hasTrustDialogAccepted": True}}, "mcpServers": {"other": OTHER}})
        put(self.files[0], {"theme": "dark", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "true"}]}]}})

    def listed(self):
        rc, out = run("claude", "mcp", "list", cwd=self.folder)
        return re.search(r"currents: .*(Connected|✔|✓)", out) and "other" in out, out


class Codex(Program):
    title, command = "Codex", "codex"
    files = (home(".codex", "config.toml"),)

    def before(self, port):
        put(self.files[0], 'model = "gpt-6-sol"\nmodel_provider = "standin"\ncheck_for_update_on_startup = false\n\n[model_providers.standin]\n'
                           'name = "standin"\nbase_url = "http://127.0.0.1:%d/v1"\nwire_api = "responses"\n\n[mcp_servers.other]\ncommand = "node"\n'
                           "args = [\"-e\", \"0\"]\n\n[projects.'%s']\ntrust_level = \"trusted\"\n" % (port, home("work-codex")))

    def listed(self):
        rc, out = run("codex", "mcp", "list", "--json")
        return '"currents"' in out and '"other"' in out, out


class OpenCode(Program):
    title, command, lists = "OpenCode", "opencode", False
    files = (home(".config", "opencode", "opencode.json"),)

    def before(self, port):
        os.environ["PRETEND_KEY"] = "pretend"
        self.one = run("opencode", "--version")[1].strip().split()[-1].startswith("1.")
        if self.one:
            return put(self.files[0], {"$schema": "https://opencode.ai/config.json", "model": "pretend/test", "small_model": "pretend/test", "autoupdate": False,
                                       "provider": {"pretend": {"npm": "@ai-sdk/openai-compatible", "options": {
                                           "baseURL": "http://127.0.0.1:%d/v1" % port, "apiKey": "pretend"}, "models": {"test": {"name": "Test"}}}}})
        put(self.files[0], {"$schema": "https://opencode.ai/config.json", "model": "pretend/test", "update": "disable", "providers": {"pretend": {
            "env": ["PRETEND_KEY"], "package": "@opencode/ai/providers/openai-compatible", "settings": {"baseURL": "http://127.0.0.1:%d/v1" % port},
            "models": {"test": {"name": "Test"}}}}})

    def window(self, *more):
        if self.one:  # its first start after a plugin came fetches a package of its own, and until then it takes no keys
            start = time.time()
            rc, out = run("opencode", "run", "hello", timeout=400)
            check("OpenCode 1: its first start with the plugin ends", rc == 0, out)
            print("     after %.0f s" % (time.time() - start), flush=True)
        w = super().window(*more)
        until(lambda: "Ask anything" in w.screen(), 30)
        time.sleep(3)
        return w

    def listed(self):
        return os.path.exists(home(".config", "opencode", "plugins", "currents.js")), "`opencode plugin list` doesn't name plugins in its folder"


class Antigravity(Program):
    title, command, wakes = "Antigravity", "agy", not WINDOWS
    files = (home(".gemini", "config", "mcp_config.json"), home(".gemini", "config", "hooks.json"))
    enter = ["--dangerously-skip-permissions"]

    def before(self, port):
        os.environ.update(GEMINI_API_KEY="pretend", GOOGLE_GEMINI_BASE_URL="http://127.0.0.1:%d" % port, AGY_CLI_DISABLE_AUTO_UPDATE="true")
        put(home(".gemini", "antigravity-cli", "settings.json"), {"modelProvider": "gemini"})
        put(self.files[0], {"mcpServers": {"other": OTHER}})
        put(self.files[1], {"mine": {"enabled": True, "Stop": [{"type": "command", "command": "echo {}", "timeout": 5}]}})

    def listed(self):
        rc, out = run("agy", "mcp", "list")
        return re.search(r"currents\s+stdio\s+enabled", out) and "other" in out, out

    def window(self, *more):
        """At its first start it asks for colors and shows its terms; the box there, about giving Google the data, stays empty."""
        w = super().window(*more)
        for step in range(12):
            now = w.screen()
            print("     agy, step %d:\n%s" % (step, now), flush=True)
            if "? for shortcuts" in now:
                break
            elif "Choose your color scheme" in now or "trust" in now.lower() and "Yes" in now:
                w.write(b"\r")
            elif "Terms of Service" in now:
                for key in (b"\x1b[B", b"\x1b[C", b"\r"):  # down to [Previous], right to [Done]
                    w.write(key)
                    time.sleep(0.5)
            else:
                break
            w.still(3)
        return w


class Gemini(Program):
    title, command, wakes = "Gemini CLI", "gemini", False
    files = (home(".gemini", "settings.json"),)
    enter = ["--yolo"]

    def before(self, port):
        os.environ.update(GEMINI_API_KEY="pretend", GOOGLE_GEMINI_BASE_URL="http://127.0.0.1:%d" % port, GEMINI_CLI_TRUST_WORKSPACE="true")
        put(self.files[0], {"security": {"auth": {"selectedType": "gemini-api-key"}}, "general": {"enableAutoUpdate": False}, "mcpServers": {"other": OTHER},
                            "hooks": {"AfterAgent": [{"matcher": "*", "hooks": [{"type": "command", "command": "echo '{}'", "name": "mine"}]}]}})

    def listed(self):
        rc, out = run("gemini", "mcp", "list")
        return re.search(r"currents: .*Connected", out) and "other" in out, out


class Pi(Program):
    title, command, lists = "Pi", "pi", False
    files = (home(".pi", "agent", "settings.json"),)
    enter = ["--provider", "pretend", "--model", "test"]

    def before(self, port):
        os.environ["PI_OFFLINE"] = "1"
        put(home(".pi", "agent", "models.json"), {"providers": {"pretend": {"baseUrl": "http://127.0.0.1:%d/v1" % port, "api": "openai-completions",
                                                                            "apiKey": "pretend", "models": [{"id": "test"}]}}})
        put(self.files[0], {"theme": "dark"})

    def listed(self):
        return os.path.exists(home(".pi", "agent", "extensions", "pi-currents.ts")), "no list of extension files that needs no session"


PROGRAMS = (ClaudeCode, Codex, OpenCode, Antigravity, Gemini, Pi)


hold = threading.Event()  # while it is not set, the model thinks about a prompt with the word HOLD


def model(q):
    from pretend_model import turns
    said = [text for who, text in turns(q) if who == "user"]
    if said and "HOLD" in said[-1] and "letter" not in said[-1]:
        hold.wait(90)
        return "ok"
    return background(q)


def background(q):
    """What a model does that is told to keep `notify wake` running (Antigravity): it runs it as a background command, and again
    after each mail notice."""
    from pretend_model import tool_names, wanted, words
    tools = dict(tool_names(q))
    if "run_command" not in tools or wanted(q):
        return None
    line, ran = None, False
    for m in q.get("contents") or []:
        for part in m.get("parts") or []:
            call = part.get("functionCall") or {}
            if call.get("name") == "run_command" and "notify wake" in words(call.get("args")):
                ran = True
                continue
            text = words(part)
            line = re.search(r"wakes you\): (.+? notify wake)", text) or line
            if "new message for" in text or "new mail for" in text:
                ran = False
    if not line or ran:
        return None
    args = {}
    for k, v in (tools["run_command"].get("properties") or {}).items():
        low, kind = k.lower(), str(v.get("type", "")).lower()
        if "command" in low:
            args[k] = line[1]
        elif "cwd" in low or "dir" in low:
            args[k] = HOME
        elif low.startswith("wait"):
            args[k] = 500
        elif k in (tools["run_command"].get("required") or []):
            args[k] = False if kind == "boolean" else 500 if kind in ("integer", "number") else "x"
    return "run_command", args


def letter(to, text=""):
    word = "letter" + uuid.uuid4().hex[:12]
    rc, out = run(CURRENTS, "--as", "alice.writer", "send", "--to", to, word + text)
    check("a letter to %s is sent" % to, rc == 0, out)
    return word


def session(p):
    """One program, as a person uses it."""
    w = p.window()
    since = len(Model.asked)
    if p.command == "codex":  # its first call is handed back unfinished on purpose, as it is when a letter comes in the middle of it
        Model.look = 1
    w.type("CALL whoami {}")
    if p.command == "pi":  # its extension has no whoami: the first letter says the name
        m = any("currents_send" in a["tools"] for a in Model.asked[since:]) and seen(r"You are (\S+\.pi) in Currents")
    else:
        m = until(lambda: next((m for a in list(Model.asked)[since:] for who, text in a["turns"] if who == "tool"
                            for m in [re.search(r"You are (\S+) in Currents", text)] if m), None), 90)
    Model.look = None
    if not check("%s: a session has the mail tools, and a name" % p.title, m, w.shown()[-1500:]):
        return
    name = m[1]
    print("     its name is %s" % name)
    w.still()
    text = "answer" + uuid.uuid4().hex[:12]
    w.type('CALL send {"to": "alice.writer", "text": "%s"}' % text)
    came = lambda: text in run(CURRENTS, "--as", "alice.writer", "read", "--to-me", "--peek", "--latest", "50")[1]
    if p.command == "codex":  # it asks its user, unless that was changed
        until(lambda: "Allow the currents MCP server" in w.shown(), 40)
        w.write(b"\r")
    check("%s: it sends a letter" % p.title, until(came, 60), w.shown()[-1500:])
    w.still(8)
    since = len(Model.asked)
    time.sleep(5)
    check("%s: the session stands idle now" % p.title, len(Model.asked) == since)
    since = len(Model.asked)
    word = letter(name)
    start = time.time()
    line = r"\[Currents\] 1 new message for %s; not shown here" % re.escape(name)  # what Codex gets on Windows: how to read it
    if p.wakes and WINDOWS and p.command == "codex":
        check("Codex: a line about a letter starts a turn in the idle session, nothing typed", until(lambda: seen(line, since), 90), w.shown()[-1500:])
        print("     after %.1f s" % (time.time() - start))
    elif p.wakes:
        check("%s: a letter starts a turn in the idle session, nothing typed" % p.title, until(lambda: seen(word, since), 90), w.shown()[-1500:])
        print("     after %.1f s" % (time.time() - start))
    else:
        time.sleep(20)
        check("%s: a letter doesn't wake it, as documented" % p.title, not seen(word, since))
        w.type("hello again")
        check("%s: but comes with the next prompt" % p.title, until(lambda: seen(word, since), 60), w.shown()[-1500:])
        w.still()
        hold.clear()
        since = len(Model.asked)
        w.type("HOLD on")
        until(lambda: seen("HOLD on", since), 30)
        word = letter(name)
        time.sleep(3)
        hold.set()
        check("%s: one that comes during a turn is shown when that turn ends, nothing typed" % p.title, until(lambda: seen(word, since), 60), w.shown()[-1500:])
    rc, out = run(CURRENTS, "notify", "status")
    print("     notify status: " + "; ".join(line for line in out.splitlines() if line.startswith(name + ",")))
    if p.command == "agy" and p.wakes:
        w.end()
        time.sleep(5)
        since = len(Model.asked)
        word = letter(name)
        check("Antigravity: with no window open, a letter starts one turn by itself", until(lambda: seen(word, since), 120),
              run(CURRENTS, "notify", "status")[1])


def details(programs):
    for w in windows:
        print("--- %s shows:\n%s" % (w.argv[0], w.screen()))
    print("--- the model was asked:")
    for a in Model.asked[-25:]:
        print(a["api"], a["path"][:80], len(a["tools"]), [t for t in a["tools"] if "currents" in t or "mcp" in t][:4], [(who, t[-250:]) for who, t in a["turns"][-3:]])
    for f in (home(".currents", "notify.log"), home(".currents", "join.log")):
        print("--- %s:\n%s" % (f, (load(f) or b"").decode("utf-8", "replace")[-3000:]), flush=True)


def main():
    if os.environ.get("GITHUB_ACTIONS") != "true":
        sys.exit("only for a throwaway machine such as GitHub's runners: it uses the real home folder")
    if os.path.exists(home(".currents")):
        sys.exit("there is a Currents folder here already: this needs a machine of its own")
    dist, only = os.path.abspath(sys.argv[1]), sys.argv[2:]
    here = [P() for P in PROGRAMS if shutil.which(P.command) and (not only or P.command in only)]
    missing = [c for c in only if c not in [p.command for p in here]]
    if missing:
        sys.exit("not on this machine: " + ", ".join(missing))
    port = serve(log=os.environ.get("MODEL_LOG"))
    Model.answer = staticmethod(model)
    for p in here:
        os.makedirs(p.folder, exist_ok=True)
        p.before(port)
        print("%s: %s" % (p.title, run(p.command, "--version")[1].strip().splitlines()[-1:]), flush=True)
    before = {f: load(f) for p in here for f in p.files}
    try:
        if WINDOWS:
            rc, out = run("powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", os.path.join(REPO, "install.ps1"), "-From", dist, timeout=600)
            check("install.ps1", rc == 0, out)
            start = time.time()
            rc, out = run(CURRENTS, "start", "alice", timeout=600)
        else:
            rc, out = run("bash", os.path.join(dist, "install.sh"), "--from", dist, timeout=600)
            check("install.sh", rc == 0, out)
            start = time.time()
            rc, out = run("bash", os.path.join(dist, "join.sh"), "--start", "alice", "--from", dist, timeout=600)
        print("     setting this computer up took %.1f s" % (time.time() - start))
        print(out)
        check("this computer is set up", rc == 0 and "done: you are alice" in out, out)
        for p in here:
            check("%s: the same step has set it up, and says so" % p.title, re.search("(?m)^%s: set up; " % p.title, out), out)
        start = time.time()
        rc, out = run(CURRENTS, "setup")
        print("     setting up again took %.1f s" % (time.time() - start))
        check("setting up again changes nothing", rc == 0 and all(re.search("(?m)^%s: set up; " % p.title, out) for p in here), out)
        rc, out = run(CURRENTS, "name", "writer")
        check("a name to write from", rc == 0, out)
        for p in here:
            try:
                ok, out = p.listed()
                check(("%s: the program itself lists Currents, beside what was there" if p.lists else "%s: our file is in its folder") % p.title, ok, out)
                session(p)
            except Exception as e:  # noqa: BLE001 - the other programs are tested all the same
                check("%s: its test runs" % p.title, False, repr(e))
        for w in windows:
            try:
                w.end()
            except Exception:  # noqa: BLE001
                pass
        time.sleep(3)
        after = {f: load(f) for f in before}
        rc, out = run(CURRENTS, "setup", "--remove")
        check("everything is taken out again", rc == 0, out)
        for f, was in before.items():
            now = load(f)
            check("  %s is as it was, or the program itself had changed it" % os.path.relpath(f, HOME), now == was or
                  (b"currents" not in (now or b"") and after[f] != was), (now or b"").decode("utf-8", "replace")[-1500:])
        rc, out = run(CURRENTS, "setup")
        check("and in again", rc == 0 and all(re.search("(?m)^%s: set up; " % p.title, out) for p in here), out)
    finally:
        if failed or sys.exc_info()[0]:
            details(here)
        for w in windows:
            try:
                w.end()
            except Exception:  # noqa: BLE001
                pass
    print("%d checks failed" % len(failed) if failed else "all passed")
    sys.stdout.flush()
    os._exit(1 if failed else 0)


if __name__ == "__main__":
    main()

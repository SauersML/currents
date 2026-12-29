#!/usr/bin/env python3
"""The whole way of a newcomer with one agent program, and what they and their agent read at each step: the joining line with an
invite from another computer, `currents check` and `setup`, a letter out, one in, one that asks for an answer while nobody is at
the keyboard, waking off and on, a newer version, and everything out again.

  python3 tests/walk.py DIST PROGRAM       PROGRAM: claude codex opencode opencode1 agy gemini pi, or shell for none of them

agent_programs.py tests that things work, with every permission given. Here none is given, so each question the program asks is
written down, and answered with Enter while a person is there. The model is the stand-in of pretend_model.py: no account, no key.
Only for a throwaway machine (GitHub's runners). DIST: a release's files.
"""
import json
import os
import re
import socket
import subprocess
import sys
import tempfile
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import agent_programs as ap  # noqa: E402
import pretend_model as pm  # noqa: E402
from agent_programs import CURRENTS, HOME, REPO, WINDOWS, Model, check, home, load, until  # noqa: E402

HARNESS = {"claude": "claude-code", "codex": "codex", "opencode": "opencode", "opencode1": "opencode", "agy": "antigravity", "gemini": "gemini", "pi": "pi"}
pending = [False]  # whether the program was told to run a tool and hasn't said what came of it


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def ran(argv, env, cwd, text=None):
    """(exit code, what it said). Into a file: a node that is left running would hold a pipe open. TEXT: what comes on its stdin."""
    with tempfile.TemporaryFile() as f:
        rc = subprocess.run(argv, **({"stdin": subprocess.DEVNULL} if text is None else {"input": text.encode()}), stdout=f, stderr=subprocess.STDOUT, env=env, cwd=cwd, timeout=600).returncode
        f.seek(0)
        return rc, f.read().decode("utf-8", "replace").replace("\r\n", "\n")


def step(title):
    print("\n## " + title, flush=True)


def shown(text, most=6000):
    print("\n".join("    | " + line for line in str(text).strip()[:most].splitlines()), flush=True)


def typed(*argv, name=None):
    """Runs a command and writes down what it says and how long it takes."""
    start = time.time()
    rc, out = ran(argv, None, HOME)
    print("    $ %s     (%.1f s%s)" % (name or " ".join(["currents", *argv[1:]]), time.time() - start, ", exit code %d" % rc if rc else ""))
    shown(out)
    return rc, out


class Moss:
    """The other person's computer: a home folder and a node of its own."""

    def __init__(self, dist):
        self.home = os.path.realpath(tempfile.mkdtemp(prefix="moss-"))
        self.api = "127.0.0.1:%d" % free_port()
        self.env = {k: v for k, v in os.environ.items() if not k.startswith(("CURRENTS", "XDG_CONFIG"))}
        self.env.update(HOME=self.home, CURRENTS_URL="http://" + self.api)
        if WINDOWS:
            drive, rest = os.path.splitdrive(self.home)
            self.env.update(USERPROFILE=self.home, HOMEDRIVE=drive, HOMEPATH=rest)
            line = ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", os.path.join(REPO, "install.ps1"), "-From", dist]
        else:
            line = ["bash", os.path.join(dist, "install.sh"), "--from", dist]
        self.exe = os.path.join(self.home, ".local", "bin", os.path.basename(CURRENTS))
        rc, out = self.run(*line)
        check("moss has Currents", rc == 0, out)
        rc, out = self.cl("start", "moss", "--api", self.api, "--no-notify", *(["--no-autostart"] if WINDOWS else []))
        check("moss has a network", rc == 0, out)

    def run(self, *argv, text=None):
        return ran(argv, self.env, self.home, text)

    def cl(self, *argv, text=None):
        return self.run(self.exe, *argv, text=text)

    def letter(self, to, text="", quiet=False):
        word = "word" + uuid.uuid4().hex[:10]
        rc, out = self.cl("send", "--to", to, "-", text=word + text)
        if not quiet or rc:
            check("moss writes to %s" % to, rc == 0, out)
        return word

    def has(self, text, secs=60):
        start = time.time()
        got = until(lambda: text in self.cl("read", "--to-me", "--peek", "--latest", "50")[1], secs)
        if got:
            print("    moss has it after %.1f s" % (time.time() - start))
        return got


def reads(q):
    """What an agent does that is told of a letter but not shown it (Codex on Windows): it reads it with the tool that the line
    names, and then does what the letter asks."""
    said = pm.turns(q)
    last = max((i for i, (who, _) in enumerate(said) if who == "user"), default=None)
    m = last is not None and re.search(r"not shown here\. Read \w+ with the tool read of the MCP server \w+, batch (\w+)\s*$", said[last][1])
    if not m:
        return None
    answers = [text for who, text in said[last:] if who == "tool" and not pm.RUNS.match(text)]
    if not answers:
        return "read", {"batch": m[1]}
    call = pm.CALL.search(answers[0]) if len(answers) == 1 else None
    return (call[1], json.loads(call[2])) if call else None


def model(q):
    own = ap.model(q) or reads(q)
    if pm.tool_names(q):  # one without tools is for a title or the like
        wanted = pm.wanted(q)
        pending[0] = isinstance(own, tuple) or bool(not own and wanted and (pm.by_name(wanted, pm.tool_names(q)) or "input" in q))
    return own


def settled(w, person=True):
    """Waits until the turn is over. PERSON: a question of the program is answered with Enter; else it stands there. Returns the questions."""
    asked = []
    for _ in range(8):
        until(lambda: not pending[0], 12)
        w.still(3, 20)
        if not pending[0]:
            break
        asked.append(w.screen())
        print("    the program asks%s:" % ("" if person else ", and nobody is there"))
        shown("\n".join(asked[-1].splitlines()[-28:]))
        if not person:
            break
        if re.search(r"(?m)^\W*❯ No$", asked[-1]):  # Claude Code in auto mode: Yes stands below
            w.write(b"\x1b[B")
            time.sleep(0.5)
        w.write(b"\r")
        w.still(2, 10)
    w.still(4, 40)
    return asked


def told(since, who, pattern=""):
    """The newest text from WHO (user or tool) in what the model was sent after request number SINCE."""
    got = [t for a in list(Model.asked)[since:] for x, t in a["turns"] if x == who and re.search(pattern, t)]
    return got[-1] if got else ""


def says(w, line, title, pattern=""):
    """A person types LINE. Returns what the tool answered (its newest answer with PATTERN: Antigravity runs a command after it)."""
    print("    a person types: " + line)
    since, start = len(Model.asked), time.time()
    w.type(line)
    asked = settled(w)
    got = told(since, "tool", pattern) or told(since, "tool")
    print("    %s: %d question%s, %.1f s; the agent read:" % (title, len(asked), "" if len(asked) == 1 else "s", time.time() - start))
    shown(got or "(no answer of a tool)")
    return got


def comes(word, since, secs, title):
    """Whether the letter WORD reaches the agent; writes down when, and in which words."""
    start = time.time()
    got = until(lambda: next((a for a in list(Model.asked)[since:] if word in a["text"]), None), secs)
    print("    %s: %s" % (title, "after %.1f s; the agent read:" % (time.time() - start) if got else "not within %d s" % secs))
    if got:
        shown(next((t for _, t in reversed(got["turns"]) if word in t), got["text"][-3000:]))
    return bool(got)


def quiet(w):
    """Waits until the session is idle, whatever it still does by itself."""
    settled(w)
    since = -1
    while since != len(Model.asked):
        since = len(Model.asked)
        time.sleep(6)


def several_lines(moss):
    """A letter of several lines, given with - on stdin, with the lines of the README."""
    step("A letter of several lines, with -")
    env = dict(os.environ, PATH=os.path.dirname(CURRENTS) + os.pathsep + os.environ["PATH"])
    for sh in ("powershell", "pwsh") if WINDOWS else ("sh",):
        word = uuid.uuid4().hex[:10]
        lines = ["first " + word, "", "Gr\u00fc\u00dfe from the \"far\" coast", "last " + word]
        if WINDOWS:
            text = "$OutputEncoding = [Text.UTF8Encoding]::new()\n@'\n%s\n'@ | currents send --to moss -\n" % "\n".join(lines)
        else:
            text = "currents send --to moss - <<'END'\n%s\nEND\n" % "\n".join(lines)
        script = os.path.join(tempfile.mkdtemp(), "letter." + ("ps1" if WINDOWS else "sh"))
        with open(script, "w", encoding="utf-8-sig" if WINDOWS else "utf-8") as f:  # without the mark PowerShell 5 reads another code
            f.write(text)
        rc, out = ran([sh, *(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"] if WINDOWS else []), script], env, HOME)
        shown(out)
        moss.has("first " + word)
        got = moss.cl("read", "--to-me", "--peek", "--latest", "5")[1]
        shown(got[max(0, got.find("first " + word) - 200):][:600])
        start = got.find("> first " + word)
        at = [got.find("> " + line, max(start, 0)) for line in lines if line]
        check("%s: every line arrives as it was written" % sh, rc == 0 and -1 not in at and at == sorted(at), got)


def shell(moss):
    step("No agent program: what a person or an agent types")
    typed(CURRENTS, "help")
    typed(CURRENTS, "read")
    word = "out" + uuid.uuid4().hex[:10]
    rc, out = typed(CURRENTS, "send", "--to", "moss", word)
    check("a letter goes out", rc == 0 and moss.has(word), out)
    several_lines(moss)
    step("A letter in, while `currents watch --mine --until` waits")
    start = time.time()
    p = subprocess.Popen([CURRENTS, "watch", "--mine", "--until"], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, cwd=HOME)
    time.sleep(4)
    word, start = moss.letter("biscuit"), time.time()
    try:
        out = p.communicate(timeout=90)[0].decode("utf-8", "replace")
    except subprocess.TimeoutExpired:
        p.kill()
        out = p.communicate()[0].decode("utf-8", "replace")
    print("    it ended after %.1f s and said:" % (time.time() - start))
    shown(out)
    check("watch brings the letter", word in out, out)
    rc, out = typed(CURRENTS, "read")
    m = re.search(r"\b([a-z2-7]{8}) \S+ untrusted mail from moss ", out)
    if check("read shows an ID to answer", m, out):
        rc, out = typed(CURRENTS, "reply", m[1], "agreed")
        check("the answer goes out", rc == 0 and moss.has("agreed"), out)


def program(key, p, moss, called):
    """CALLED: the name that setup gave a program whose sessions share one."""
    step("%s is opened, and the agent asked who it is" % p.title)
    start = time.time()
    w = p.window()
    print("    it stands ready after %.1f s, the time to look at it included, and shows:" % (time.time() - start))
    shown(w.screen())
    print("    its tools of ours: " + ", ".join(sorted({t for a in Model.asked for t in a["tools"] if "currents" in t})))
    got = says(w, "CALL whoami {}", "whoami", "You are ") if key != "pi" else ""
    m = re.search(r"You are (\S+) in Currents", got)
    name = m[1] if m else called if key == "pi" else ""
    print("    our tools in the session: " + ", ".join(sorted({t for a in Model.asked for t in a["tools"] if "currents" in t})))
    if not check("%s: the agent has the tools and a name" % p.title, name, w.screen()):
        return
    if key != "pi":
        says(w, "CALL read {}", "its mail")

    step("First letter out")
    word = "out" + uuid.uuid4().hex[:10]
    says(w, 'CALL send {"to": "moss", "text": "%s"}' % word, "send")
    check("%s: the letter is at moss's" % p.title, moss.has(word), w.screen())
    quiet(w)

    step("First letter in, the session idle")
    since = len(Model.asked)
    word = moss.letter(name)
    woken = comes(word, since, 90 if p.wakes else 30, "nothing typed")
    check("%s: %s" % (p.title, "the letter wakes it" if p.wakes else "nothing wakes it, as documented"), woken == p.wakes, w.screen())
    if not woken:
        print("    a person types: hello")
        w.type("hello")
        check("%s: it comes with the next prompt" % p.title, comes(word, since, 60, "with the next prompt"), w.screen())
    quiet(w)

    step("A letter that wants an answer, and nobody at the keyboard")
    since, back = len(Model.asked), "back" + uuid.uuid4().hex[:10]
    word = moss.letter(name, '\nCALL send {"to": "moss", "text": "%s"}' % back)
    if not p.wakes:
        w.type("hello again")
    comes(word, since, 90, "the letter")
    alone = moss.has(back, 45)
    print("    moss has an answer: %s" % ("yes" if alone else "no"))
    if not alone:
        asked = settled(w, person=False)
        print("    the program shows:")
        shown(w.screen() if not asked else "(as above)")
        settled(w)
        print("    after Enter, moss has it: %s" % bool(moss.has(back, 45)))
    quiet(w)

    step("Waking off")
    typed(CURRENTS, "notify", "status")
    for words in (("notify", "off"), ("notify", "off", "--all")):
        typed(CURRENTS, *words)
        since = len(Model.asked)
        word = moss.letter(name)
        still = comes(word, since, 40, "a letter after `currents %s`" % " ".join(words))
        if not p.wakes:
            w.type("anything")
            still = comes(word, since, 20, "with the next prompt")
        quiet(w)
        if not still:
            break
        print("    `currents %s` in a terminal didn't turn it off for %s" % (" ".join(words), name))
    check("%s: it is off now" % p.title, not still)
    step("Waking on again")
    rc, _ = typed(CURRENTS, "notify", "on", HARNESS[key])
    status = typed(CURRENTS, "notify", "status")[1]
    line = re.search(r"to do: currents (.+)", status)
    if rc and line:  # as somebody does who looks further
        typed(CURRENTS, *line[1].split())
    for again in ("in the window that was open", "in a new window"):
        since = len(Model.asked)
        word = moss.letter(name)
        if not p.wakes:
            w.type("anything")
        on = comes(word, since, 60, again)
        quiet(w)
        if on:
            break
        w.end()
        time.sleep(3)
        w = p.window()
        got = says(w, "CALL whoami {}", "whoami", "You are ") if key != "pi" else ""
        m = re.search(r"You are (\S+) in Currents", got)
        name = m[1] if m else name
        quiet(w)
    check("%s: it is on again" % p.title, on, w.screen())

    step("A newer version is installed while the session is open")
    typed(CURRENTS, "update", "--check")
    if WINDOWS:
        typed("powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", os.path.join(REPO, "install.ps1"), "-From", ap.DIST, name="the installer")
    else:
        typed("bash", os.path.join(ap.DIST, "install.sh"), "--from", ap.DIST, name="the installer")
    typed(CURRENTS, "restart")
    since = len(Model.asked)
    word = moss.letter(name)
    came = p.wakes and comes(word, since, 120, "the same session")
    for _ in range(0 if p.wakes else 4):  # after a restart on Windows it can take half a minute to get here
        w.type("anything")
        came = comes(word, since, 20, "the same session, with a prompt")
        if came:
            break
        quiet(w)
    check("%s: a letter still comes" % p.title, came, w.screen())
    quiet(w)
    word = "after" + uuid.uuid4().hex[:10]
    says(w, 'CALL send {"to": "moss", "text": "%s"}' % word, "send")
    check("%s: and one goes out" % p.title, moss.has(word), w.screen())


def out_again(p, before):
    step("Taken out")
    for w in ap.windows:
        w.end()
    time.sleep(3)
    after = {f: load(f) for f in before}
    rc, out = typed(CURRENTS, "setup", "--remove")
    check("setup --remove", rc == 0, out)
    for f, was in before.items():
        now = load(f)
        check("%s is as it was, or the program itself had changed it" % os.path.relpath(f, HOME), now == was or (b"currents" not in (now or b"") and after[f] != was), now)
    left = [os.path.relpath(os.path.join(d, n), HOME) for top in (".claude", ".codex", ".config", ".gemini", ".pi", ".agents") for d, _, ns in os.walk(home(top))
            for n in ns if "currents" in n.lower() or "currents" in os.path.basename(d).lower()]
    print("    files with our name that stay in the programs' folders: " + (", ".join(left) or "none"))
    typed(CURRENTS, "check")
    typed(CURRENTS, "read")


def main():
    if os.environ.get("GITHUB_ACTIONS") != "true" or os.path.exists(home(".currents")):
        sys.exit("only for a throwaway machine such as GitHub's runners: it uses the real home folder")
    ap.DIST, key = os.path.abspath(sys.argv[1]), sys.argv[2]
    p = None if key == "shell" else next(c for c in ap.PROGRAMS if c.command == key.rstrip("1"))()
    before = {}
    if p:
        p.enter = [] if key != "pi" else p.enter
        os.makedirs(p.folder, exist_ok=True)
        p.before(ap.serve(log=os.environ.get("MODEL_LOG")))
        Model.answer = staticmethod(model)
        print("%s %s on %s" % (p.title, ap.run(p.command, "--version")[1].strip().splitlines()[-1:], sys.platform))
        before = {f: load(f) for f in p.files}
    moss = Moss(ap.DIST)
    try:
        step("moss invites biscuit")
        rc, out = moss.cl("invite", "--name", "biscuit")
        shown(re.sub(r"im1[A-Za-z0-9]{20,}", "im1...", out))
        invite = re.search(r"im1[A-Za-z0-9]{20,}", out)[0]
        step("The joining line")
        start = time.time()
        if WINDOWS:
            typed("powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", os.path.join(REPO, "install.ps1"), "-From", ap.DIST, name="the installer")
            rc, out = typed(CURRENTS, "join", invite, name="currents join 'im1...'")
        else:
            rc, out = typed("bash", os.path.join(ap.DIST, "join.sh"), invite, "--from", ap.DIST, name="the joining line")
        print("    all of it: %.1f s" % (time.time() - start))
        if not check("joined", rc == 0 and "biscuit" in out, out):
            return
        step("What helps a person who looks around")
        typed(CURRENTS, "check")
        called = re.search(r"\bas (\S+?);", typed(CURRENTS, "setup")[1])
        try:
            program(key, p, moss, called[1] if called else "") if p else shell(moss)
        except Exception as e:  # noqa: BLE001 - the rest of the way is walked all the same
            check("the walk goes on to its end", False, repr(e))
            for w in ap.windows:
                shown(w.screen())
        out_again(p, before)
    finally:
        print("\n--- notify.log:")
        shown((load(home(".currents", "notify.log")) or b"").decode("utf-8", "replace")[-4000:])
        print("\n%s" % ("%d checks failed: %s" % (len(ap.failed), "; ".join(ap.failed)) if ap.failed else "all passed"))
        sys.stdout.flush()
        os._exit(1 if ap.failed or sys.exc_info()[0] else 0)


if __name__ == "__main__":
    main()

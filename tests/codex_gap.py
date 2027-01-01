#!/usr/bin/env python3
"""A letter comes in the very moment in which the user sends Codex a line, brought about on purpose. Our waiter has just heard that the thread is
idle; but by then a turn of the user's runs. Up to v0.5.29 the letter went into that one, and Codex handed the command that runs there back before
it had ended. Now the letter goes by Codex's own queue, which starts only an idle thread, and a turn that runs gets our line.

  python3 tests/codex_gap.py DIST
  python3 tests/codex_gap.py DIST --servers    with Codex's own updates on: one window after the other for some minutes, with a letter to each, and before
                                               each one which background servers of Codex run. It says when a window is refused, and by which server.

Only for a throwaway machine, like tests/codex_wakes.py, whose windows and stand-in for the model it uses (not on Windows, where letters go another
way). By chance it was seen in 1 of 32 Linux jobs, so this uses a client in which one line is changed: while the file FORCE is there, a thread in which
a turn runs is first taken for idle. What the client asks or hears after that is true, so a mend can be shown here.

Then Codex's background server is killed while a letter stands in its queue (STOP: the changed client waits there until that is done).

The letter has to come, and once; each command has to run to its end undisturbed. Before that, a letter to a window in which nothing runs: it goes by
the queue, which the changed client notes in QUEUED, and the open window has to show it.
"""
import hashlib
import os
import shutil
import signal
import sys
import tempfile
import time
import uuid

import codex_wakes as w

TURNS = 3   # with the gap, and as many without
FORCE = "/tmp/currents-codex-gap"
QUEUED = "/tmp/currents-codex-queued"
STOP = "/tmp/currents-codex-stop"
BY_QUEUE = '            self.call("thread/queue/start", {'   # in CodexThread.say_if_idle
IDLE = '        if thread.status != "active":\n            told.update('   # in codex_give


def changed(dist):
    """A copy of DIST whose client has the changed line, with its sums."""
    to = os.path.join(tempfile.mkdtemp(prefix="codex-gap-"), "dist")
    shutil.copytree(dist, to)
    path = os.path.join(to, "currents.py")
    with open(path, encoding="utf-8") as f:
        text = f.read()
    if text.count(IDLE) != 1:
        raise SystemExit("codex_give looks different now: this play has to be adapted (IDLE)")
    if text.count(BY_QUEUE) != 1:
        raise SystemExit("say_if_idle looks different now: this play has to be adapted (BY_QUEUE)")
    text = text.replace(BY_QUEUE, """            with open("%s", "a", encoding="utf-8") as noted:
                noted.write(text)
            if os.path.exists("%s"):
                os.rename("%s", "%s.now")
                while os.path.exists("%s.now"):
                    time.sleep(0.1)
""" % (QUEUED, STOP, STOP, STOP, STOP) + BY_QUEUE)
    with open(path, "w", encoding="utf-8") as f:
        f.write(text.replace(IDLE, IDLE.replace('!= "active":', '!= "active" or os.path.exists("%s"):' % FORCE)))
    names = sorted(n for n in os.listdir(to) if n != "SHA256SUMS")
    with open(os.path.join(to, "SHA256SUMS"), "w") as f:
        for n in names:
            with open(os.path.join(to, n), "rb") as g:
                f.write("%s  %s\n" % (hashlib.sha256(g.read()).hexdigest(), n))
    return to


def window():
    """A window without Codex's sandbox, as in codex_wakes.in_a_turn, its thread and its name, once the first letter has come and its turn is over."""
    path = os.path.join(w.CODEX, "config.toml")
    with open(path) as f:
        had = f.read()
    with open(path, "w") as f:
        f.write('sandbox_mode = "danger-full-access"\n' + had)
    try:
        one = w.Window(os.path.join(w.HOME, "work-one"))
        heard = one.say("CALL whoami {}")
    finally:
        with open(path, "w") as f:
            f.write(had)
    name = heard and w.re.findall(r"You are (\S+) in Currents", heard["text"])
    if not w.check("a window to run a command in", name, one.shown()[-900:]):
        return None
    thread = heard["thread"]
    if not w.check("the letter that says how mail works has come first",
                   w.until(lambda: any(a["thread"] == thread and w.WELCOME in a["text"] for a in list(w.asked)), 60), one.shown()[-900:]):
        return None
    time.sleep(3)
    return one, thread, name[-1]


def shown(one, thread, name):
    """A letter to a window in which nothing runs: by the queue, and the open window shows it, with nothing typed."""
    word, n = "letter" + uuid.uuid4().hex[:12], len(w.asked)
    before = len(one.shown())
    rc, out = w.run(w.CURRENTS, "--as", "alice.writer", "send", "--to", name, word)
    w.check("nothing runs: a letter is sent", rc == 0, out)
    w.check("nothing runs: the letter starts a turn", w.until(lambda: any(a["thread"] == thread and word in a["text"] for a in list(w.asked)[n:]), 60),
            one.shown()[-900:])
    noted = ""
    if os.path.exists(QUEUED):
        with open(QUEUED, encoding="utf-8") as f:
            noted = f.read()
    w.check("nothing runs: it went by Codex's queue", word in noted, noted[-300:])
    w.check("nothing runs: the open window shows it", w.until(lambda: word in one.shown(), 20), one.shown()[-900:])
    time.sleep(3)
    print("--- what the window has shown since then:\n%s\n---" % one.shown()[before:][-2500:], flush=True)


def server_dies(one, thread, name, stopped):
    """Codex's background server is killed after a letter has gone into its queue. It starts that at once, unless somebody has STOPPED the last turn: then
    the letter stands there."""
    what = "the server dies with a letter in its queue" if stopped else "the server dies"
    if stopped:
        n = len(w.asked)
        one.write(b'CALL shell {"cmd": "sleep 100", "yield_time_ms": 25000}')
        time.sleep(0.5)
        one.write(b"\r")
        w.until(lambda: len(w.asked) > n, 30)
        time.sleep(3)
        one.write(b"\x1b")
        time.sleep(3)
    word, n = "letter" + uuid.uuid4().hex[:12], len(w.asked)
    open(STOP, "w").close()
    rc, out = w.run(w.CURRENTS, "--as", "alice.writer", "send", "--to", name, word)
    w.check(what + ": a letter is sent", rc == 0, out)
    if not w.check(what + ": the letter goes into its queue", w.until(lambda: os.path.exists(STOP + ".now"), 150), one.shown()[-900:]):
        return
    time.sleep(2)
    early = any(word in a["text"] for a in list(w.asked)[n:])
    w.check(what + ": the letter %s started by then" % ("isn't" if stopped else "is"), early != stopped)
    for pid, (age, exe, version, words, above) in servers().items():
        print("killed: %s, %s | %s | %s" % (pid, version, words, above), flush=True)
        os.kill(pid, signal.SIGKILL)
    os.unlink(STOP + ".now")
    time.sleep(2)
    print("started again: %r" % (w.run("codex", "app-server", "daemon", "start"),), flush=True)
    mine = lambda: [a["text"] for a in list(w.asked)[n:] if a["thread"] == thread and word in a["text"]]
    w.check(what + ": the letter comes", w.until(mine, 90), one.shown()[-900:])
    time.sleep(40)   # longer than Codex's own look into its queue, and than the waiter's next tries
    last = (mine() or [""])[-1]
    w.check(what + ": and once", last.count("> " + word) == 1 and "may be a repeat" not in last, last[-1500:])
    print("the window after it, %s the letter:\n%s\n---" % ("with" if word in one.shown() else "without", one.shown()[-1500:]), flush=True)
    with open(os.path.join(w.HOME, ".currents", "notify.log"), encoding="utf-8") as f:
        print("notify.log: " + f.read()[-1500:], flush=True)


def turn(one, thread, name, gap):
    """A letter while a command runs, with the GAP or without. Whether Codex handed the command back."""
    end, word, n = "end-" + uuid.uuid4().hex[:12], "letter" + uuid.uuid4().hex[:12], len(w.asked)
    what = "with the gap" if gap else "without it"
    one.write(('CALL shell {"cmd": "sleep 12; echo %s", "yield_time_ms": 25000}' % end.replace("-", "''-")).encode())
    time.sleep(0.5)
    one.write(b"\r")
    w.until(lambda: len(w.asked) > n, 30)
    time.sleep(3)
    try:
        if gap:
            open(FORCE, "w").close()
        rc, out = w.run(w.CURRENTS, "--as", "alice.writer", "send", "--to", name, word)
        w.check(what + ": a letter is sent", rc == 0, out)
        mine = lambda: [a["text"] for a in list(w.asked)[n:] if a["thread"] == thread]
        ended = w.until(lambda: next((t for t in mine() if end in t), None), 60)
    finally:
        if gap:
            os.unlink(FORCE)
    w.check(what + ": the command runs to its end", ended, one.shown()[-900:])
    w.check(what + ": the letter comes", w.until(lambda: any(word in t for t in mine()), 60), one.shown()[-900:])
    time.sleep(10)
    last = (mine() or [""])[-1]
    w.check(what + ": and once", last.count("> " + word) == 1, last[-900:])
    return any("Script running with cell ID" in t.rsplit("CALL shell", 1)[-1] for t in mine())


def play(dist):
    model = w.ThreadingHTTPServer(("127.0.0.1", 0), w.Model)
    w.threading.Thread(target=model.serve_forever, daemon=True).start()
    places = [os.path.join(w.HOME, "work-one"), os.path.join(w.HOME, "work-two")]
    if not w.set_up(changed(dist), places, model.server_port):
        return
    first = w.Window(places[1])   # starts Codex's background server
    if not w.check("the first window has the mail tools", first.say("CALL whoami {}"), first.shown()[-900:]):
        return
    rc, out = w.run(w.CURRENTS, "name", "writer")
    w.check("a name to write from", rc == 0, out)
    got = window()
    if not got:
        return
    shown(*got)
    got[0].end()
    if sys.platform.startswith("linux"):
        for stopped in (False, True):
            got = window()
            if not got:
                return
            server_dies(*got, stopped)
            got[0].end()
    back = {True: 0, False: 0}
    for i in range(2 * TURNS):
        gap, got = i % 2 == 0, window()
        if not got:
            return
        back[gap] += turn(*got, gap)
        got[0].end()
        time.sleep(1)
    print("handed back: %d of %d with the gap, %d of %d without it" % (back[True], TURNS, back[False], TURNS), flush=True)
    w.check("without the gap no command is handed back", back[False] == 0, back)
    w.check("with the gap no command is handed back either", back[True] == 0, back)


def servers():
    """Codex's background servers in this home, with Linux: {number: (seconds since its start, its program, its version, its words, who is above it)}."""
    found = {}
    for pid in filter(str.isdigit, os.listdir("/proc")):
        try:
            with open("/proc/%s/environ" % pid, "rb") as f:
                env = f.read().split(b"\0")
            with open("/proc/%s/cmdline" % pid, "rb") as f:
                words = f.read().decode("utf-8", "replace").split("\0")[:-1]
            exe = os.readlink("/proc/%s/exe" % pid)
            if ("HOME=" + w.HOME).encode() not in env or "codex" not in os.path.basename(exe) or "app-server" not in words:
                continue
            with open("/proc/%s/stat" % pid) as f:
                stat = f.read().rpartition(")")[2].split()
            with open("/proc/uptime") as f:
                age = float(f.read().split()[0]) - int(stat[19]) / os.sysconf("SC_CLK_TCK")
            with open("/proc/%s/cmdline" % stat[1], "rb") as f:
                above = f.read().decode("utf-8", "replace").replace("\0", " ")[:120]
            ours = sorted(e.decode("utf-8", "replace").partition("=")[0] for e in env if e.startswith((b"CURRENTS", b"CODEX")))
        except OSError:
            continue   # it has just ended
        version = w.run("/proc/%s/exe" % pid, "--version")[1].strip()
        found[int(pid)] = (age, exe, version, " ".join(words[1:])[:300], "%s %s; of its environment: %s" % (stat[1], above, " ".join(ours)))
    return found


def look_at_servers(dist):
    model = w.ThreadingHTTPServer(("127.0.0.1", 0), w.Model)
    w.threading.Thread(target=model.serve_forever, daemon=True).start()
    places, start = [os.path.join(w.HOME, "work-one"), os.path.join(w.HOME, "work-two")], time.time()
    if not w.set_up(dist, places, model.server_port, updates=True):
        return
    rc, out = w.run(w.CURRENTS, "name", "writer")
    w.check("a name to write from", rc == 0, out)
    kept = w.Window(places[1])   # open all the time: does it still get its letters when the server under it has become another one?
    heard = kept.say("CALL whoami {}")
    of_kept = heard and w.re.findall(r"You are (\S+) in Currents", heard["text"])
    if not w.check("the window that stays open has a name", of_kept, kept.shown()[-900:]):
        return

    def to_kept(when):
        word = "letter" + uuid.uuid4().hex[:12]
        w.run(w.CURRENTS, "--as", "alice.writer", "send", "--to", of_kept[-1], word)
        woken = w.until(lambda: any(a["thread"] == heard["thread"] and word in a["text"] for a in list(w.asked)), 90)
        print("THE OPEN WINDOW %s: %s, %s\n%s\n---" % (when, "woken" if woken else "NOT woken", "shown" if w.until(lambda: word in kept.shown(), 10) else "NOT shown",
                                                      kept.shown()[-1500:]), flush=True)
    to_kept("at the start")
    for i in range(10):
        for pid, (age, *what) in servers().items() or [("none", (0, ""))]:
            print("SERVER before window %d, at %.0f s: %s, for %.0f s: %s" % (i + 1, time.time() - start, pid, age, " | ".join(what)), flush=True)
        one = w.Window(places[0])
        w.until(lambda: "Background server" in one.shown() or "for shortcuts" in one.shown(), 30)
        time.sleep(5)
        refused = lambda: "incompatible feature settings" in one.shown()
        its = None if refused() else one.say("CALL whoami {}")
        if refused():
            print("REFUSED: window %d, at %.0f s: %s" % (i + 1, time.time() - start, one.shown()[-900:]), flush=True)
            to_kept("after the server became another one")
            return
        name = its and w.re.findall(r"You are (\S+) in Currents", its["text"])
        if not w.check("window %d has a name" % (i + 1), name, one.shown()[-900:]):
            return
        word = "letter" + uuid.uuid4().hex[:12]
        w.run(w.CURRENTS, "--as", "alice.writer", "send", "--to", name[-1], word)
        w.check("window %d is woken" % (i + 1), w.until(lambda: any(a["thread"] == its["thread"] and word in a["text"] for a in list(w.asked)), 60), one.shown()[-900:])
        one.end()
    to_kept("after all")
    print("NEVER REFUSED: 10 windows in %.0f s" % (time.time() - start), flush=True)


def main():
    if os.environ.get("GITHUB_ACTIONS") != "true" or w.WINDOWS:
        sys.exit("only for a throwaway machine such as GitHub's runners, with Linux or macOS")
    if os.path.exists(os.path.join(w.CODEX, "config.toml")) or os.path.exists(os.path.join(w.HOME, ".currents")):
        sys.exit("there is a Codex or Currents folder here already: this needs a machine of its own")
    print(w.run("codex", "--version")[1].strip(), flush=True)
    try:
        (look_at_servers if "--servers" in sys.argv[2:] else play)(os.path.abspath(sys.argv[1]))
    finally:
        if w.failed or sys.exc_info()[0]:
            w.details()
        for one in w.windows:
            one.end()
    print("%d checks failed" % len(w.failed) if w.failed else "all passed")
    sys.exit(1 if w.failed else 0)


if __name__ == "__main__":
    main()

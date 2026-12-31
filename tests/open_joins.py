#!/usr/bin/env python3
"""An invite into a current is used, and that computer goes off before the add. Whom does the add let in later?

  python3 tests/open_joins.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR] [--half 1|2]

moss makes the private currents plan and yard and invites fig into plan. fig's computer den uses the invite and is off before moss's
computer has heard of its agent, so the add waits. On a busy computer den can be off too late for that: then the premise is not met, and the
story is played anew. Seven stories, each on a network of its own:
  fetch      moss puts den out and invites another computer, inn, as fig, into no current: that one gets nothing of plan.
  two        inn has an agent named fig, too, and then den comes back: an add would let in both, so there is none, and moss is told.
  back       moss puts den out and lets it in again with the same key, into no current: it gets nothing of plan.
  back-off   the same, and moss's node is off while its trust file is changed.
  both       den uses a second invite, into yard, before the add to plan: it gets into both.
  between    den is put out before it uses an invite into yard: it gets into yard alone.
  old        as fetch, but moss's node is of an older release (OLD_BIN, OLD_CLIENT) until den is put out. Only where those are given.
"""
import datetime
import json
import os
import re
import signal
import socket
import subprocess
import threading
import time

from two_nodes import check, client_env, free_port, open_again, report, run_client, suite_args, wait_for

TRIES = 3  # so often a story is played whose premise isn't met; after that it is red
SECRET = {"plan": "a secret of the plan", "yard": "a secret of the yard"}


class TooLate(Exception):
    """moss's computer heard of den's agent before den was off, so there is no add that waits."""


def excused(made, added, knows, figs):
    """Whether fig in plan before the premise was looked at only shows that den was off too late."""
    return bool(made and added and made < added and knows and figs == 1)


def play(a, work, story, last):
    os.makedirs(work)
    ports = {h: (free_port(), free_port(socket.SOCK_DGRAM)) for h in ("moss", "den", "inn")}
    use = dict(bin=a.bin, currents=a.currents)
    if story == "old":
        use.update(bin=os.environ["OLD_BIN"], currents=os.environ["OLD_CLIENT"])
    say = lambda what, ok, more="": check("%s: %s" % (story, what), ok, more)  # noqa: E731

    def env(h):
        return client_env(os.path.join(work, h, "client"), ports[h][0], CLAUDE_CONFIG_DIR=os.path.join(work, h, "claude"),
                          CODEX_HOME=os.path.join(work, h, "codex"), PYTHONUTF8="1")

    def cl(h, *args):
        return run_client(use["currents"], env(h), "--as", "moss" if h == "moss" else "fig", *args, timeout=150)

    def must(h, *args):
        rc, out = cl(h, *args)
        say("%s: %s" % (h, " ".join(args)[:60]), rc == 0, out[-300:])
        return out

    def file(h, name):
        return os.path.join(work, h, "client", "node", name)

    def trust(h):
        with open_again(file(h, "members.json")) as f:
            return json.load(f)

    def edit(h, change):
        t = trust(h)
        change(t)
        t["seq"] += 1
        path = file(h, "members.json")
        with open(os.open(path + ".new", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as f:
            json.dump(t, f)
        os.replace(path + ".new", path)
        time.sleep(4)

    mine, dead = {}, set()  # nodes started here, by computer; and the numbers of those that were stopped

    def off(h):
        # Killed, not asked: a computer that is switched off says no goodbye.
        if h in mine:
            p = mine.pop(h)
            p.kill()
            p.wait()
            dead.add(p.pid)
            return True
        try:
            with open(file(h, "node.pid")) as f:
                pid = int(f.read())
            if pid in dead:
                return False
            os.kill(pid, getattr(signal, "SIGKILL", signal.SIGTERM))
        except (OSError, ValueError):
            return False
        dead.add(pid)
        return True

    def on(h):
        with open(os.path.join(work, h + ".log"), "a") as f:
            mine[h] = subprocess.Popen([use["bin"], "run", file(h, "config.json")], env=env(h), stdout=f, stderr=f, stdin=subprocess.DEVNULL)
        say("%s's node runs again" % h, wait_for(lambda: cl(h, "whoami")[0] == 0, timeout=60, every=1)[0])

    def begin(h, *words):
        return run_client(use["currents"], env(h), *words, "--no-notify", "--bin", use["bin"], "--api", "127.0.0.1:%d" % ports[h][0],
                          "--listen", "127.0.0.1:%d" % ports[h][1], timeout=150)

    def invite(name, *more):
        return next((w for w in must("moss", "invite", "--name", name, *more).split() if w.startswith("im1")), "none")

    def join(h, word):
        rc, out = begin(h, "join", word)
        say("%s joins" % h, rc == 0, out[-400:])

    def used(word):
        # den uses the invite and is off as soon as moss's trust file has it.
        t = threading.Thread(target=begin, args=("den", "join", word))
        t.start()
        there, _ = wait_for(lambda: any("fig" in n["names"] for n in trust("moss")["nodes"]), timeout=90, every=.01)
        ran = off("den")
        ends = [time.time()] if ran else []
        say("den is off as soon as its invite is used", ran and there)
        t.join()
        if off("den"):  # what den's own command began after that
            ends.append(time.time())
        time.sleep(5)
        # An add is right as soon as moss's computer has heard of fig's agent, and it can do that only from den while den runs. (The add itself can
        # come up to 2 s later, when den is off.) So the premise isn't met only where moss knows that agent, den had certified it before the
        # add, and den's is the only fig there. An add of the name alone is red, and so is whoever is in plan after this.
        inside, figs = members("plan"), [n for n in trust("moss")["nodes"] if "fig" in n["names"]]
        made, added = logged("den", "certified fig ed25519:"), logged("moss", "added fig to moss/plan")
        knows = bool(re.search(r"^fig +agent:fig\b", cl("moss", "who")[1], re.M))
        clock = lambda t: datetime.datetime.fromtimestamp(t).strftime("%H:%M:%S.%f")[:-3] if t else "never"  # noqa: E731
        more = "%s; den certified fig %s, den off %s, moss added fig %s, moss knows the agent: %s" % (
            inside, clock(made), " and ".join(map(clock, ends)) or "never", clock(added), knows)
        if "fig" in inside and excused(made, added, knows, len(figs)):
            print("%s: premise not met, moss's computer heard of fig's agent before den was off: %s" % (story, more), flush=True)
            if not last:
                raise TooLate
        say("the add waits", "fig" not in inside, more)

    def logged(h, what):
        # When the node of H first wrote WHAT into its log, or None.
        with open(file(h, "node.log"), encoding="utf-8", errors="replace") as f:
            line = next((x for x in f if what in x), "")
        at = re.search(r"\d{4}-\d\d-\d\dT[\d:]+\.\d{6}", line)
        return at and datetime.datetime.fromisoformat(at.group(0) + "+00:00").timestamp()

    def members(current):
        rc, out = cl("moss", "current", "info", "moss/" + current, "--json")
        return (json.loads(out).get("members") or []) if rc == 0 else out

    def reads(h, current):
        return SECRET[current] in cl(h, "current", "read", "moss/" + current, "--latest", "50")[1]

    def reached(h):
        text = "hello %s" % h
        wait_for(lambda: cl("moss", "send", "--to", "fig", text)[0] == 0, timeout=60, every=1)
        say("moss reaches fig at %s" % h, wait_for(lambda: text in cl(h, "read", "--peek", "--latest", "50")[1], timeout=90, every=1)[0])

    def outside(*hosts):
        time.sleep(15)  # moss's node looks every 2 s, and what was added by mistake comes with a sync
        say("fig is not in plan", "fig" not in members("plan"), members("plan"))
        for h in hosts:
            say("%s reads nothing of it" % h, not reads(h, "plan"))

    def told():
        return "currents current add moss/plan @fig" in cl("moss", "read", "--peek", "--thread", "joined")[1]

    def takes_out(t):
        gone = {n["key"] for n in t["nodes"] if "fig" in n["names"]}
        t["nodes"] = [n for n in t["nodes"] if n["key"] not in gone]
        t["scoped"] = [n for n in t.get("scoped") or [] if n["key"] not in gone]

    def also_fig(t):
        next(n for n in t["nodes"] if "pear" in n["names"])["names"].append("fig")

    try:
        rc, out = begin("moss", "start", "moss", "--no-relay")
        say("moss's computer is set up", rc == 0, out[-300:])
        for c, secret in SECRET.items():
            must("moss", "current", "new", c)
            must("moss", "current", "send", "moss/" + c, secret)
        if story == "two":
            join("inn", invite("pear"))
        first, second = invite("fig", "--current", "moss/plan"), invite("fig", "--current", "moss/yard") if story == "both" else ""
        used(first)
        if story in ("fetch", "old"):
            must("moss", "remove", "fig")
            if story == "old":
                say("moss's old node is off", off("moss"))
                use.update(bin=a.bin, currents=a.currents)
                on("moss")
            join("inn", invite("fig"))
            reached("inn")
            outside("inn")
        elif story == "two":
            edit("moss", also_fig)
            edit("inn", also_fig)
            must("inn", "whoami")
            say("moss's computer knows the fig at inn", wait_for(lambda: "fig" in cl("moss", "who")[1], timeout=60)[0])
            on("den")
            join("den", first)  # it may have been off before its own half was done
            say("moss is told, with what helps", wait_for(told, timeout=90, every=1)[0])
            outside("den", "inn")
        elif story in ("back", "back-off"):
            if story == "back":
                must("moss", "remove", "fig")
            else:
                say("moss's node is off", off("moss"))
                edit("moss", takes_out)
                on("moss")
            join("den", invite("fig"))
            reached("den")
            outside("den")
        elif story == "both":
            join("den", second)
            for c in SECRET:
                say("den reads %s" % c, wait_for(lambda: reads("den", c), timeout=90, every=1)[0], members(c))
            say("moss is told nothing", not told())
        elif story == "between":
            must("moss", "remove", "fig")
            join("den", invite("fig", "--current", "moss/yard"))
            say("den reads yard", wait_for(lambda: reads("den", "yard"), timeout=90, every=1)[0], members("yard"))
            outside("den")
    finally:
        for h in ports:
            off(h)


def main():
    a, work = suite_args("currents", half=0)  # the two parts can run side by side
    stories = ("fetch,two,back,back-off,both,between", "fetch,two,both", "back,back-off,between")[a.half]
    if os.environ.get("OLD_BIN") and a.half != 2:
        stories += ",old"
    for s in os.environ.get("OPEN_JOINS", stories).split(","):
        for n in range(1, TRIES + 1):
            try:
                play(a, os.path.join(work, s if n == 1 else "%s-%d" % (s, n)), s, n == TRIES)
                break
            except TooLate:
                print("%s: all of it is played anew, %d of %d" % (s, n + 1, TRIES), flush=True)
    report(work)


if __name__ == "__main__":
    main()

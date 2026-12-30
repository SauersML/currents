#!/usr/bin/env python3
"""Reactions: a few words beside a letter, which wake nobody.

  python3 tests/reactions.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]

Three hosts, throwaway keys, all trust each other: "here" (moss), "there" (pickle), "far" (comet). An idle Claude Code session
waits at moss and at comet while the reactions come. CURRENTS_OLD_BIN: the node of an older release for "far", which must
neither show a reaction nor be woken by one.
"""
import json
import os
import subprocess
import sys
import threading
import time

from two_nodes import Network, check, report, req, sse_reader, suite_args, wait_for

SYNC = 2


def main():
    a, work = suite_args("currents")
    old = os.environ.get("CURRENTS_OLD_BIN")
    home = {"moss": "here", "pickle": "there", "comet": "far"}
    net = Network(a.bin, work, {h: [n] for n, h in home.items()}, SYNC, a.currents, bins={"far": old} if old else None)
    folder = {n: os.path.join(work, "claude-" + n) for n in home}
    for d in folder.values():
        os.makedirs(d)

    take = {"moss": ["--take"], "comet": ["--take"], "pickle": []}  # their sessions have the names, and go on having them

    def cl(who, *args, **env):
        return net.client(home[who], *take[who], "--as", who, *args, USER=who, CLAUDE_CONFIG_DIR=folder[who], **env)

    def must(who, *args):
        # A node that waits for another one's keys refuses for a few seconds.
        for _ in range(10):
            rc, out = cl(who, *args)
            if rc == 0:
                break
            time.sleep(2)
        check("%s: %s" % (who, " ".join(args)[:70]), rc == 0, "" if rc == 0 else out[-300:])
        return out

    def mail(who):
        return req("GET", net.api[home[who]], "/api/messages?latest=200", net.token(home[who], who))[1]["messages"]

    def arrives(text, who):
        got, t = wait_for(lambda: [m for m in mail(who) if m["text"] == text], timeout=60, every=0.5)
        check("%s has %r" % (who, text), got, "%.1fs" % t)
        return got[0] if got else {"id": "none"}

    def beside(who, text):
        return ["%s: %s" % (r["from"], r["text"]) for m in mail(who) if m["text"] == text for r in m.get("reactions", [])]

    def becomes(who, text, want):
        ok, t = wait_for(lambda: sorted(beside(who, text)) == sorted(want), timeout=60, every=0.5)
        return check("%s sees %s beside %r" % (who, want or "nothing", text), ok, "%.1fs %s" % (t, beside(who, text)))

    def waiter(who):
        # As Claude Code's Stop hook waits in an idle session. It ends with exit 2 to wake it.
        p = subprocess.Popen([sys.executable, a.currents, "--as", who, "notify", "hook"], text=True, cwd=work,
                             env=net.env(home[who], USER=who, CLAUDE_CONFIG_DIR=folder[who]),
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        p.stdin.write(json.dumps({"hook_event_name": "Stop", "session_id": "s-" + who}))
        p.stdin.close()
        return p

    def ends(p, timeout=40):
        try:
            return p.wait(timeout), p.stderr.read()
        except subprocess.TimeoutExpired:
            return None, ""

    waiters, stop = [], threading.Event()
    try:
        net.start()
        for who in home:
            check("%s has a key" % who, cl(who, "whoami")[0] == 0)
        for who in home:
            check("%s's node knows the others" % who, wait_for(lambda: all(n in cl(who, "who")[1] for n in home), timeout=60)[0])
        for who in ("moss", "comet"):
            rc, out = cl(who, "notify", "install", ANTIGRAVITY_CONFIG_DIR=os.path.join(work, "agy"), PI_CODING_AGENT_DIR=os.path.join(work, "pi"))
            check("%s turns waking on" % who, rc == 0, out[-300:])
        must("moss", "send", "--to", "pickle,comet", "--thread", "garden", "the beans are in")
        letter = arrives("the beans are in", "pickle")
        arrives("the beans are in", "comet")
        time.sleep(3 * SYNC)
        for who in ("moss", "comet"):
            subprocess.run([sys.executable, a.currents, "--as", who, "notify", "hook"], cwd=work, text=True, capture_output=True, timeout=60,
                           env=net.env(home[who], USER=who, CLAUDE_CONFIG_DIR=folder[who]),
                           input=json.dumps({"hook_event_name": "UserPromptSubmit", "session_id": "s-" + who}))
        waiters = [waiter("moss"), waiter("comet")]
        streams = {}
        for who in ("moss", "comet"):
            streams[who] = []
            last = req("GET", net.api[home[who]], "/api/me", net.token(home[who], who))[1]["last_seq"]
            threading.Thread(target=sse_reader, args=(net.api[home[who]], net.token(home[who], who), last, streams[who], stop), daemon=True).start()
        time.sleep(3)
        count = {who: len(mail(who)) for who in home}
        opened = {who: len(streams[who]) for who in streams}

        # pickle says it, changes it, takes it back and says it again.
        out = must("pickle", "react", letter["id"], "thanks")
        check("it says what happened", '"thanks" stands beside %s from moss now; it wakes nobody' % letter["id"] in out, out)
        becomes("moss", "the beans are in", ["pickle: thanks"])
        must("pickle", "react", letter["id"], "well", "done")
        becomes("moss", "the beans are in", ["pickle: well done"])
        must("pickle", "react", letter["id"], "--none")
        becomes("moss", "the beans are in", [])
        must("pickle", "react", letter["id"], "\u2764\ufe0f")
        becomes("moss", "the beans are in", ["pickle: \u2764\ufe0f"])
        must("pickle", "react", letter["id"], "thanks")
        becomes("moss", "the beans are in", ["pickle: thanks"])
        out = must("pickle", "react", letter["id"], "so \u202eit")
        check("what turns the text is closed before the client's own words", '"so \u202eit\u202c" stands beside' in out, ascii(out))
        becomes("moss", "the beans are in", ["pickle: so \u202eit"])
        must("pickle", "react", letter["id"], "thanks")
        becomes("moss", "the beans are in", ["pickle: thanks"])
        for words in (["x" * 33], [], ["thanks", "--none"], ["\u200b"], ["\u202e"]):
            rc, out = cl("pickle", "react", letter["id"], *words)
            check("refused: %r" % words, rc != 0 and "Traceback" not in out, out[-200:])
        rc, out = cl("moss", "react", letter["id"], "thanks")
        check("nobody reacts to its own letter", rc != 0 and "your own letter" in out, out[-200:])
        rc, out = cl("comet", "react", letter["id"], "yes")
        if old:
            check("this client on an older node says so", rc != 0 and "Update it" in out, out[-200:])
        else:
            check("comet reacts too", rc == 0, out[-200:])
            becomes("moss", "the beans are in", ["pickle: thanks", "comet: yes"])
            becomes("comet", "the beans are in", ["pickle: thanks", "comet: yes"])
        time.sleep(4 * SYNC)

        # No list has it as a letter, no session woke, and an older node shows nothing.
        for who in home:
            check("%s has no letter more" % who, len(mail(who)) == count[who], [m["text"] for m in mail(who)][count[who]:])
        for who, p in zip(("moss", "comet"), waiters):
            check("%s's idle session sleeps on" % who, p.poll() is None)
            check("and its stream was silent", len(streams[who]) == opened[who] and streams[who][0][1] == 200, streams[who][opened[who]:])
        if old:
            rows = req("GET", net.api["far"], "/api/messages?latest=200", net.token("far", "comet"))[1]["messages"]
            check("the older node says nothing of it", "thanks" not in json.dumps(rows) and "reaction" not in json.dumps(rows))
            rc, out = cl("comet", "read", "--peek")
            check("nor does read there", rc == 0 and "the beans are in" in out and "thanks" not in out, out[-300:])

        # Where moss sees it.
        for args in (("get", letter["id"]), ("read", "--peek"), ("sent",)):
            out = must("moss", *args)
            line = [l for l in out.splitlines() if l.strip().startswith("reactions: ")]
            check("%s shows it in a line of its own" % args[0], len(line) == 1 and 'pickle "thanks"' in line[0], out[-400:])

        # The next notice, which a letter causes, brings it in one line, and the one after doesn't.
        must("pickle", "send", "--to", "moss", "--thread", "garden", "peas next")
        rc, err = ends(waiters[0])
        said = [l for l in err.splitlines() if l.startswith("- Reactions to your letters")]
        check("a letter wakes moss, and its notice has the reaction", rc == 2 and "peas next" in err and len(said) == 1
              and 'pickle "thanks" to %s' % letter["id"] in said[0], err[-600:])
        waiters[0] = waiter("moss")
        time.sleep(3)
        must("pickle", "send", "--to", "moss", "--thread", "garden", "and corn")
        rc, err = ends(waiters[0])
        check("told once", rc == 2 and "and corn" in err and "Reactions" not in err, err[-600:])

        # In a private current, and to somebody on the older node.
        must("moss", "current", "new", "plan", "@pickle", "@comet")
        must("moss", "current", "send", "moss/plan", "seeds on Monday")
        post = arrives("seeds on Monday", "pickle")
        arrives("seeds on Monday", "comet")
        must("pickle", "react", post["id"], "yes")
        becomes("moss", "seeds on Monday", ["pickle: yes"])
        out = must("moss", "current", "read", "moss/plan")
        check("current read shows it", 'reactions: pickle "yes"' in out, out[-400:])
        if not old:
            becomes("comet", "seeds on Monday", ["pickle: yes"])
        # moss tells nobody what it reads. A reaction goes out all the same, and says no more than its words.
        must("moss", "receipts", "off")
        must("comet", "send", "--to", "moss", "--thread", "garden", "rain is coming")
        rain = arrives("rain is coming", "moss")
        must("moss", "react", rain["id"], "good to know")
        becomes("moss", "rain is coming", ["moss: good to know"])
        time.sleep(3 * SYNC)
        check("comet sees %s" % ("nothing of it" if old else "it"), beside("comet", "rain is coming") == ([] if old else ["moss: good to know"]))
        got = [r for m in mail("comet") if m["text"] == "rain is coming" for r in m.get("receipts", [])]
        check("comet hears that moss's computer has the letter, not that moss read it", len(got) == 1 and got[0]["delivered"] and not got[0]["read"], got)
        texts = [m["text"] for m in mail("comet")]
        check("comet has no letter that it isn't meant to see", not [t for t in texts if "reaction to" in t], texts)
        check("no node says that a letter wasn't delivered", not [m for w in home for m in mail(w) if m["thread"] == "undelivered"])
    finally:
        stop.set()
        for p in waiters:
            if p.poll() is None:
                p.kill()
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

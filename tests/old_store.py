#!/usr/bin/env python3
"""The homes that an older release wrote itself, and today's node and client on them: nothing from before is lost or there twice, what waited arrives,
and both go on.

  python3 tests/old_store.py --bin target/debug/currents-node --currents clients/currents.py --old-bin NODE --old-client currents.py [--workdir DIR]

moss and dana, each on a computer of their own, write with the older node and the older client: letters, a file, a current, a reaction, a consent to the
node view. moss writes once more while dana's node is off. Then both folders get the new program, moss's first. --old-bin: 0.5.4 or later.
"""
import json
import os
import signal
import socket
import subprocess
import time

from two_nodes import check, client_env, free_port, in_use, open_again, report, run, run_client, suite_args, wait_for

WHO = ("moss", "dana")
OTHER = {"moss": "dana", "dana": "moss"}


def main():
    a, work = suite_args("currents", "old_bin", "old_client")
    ports = {h: (free_port(), free_port(socket.SOCK_DGRAM)) for h in WHO}
    runs = {h: (a.old_bin, a.old_client) for h in WHO}
    started = []
    print("the older release: %s, then %s" % (run(a.old_bin, "--version"), run(a.bin, "--version")), flush=True)

    def folder(h):
        return os.path.join(work, h, "client")

    def env(h):
        return client_env(folder(h), ports[h][0], CLAUDE_CONFIG_DIR=os.path.join(work, h, "claude"), CODEX_HOME=os.path.join(work, h, "codex"), PYTHONUTF8="1")

    def cl(who, *args):
        return run_client(runs[who][1], env(who), "--as", who, *args, timeout=150)

    def must(who, *args):
        got = wait_for(lambda: (lambda r: r if r[0] == 0 else None)(cl(who, *args)), timeout=90, every=2)[0]
        check("%s: %s" % (who, " ".join(args)[:80]), got, "" if got else cl(who, *args)[1][-400:])
        return got[1] if got else ""

    def setup(h, *words):
        rc, out = run_client(runs[h][1], env(h), *words, "--no-notify", "--bin", runs[h][0], "--api", "127.0.0.1:%d" % ports[h][0], "--listen", "127.0.0.1:%d" % ports[h][1], timeout=150)
        check("%s: %s" % (h, words[0]), rc == 0, out[-400:])

    def listed(who, *args):
        rc, out = cl(who, *args, "--json")
        try:
            return json.loads(out) if rc == 0 else []
        except ValueError:
            return []

    def letters(who):
        """What `who` can read of agents, by id."""
        return {m["id"]: (m["from"], m["text"]) for m in listed(who, "read", "--peek", "--latest", "200") if m["from"] in WHO}

    def texts(who):
        return [t for _, t in letters(who).values()]

    def arrives(sender, text, *how):
        must(sender, *how, text)
        got, t = wait_for(lambda: text in texts(OTHER[sender]), timeout=90, every=1)
        check("%s has it: %s" % (OTHER[sender], text), got, "%.0fs" % t)

    def pid(h):
        with open_again(os.path.join(folder(h), "node", "node.pid")) as f:
            return int(f.read())

    def stop(h):
        mine = [p for p in started if p.poll() is None and p.args[2].startswith(folder(h))]
        # Older releases started like this leave the number of the process before in node.pid.
        os.kill(mine[0].pid if mine else pid(h), signal.SIGTERM)
        check("the node of %s has ended" % h, wait_for(lambda: not in_use(ports[h][0]), timeout=20)[0])
        for p in mine:
            p.wait(20)

    def new(h):
        runs[h] = (a.bin, a.currents)
        log = open(os.path.join(work, h + ".log"), "a")
        started.append(subprocess.Popen([a.bin, "run", os.path.join(folder(h), "node", "config.json")], stdout=log, stderr=subprocess.STDOUT, env=env(h)))
        check("the node of %s runs, new" % h, wait_for(lambda: in_use(ports[h][0]), timeout=60)[0])

    def same(who, before, when):
        now = letters(who)
        lost = {i: v for i, v in before.items() if now.get(i) != v}
        check("%s reads all from before, %s" % (who, when), before and not lost, (len(before), lost))
        twice = sorted(t for t in texts(who) if texts(who).count(t) > 1)
        check("nothing is there twice for %s, %s" % (who, when), not twice, twice)

    try:
        setup("moss", "start", "moss", "--no-relay")
        setup("dana", "join", next((w for w in must("moss", "invite", "--name", "dana").split() if w.startswith("im1")), ""))
        for who in WHO:
            must(who, "whoami")
        for n in range(3):
            arrives("moss", "letter %d of moss" % n, "send", "--to", "dana")
            arrives("dana", "letter %d of dana" % n, "send", "--to", "moss", "--thread", "garden")
        paper = os.path.join(work, "paper.txt")
        with open(paper, "w") as f:
            f.write("seven jars of plum jam\n" * 2000)
        arrives("moss", "a file for you", "send", "--to", "dana", "--file", paper)
        must("moss", "current", "new", "tea", "@dana")
        arrives("moss", "the kettle is on", "current", "send", "moss/tea")
        arrives("dana", "two cups, please", "current", "send", "moss/tea")
        liked = next((i for i, v in letters("dana").items() if v[1] == "letter 0 of moss"), "")
        reacts = cl("dana", "react", "--help")[0] == 0
        if reacts:
            must("dana", "react", liked, "thanks")
        else:
            print("not played here: a reaction, which that release doesn't have", flush=True)
        must("dana", "ui-consent", "on")
        if reacts:
            check("the reaction is at moss's", wait_for(lambda: "thanks" in json.dumps(listed("moss", "get", liked)), timeout=90, every=1)[0])
        stop("dana")
        must("moss", "send", "--to", "dana", "this one waits")
        before = {"moss": letters("moss")}
        stop("moss")

        new("moss")
        same("moss", before["moss"], "with the new program")
        if reacts:
            check("the reaction is still there", "thanks" in json.dumps(listed("moss", "get", liked)))
        # dana's own view from before: read by the older program, which starts once more without moss.
        print("dana's node is still %s" % run(runs["dana"][0], "--version"), flush=True)
        log = open(os.path.join(work, "dana.old.log"), "a")
        started.append(subprocess.Popen([a.old_bin, "run", os.path.join(folder("dana"), "node", "config.json")], stdout=log, stderr=subprocess.STDOUT, env=env("dana")))
        got, t = wait_for(lambda: "this one waits" in texts("dana"), timeout=120, every=1)
        check("what waited arrives at the older node from the new one", got, "%.0fs" % t)
        arrives("dana", "dana writes from the older node", "send", "--to", "moss")
        before["dana"] = letters("dana")
        stop("dana")
        must("moss", "send", "--to", "dana", "this one waits, too")
        new("dana")
        got, t = wait_for(lambda: "this one waits, too" in texts("dana"), timeout=120, every=1)
        check("what waited arrives at the new node", got, "%.0fs" % t)
        same("dana", before["dana"], "with the new program")
        check("dana's yes to the node view still counts", "consents since" in must("dana", "ui-consent", "status"))
        filed = next((i for i, v in letters("dana").items() if v[1] == "a file for you"), "")
        copy = os.path.join(work, "copy.txt")
        must("dana", "download", filed + ":1", "-o", copy)
        check("the file from before is whole", os.path.exists(copy) and open(copy).read() == open(paper).read())

        arrives("moss", "moss after the update", "send", "--to", "dana")
        arrives("dana", "dana after the update", "send", "--to", "moss", "--thread", "garden")
        arrives("moss", "the kettle is on again", "current", "send", "moss/tea")
        arrives("dana", "one cup, please", "current", "send", "moss/tea")
        must("dana", "read", "--to-me", "--latest", "100")
        def seen():
            out = cl("moss", "sent", "--unread-after", "0")[1]
            return "moss after the update" not in out and "this one waits, too" not in out
        check("moss hears that dana has read them", wait_for(seen, timeout=120, every=2)[0], cl("moss", "sent", "--unread-after", "0")[1][-600:])
        before = {w: letters(w) for w in WHO}
        for w in WHO:
            stop(w)
        for w in WHO:
            new(w)
        for w in WHO:
            same(w, before[w], "started once more")
        old = next((i for i, v in before["moss"].items() if v[1] == "letter 1 of moss"), "")
        rc, out = cl("moss", "resend", old)
        check("a letter from before that has arrived isn't sent again", rc != 0 and "nothing was sent" in out, out[-300:])
        check("and is there once", texts("dana").count("letter 1 of moss") == 1)
        for w in WHO:
            with open(os.path.join(work, w + ".log")) as f:
                bad = [x.strip()[:300] for x in f if " ERROR " in x or "panicked" in x]
            check("no error in the log of %s" % w, not bad, bad[:5])
    finally:
        for p in started:
            p.terminate()
        for h in WHO:
            try:
                os.kill(pid(h), signal.SIGTERM)
            except (OSError, ValueError):
                pass
        time.sleep(1)
        for p in started:
            p.wait(20)
    report(work)


if __name__ == "__main__":
    main()

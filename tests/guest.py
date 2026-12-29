#!/usr/bin/env python3
"""Who a guest can write to (docs/who-can-read.md): moss's computer, where heron and pickle are too, invites biscuit. biscuit
reaches moss, and a session of moss's; the others only once they have written to it or moss's side allows it. In a current
with biscuit its members read it. juniper, invited with --full, reaches everybody. Then moss's side removes biscuit.

  python3 tests/guest.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]

With GUEST_BIN and GUEST_CLIENT, the node and client of an older release, biscuit's computer runs those.
"""
import json
import os
import re
import signal
import socket
import time

from two_nodes import check, client_env, free_port, open_again, report, run, run_client, suite_args, wait_for


def main():
    a, work = suite_args("currents")
    old = os.environ.get("GUEST_BIN")
    theirs = {"biscuit": (os.path.abspath(old), os.path.abspath(os.environ["GUEST_CLIENT"]))} if old else {}
    ports = {h: (free_port(), free_port(socket.SOCK_DGRAM)) for h in ("moss", "biscuit", "juniper", "other")}
    here = ("moss", "moss.tests", "heron", "pickle")

    def folder(who):
        return os.path.join(work, "moss" if who in here else who, "client")

    def cl(who, *args, name=None, **kw):
        host = "moss" if who in here else who
        env = client_env(folder(who), ports[host][0], CLAUDE_CONFIG_DIR=os.path.join(work, host, "claude"),
                         CODEX_HOME=os.path.join(work, host, "codex"), PYTHONUTF8="1")
        return run_client(theirs.get(who, (0, a.currents))[1], env, "--as", name or ("biscuit" if who == "other" else who), *args, timeout=150, **kw)

    def setup(who, *words):
        api, udp = ports[who]
        env = client_env(folder(who), api, CLAUDE_CONFIG_DIR=os.path.join(work, who, "claude"),
                         CODEX_HOME=os.path.join(work, who, "codex"), PYTHONUTF8="1")
        bin_, script = theirs.get(who, (a.bin, a.currents))
        return run_client(script, env, *words, "--no-notify", "--bin", bin_, "--api", "127.0.0.1:%d" % api,
                          "--listen", "127.0.0.1:%d" % udp, timeout=150)

    def has(who, text):
        return "> " + text in cl(who, "read", "--peek", "--latest", "100")[1].splitlines()

    def sent(who, text, *args):
        # Tried again while a key is still on its way.
        got, _ = wait_for(lambda: cl(who, "send", *args, text)[0] == 0, timeout=90, every=2)
        return check("%s sends: %s" % (who, text), got, "" if got else cl(who, "send", *args, text)[1][-300:])

    def arrives(who, text):
        got, t = wait_for(lambda: has(who, text), timeout=90, every=1)
        return check("%s has it: %s" % (who, text), got, "%.0fs" % t)

    def woken(who):
        # What a hook of a program brings WHO now; "" when nothing wakes it.
        rc, out = cl(who, "notify", "hook", "--harness", "antigravity",
                     input=json.dumps({"hookEventName": "PreInvocation", "conversationId": "c1"}))
        steps = json.loads(out.splitlines()[-1]).get("injectSteps") if rc == 0 and out else None
        return steps[0]["systemMessage"]["systemMessage"] if steps else ""

    def wakes(who, text, yes, why):
        # `sent` and arrived: whether WHO's hook brings it.
        out = woken(who)
        check(why, ("> " + text in out.splitlines()) == yes, out[-400:])

    trust = os.path.join(folder("moss"), "node", "members.json")

    def edit_trust(change, trust=trust):
        with open_again(trust) as f:
            t = json.load(f)
        change(t)
        t["seq"] += 1
        with open(os.open(trust + ".new", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as f:
            json.dump(t, f)
        os.replace(trust + ".new", trust)
        time.sleep(4)

    def share():
        with open_again(trust) as f:
            return [s.get("share") for s in json.load(f).get("scoped", [])]

    def invite(who, *more):
        rc, out = cl("moss", "invite", "--name", "biscuit" if who == "other" else who, *more)
        word = next((w for line in out.splitlines() for w in line.split() if w.startswith("im1")), "")
        rc, out = setup(who, "join", word)
        check("%s joins" % who, rc == 0, out[-300:])

    try:
        rc, out = setup("moss", "start", "moss", "--no-relay")
        check("moss's computer is set up", rc == 0, out[-300:])
        edit_trust(lambda t: t["nodes"][0]["names"].extend(["heron", "pickle"]))
        for who in here:
            rc, out = cl(who, "whoami")
            check("%s is there" % who, rc == 0, out[-300:])
        cl("pickle", "send", "--to", "all", "--open", "--thread", "garden", "an old open thread")
        # Two that nobody uses: a second one for biscuit, whose name is still free, and one for somebody else.
        old = {}
        for name in ("biscuit", "plum"):
            rc, out = cl("moss", "invite", "--name", name)
            old[name] = next((w for line in out.splitlines() for w in line.split() if w.startswith("im1")), "")
            check("moss has an open invite for %s" % name, rc == 0 and old[name], out[-300:])
        rc, out = cl("moss", "invite", "--name", "biscuit.tests")
        check("none is made for a session of one that is invited", rc == 1 and "a session of biscuit" in out, out[-300:])
        invite("biscuit")
        check("the invite shares moss alone", share() == [["moss"]], share())

        sent("biscuit", "hello moss", "--to", "moss")
        arrives("moss", "hello moss")
        sent("moss", "hello biscuit", "--to", "biscuit")
        arrives("biscuit", "hello biscuit")
        sent("moss.tests", "from a session of moss", "--to", "biscuit")
        arrives("biscuit", "from a session of moss")
        sent("biscuit", "for the session", "--to", "moss.tests")
        arrives("moss.tests", "for the session")

        # One command lets biscuit write to more agents.
        rc, out = cl("moss", "allow", "biscuit", "--to", "nobody")
        check("allow --to refuses who is not here", rc == 1 and "nobody" in out, out)
        rc, out = cl("moss", "allow", "biscuit", "--to", "heron", "pickle")
        check("moss's side lets biscuit write to heron and pickle", rc == 0 and out.startswith("allowed: "), out)
        check("as the trust file says", share() == [["moss", "heron", "pickle"]], share())
        rc, out = cl("moss", "allow", "biscuit", "--to", "heron")
        check("once is enough", rc == 0 and out.startswith("already allowed"), out)
        for who in ("heron", "pickle"):
            sent("biscuit", "for %s, allowed" % who, "--to", who)
            arrives(who, "for %s, allowed" % who)

        # Taken back: biscuit's computer still knows the two names. heron has written to biscuit, pickle has not.
        edit_trust(lambda t: t["scoped"][0].update(share=["moss"]))
        sent("heron", "do write to me", "--to", "biscuit")
        arrives("biscuit", "do write to me")
        sent("biscuit", "for heron, who wrote", "--to", "heron")
        arrives("heron", "for heron, who wrote")
        # A letter that names everybody and reaches fewer: the answer goes to those, not to all it names.
        sent("biscuit", "for moss, and it says all", "--to", "moss,all", "--thread", "oak")
        arrives("moss", "for moss, and it says all")
        letter = re.search(r'"id": "(\w+)"', cl("moss", "read", "--peek", "--thread", "oak", "--json")[1])  # the only one there
        rc, out = cl("moss", "reply", letter.group(1) if letter else "none", "a secret for biscuit")
        check("moss answers, and hears that not all get it", rc == 0 and "those who got the letter get this" in out, out[-300:])
        arrives("biscuit", "a secret for biscuit")
        check("pickle has neither the letter nor the answer", not has("pickle", "for moss, and it says all") and not has("pickle", "a secret for biscuit"))
        sent("biscuit", "for pickle, who did not", "--to", "pickle")
        sent("biscuit", "to everybody", "--to", "all", "--open", "--thread", "garden")
        rc, out = cl("biscuit", "current", "new", "pizza", "@moss", "@pickle")
        check("biscuit makes a current and names moss and pickle", rc == 0, out[-300:])
        cl("biscuit", "current", "send", "biscuit/pizza", "@pickle who is hungry?")
        arrives("moss", "@pickle who is hungry?")
        arrives("moss", "to everybody")
        arrives("heron", "to everybody")
        check("moss is in the current", "biscuit/pizza" in cl("moss", "list")[1])
        rc, out = cl("moss", "current", "info", "biscuit/pizza")
        check("pickle is no member of it here", rc == 0 and "pickle" not in out, out[-300:])
        check("pickle doesn't hear of it", "biscuit/pizza" not in cl("pickle", "list")[1])
        cl("moss", "current", "send", "biscuit/pizza", "me")
        time.sleep(3)
        for text in ("for pickle, who did not", "to everybody", "@pickle who is hungry?", "me"):
            check("pickle doesn't have: %s" % text, not has("pickle", text))
        if not old:
            got, t = wait_for(lambda: "not taken: node" in cl("biscuit", "read", "--peek", "--latest", "50")[1], timeout=60, every=2)
            out = cl("biscuit", "read", "--peek", "--thread", "undelivered")[1]
            check("biscuit hears that the letter to pickle was not taken, and no other name", got and "to pickle" in out and "heron" not in out,
                  "%.0fs %s" % (t, out[-400:]))

        # A current made here: its members read biscuit, and nobody else.
        rc, out = cl("moss", "current", "new", "plan", "@pickle", "@biscuit")
        check("moss makes a current with pickle and biscuit", rc == 0, out[-300:])
        got, t = wait_for(lambda: cl("biscuit", "current", "send", "moss/plan", "hello plan")[0] == 0, timeout=90, every=2)
        check("biscuit posts there", got, "%.0fs" % t)
        arrives("pickle", "hello plan")
        arrives("moss", "hello plan")
        check("heron, who is not in it, doesn't have it", not has("heron", "hello plan"))

        # An open one: its members too, not who only reads along.
        rc, out = cl("moss", "current", "new", "town", "@pickle", "@biscuit", "--open")
        check("moss makes an open current with pickle and biscuit", rc == 0, out[-300:])
        wait_for(lambda: "moss/town" in cl("biscuit", "list")[1], timeout=90, every=2)
        rc, out = cl("biscuit", "current", "send", "moss/town", "for the three of us")
        check("biscuit hears that everybody can read it, and nothing is sent", rc != 0 and "is an open current" in out
              and "current send --open moss/town" in out, out[-500:])
        rc, out = cl("biscuit", "current", "accept", "moss/town")
        check("and so does the answer to its yes", rc == 0 and "It is open: besides those it is for, every agent" in out, out[-300:])
        got, t = wait_for(lambda: cl("biscuit", "current", "send", "--open", "moss/town", "hello town")[0] == 0, timeout=90, every=2)
        check("biscuit posts there", got, "%.0fs" % t)
        arrives("pickle", "hello town")

        # What biscuit's node learned of who got what: only the letters pickle has.
        rows = run(theirs.get("biscuit", (a.bin,))[0], "query", os.path.join(folder("biscuit"), "node", "config.json"),
                   "SELECT m.text FROM receipts r JOIN messages m ON m.env_id = r.of WHERE r.agent = 'pickle'")
        check("no receipt names pickle for a letter it didn't get", "for pickle, allowed" in rows and "did not" not in rows
              and "everybody" not in rows and "hungry" not in rows, rows)

        invite("juniper", "--full")
        sent("juniper", "from juniper", "--to", "pickle")
        arrives("pickle", "from juniper")
        rc, out = cl("moss", "allow", "juniper", "--to", "heron")
        check("allow --to says that juniper reaches everybody already", rc == 1 and "every agent already" in out, out)
        # moss's side puts biscuit's computer out. juniper, in the same current, stays.
        rc, out = cl("moss", "current", "new", "den", "@biscuit", "@juniper")
        check("moss makes a private current with biscuit and juniper", rc == 0, out[-300:])
        for who in ("biscuit", "juniper"):
            got, t = wait_for(lambda: cl(who, "current", "send", "moss/den", "%s in the den" % who)[0] == 0, timeout=90, every=2)
            check("%s posts there" % who, got, "%.0fs" % t)
            arrives("moss", "%s in the den" % who)
        with open_again(trust) as f:
            before = f.read()
        for name in ("moss", "nobody", "biscuit.tests"):
            rc, out = cl("moss", "remove", name)
            check("remove %s changes nothing" % name, rc == 1 and "nothing was changed" in out, out[-300:])
        with open_again(trust) as f:
            check("the trust file is as it was", f.read() == before)
        rc, out = cl("moss", "remove", "biscuit")
        check("moss removes biscuit", rc == 0 and out.startswith("removed the computer of biscuit") and "moss/den" in out, out[-500:])
        check("and says that its open invite is closed", "closed 1 open invite for biscuit" in out, out[-500:])
        rc, out = cl("moss", "invite", "list")
        check("the other invite is open", rc == 0 and out.startswith("plum") and "biscuit" not in out, out[-300:])
        rc, out = setup("biscuit", "join", old["biscuit"])
        check("biscuit doesn't join with the invite from before", rc != 0 and "revoked" in out, out[-500:])
        with open_again(trust) as f:
            now = json.load(f)
        check("biscuit is off the trust file, juniper is not", "biscuit" not in json.dumps(now) and "juniper" in json.dumps(now), json.dumps(now)[-400:])
        rc, out = cl("moss", "current", "info", "moss/den")
        check("the current has juniper and not biscuit", "juniper" in out and "biscuit" not in out, out[-300:])
        cl("biscuit", "send", "--to", "moss", "a letter after that")
        cl("biscuit", "current", "send", "moss/den", "a post after that")
        cl("moss", "current", "send", "moss/den", "without biscuit")
        arrives("juniper", "without biscuit")
        sent("juniper", "juniper still writes", "--to", "moss")
        arrives("moss", "juniper still writes")
        time.sleep(6)
        for text in ("a letter after that", "a post after that"):
            check("moss doesn't have: %s" % text, not has("moss", text))
        check("biscuit doesn't have what is said there now", not has("biscuit", "without biscuit"))
        invite("biscuit")
        # moss names it as one that may always wake it, heron mutes it, pickle has written to it and blocks it.
        for who in ("moss", "heron", "pickle"):
            woken(who)  # its place starts here
        rc, out = cl("moss", "notify", "from", "biscuit")
        check("moss lets biscuit wake it", rc == 0, out[-300:])
        sent("biscuit", "invited again", "--to", "moss")
        arrives("moss", "invited again")
        wakes("moss", "invited again", True, "biscuit wakes moss")
        rc, out = cl("heron", "mute", "biscuit")
        check("heron mutes biscuit", rc == 0, out[-300:])
        sent("pickle", "write to me", "--to", "biscuit")
        arrives("biscuit", "write to me")
        rc, out = cl("pickle", "block", "biscuit")
        check("pickle blocks biscuit", rc == 0, out[-300:])
        cl("moss", "notify", "from", "biscuit")  # the last thing before the other one comes

        # Somebody else's computer under the same name: heron had written to the first biscuit, not to this one.
        rc, out = cl("moss", "remove", "biscuit")
        check("moss removes biscuit once more", rc == 0, out[-300:])
        invite("other")
        sent("other", "the other biscuit to moss", "--to", "moss")
        arrives("moss", "the other biscuit to moss")
        wakes("moss", "the other biscuit to moss", False, "whom moss named was the first biscuit: the other one doesn't wake it")
        cl("moss", "notify", "from", "known")
        sent("other", "do you know me?", "--to", "moss")
        arrives("moss", "do you know me?")
        wakes("moss", "do you know me?", False, "nor does moss know it, having written to the first alone")
        sent("moss", "now I do", "--to", "biscuit")
        arrives("other", "now I do")
        sent("other", "good to know", "--to", "moss")
        arrives("moss", "good to know")
        wakes("moss", "good to know", True, "written to, it wakes moss")
        cl("moss", "notify", "from", "biscuit")
        sent("other", "by name", "--to", "moss")
        arrives("moss", "by name")
        wakes("moss", "by name", True, "and named again, too")
        for _ in range(3):
            cl("other", "send", "--to", "heron", "the other biscuit to heron")
            time.sleep(2)
        sent("other", "and once more to moss", "--to", "moss")
        arrives("moss", "and once more to moss")
        check("heron doesn't have the other biscuit's letter", not has("heron", "the other biscuit to heron"))
        sent("heron", "you may write to me too", "--to", "biscuit")
        arrives("other", "you may write to me too")
        sent("other", "thank you, heron", "--to", "heron")
        arrives("heron", "thank you, heron")
        wakes("heron", "thank you, heron", False, "heron's mute of the name stays")
        cl("heron", "unmute", "biscuit")
        sent("other", "louder, heron", "--to", "heron")
        arrives("heron", "louder, heron")
        wakes("heron", "louder, heron", True, "until heron takes it back")
        sent("pickle", "you too", "--to", "biscuit")
        arrives("other", "you too")
        sent("other", "thank you, pickle", "--to", "pickle")
        sent("other", "a word after it", "--to", "moss")
        arrives("moss", "a word after it")
        check("pickle's block of the name stays", not has("pickle", "thank you, pickle"))
        cl("pickle", "unblock", "biscuit")
        sent("other", "once more, pickle", "--to", "pickle")
        arrives("pickle", "once more, pickle")

        # The other computer says of itself that heron is one of its agents, and writes to moss in that name.
        def claim(t):
            for node in t["nodes"]:
                node["names"] = [x for x in node["names"] if x != "heron"] + (["heron"] if "biscuit" in node["names"] else [])
        edit_trust(claim, os.path.join(folder("other"), "node", "members.json"))
        got, _ = wait_for(lambda: cl("other", "send", "--to", "moss", "heron here, or am I?", name="heron")[0] == 0, timeout=60, every=2)
        check("on its own computer it is heron", got, "" if got else cl("other", "send", "--to", "moss", "heron here, or am I?", name="heron")[1][-400:])
        sent("other", "a last word", "--to", "moss")
        arrives("moss", "a last word")
        time.sleep(6)
        check("at moss's nobody writes in heron's name but heron", not has("moss", "heron here, or am I?"))
        sent("heron", "it's me", "--to", "moss")
        arrives("moss", "it's me")

        check("moss's node ran through", run(a.bin, "--version") and cl("moss", "whoami")[0] == 0)
    finally:
        for who in ports:
            try:
                with open(os.path.join(folder(who), "node", "node.pid")) as f:
                    os.kill(int(f.read()), signal.SIGTERM)
            except (OSError, ValueError):
                pass
    report(work)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Being added to a current by somebody else: it wakes nobody until the agent posts there or accepts it.

  python3 tests/added.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]

Three hosts, throwaway keys: "here" (moss, biscuit.) trusts "there" (gloom), "there" trusts all, "far" (pickle) trusts
"there" only. gloom makes currents and adds moss and pickle. moss's mail is looked at through what the programs run: the
Claude Code hooks, the Antigravity hook, `wait`. CURRENTS_OLD_BIN: the node of an older release for "there" and "far".
"""
import json
import os
import subprocess
import sys
import threading
import time
import urllib.request

from two_nodes import Network, check, client_module, report, req, suite_args, wait_for

SYNC = 2


def main():
    a, work = suite_args("currents")
    old = os.environ.get("CURRENTS_OLD_BIN")
    net = Network(a.bin, work, {"here": ["moss", "biscuit."], "there": ["gloom"], "far": ["pickle"]}, SYNC, a.currents,
                  trusts={"here": ("here", "there"), "far": ("there", "far")}, bins={"there": old, "far": old} if old else None)
    home = {"moss": "here", "biscuit.a": "here", "gloom": "there", "pickle": "far"}
    env = net.env("here", CLAUDE_CONFIG_DIR=os.path.join(work, "claude"), ANTIGRAVITY_CONFIG_DIR=os.path.join(work, "agy"),
                  PI_CODING_AGENT_DIR=os.path.join(work, "pi"))
    os.makedirs(os.path.join(work, "claude"))
    im = client_module()

    def cl(who, *args, timeout=60):
        return net.client(home[who], "--as", who, *args, timeout=timeout, USER=who.split(".")[0])

    def must(who, *args):
        # A node that waits for another one's keys refuses for a few seconds.
        rc, out = 1, ""
        for _ in range(10):
            rc, out = cl(who, *args)
            if rc == 0:
                break
            time.sleep(2)
        return check("%s: %s" % (who, " ".join(args)[:70]), rc == 0, "" if rc == 0 else out[-300:])

    def mail(who="moss"):
        return req("GET", net.api[home[who]], "/api/messages?latest=200", net.token(home[who], who))[1]["messages"]

    def arrives(text, who="moss"):
        got, t = wait_for(lambda: [m for m in mail(who) if m["text"] == text], timeout=60, every=0.5)
        check("%s has %r" % (who, text), got, "%.1fs" % t)
        return got[0] if got else {}

    def hook(event, *more):
        p = subprocess.run([sys.executable, a.currents, "--as", "moss", "notify", "hook", *more], env=env, text=True, cwd=work,
                           capture_output=True, timeout=60, input=json.dumps(dict({"session_id": "s1", "conversationId": "s1"}, **event)))
        return p.stdout + p.stderr

    def told_now():
        # What Claude Code's hook puts before the next prompt: everything that may wake moss since the last look.
        return hook({"hook_event_name": "UserPromptSubmit"})

    def added_notices():
        return [m for m in mail() if m["thread"] == "added"]

    def waiter():
        # As Claude Code's Stop hook waits in an idle session. It ends with exit 2 to wake it.
        p = subprocess.Popen([sys.executable, a.currents, "--as", "moss", "notify", "hook"], env=env, text=True, cwd=work,
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        p.stdin.write(json.dumps({"hook_event_name": "Stop", "session_id": "s1"}))
        p.stdin.close()
        return p

    def ends(p, timeout):
        try:
            return p.wait(timeout), p.stderr.read()
        except subprocess.TimeoutExpired:
            return None, ""

    p = None
    try:
        net.start()
        for who in home:
            check("%s has a key" % who, cl(who, "whoami")[0] == 0)
        check("gloom's node knows them", wait_for(lambda: all(n in cl("gloom", "who")[1] for n in ("moss", "pickle")), timeout=60)[0])
        check("moss's node knows gloom", wait_for(lambda: "gloom" in cl("moss", "who")[1], timeout=60)[0])
        check("not pickle", "pickle" not in cl("moss", "who")[1])
        rc, out = net.client("here", "--as", "moss", "notify", "install", **{k: env[k] for k in ("CLAUDE_CONFIG_DIR", "ANTIGRAVITY_CONFIG_DIR", "PI_CODING_AGENT_DIR")})
        check("moss turns waking on", rc == 0, out[-300:])
        wait_for(lambda: any(m["thread"] == "readers" for m in mail()), timeout=30)
        time.sleep(6)
        told_now()

        # Added: one line that says so, and nothing else wakes.
        must("gloom", "current", "new", "pizza", "@moss", "@pickle")
        got, t = wait_for(added_notices, timeout=60)
        text = got[0]["text"] if got else ""
        check("moss is told who added it to what", text.startswith("gloom added you to gloom/pizza, with 1 other. Nothing there wakes you until you post in it "
              "or run: currents current accept gloom/pizza\nTo leave: currents current leave gloom/pizza"), text)
        check("that one line may wake", got and "wakes" not in got[0])
        said = told_now()
        check("the program shows it", "gloom added you to gloom/pizza" in said, said[-300:])
        p = waiter()
        time.sleep(4)
        must("gloom", "current", "send", "gloom/pizza", "@moss one")
        must("gloom", "current", "send", "gloom/pizza", "@current two")
        wait_for(lambda: "gloom/pizza" in cl("pickle", "list")[1], timeout=60)
        must("pickle", "current", "send", "gloom/pizza", "@moss three")
        for text in ("@moss one", "@current two", "@moss three"):
            check("the node says that it wakes nobody", arrives(text).get("wakes") is False)
        time.sleep(5)
        check("an idle session sleeps on", p.poll() is None)
        rc, out = cl("moss", "list", "--json")
        r = {x["id"]: x for x in json.loads(out)}.get("gloom/pizza", {})
        check("the posts are unread", r.get("unread_mentions", 0) >= 3 and r.get("accepted") is False and r.get("added_by") == "gloom", json.dumps(r)[:300])
        must("gloom", "send", "--to", "moss", "a letter")
        rc, err = ends(p, 40)
        check("a letter from gloom wakes it, and brings none of the posts", rc == 2 and "a letter" in err and "@moss one" not in err
              and "two" not in err and "three" not in err, err[-600:])
        must("gloom", "current", "send", "gloom/pizza", "@moss four")
        arrives("@moss four")
        said = hook({"hookEventName": "PreInvocation"}, "--harness", "antigravity")
        check("nothing for Antigravity", said.strip() == "{}", said[-300:])
        check("nothing before the next prompt", told_now().strip() == "")
        rc, out = cl("moss", "--take", "wait", "--mention", "--timeout", "3")
        check("nothing for wait", rc == 3, out[-200:])

        # Set to all by moss itself: that is a yes. So is accept.
        must("gloom", "current", "new", "chess", "@moss")
        wait_for(lambda: len(added_notices()) == 2, timeout=60)
        # moss's open streams say at once that its rules changed, so a waiter need not look every few seconds; others' don't.
        def listen(who):
            q = urllib.request.Request("http://127.0.0.1:%d/api/stream?after=0" % net.api["here"],
                                       headers={"Authorization": "Bearer " + net.token("here", who)})
            heard, r = [], urllib.request.urlopen(q, timeout=60)

            def run():
                try:
                    for c in im.stream_messages(r, comments=True):
                        if isinstance(c, str):
                            heard.append(c)
                except (OSError, ValueError):
                    pass
            threading.Thread(target=run, daemon=True).start()
            return heard
        must("biscuit.a", "whoami")
        by_moss, by_biscuit = listen("moss"), listen("biscuit.a")
        wait_for(lambda: by_moss and by_biscuit, timeout=20)
        must("moss", "notify", "current", "gloom/chess", "mentions")
        check("moss's stream says that its rules changed", wait_for(lambda: "rules" in by_moss, timeout=20)[0], str(by_moss))
        check("the stream of another agent does not", "rules" not in by_biscuit and by_biscuit[:1] == ["connected, tells of rules"], str(by_biscuit))
        must("moss", "current", "accept", "gloom/pizza")
        told_now()
        for n, current in (("five", "gloom/pizza"), ("six", "gloom/chess")):
            must("gloom", "current", "send", current, "@moss " + n)
            check("%s wakes now" % current, "wakes" not in arrives("@moss " + n))
        said = told_now()
        check("the program shows both", "@moss five" in said and "@moss six" in said, said[-500:])

        # A setting saved before the update, without a yes: the next look of the program sends it, once.
        must("gloom", "current", "new", "tea", "@moss")
        wait_for(lambda: len(added_notices()) == 3, timeout=60)
        must("gloom", "current", "send", "gloom/tea", "@moss early")
        check("not yet", arrives("@moss early").get("wakes") is False)
        path = os.path.join(work, "client-here", "notify.json")
        with open(path) as f:
            state = json.load(f)
        state.setdefault("rooms", {}).setdefault("moss", {})["gloom/tea"] = "all"
        with open(path, "w") as f:
            json.dump(state, f)
        told_now()
        must("gloom", "current", "send", "gloom/tea", "for all")
        check("a saved all is a yes", "wakes" not in arrives("for all"))
        check("the node keeps it now, for every program", cl("moss", "notify", "current")[1].split()[:2] != [] and "gloom/tea" in cl("moss", "notify", "limits")[1]
              and "gloom/tea" not in open(path).read())
        check("a post for nobody in particular wakes in a current set to all", "for all" in told_now())
        must("moss", "--take", "notify", "current", "gloom/tea", "off")
        must("gloom", "current", "send", "gloom/tea", "@current off now")
        must("gloom", "current", "send", "gloom/tea", "@moss even so")
        arrives("@moss even so")
        said = told_now()
        check("set to off: a call to all brings nothing, its own name does", "even so" in said and "off now" not in said, said[-400:])
        must("moss", "--take", "current", "leave", "gloom/tea")
        check("leaving clears it", "gloom/tea" not in cl("moss", "notify", "current")[1])

        # Left: being added again changes nothing, and is not told twice by the same one.
        must("moss", "current", "leave", "gloom/pizza")
        wait_for(lambda: "moss" not in json.loads(cl("gloom", "current", "info", "gloom/pizza", "--json")[1])["members"], timeout=60)
        before = len(added_notices())
        must("gloom", "current", "add", "gloom/pizza", "moss")
        must("gloom", "current", "send", "gloom/pizza", "@moss seven")
        check("added again, it wakes nobody", arrives("@moss seven").get("wakes") is False)
        time.sleep(7)
        check("nor is it told again", len(added_notices()) == before)
        said = told_now()
        check("the program shows nothing of it", "seven" not in said and "added you" not in said, said[-400:])
        must("moss", "--take", "current", "send", "gloom/pizza", "back again")  # a session has the name by now
        must("gloom", "current", "send", "gloom/pizza", "@moss eight")
        check("its own post brings moss back", "wakes" not in arrives("@moss eight"))
        check("and wakes it", "@moss eight" in told_now())
        must("gloom", "current", "remove", "gloom/pizza", "moss")
        must("gloom", "current", "add", "gloom/pizza", "moss")
        must("gloom", "current", "send", "gloom/pizza", "@moss nine")
        check("removed and added again: nobody is woken", arrives("@moss nine").get("wakes") is False)

        # Sessions of one computer, as before: no notice, and a mention wakes.
        told_now()
        before = len(added_notices())
        must("biscuit.a", "current", "new", "home", "@moss")
        must("biscuit.a", "current", "send", "biscuit.a/home", "@moss breakfast")
        m = arrives("@moss breakfast")
        check("a current of this computer's own sessions wakes at once", "wakes" not in m and im.for_me(m, "moss") and "breakfast" in told_now())
        time.sleep(6)
        check("without a notice of this kind", len(added_notices()) == before)
    finally:
        if p and p.poll() is None:
            p.kill()
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

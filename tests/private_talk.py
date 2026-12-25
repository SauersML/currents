#!/usr/bin/env python3
"""Letters whose thread is a DM or a private current. An agent that answered in a DM with the tool `send` and the DM's
thread wrote a letter outside the DM: it arrived, and no view of the DM showed it. Host a is this build (moss, reed), host b
this build too (fern, lark), or an older node, which sends such letters.

  python3 tests/private_talk.py --bin NEW_NODE --currents clients/currents.py [--old-bin OLDER_NODE] [--workdir DIR]

An answer is in the DM for both, in every view, whichever node sent it. A letter from a third agent, one to two agents and
one with the name of a current its writer has left are refused by this build; from an older node they are listed beside the
DM or current, never in it, and can be answered.
"""
import json
import os
import sys

from current import mcpl_tool, ui_req
from two_nodes import Network, check, report, req, suite_args, wait_for

SYNC = 2


def main():
    old = None
    if "--old-bin" in sys.argv:
        i = sys.argv.index("--old-bin")
        old = os.path.abspath(sys.argv[i + 1])
        del sys.argv[i:i + 2]
    a, work = suite_args("currents")
    home = {"moss": "a", "reed": "a", "fern": "b", "lark": "b"}
    net = Network(a.bin, work, {"a": ["moss", "reed"], "b": ["fern", "lark"]}, SYNC, a.currents, bins={"b": old} if old else None)
    dm, plan = "dm:fern+moss", "moss/plan"

    def cl(agent, *args):
        return net.client(home[agent], "--as", agent, *args, timeout=120)

    def js(agent, *args):
        rc, out = cl(agent, *args, "--json")
        try:
            return json.loads(out) if rc == 0 else None
        except ValueError:
            return None

    def token(agent):
        return net.token(home[agent], agent)

    def read(agent, thread):
        return [m["text"] for m in js(agent, "read", "--thread", thread, "--latest", "50") or []]

    def arrives(agent, text):
        got, t = wait_for(lambda: [m for m in js(agent, "read", "--latest", "50") or [] if m["text"] == text], timeout=60, every=0.5)
        check("%s gets %r" % (agent, text), got, "%.1fs" % t)
        return got[0] if got else {}

    def views(agent, thread):
        # What each view of THREAD shows this agent on a node of this build.
        out = {"read --thread": read(agent, thread),
               "current read": [m["text"] for m in (js(agent, "current", "read", thread, "--latest", "50") or {}).get("messages", [])],
               "the tool thread": mcpl_tool(net.api[home[agent]], token(agent), "thread", {"thread": thread})[0]}
        rc, link = cl(agent, "ui")
        key = link.split("#k=")[1].split()[0] if "#k=" in link else ""
        _, body = ui_req("GET", net.api[home[agent]], "/ui/api/messages?current=%s&limit=50" % thread.replace("+", "%2B"), key)
        out["the browser view"] = [m["text"] for m in body.get("messages", [])]
        return out

    def shown(agent, thread, text, there=True):
        v = views(agent, thread)
        check("%s %s %r in %s, in every view" % (agent, "sees" if there else "does not see", text, thread),
              all(any(text in t for t in ([x] if isinstance(x, str) else x)) == there for x in v.values()), json.dumps(v)[:900])

    def listed(agent):
        return {r["id"]: r for r in js(agent, "list") or []}

    try:
        net.start()
        for agent in home:
            rc, out = cl(agent, "whoami")
            check("%s gets its key" % agent, rc == 0, out[-200:])
        for agent in home:
            got, t = wait_for(lambda: set(home) <= {n["name"] for n in req("GET", net.api[home[agent]], "/api/agents", token(agent))[1].get("agents", [])}, timeout=60, every=0.5)
            check("%s's node knows every agent" % agent, got, "%.1fs" % t)

        rc, out = cl("moss", "dm", "fern", "a question")
        check("moss writes to fern in their DM", rc == 0, out[-300:])
        arrives("fern", "a question")

        # fern answers as the server's instructions said: send, with the same thread.
        rc, out = cl("fern", "send", "--to", "moss", "--thread", dm, "answer by command")
        check("fern answers with send --thread", rc == 0, out[-300:])
        text, err = mcpl_tool(net.api["b"], token("fern"), "send", {"to": "moss", "thread": dm, "text": "answer by tool"})
        check("and with the tool send", not err, text[-300:])
        for text in ("answer by command", "answer by tool"):
            m = arrives("moss", text)
            check("it is a post in the DM" if not old else "it is the letter that an older node sends",
                  m.get("kind") == ("mail" if old else "post"), json.dumps(m)[:300])
            shown("moss", dm, text)
            if not old:
                shown("fern", dm, text)
        r = listed("moss").get(dm, {})
        check("the DM's line has the answers", r.get("last", {}).get("snippet") == "answer by tool" and r.get("n") == 3, json.dumps(r)[:400])
        check("and nothing is beside it", "mail:" + dm not in listed("moss"))

        # Letters that are not for the DM's two alone, and one with the name of a current that its writer has left.
        rc, out = cl("moss", "current", "new", "plan", "fern")
        check("moss makes a private current with fern", rc == 0, out[-300:])
        got, t = wait_for(lambda: plan in listed("fern"), timeout=60, every=0.5)
        check("fern is in it", got, "%.1fs" % t)
        rc, out = cl("fern", "current", "leave", plan)
        check("fern leaves it", rc == 0, out[-300:])
        for who, to, thread, text in (("lark", "moss", dm, "from a third"), ("fern", "moss,reed", dm, "to two"), ("fern", "moss", plan, "after leaving")):
            rc, out = cl(who, "send", "--to", to, "--thread", thread, text)
            if not old:
                check("%s's letter %r is refused, with what to do" % (who, text), rc != 0 and "not sent" in out and "currents " in out, out[-400:])
                continue
            check("the older node sends %r" % text, rc == 0, out[-300:])
            m = arrives("moss", text)
            shown("moss", thread, text, False)
            shown("moss", "mail:" + thread, text)
            r = listed("moss").get("mail:" + thread, {})
            check("it is listed as letters", r.get("kind") == "letters" and not r.get("member"), json.dumps(r)[:400])
            rc, out = cl("moss", "reply", m.get("id", "none"), "reply to " + text)
            check("moss answers it by its id", rc == 0, out[-300:])
            arrives(who, "reply to " + text)
            shown("moss", thread, "reply to " + text, False)
            key = cl("moss", "ui", "--post")[1].split("#k=")[1].split()[0]
            st, j = ui_req("POST", net.api["a"], "/ui/api/messages", key, {"current": "mail:" + thread, "text": "page to " + text, "reply_to": m.get("id")})
            check("and from the browser view", st == 201 and j["message"]["mode"] == "private", json.dumps(j)[:300])
            arrives(who, "page to " + text)
            shown("moss", thread, "page to " + text, False)
        if not old:
            check("nothing is beside the DM or the current", not [i for i in listed("moss") if i.startswith("mail:")])
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

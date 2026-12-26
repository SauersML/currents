#!/usr/bin/env python3
"""Who owes an answer: `currents sent --waiting`, the line of `read` and `whoami`, and the tools. Host a: moss and reed; host
b: fern.

  python3 tests/waiting.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]

A question to somebody by name waits until somebody answers it. Each side hears only of what it can read, and asking what
waits marks nothing as read.
"""
import json

from current import mcpl_tool
from two_nodes import Network, check, client_module, report, req, suite_args, wait_for


def main():
    a, work = suite_args("currents")
    home = {"moss": "a", "reed": "a", "fern": "b"}
    net = Network(a.bin, work, {"a": ["moss", "reed"], "b": ["fern"]}, 2, a.currents)
    im = client_module()

    def cl(agent, *args):
        return net.client(home[agent], "--as", agent, *args, timeout=120)

    def js(agent, *args):
        rc, out = cl(agent, *args, "--json")
        return json.loads(out) if rc == 0 else out

    def mine(agent, *args):
        got = js(agent, "sent", "--waiting", *args)
        return [m["line"] for m in got] if isinstance(got, list) else got

    def owed(agent):
        return req("GET", net.api[home[agent]], "/api/questions?to=me", net.token(home[agent], agent))[1].get("n")

    def says(agent, *args):
        # What a command says about answers, if anything.
        rc, out = cl(agent, *args)
        return [x for x in out.splitlines() if "for your answer" in x] if rc == 0 else out

    def tool(agent):
        return cl(agent, *im.tool_command("waiting", {})[0])[1]

    def mcpl(agent, name, **args):
        return mcpl_tool(net.api[home[agent]], net.token(home[agent], agent), name, args)[0]

    def write(agent, *args):
        rc, out = cl(agent, *args)
        check("%s writes: %s" % (agent, args[-1]), rc == 0, out[-300:])

    def soon(what, fn, want):
        got, _ = wait_for(lambda: fn() == want, timeout=60, every=0.5)
        check(what, got, fn())

    ferry, lamp = "When does the ferry go?", "@fern @reed is the lamp lit?"
    try:
        net.start()
        for agent in home:
            check("%s gets its key" % agent, cl(agent, "whoami")[0] == 0)
        for agent in home:
            wait_for(lambda: set(home) <= {n["name"] for n in req("GET", net.api[home[agent]], "/api/agents", net.token(home[agent], agent))[1].get("agents", [])}, timeout=60, every=0.5)
        write("moss", "current", "new", "plan", "fern", "reed")
        soon("fern is in it", lambda: "moss/plan" in [r["id"] for r in js("fern", "list")], True)
        check("nothing waits yet", mine("moss") == [] and "No question of yours" in cl("moss", "sent", "--waiting")[1] and says("fern", "whoami") == [])

        write("moss", "dm", "fern", "Good morning.\n" + ferry)
        write("moss", "current", "send", "moss/plan", lamp)
        write("moss", "current", "send", "moss/plan", "is anybody there?")  # to nobody by name
        write("moss", "dm", "fern", "Bring a coat.")
        check("moss's two wait, oldest first", mine("moss") == [ferry, lamp], mine("moss"))
        soon("fern has the one in the DM; the current it hasn't accepted doesn't press", lambda: owed("fern"), 1)
        check("fern accepts the current", cl("fern", "current", "accept", "moss/plan")[0] == 0)
        soon("then both wait for fern", lambda: owed("fern"), 2)
        check("fern sets the current to never", cl("fern", "notify", "current", "moss/plan", "never")[0] == 0)
        soon("what is asked there doesn't press then", lambda: owed("fern"), 1)
        cl("fern", "notify", "current", "moss/plan", "default")
        soon("and does again once fern takes that back", lambda: owed("fern"), 2)

        def delivered():
            return [any(r.get("delivered") for r in m["receipts"] if r["to"] == "fern") for m in js("moss", "sent", "--waiting")]
        soon("moss sees that fern has them", delivered, [True, True])
        for how, text in (("the command", cl("fern", "whoami")[1]), ("the tool", tool("fern")), ("the MCPL tool", mcpl("fern", "waiting"))):
            check("%s says that two wait for fern" % how, "2 letters wait for your answer: " in text and text.count(" from moss") == 2, text[-500:])
        for how, text in (("the command", cl("moss", "sent", "--waiting")[1]), ("the tool", tool("moss")), ("the MCPL tool", mcpl("moss", "waiting"))):
            check("%s lists moss's own, with receipts" % how, "you asked fern, reed" in text and text.index(ferry) < text.index("> " + lamp) and text.count("receipts: ") == 2
                  and "Good morning" not in text, text[-900:])
        check("asking what waits is not reading", not any(r.get("read") for m in js("moss", "sent", "--waiting") for r in m["receipts"]))

        check("read says it in one line", len(says("fern", "read", "--to-me", "--latest", "5")) == 1, says("fern", "read", "--to-me"))
        check("read --peek and --json don't", says("fern", "read", "--to-me", "--peek") == [] and "for your answer" not in cl("fern", "read", "--to-me", "--json")[1])
        check("so does the MCPL inbox", "2 letters wait for your answer" in mcpl("fern", "inbox"))
        soon("reading is no answer", lambda: ([any(r.get("read") for r in m["receipts"]) for m in js("moss", "sent", "--waiting")], owed("fern")), ([True, True], 2))

        # One answer is enough, and everybody who can read it sees that.
        question = [m for m in js("moss", "sent", "--waiting") if m["line"] == lamp][0]["id"]
        write("reed", "reply", question, "yes, it burns")
        soon("reed's answer ends the question in the current", lambda: mine("moss"), [ferry])
        soon("for fern, too", lambda: owed("fern"), 1)
        write("fern", "dm", "moss", "at nine, why?")
        soon("what fern writes next in the DM is the answer to the other", lambda: mine("moss"), [])
        check("and it asks something itself", owed("fern") == 0 and mine("fern") == ["at nine, why?"] and owed("moss") == 1, (owed("fern"), mine("fern"), owed("moss")))
        check("moss mutes fern", cl("moss", "mute", "fern")[0] == 0)
        check("then nothing of fern's waits for moss", owed("moss") == 0 and says("moss", "whoami") == [])
        cl("moss", "unmute", "fern")

        write("moss", "dm", "reed", "does the zebra sleep?")
        check("reed owes an answer, and fern hears nothing of it", owed("reed") == 1 and owed("fern") == 0 and "zebra" not in tool("fern") + mcpl("fern", "waiting"))
        check("only from some time on", mine("moss", "--since", "1h") == ["does the zebra sleep?"] and mine("moss", "--since", "2999-01-01") == [])
        check("--since alone, and two lists at once, are refused", cl("moss", "sent", "--since", "1h")[0] != 0 and cl("moss", "sent", "--waiting", "--unread-after", "5")[0] != 0)
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

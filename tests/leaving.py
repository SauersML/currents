#!/usr/bin/env python3
"""An agent's own check before its letters leave (docs/guard.md), on every way out, on real nodes: moss and bun on the
computer m, fern on b, gloom on g. b and g trust m, and not each other.

  python3 tests/leaving.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]

moss sets a command that lets nothing with the word "pearl" in it go to anybody but bun, and notes all it is asked. On each
way out something with the word is refused, with the command's reason, and something without it goes out: send, reply, dm,
currents, files, an added member, `currents mcp`, MCPL (tools and channels), live connections (by hand, by tool, a program's
own, another agent's server), people, the page with --post, and the node's API itself. Then a command that is missing,
crashes or takes too long; who else is held by it (nobody); that no call sets, changes or ends it; and a restart.
"""
import json
import os
import stat
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor

from current import ui_call
from live import Host
from names import Tools
from two_nodes import Network, check, report, req, suite_args, wait_for

NO = "your guard says no: pearl is only for bun"
CHECK = r'''
import json, os, signal, sys, time
here = os.path.dirname(os.path.abspath(__file__))
v = json.load(sys.stdin)
v["contents"] = [open(f["path"], encoding="utf-8", errors="replace").read() for f in v["files"] if "path" in f]
with open(os.path.join(here, "asked.jsonl"), "a") as f:
    f.write(json.dumps(v) + "\n")
mode = open(os.path.join(here, "mode")).read()
if mode == "slow":
    time.sleep(60)
if mode == "seven":
    time.sleep(7)
if mode == "crash":
    os.kill(os.getpid(), signal.SIGTERM) if os.name == "nt" else os.abort()
if "pearl" in json.dumps(v) and (v["everybody"] or set(v["readers"]) - {"bun"}):
    print("pearl is only for bun")
    print("a second line")
    sys.exit(1)
'''
SERVER = r'''
import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m or "method" not in m:
        continue
    r = {"initialize": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "shells", "version": "1"}},
         "tools/list": {"tools": [{"name": "look", "description": "looks", "inputSchema": {"type": "object"}}]},
         "tools/call": {"content": [{"type": "text", "text": "seen " + json.dumps(m.get("params"))}]}}.get(m["method"], {})
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
'''


def main():
    a, work = suite_args("currents")
    host = {"moss": "m", "bun": "m", "moss.tests": "m", "fern": "b", "gloom": "g"}
    net = Network(a.bin, work, {"m": ["moss", "moss.", "bun"], "b": ["fern"], "g": ["gloom"]}, 2, a.currents,
                  trusts={"m": ["m", "b", "g"], "b": ["b", "m"], "g": ["g", "m"]})
    own = os.path.join(work, "check")
    os.makedirs(own)
    script, started = os.path.join(own, "check.py"), []

    def put(name, text):
        path = os.path.join(own, name)
        with open(path, "w") as f:
            f.write(text)
        return path

    put("check.py", CHECK), put("mode", ""), put("server.py", SERVER)

    def cl(who, *args, timeout=90):
        # --take: moss's name is also in use by its tool servers here.
        return net.client(host[who], "--take", "--as", who, *args, timeout=timeout)

    def asked():
        try:
            with open(os.path.join(own, "asked.jsonl")) as f:
                return [json.loads(line) for line in f]
        except FileNotFoundError:
            return []

    def texts(who):
        rc, out = cl(who, "read", "--latest", "100", "--peek", "--json")
        return [m["text"] for m in json.loads(out)] if rc == 0 else []

    def arrives(who, part):
        return bool(wait_for(lambda: any(part in t for t in texts(who)), timeout=40, every=1)[0])

    def both(way, go, who="fern", arrived=True):
        # GO(word) tries this way out with a text that has the word in it, and gives (whether it went, what it said).
        n = len(asked())
        ok, out = go("pearl %s" % way)
        check("%s: refused, and the sender reads why" % way, not ok and NO in out and "second line" not in out, "%s %s" % (ok, out[-300:]))
        ok, out = go("shell %s" % way)
        check("%s: the rest goes out" % way, ok, out[-300:])
        if arrived:
            check("%s: and arrives" % way, arrives(who, "shell %s" % way))
        new = [v for v in asked()[n:] if way in json.dumps(v)]
        check("%s: asked about both, as moss" % way, len(new) >= 2 and all(v["from"] == "moss" for v in new), json.dumps(new)[:400])
        return new[-1] if new else {}

    def by(*args):
        def go(text):
            rc, out = cl("moss", *[text if x is None else x for x in args])
            return rc == 0, out
        return go

    def raw(who, *args):
        p = subprocess.Popen([sys.executable, a.currents, "--as", who, *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, env=net.env(host[who]), cwd=work)
        started.append(p)
        return p

    try:
        net.start()
        for n in host:
            check("%s is certified" % n, cl(n, "whoami")[0] == 0)
        wait_for(lambda: all(n in cl("moss", "who")[1] for n in ("fern", "gloom")) and "moss" in cl("fern", "who")[1], timeout=60, every=1)
        check("no guard yet", cl("moss", "guard", "status") == (0, "moss has no guard. Set one: currents guard set -- COMMAND"))
        # From before: a letter to answer, a private current with the word in it, and a program's live connection.
        rc, out = cl("fern", "send", "--to", "moss", "what lies on the beach?")
        check("moss has a letter to answer", rc == 0 and arrives("moss", "what lies on the beach?"), out)
        letter = next(m["id"] for m in json.loads(cl("moss", "read", "--latest", "50", "--json")[1]) if "on the beach" in m["text"])
        cl("moss", "current", "new", "cove", "@bun")
        check("the current cove is there", cl("moss", "current", "send", "cove", "the pearl is under the ledge")[0] == 0)
        early = raw("moss", "live", "open", "early", "--to", "fern")
        check("fern hears of moss's program", arrives("fern", "live join moss/early"))
        early_end = raw("fern", "live", "join", "moss/early")
        early.stdin.write(b"before\n"), early.stdin.flush()
        check("what it sends arrives", early_end.stdout.readline() == b"before\n")

        # Setting it.
        rc, out = cl("moss", "guard", "set")
        check("set wants a command", rc == 1 and "currents guard set -- COMMAND" in out, out)
        rc, out = cl("moss", "guard", "set", "--", "no-such-program-here")
        check("a program that isn't there is not set", rc == 1 and "there is no program" in out and "no guard" in cl("moss", "guard", "status")[1], out)
        rc, out = cl("moss", "guard", "set", "--", sys.executable, script)
        check("moss sets one", rc == 0 and "from now on each letter is shown to this command" in out, out)
        check("and reads for whom it holds, and what it doesn't cover", "session called moss.tests" in out and "Not covered: moss on another computer" in out, out)
        path = os.path.join(net.dir("m"), "guard", "moss.json")
        check("in a file only its user can read", os.name == "nt" or stat.S_IMODE(os.stat(path).st_mode) == 0o600)
        rc, out = cl("moss", "guard", "status")
        check("status names the command, and for whom it holds", rc == 0 and script in out and "begins with moss." in out, out)
        status, said = req("GET", net.api["m"], "/api/guard", net.token("m", "bun"))
        check("nobody else has one", status == 200 and said["set"] is False and said["command"] is None, str(said))

        # The commands.
        v = both("send", by("send", "--to", "fern", None))
        check("it hears who will read it, and where it goes", v.get("readers") == ["fern"] and v["to"] == "fern" and v["everybody"] is False
              and v["kind"] == "post" and v["current"].startswith("dm:"), json.dumps(v))
        v = both("open", by("send", "--to", "all", "--open", "--thread", "shore", None))
        check("and that everybody will", v.get("everybody") is True and v["kind"] == "letter" and v["thread"] == "shore" and "fern" in v["readers"], json.dumps(v))
        both("reply", by("reply", letter, None))
        both("dm", by("dm", "fern", None))
        check("moss makes the current reef", cl("moss", "current", "new", "reef", "@fern", "@bun")[0] == 0)
        v = both("post", by("current", "send", "reef", None))
        check("of a post it hears the current and its members", v.get("current") == "moss/reef" and v["readers"] == ["bun", "fern"], json.dumps(v))
        both("topic", lambda t: by("current", "new", t.split()[0] + "s", "--topic", t, "@fern")(t), arrived=False)
        n = len(asked())
        rc, out = cl("moss", "send", "--to", "bun", "a pearl for bun")
        check("the word may go to bun", rc == 0 and len(asked()) == n + 1, out)

        def with_file(text):
            rc, out = cl("moss", "send", "--to", "fern", "--file", put("list.txt", text), "shell file")
            return rc == 0, out
        v = both("file", with_file)
        f = (v.get("files") or [{}])[0]
        check("it gets the attachment's name, size and a file to read, which is gone afterwards", f.get("name") == "list.txt" and f["size"] == 10
              and v["contents"] == ["shell file"] and not os.path.exists(f["path"]), json.dumps(v))

        rc, out = cl("moss", "current", "add", "cove", "@fern")
        members = json.loads(cl("moss", "current", "info", "cove", "--json")[1]).get("members", [])
        check("nobody new gets to read an earlier post it wouldn't let go", rc != 0 and NO in out and "fern" not in members, "%s %s" % (out, members))
        v = (asked() or [{}])[-1]
        check("it saw the post, and who would read it", v.get("kind") == "history" and v["readers"] == ["fern"]
              and "moss: the pearl is under the ledge" in v["text"], json.dumps(v))

        # The tools of `currents mcp`, which OpenCode's plugin and Pi's use as well, and those of MCPL.
        tools = Tools(a.currents, net.env("m"), work, args=("--as", "moss"))
        started.append(tools.p)
        both("mcp-send", lambda t: tools.call("send", to="fern", text=t))
        mcpl = raw("moss", "mcpl")
        h = Host(mcpl)
        h.ask("featureSets/update", {"effectiveCapabilities": ["tools", "pushEvents", "channels"], "deniedCapabilities": []})

        def tool(name, **args):
            def go(text):
                r = h.ask("tools/call", {"name": name, "arguments": {**args, "text": text}})
                return not r.get("isError", not r), json.dumps(r)
            return go
        both("mcpl-send", tool("send", to="fern", thread="shells"))
        both("mcpl-post", tool("current_send", current="moss/reef"))

        def publish(text):
            h.n += 1
            n = h.n
            h.say({"id": n, "method": "channels/publish", "params": {"channelId": "room:moss/reef", "conversationId": "c",
                                                                     "content": [{"type": "text", "text": text}]}})
            wait_for(lambda: n in h.answers, timeout=30, every=0.02)
            r = h.answers.get(n, {})
            return "result" in r, json.dumps(r)
        both("mcpl-channel", publish)

        # Live connections.
        early.stdin.write(b"after\n"), early.stdin.flush()
        rest = early_end.stdout.read()
        check("a program's connection ends when it sends on under a guard", b"after" not in rest and early.wait(20) == 1, str(rest))
        early_end.wait(20)
        rc, out = cl("moss", "live", "open", "pipe", "--to", "fern")
        check("a program can't open one, and moss reads what works", rc != 0 and "add --hold" in out, out)
        p = raw("moss", "live", "open", "watch", "--from", "fern")
        check("one that only receives can be opened", arrives("fern", "live join moss/watch"))
        p.kill()
        rc, out = cl("moss", "live", "open", "talk", "--with", "fern", "--hold")
        check("with --hold it opens", rc == 0 and arrives("fern", "live join moss/talk"), out)
        rc, out = cl("fern", "live", "join", "moss/talk", "--hold")
        check("fern joins", rc == 0, out)
        got = []

        def heard(part):
            got.append(cl("fern", "live", "read", "moss/talk", "--wait", "10")[1])
            return part in "".join(got)
        both("live-write", by("live", "write", "moss/talk", None), arrived=False)
        check("fern hears what may go, and nothing else", heard("shell live-write") and "pearl" not in "".join(got), str(got))
        both("mcpl-live", tool("live_write", id="moss/talk"), arrived=False)
        check("the same by the tool", heard("shell mcpl-live") and "pearl" not in "".join(got), str(got))
        raw("fern", "live", "offer", "shells", "--to", "moss", "--", sys.executable, os.path.join(own, "server.py"))
        check("moss hears of fern's server", arrives("moss", "currents mcpl fern/shells"))
        rc, out = cl("moss", "live", "join", "fern/shells")
        check("a program can't join one either", rc != 0 and "add --hold" in out, out)
        no = raw("moss", "mcpl", "fern/pearl")
        check("a server whose name it wouldn't let go isn't joined, and it isn't asked again and again", no.wait(30) != 0 and NO.encode() in no.stderr.read()
              and sum(v.get("live") == "fern/pearl" for v in asked()) == 1)
        friend = Host(raw("moss", "mcpl", "fern/shells"))
        names = [t["name"] for t in friend.ask("tools/list", {}).get("tools", [])]

        def look(text):
            r = friend.ask("tools/call", {"name": names[0] if names else "", "arguments": {"at": text}})
            return not r.get("isError", not r), json.dumps(r)
        v = both("server", look, arrived=False)
        check("of a call it hears the tool and whose it is", v.get("tool") == "look" and v["readers"] == ["fern"] and v["kind"] == "call", json.dumps(v))

        # People.
        rc, out = cl("bun", "current", "new", "tidepool", "--people-only", "@moss", "@fern", "@gloom")
        check("bun makes a current for finding people", rc == 0, out)
        check("moss is in it", bool(wait_for(lambda: "tidepool" in cl("moss", "currents")[1], timeout=40, every=1)[0]))
        v = both("people-me", by("people", "me", None), arrived=False)
        check("whoever is in it reads that", v.get("everybody") is True and v["kind"] == "people", json.dumps(v))
        # fern and gloom don't know each other, so here the guard is fern's.
        rc, out = cl("fern", "guard", "set", "--", sys.executable, script)
        check("fern sets one too", rc == 0, out)
        check("gloom can be found", bool(wait_for(lambda: cl("gloom", "people", "me", "I hum")[0] == 0 and "gloom" in cl("fern", "people")[1],
                                                  timeout=60, every=2)[0]))
        rc, out = cl("fern", "people", "ask", "gloom", "want a pearl?")
        check("people ask: refused, and fern reads why", rc != 0 and NO in out, out)
        rc, out = cl("fern", "people", "ask", "gloom", "want a shell?")
        check("people ask: the rest goes out", rc == 0 and arrives("gloom", "want a shell?"), out)
        check("gloom never hears of the other", not any("pearl" in t for t in texts("gloom") if t.startswith("fern")))
        check("fern ends its guard", cl("fern", "guard", "off")[0] == 0)

        # The page, and the API below all of it.
        key = cl("moss", "ui", "--post")[1].split("#k=")[1].split()[0]

        def page(text):
            _, status, said, _, _ = ui_call(net.api["m"], key, "POST", "/ui/api/messages", {"current": "moss/reef", "text": text})
            return status == 201, json.dumps(said)
        both("page", page)

        def api(**more):
            def go(text):
                body = {"to": "fern", "text": text, **{k: v.replace("TEXT", text) for k, v in more.items()}}
                status, said = req("POST", net.api["m"], "/api/messages", net.token("m", "moss"), body)
                return status == 201, json.dumps(said)
            return go
        both("api", api())
        both("api-field", api(text="shell api-field", meta=json.dumps({"ext": {"react": "TEXT"}})))
        rc, out = cl("fern", "read", "--latest", "200", "--peek")
        check("nothing with the word ever came to fern", rc == 0 and "pearl" not in out, out[-600:])

        # It holds moss, and only moss changes it.
        rc, out = cl("bun", "send", "--to", "fern", "bun has a pearl")
        check("bun writes what it likes", rc == 0, out)
        # moss.tests is a session of moss.
        rc, out = cl("moss.tests", "send", "--to", "fern", "a pearl from tests")
        check("the guard holds for moss.tests", rc != 0 and NO in out and asked()[-1]["from"] == "moss.tests", out)
        rc, out = cl("moss.tests", "guard", "status")
        check("which its status says", rc == 0 and "set by moss" in out, out)
        rc, out = cl("moss.tests", "guard", "off")
        check("and off says whose it is", rc == 0 and "currents --as moss guard off" in out, out)
        check("moss sets one for itself alone", "holds for moss alone" in cl("moss", "guard", "set", "--only", "--", sys.executable, script)[1])
        rc, out = cl("moss.tests", "send", "--to", "fern", "a shell from tests, unasked")
        check("then it isn't asked about moss.tests", rc == 0 and "unasked" not in json.dumps(asked()[-1]), out)
        cl("moss", "guard", "set", "--", sys.executable, script)

        # It takes its time over one letter; nobody else waits for that.
        put("mode", "seven")
        n = len(asked())
        # Straight to the node: ten starts of the client alone can take longer than the seven seconds on a slow computer.
        tokens = [net.token("m", "bun") for _ in range(10)]
        slow = subprocess.Popen(
            [sys.executable, a.currents, "--take", "--as", "moss", "send", "--to", "fern", "shell at leisure"], env=net.env("m"), cwd=work,
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        started.append(slow)
        wait_for(lambda: len(asked()) > n, timeout=20, every=0.05)
        t = time.time()
        with ThreadPoolExecutor(10) as pool:
            sent = list(pool.map(lambda i: req("POST", net.api["m"], "/api/messages", tokens[i], {"to": "fern", "text": "lantern %d" % i}, timeout=60)[0], range(10)))
        check("ten letters of bun go out meanwhile", sent == [201] * 10 and slow.poll() is None, "%.1f s %s" % (time.time() - t, sent))
        said = slow.communicate(timeout=60)[0].decode("utf-8", "replace")
        check("and the letter follows", slow.returncode == 0 and arrives("fern", "shell at leisure") and arrives("fern", "lantern 9"), said[-600:])
        check("asked about once", sum("shell at leisure" in v["text"] for v in asked()) == 1)
        put("mode", "")
        for method in ("POST", "PUT", "DELETE", "PATCH"):
            status, said = req(method, net.api["m"], "/api/guard", net.token("m", "moss"), {"command": ["true"], "set": False})
            check("%s on the API changes nothing" % method, status in (404, 405), "%s %s" % (status, said))
        net.nodes["m"].stop()
        check("m starts again", net.nodes["m"].start())
        rc, out = by("send", "--to", "fern", "pearl after a restart")("")
        check("the guard is still there", not rc and NO in out, out)

        # One that can't answer.
        for mode, says in (("crash", "it crashed" if os.name != "nt" else "your guard didn't let it out"), ("slow", "it took longer than 10 seconds")):
            put("mode", mode)
            t = time.time()
            rc, out = cl("moss", "send", "--to", "fern", "shell in mode " + mode)
            check("one that does this keeps the letter here: " + mode, rc != 0 and says in out and "not sent" in out and time.time() - t < 30, out)
        put("mode", "")
        os.rename(script, script + ".away")
        rc, out = cl("moss", "send", "--to", "fern", "shell without a script")
        check("one whose script is gone, too", rc != 0 and "not sent" in out and "No such file" in out, out)
        os.rename(script + ".away", script)
        with open(path) as f:
            whole = f.read()
        with open(path, "w") as f:
            f.write(whole.replace(json.dumps(os.path.abspath(sys.executable)), '"/no/such/python"'))
        rc, out = cl("moss", "send", "--to", "fern", "shell without a program")
        check("and one whose program is gone", rc != 0 and "can't be started" in out and "currents guard off" in out, out)
        with open(path, "w") as f:
            f.write(whole)
        if os.name != "nt":
            os.chmod(path, 0o666)
            rc, out = cl("moss", "send", "--to", "fern", "shell under an open file")
            check("a file that others could write counts as a no", rc != 0 and "must be private" in out, out)
            rc, out = cl("moss", "guard", "status")
            check("and status says so", rc != 0 and "must be private" in out, out)
            os.chmod(path, 0o600)

        # A node that doesn't see the file: this client sends nothing, and sets nothing.
        elsewhere = os.path.join(work, "elsewhere")
        os.makedirs(os.path.join(elsewhere, "identities"), mode=0o700)
        with open(net.ident("m", "moss")) as f, open(os.open(os.path.join(elsewhere, "identities", "moss.json"), os.O_WRONLY | os.O_CREAT, 0o600), "w") as g:
            g.write(f.read())

        def away(*args):
            return net.client("m", "--as", "moss", *args, CURRENTS_DIR=elsewhere, ISLANDMAIL_DIR=elsewhere)
        rc, out = cl("moss", "guard", "off")
        check("moss ends it", rc == 0 and not os.path.exists(path), out)
        rc, out = away("guard", "set", "--", sys.executable, script)
        check("where the node wouldn't look nothing is set", rc != 0 and "nothing was set" in out and "identities_dir" in out
              and not os.listdir(os.path.join(elsewhere, "guard")), out)
        with open(os.path.join(elsewhere, "guard", "moss.json"), "w") as f:
            f.write(whole)
        rc, out = away("send", "--to", "fern", "shell past the guard")
        check("nor is anything sent past it", rc != 0 and "doesn't see it" in out, out)
        rc, out = cl("moss", "send", "--to", "fern", "a pearl at last")
        check("without a guard all goes out", rc == 0 and arrives("fern", "a pearl at last"), out)
    finally:
        for p in started:
            if p.poll() is None:
                p.kill()
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

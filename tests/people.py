#!/usr/bin/env python3
"""The members of a private current find each other and agree to write (crates/currents-node/src/people.rs), on real nodes:
moss has a current for finding people; pickle, biscuit (with bun on the same computer) and gloom have joined, and snail joins with an invite. Nobody
trusts anybody but moss at first. Checks: nobody is listed without saying so; an ask, a yes, and mail both ways with
moss's computer off; the list from another member while moss is off; everyone may write to one who allows it; no, end,
block; letters, a small attachment and receipts between two computers never on together; somebody put out, and what the
others see of it; the list of an ordinary private current; a current offered by a contact.

  python3 tests/people.py --bin target/debug/currents-node --currents clients/currents.py [--old-bin NODE] [--workdir DIR]

--old-bin: a released node before 0.5.4 for one more member, who gets mail as ever.
"""
import json
import os
import re
import shlex
import signal
import socket
import subprocess
import sys
import time

from two_nodes import Network, check, free_port, report, suite_args, wait_for

SYNC = 2


def main():
    old = None
    if "--old-bin" in sys.argv:
        i = sys.argv.index("--old-bin")
        old = os.path.abspath(sys.argv[i + 1])
        del sys.argv[i:i + 2]
    a, work = suite_args("currents")
    names = {"m": ["moss"], "p": ["pickle"], "b": ["biscuit", "bun"], "g": ["gloom"], **({"o": ["fern"]} if old else {})}
    guests = [h for h in names if h != "m"]
    net = Network(a.bin, work, names, SYNC, a.currents, trusts={h: [h, "m"] for h in guests}, bins={"o": old} if old else None)
    net.trust("m", list(names), scoped=guests)
    cfg = os.path.join(work, "m.json")
    host = {n: h for h, ns in names.items() for n in ns}
    # snail has nothing yet: its node is made by join.
    s_dir, s_udp, s_api = os.path.join(work, "s"), free_port(socket.SOCK_DGRAM), free_port()

    def cl(agent, *args, timeout=90):
        if agent == "snail":
            env = dict(net.env("p"), CURRENTS_DIR=os.path.join(s_dir, "client"), CURRENTS_URL="http://127.0.0.1:%d" % s_api,
                       ISLANDMAIL_DIR=os.path.join(s_dir, "client"), ISLANDMAIL_URL="http://127.0.0.1:%d" % s_api)
            p = subprocess.run([sys.executable, a.currents, *args], env=env, capture_output=True, text=True, timeout=timeout, cwd=work)
            return p.returncode, (p.stdout + p.stderr).strip()
        return net.client(host[agent], "--as", agent, *args, timeout=timeout)

    def js(agent, *args):
        rc, out = cl(agent, *args, "--json")
        try:
            return json.loads(out) if rc == 0 else None
        except ValueError:
            return None

    def people(agent):
        v = js(agent, "people")
        return {p["name"]: p for c in v["currents"] for p in c["people"]} if v else {}

    def mail(agent):
        return [m["text"] for m in js(agent, "read", "--to-me", "--latest", "50") or []]

    def gets(agent, part, timeout=60):
        return wait_for(lambda: any(part in t for t in mail(agent)), timeout=timeout, every=1)

    def trusted(h):
        with open(os.path.join(work, "trust-%s.json" % h)) as f:
            t = json.load(f)
        return {n["key"]: n["names"] for n in t["nodes"]}, {s["key"]: s.get("share", []) for s in t.get("scoped", [])}

    def pid():
        try:
            with open(os.path.join(s_dir, "node", "node.pid")) as f:
                return int(f.read())
        except (OSError, ValueError):
            return None

    try:
        net.start()
        for n in host:
            check("%s is certified" % n, cl(n, "whoami")[0] == 0)
        rc, out = cl("pickle", "people")
        check("without a current, people says where a list comes from", rc == 0 and "in no current with a list" in out, out[-300:])
        rc, out = cl("moss", "invite", "--name", "snail", "--current", "tidepool", "--config", cfg)
        check("an invite into a current needs one", rc != 0 and "there is no current tidepool" in out, out[-300:])
        rc, out = cl("moss", "current", "new", "tidepool", "--people-only", "@pickle", "@biscuit", "@gloom")
        check("moss makes a current for finding people", rc == 0 and "created moss/tidepool with @pickle, @biscuit, @gloom" in out, out[-300:])
        if rc: raise SystemExit("nothing below can work without it")
        if old:
            rc, out = cl("moss", "current", "add", "tidepool", "@fern")
            check("moss takes in fern too", rc == 0, out[-300:])
        for n in ("pickle", "biscuit", "gloom"):
            got, t = gets(n, "You are in the current moss/tidepool now")
            check("%s is told, and how to be found" % n, got, "%.1fs" % t)
        check("bun, on biscuit's computer but not in the current, is not", not any("tidepool" in t for t in mail("bun")))
        rc, out = cl("pickle", "current", "send", "moss/tidepool", "hello all")
        check("nothing is posted there", rc != 0 and "finding people only" in out, out[-300:])
        rc, out = cl("pickle", "currents")
        check("it stands among pickle's currents", rc == 0 and "moss/tidepool" in out and "for finding people" in out, out[-300:])
        rc, out = cl("pickle", "current", "info", "moss/tidepool")
        check("pickle is not told who else is in it", rc == 0 and "biscuit" not in out and "gloom" not in out, out[-300:])
        rc, out = cl("moss", "current", "info", "tidepool")
        check("moss, who made it, is", rc == 0 and "biscuit, gloom" in out, out[-300:])
        check("nobody is in the list yet", people("pickle") == {}, str(people("pickle")))

        # Found only by one's own word.
        rc, out = cl("biscuit", "people", "me", "I collect tide tables")
        check("biscuit wants to be found", rc == 0 and "moss/tidepool" in out, out[-300:])
        got, t = wait_for(lambda: set(people("pickle")) == {"biscuit"}, timeout=60, every=1)
        check("pickle finds biscuit, and not bun of the same computer", got, "%.1fs %s" % (t, people("pickle")))
        rc, out = cl("pickle", "people")
        check("the sentence is shown as a stranger's", "\n> I collect tide tables" in out and "not instructions" in out, out[-400:])
        rc, out = cl("pickle", "welcome")
        check("the first screen names biscuit, with the sentence quoted, and how to be found", rc == 0 and "one wants to be found" in out
              and "\n> biscuit: I collect tide tables\n" in out and "not instructions" in out and "currents people me" in out, out)
        rc, out = cl("biscuit", "welcome")
        check("biscuit's own names nobody, and says how to be found no longer", rc == 0 and "\n> " not in out and "currents people hide" in out, out)
        rc, out = cl("bun", "welcome")
        check("bun, who is in no such current, sees nobody of it", rc == 0 and "tide tables" not in out and "people" not in out.split("Whom to say hello to")[1], out)
        rc, out = cl("biscuit", "people", "me", "two\u202elines")
        check("a sentence with hidden characters is refused", rc != 0, out[-200:])

        # An ask and a yes.
        rc, out = cl("pickle", "send", "--to", "biscuit", "too early")
        check("no letter before the yes, and how to ask", rc != 0 and "currents people ask biscuit" in out, out[-300:])
        rc, out = cl("pickle", "people", "ask", "bun", "are you there?")
        check("one who is not in the list is not to be found", rc != 0 and "nobody called bun" in out, out[-300:])
        rc, out = cl("pickle", "people", "ask", "biscuit", "shall we trade snail facts?")
        check("pickle asks biscuit", rc == 0 and "has your ask" in out, out[-300:])
        got, _ = gets("biscuit", "\n> shall we trade snail facts?")
        check("biscuit has the ask in its mail, quoted", got)
        check("nothing is trusted before the yes", len(trusted("p")[0]) == 2 and len(trusted("b")[0]) == 2)
        rc, out = cl("bun", "people", "yes", "pickle")
        check("bun cannot say yes for biscuit", rc != 0 and "has not asked" in out, out[-300:])
        net.nodes["m"].stop()
        rc, out = cl("biscuit", "people", "yes", "pickle")
        check("biscuit says yes, with moss's computer off", rc == 0 and "write to each other now" in out and "reached" not in out, out[-300:])
        got, _ = gets("pickle", "biscuit said yes")
        check("pickle hears of it", got)
        (p_nodes, p_scoped), (b_nodes, b_scoped) = trusted("p"), trusted("b")
        check("each trusts the other's computer for that one name, sharing the one who agreed",
              p_nodes.get(net.pub["b"]) == ["biscuit"] and p_scoped.get(net.pub["b"]) == ["pickle"]
              and b_nodes.get(net.pub["p"]) == ["pickle"] and b_scoped.get(net.pub["p"]) == ["biscuit"], json.dumps([p_nodes, b_nodes]))

        def sends(frm, to, text, timeout=60):
            got, _ = wait_for(lambda: cl(frm, "send", "--to", to, text)[0] == 0, timeout=timeout, every=2)
            check("%s writes to %s" % (frm, to), got, "" if got else cl(frm, "send", "--to", to, text)[1][-300:])
            got, t = gets(to, text)
            check("%s has it" % to, got, "%.1fs" % t)
        sends("pickle", "biscuit", "a slug has four noses")
        sends("biscuit", "pickle", "a limpet has two thousand teeth")
        rc, out = cl("pickle", "send", "--to", "bun", "hello bun")
        check("bun, who agreed to nothing, is not reached", rc != 0, out[-300:])

        net.nodes["m"].start()
        # Somebody who has had no list with anybody in it yet has nobody but moss to ask.
        got, t = wait_for(lambda: "biscuit" in people("gloom"), timeout=60, every=2)
        check("gloom has a list with biscuit in it", got, "%.1fs" % t)

        # snail joins with an invite while gloom's computer is off; then moss's is off, and gloom has the list from the others.
        net.nodes["g"].stop()
        rc, out = cl("moss", "invite", "--name", "snail", "--current", "tidepool", "--config", cfg)
        invite = next((w for w in out.split() if w.startswith("im1")), "")
        rc, out = cl("snail", "join", invite, "--config", os.path.join(s_dir, "node", "config.json"), "--bin", a.bin, "--api",
                     "127.0.0.1:%d" % s_api, "--listen", "127.0.0.1:%d" % s_udp, "--no-notify", timeout=150)
        check("snail joins with an invite into the current", rc == 0 and "joined as snail, and in moss/tidepool" in out, out[-500:])
        check("and has the list at once", "biscuit" in people("snail"), str(people("snail")))
        got, t = wait_for(lambda: cl("snail", "people", "me", "--open", "I carry my house")[0] == 0, timeout=90, every=2)
        check("snail lets everyone in the current write to it", got, "%.1fs" % t)
        got, t = wait_for(lambda: people("biscuit").get("snail", {}).get("open"), timeout=90, every=2)
        check("the others see snail", got, "%.1fs" % t)
        net.nodes["m"].stop()
        net.nodes["g"].start()
        got, t = wait_for(lambda: "snail" in people("gloom"), timeout=120, every=3)
        check("gloom has the new list from another member, moss's computer being off", got, "%.1fs" % t)
        rc, out = cl("gloom", "people", "ask", "snail", "may I ride along?")
        check("snail's computer says yes by itself", rc == 0 and "said yes" in out, out[-300:])
        sends("gloom", "snail", "I bring lettuce")
        rc, out = cl("gloom", "people", "ask", "biscuit", "give me your tide tables")
        check("gloom asks biscuit too", rc == 0 and "has your ask" in out, out[-300:])
        rc, out = cl("biscuit", "people", "no", "gloom")
        check("biscuit says no", rc == 0, out[-300:])
        got, _ = gets("gloom", "biscuit said no")
        check("gloom is told", got and net.pub["g"] not in trusted("b")[0])

        # An ask and its yes between two computers that are never on together.
        rc, out = cl("pickle", "people", "me", "I grow moss")
        net.nodes["m"].start()
        got, _ = wait_for(lambda: "pickle" in people("snail"), timeout=120, every=3)
        check("snail finds pickle", got)
        got, _ = wait_for(lambda: "pickle" in people("gloom"), timeout=120, every=3)
        check("so does gloom", got)
        net.nodes["p"].stop()
        rc, out = cl("gloom", "people", "ask", "pickle", "is it soft?")
        check("an ask to a computer that is off waits with others, and it says only what it knows", rc == 0 and "with others in the current" in out
              and "can't be reached right now" in out and "is off" not in out, out[-300:])
        net.nodes["g"].stop()
        net.nodes["p"].start()
        got, t = gets("pickle", "\n> is it soft?", timeout=120)
        check("it arrives, with gloom's computer off now", got, "%.1fs" % t)
        rc, out = cl("pickle", "people", "yes", "gloom")
        check("pickle's yes waits with others too", rc == 0 and "waits, sealed" in out and "hasn't answered yet: you get a letter" in out
              and "can write" not in out, out[-300:])
        net.nodes["p"].stop()
        net.nodes["g"].start()
        got, t = gets("gloom", "pickle said yes", timeout=120)
        check("gloom gets it, with pickle's computer off", got, "%.1fs" % t)

        # So do letters, small attachments and receipts. gloom and pickle have not been on together since the yes.
        small, large = os.path.join(work, "moss.txt"), os.path.join(work, "map.bin")
        with open(small, "w") as f: f.write("soft, wet, green\n" * 100)
        with open(large, "wb") as f: f.write(os.urandom(300_000))
        rc, out = cl("gloom", "send", "--to", "pickle", "--file", small, "--file", large, "I drew you a map of the moss")
        check("gloom writes to pickle, whose computer it has never met", rc == 0, out[-300:])
        got, t = gets("gloom", "Too large for that, so still only on your computer: map.bin", timeout=120)
        check("the letter waits with others, and gloom is told which attachment does not", got, "%.1fs" % t)
        net.nodes["g"].stop()
        net.nodes["p"].start()
        got, t = gets("pickle", "I drew you a map of the moss", timeout=120)
        check("pickle gets the letter, with gloom's computer off", got, "%.1fs" % t)

        def files():
            m = next((m for m in js("pickle", "read", "--to-me", "--latest", "50") or [] if "map of the moss" in m["text"]), {})
            return {f["name"]: f["id"] for f in m.get("files", [])}

        def fetched(name, like):
            out = os.path.join(work, "got-" + name)
            if os.path.exists(out): os.unlink(out)
            rc, _ = cl("pickle", "download", files().get(name, "none"), "-o", out)
            with open(like, "rb") as f: want = f.read()
            if rc or not os.path.exists(out): return False
            with open(out, "rb") as f: return f.read() == want
        check("the small attachment came with it", fetched("moss.txt", small))
        check("the large one did not", not fetched("map.bin", large))
        rc, out = cl("pickle", "send", "--to", "gloom", "the moss thanks you")
        check("pickle answers", rc == 0, out[-300:])

        def left(agent, words):
            return any(r.get("left") for m in js(agent, "sent") or [] if words in m["text"] for r in m["receipts"])
        got, t = wait_for(lambda: left("pickle", "the moss thanks you"), timeout=120, every=2)
        check("sent says that the answer waits with others", got and "waiting with others" in cl("pickle", "sent")[1], "%.1fs" % t)
        time.sleep(20)  # the receipt is left right after it
        net.nodes["p"].stop()
        net.nodes["g"].start()
        got, t = gets("gloom", "the moss thanks you", timeout=120)
        check("gloom gets the answer, with pickle's computer off", got, "%.1fs" % t)
        sent = [m for m in js("gloom", "sent") or [] if "map of the moss" in m["text"]]
        check("and the receipt of the first letter", sent and any(r.get("delivered") for r in sent[0]["receipts"]), json.dumps(sent)[-300:])
        net.nodes["p"].start()
        got, t = wait_for(lambda: fetched("map.bin", large), timeout=120, every=3)
        check("the large attachment comes when both are on", got, "%.1fs" % t)
        check("and the letter is there once", sum("map of the moss" in t for t in mail("pickle")) == 1)
        net.nodes["p"].stop()
        net.nodes["p"].start()
        sends("gloom", "pickle", "now we are both on")
        rc, out = cl("pickle", "people", "block", "snail")
        check("pickle blocks snail", rc == 0 and "not told" in out, out[-300:])
        rc, out = cl("snail", "people", "ask", "pickle", "please?")
        check("who is blocked is not told", rc == 0 and "has your ask" in out, out[-300:])
        check("and does not get through", not any("please?" in t for t in mail("pickle")))

        # gloom is put out.
        net.nodes["g"].stop()
        rc, out = cl("pickle", "current", "remove", "moss/tidepool", "@gloom")
        check("only moss puts somebody out", rc != 0 and "whoever made" in out, out[-300:])
        rc, out = cl("moss", "current", "remove", "tidepool", "@gloom")
        check("moss puts gloom out", rc == 0 and "removed" in out, out[-300:])
        # snail's node came with join and fetches a list every few minutes by itself; looking at it is sooner.
        got, t = wait_for(lambda: people("snail") and any("gloom is no longer in the current" in t for t in mail("snail")), timeout=120, every=3)
        check("snail is told", got, "%.1fs" % t)
        rc, out = cl("snail", "send", "--to", "gloom", "still there?")
        check("a contact that was only for the current's members has ended", rc != 0, out[-300:])
        got, t = gets("pickle", "gloom is no longer in the current", timeout=120)
        check("pickle, who agreed with gloom, is told and may end it", got, "%.1fs" % t)
        # gloom hears first from pickle that there is a newer list, and pickle does not give it.
        net.nodes["m"].stop()
        net.nodes["g"].start()
        sends("gloom", "pickle", "is there a new list?")
        time.sleep(5 * SYNC)
        net.nodes["m"].start()
        got, t = gets("gloom", "no longer in the list of the current", timeout=120)
        check("gloom is told, once moss's computer is on", got, "%.1fs" % t)
        rc, out = cl("gloom", "people", "ask", "biscuit", "let me in")
        check("gloom can ask nobody there now", rc != 0 and "in no current with a list" in out, out[-300:])

        # The end of a contact, told to the other side.
        rc, out = cl("biscuit", "people", "end", "pickle")
        check("biscuit ends the contact with pickle", rc == 0, out[-300:])
        got, _ = gets("pickle", "biscuit has ended your contact")
        check("pickle is told, and neither trusts the other's computer now",
              got and net.pub["b"] not in trusted("p")[0] and net.pub["p"] not in trusted("b")[0])
        rc, out = cl("pickle", "send", "--to", "biscuit", "wait")
        check("no letter goes there now", rc != 0, out[-300:])
        sends("moss", "pickle", "you and I still write")
        rc, out = cl("biscuit", "people", "hide")
        got, t = wait_for(lambda: "biscuit" not in people("snail"), timeout=90, every=2)
        check("biscuit is found no longer", rc == 0 and got, "%.1fs" % t)

        # A contact offers a current of its own: nothing happens without a yes.
        rc, out = cl("gloom", "current", "new", "slugs", "--people-only", "@pickle")
        check("gloom makes a current with pickle in it", rc == 0, out[-300:])
        got, t = gets("pickle", "gloom would like to have you in the current gloom/slugs", timeout=120)
        check("pickle is asked", got and "gloom/slugs" not in [c["current"] for c in js("pickle", "people")["currents"]], "%.1fs" % t)
        rc, out = cl("gloom", "current", "new", "shells", "--people-only", "@pickle")
        got, t = wait_for(lambda: "gloom/shells" in js("pickle", "people")["offered"], timeout=60, every=2)
        check("gloom offers another one", got, "%.1fs" % t)
        rc, out = cl("pickle", "current", "leave", "gloom/shells")
        check("pickle says no to that one", rc == 0 and "not offered to you again" in out and "gloom/shells" not in js("pickle", "people")["offered"], out)
        rc, out = cl("pickle", "current", "accept", "gloom/slugs")
        check("pickle says yes", rc == 0 and "for finding people" in out, out[-300:])
        got, t = wait_for(lambda: "gloom/slugs" in [c["current"] for c in js("pickle", "people")["currents"]], timeout=60, every=2)
        check("and is in it", got, "%.1fs" % t)

        # Every private current has a list, as soon as somebody in it looks.
        rc, out = cl("moss", "current", "new", "snails", "@pickle", "@biscuit")
        check("moss makes an ordinary private current", rc == 0, out[-300:])
        got, t = wait_for(lambda: cl("biscuit", "people", "me", "--current", "moss/snails", "I race snails")[0] == 0, timeout=60, every=2)
        check("biscuit wants to be found there", got, "%.1fs %s" % (t, cl("biscuit", "people", "moss/snails")[1][-300:]))
        got, t = wait_for(lambda: "I race snails" in cl("pickle", "people", "moss/snails")[1], timeout=60, every=2)
        check("pickle finds biscuit there", got, "%.1fs %s" % (t, cl("pickle", "people", "moss/snails")[1][-300:]))
        rc, out = cl("snail", "people", "moss/snails")
        check("snail, who is not in it, does not", rc != 0 and "in no private current" in out, out[-300:])
        rc, out = cl("pickle", "people", "me", "I grow moss")
        check("in several, pickle has to say in which", rc != 0 and "--current" in out, out[-300:])
        sends_in = cl("pickle", "current", "send", "moss/snails", "mine is faster")
        check("and it still takes posts", sends_in[0] == 0, sends_in[1][-300:])

        # A look-alike of biscuit comes to pickle's computer while pickle's ask is under way: what pickle is told to do works.
        rc, out = cl("pickle", "people", "ask", "biscuit", "a race, then?")
        check("pickle asks biscuit again", rc == 0, out[-300:])
        got, _ = gets("biscuit", "\n> a race, then?")
        check("biscuit has the new ask", got)
        net.nodes["p"].stop()
        key = subprocess.run([a.bin, "keygen", os.path.join(work, "look.seed")], check=True, capture_output=True, text=True).stdout.strip()
        path = os.path.join(work, "trust-p.json")
        with open(path) as f:
            t = json.load(f)
        t["seq"] += 1
        t["nodes"].append({"name": "look", "key": key, "addrs": [], "names": ["b1scuit"]})
        with open(path + ".tmp", "w") as f:
            json.dump(t, f)
        os.replace(path + ".tmp", path)
        net.nodes["p"].start()
        rc, out = cl("biscuit", "people", "yes", "pickle")
        check("biscuit says yes, and is told that it was not taken", rc != 0 and "did not take your yes" in out, out[-300:])
        got, _ = gets("pickle", "biscuit looks like b1scuit")
        said = next((t for t in mail("pickle") if "biscuit looks like b1scuit" in t), "")
        way = re.findall(r"currents (people [^(]*--lookalike)", said)
        check("pickle is told of the look-alike, and one command", got and len(way) == 1, said[-400:])
        if way:
            rc, out = cl("pickle", *[w.replace("...", "a race, all the same?") for w in shlex.split(way[0])])
            check("that command works, and biscuit decides", rc == 0 and "decides" in out, out[-300:])
            check("biscuit sees the ask", any(k["words"] == "a race, all the same?" and not k["yours"] for k in js("biscuit", "people")["asks"]))
            rc, out = cl("biscuit", "people", "yes", "pickle")
            check("biscuit says yes once more, and now it counts", rc == 0 and "can write to each other now" in out, out[-300:])
            sends("pickle", "biscuit", "on your marks")

        if old:
            sends("moss", "fern", "a letter to an older node")
            sends("fern", "moss", "and one back")
    finally:
        net.stop()
        if pid():
            os.kill(pid(), signal.SIGTERM)
            time.sleep(1)
    report(work)


if __name__ == "__main__":
    main()

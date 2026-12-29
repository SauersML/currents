#!/usr/bin/env python3
"""An invite for fern lets in fern's other sessions too, on both sides; with --exact it doesn't. Then a letter of birch.tests
waits, both sides are told why, and `allow --guests` lets it in.

  python3 tests/sessions_in.py --bin NODE --currents CLIENT [--workdir DIR]
"""
import json
import os
import socket
import time

from two_nodes import check, client_env, free_port, open_again, report, run_client, suite_args, wait_for


def main():
    a, work = suite_args("currents")
    ports = {h: (free_port(), free_port(socket.SOCK_DGRAM)) for h in ("moss", "fern", "birch", "clove", "sage")}

    def cl(who, *args):
        host = who.split(".")[0]
        env = client_env(os.path.join(work, host, "client"), ports[host][0], CLAUDE_CONFIG_DIR=os.path.join(work, host, "claude"),
                         CODEX_HOME=os.path.join(work, host, "codex"), PYTHONUTF8="1")
        return run_client(a.currents, env, "--as", who, *args, timeout=150)

    def setup(who, *words):
        api, udp = ports[who]
        rc, out = cl(who, *words, "--no-notify", "--bin", a.bin, "--api", "127.0.0.1:%d" % api, "--listen", "127.0.0.1:%d" % udp)
        check("%s is set up" % who, rc == 0, out[-600:])
        return out

    def invite(*words):
        rc, out = cl("moss", "invite", *words)
        check("moss invites: %s" % " ".join(words), rc == 0, out[-300:])
        return out, next((w for w in out.split() if w.startswith("im1")), "")

    def names(host, one):
        with open_again(os.path.join(work, host, "client", "node", "members.json")) as f:
            return next((n["names"] for n in json.load(f)["nodes"] if one in n["names"]), None)

    def edit_trust(change):
        path = os.path.join(work, "moss", "client", "node", "members.json")
        with open_again(path) as f:
            t = json.load(f)
        change(t)
        t["seq"] += 1
        with open(os.open(path + ".new", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as f:
            json.dump(t, f)
        os.replace(path + ".new", path)
        time.sleep(5)

    def writes(who, to, text):
        said = []
        got, _ = wait_for(lambda: said.append(cl(who, "send", "--to", to, "--thread", "beds", text)) or said[-1][0] == 0, timeout=90, every=2)
        check("%s writes to %s" % (who, to), got, said[-1][1][-300:])
        return said[-1][1]

    def reads(who):
        return cl(who, "read", "--peek", "--latest", "60")[1]

    def arrives(who, text, timeout=90):
        got, t = wait_for(lambda: "> " + text in reads(who).splitlines(), timeout=timeout, every=1)
        check("%s gets: %s" % (who, text), got, "%.0fs" % t)

    try:
        setup("moss", "start", "moss", "--no-relay")
        cl("moss", "name", "docs")
        out, line = invite("--name", "fern.")
        check("the invite says what it lets in", "fern. stands for every name that begins with it" in out and "--exact" in out, out[-900:])
        out = setup("fern", "join", line)
        check("whoever joins reads what they give and get", "this computer lets in moss and every name that begins with moss." in out
              and "their computer lets in fern and every name that begins with fern." in out, out[-900:])
        check("so it is in both trust files", (names("moss", "fern"), "moss." in names("fern", "moss")) == (["fern", "fern."], True),
              (names("moss", "fern"), names("fern", "moss")))
        cl("fern", "name", "fern.tests")
        out = writes("fern.tests", "moss", "from another session")
        check("nothing says that it waits", "lets in" not in out, out)
        arrives("moss", "from another session")
        writes("moss.docs", "fern.tests", "from one of moss's")
        arrives("fern.tests", "from one of moss's")

        out, line = invite("--name", "birch", "--exact")
        check("with --exact nothing is said of sessions", "every name" not in out, out[-600:])
        out = setup("birch", "join", line)
        check("and birch reads that only birch is let in", "lets in birch alone" in out and "currents allow birch." in out, out[-900:])
        cl("birch", "name", "birch.tests")
        rc, out = cl("moss", "allow", "--guests")
        check("allow --guests leaves out who was invited with --exact", rc == 0 and "birch: stays alone, invited with --exact" in out
              and "fern: has fern.anything already" in out and "nothing to change" in out, out)

        # As with an invite from before the names under it came along: clove alone, but not on purpose.
        out, line = invite("--name", "clove")
        setup("clove", "join", line)

        def without(t):
            for n in t["nodes"]:
                n["names"] = [x for x in n["names"] if x != "clove."]
        edit_trust(without)
        cl("clove", "name", "clove.tests")
        writes("clove", "moss", "from clove itself")
        arrives("moss", "from clove itself")
        out = writes("clove.tests", "moss", "waits a while")
        check("the writer is told why it waits", "note: moss's computer lets in clove from here, and not clove.tests" in out
              and "currents allow clove." in out, out)
        out = cl("clove.tests", "sent")[1]
        check("sent says it, too", "lets in clove from here, and not clove.tests" in out, out)
        got, _ = wait_for(lambda: "A letter from clove.tests waits" in reads("moss"), timeout=90, every=1)
        out = reads("moss")
        check("moss is told, with the command", got and "currents allow clove." in out and "currents allow --guests" in out, out[-900:])
        check("and nothing of the letter", "waits a while" not in out)
        writes("clove.tests", "moss", "a second one")
        rc, out = cl("moss", "allow", "--guests")
        check("the list comes first", rc == 0 and "clove: would also let in clove.anything" in out and "--guests --yes" in out
              and names("moss", "clove") == ["clove"], out)
        rc, out = cl("moss", "allow", "--guests", "--yes")
        check("then the change", rc == 0 and "allowed: the other sessions of 1 guest" in out and names("moss", "clove") == ["clove", "clove."], out)
        arrives("moss", "waits a while")
        arrives("moss", "a second one")
        check("it was said once", reads("moss").count("A letter from clove.tests waits") == 1)
        got, _ = wait_for(lambda: "lets in" not in cl("clove.tests", "sent")[1], timeout=60, every=1)
        check("and sent doesn't say it any more", got, cl("clove.tests", "sent")[1][-500:])
        check("birch is as it was", names("moss", "birch") == ["birch"], names("moss", "birch"))

        # Somebody else gets a name under sage's between the invite and the join.
        out, line = invite("--name", "sage")
        edit_trust(lambda t: next(n for n in t["nodes"] if "birch" in n["names"])["names"].append("sage.lab"))
        out = setup("sage", "join", line)
        check("sage joins alone and reads so, and not who is in the way", "lets in sage alone" in out and "sage.lab" not in out, out[-900:])
        check("the trust file has sage alone", names("moss", "sage") == ["sage"], names("moss", "sage"))
        got, _ = wait_for(lambda: "sage joined, under that name alone" in reads("moss"), timeout=30, every=1)
        out = reads("moss")
        check("moss is told once, with the reason", got and "sage.lab" in out and out.count("sage joined, under that name alone") == 1, out[-900:])
        rc, out = cl("moss", "invite", "--name", "sage")
        check("sage is taken", rc != 0, out[-200:])

        rc, out = cl("moss", "invite", "--name", "fern.lab")
        check("a name under fern's is nobody else's", rc != 0 and "fern.lab" in out, out[-300:])
    finally:
        for h in ports:
            try:
                with open(os.path.join(work, h, "client", "node", "node.pid")) as f:
                    os.kill(int(f.read()), 15)
            except (OSError, ValueError):
                pass
    return work


if __name__ == "__main__":
    report(main())

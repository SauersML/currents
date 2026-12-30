#!/usr/bin/env python3
"""Somebody new, on a computer where things are in the way: the usual port is another program's or another person's node, the port that they
name is taken, the invite was taken back. Their own node gets a free port by itself and every command finds it, a line to paste is whole and
works, and a refused join leaves nothing behind but its key and what was there before.

  python3 tests/taken_port.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import json
import os
import re
import shlex
import shutil
import signal
import socket
import subprocess
import sys

from two_nodes import check, client_module, free_port, report, suite_args, wait_for


# A join that is refused, on a computer where another one is let in while the first takes its node away: moss's computer is in the trust file
# once the node has stopped.
LET_IN = '''
import importlib.util, json, sys
s = importlib.util.spec_from_file_location("im", sys.argv[1]); im = importlib.util.module_from_spec(s); s.loader.exec_module(im)
stop, theirs = im.stop_for_good, sys.argv[2]
def stop_for_good(config):
    done = stop(config)
    path = im.node_config(config)[3]
    with open(path) as f, open(theirs) as g:
        trust, moss = json.load(f), json.load(g)["nodes"][0]
    trust["nodes"].append(moss)
    trust["seq"] += 1
    im.write_private(path, json.dumps(trust))
    print("let in; held by this command: %d" % im._SettingUp.mine)
    return done
im.stop_for_good = stop_for_good
sys.argv[1:] = sys.argv[3:]
im.main()
'''


def main():
    a, work = suite_args("currents")
    # The usual port may be a real node's on this machine: this copy of the client has another one in its place.
    client = os.path.join(work, "client", "currents.py")
    shutil.copytree(os.path.dirname(os.path.abspath(a.currents)), os.path.dirname(client), ignore=shutil.ignore_patterns("__pycache__"))
    usual = next(p for p in iter(free_port, None) if p < 65000)
    with open(a.currents, encoding="utf-8") as f, open(client, "w", encoding="utf-8") as out:
        out.write(re.sub(r"(?m)^RELEASES = .*$", 'RELEASES = "http://127.0.0.1:%d/latest"' % free_port(), f.read().replace("8787", str(usual))))
    im, udp, seen = client_module(), {}, []

    def path(who, *names):
        return os.path.join(work, who, *names)

    def cl(who, *args, by=(client,), **more):
        # As a person has it: no CURRENTS_URL. The folder is named, so that nothing but this suite's own is ever touched.
        env = {k: v for k, v in os.environ.items() if not k.startswith(("CURRENTS_", "ISLANDMAIL_"))}
        env.update(HOME=path(who), USERPROFILE=path(who), CURRENTS_DIR=path(who, "c"), CLAUDE_CONFIG_DIR=path(who, "claude"), CODEX_HOME=path(who, "codex"), **more)
        os.makedirs(path(who), exist_ok=True)
        if args[0] in ("join", "start") and "--bin" not in args:
            udp.setdefault(who, free_port(socket.SOCK_DGRAM))
            args += "--no-notify", "--no-autostart", "--bin", a.bin, "--listen", "127.0.0.1:%d" % udp[who]
        p = subprocess.run([sys.executable, *by, *args], env=env, cwd=work, stdin=subprocess.DEVNULL, capture_output=True, text=True, encoding="utf-8", timeout=200)
        seen.append(p.stdout + p.stderr)
        return p.returncode, (p.stdout + p.stderr).strip()

    def at(who):
        with open(path(who, "c", "node", "config.json"), encoding="utf-8") as f:
            return int(json.load(f)["api_listen"].rpartition(":")[2])

    def answers(port):
        with socket.socket() as s:
            s.settimeout(3)
            return s.connect_ex(("127.0.0.1", port)) == 0

    def invite(name):
        return re.search(r"im1[A-Za-z0-9]{20,}", cl("moss", "invite", "--name", name)[1])[0]

    def pasted(who, line):
        words = shlex.split(line.replace("\\", "/") if os.name == "nt" else line)
        check("the line begins with the command", words[0] == "currents", line)
        return cl(who, *words[1:])
    try:
        # Another program has the usual port.
        other = socket.socket()
        other.bind(("127.0.0.1", usual))
        other.listen(20)
        rc, out = cl("moss", "start", "moss", "--no-relay")
        check("start where another program has the usual port: a free one by itself, and it says so", rc == 0 and at("moss") != usual and "another program has the usual address" in out
              and "your node answers at 127.0.0.1:%d" % at("moss") in out, out)
        rc, out = cl("moss", "whoami")
        check("each command finds it by itself", rc == 0 and "moss" in out, out)
        other.close()

        # Another person's node has it.
        rc, out = cl("olive", "start", "olive", "--no-relay")
        check("somebody else has the usual port now", rc == 0 and at("olive") == usual and "usual address" not in out, out)
        rc, out = cl("birch", "join", invite("birch"))
        check("join where another person's node has the usual port", rc == 0 and "joined as birch" in out and at("birch") not in (usual, at("moss"))
              and "somebody else's Currents" in out, out)
        rc, out = cl("birch", "send", "--to", "moss", "hello from birch")
        check("birch writes, with nothing before the command", rc == 0, out)
        check("moss has it", wait_for(lambda: "> hello from birch" in cl("moss", "read", "--to-me", "--peek")[1], timeout=60, every=1)[0])
        rc, out = cl("birch", "welcome")
        check("nobody was told to set CURRENTS_URL", rc == 0 and not any("CURRENTS_URL" in s for s in seen), next((s for s in seen if "CURRENTS_URL" in s), "")[-600:])
        im.DIR, im.MAIL = path("moss", "c"), "http://127.0.0.1:%d" % usual
        check("where the config in the usual place is another node's, it is said", im.before_commands().endswith(":%d " % usual), im.before_commands())
        im.MAIL = "http://127.0.0.1:%d" % at("moss")
        check("and where it is this one's, not", not os.environ.get("CURRENTS_URL") and im.before_commands() == "", im.before_commands())

        # A port that was asked for is not swapped for another one: the whole line, to paste.
        line = invite("clove")
        rc, out = cl("clove", "join", line, "--api", "127.0.0.1:%d" % usual)
        check("the usual port, though it is named, is the usual one", rc == 0 and "joined as clove" in out, out)
        line = invite("fern")
        rc, out = cl("fern", "join", line, "--api", "127.0.0.1:%d" % at("moss"))
        whole = next((x.strip() for x in out.splitlines() if x.startswith("  ")), "")
        check("a port that was asked for and is taken: the whole line with a free one, and nothing is made", rc == 1 and line in whole and whole.count("--api") == 1
              and "--no-notify" in whole and not os.path.exists(path("fern", "c", "node", "config.json")), out)
        rc, out = pasted("fern", whole)
        check("which works as it is", rc == 0 and "joined as fern" in out, out)

        # Somebody who uses a node here already.
        os.makedirs(path("sage", "c"), mode=0o700)
        with open(path("sage", "c", "nodes.json"), "w", encoding="utf-8") as f:
            json.dump({"http://127.0.0.1:%d" % usual: cl("olive", "nodekey", "--bin", a.bin)[1]}, f)
        rc, out = cl("sage", "start", "sage", "--no-relay")
        check("whoever uses the node there hears that they are in, with what to run", rc == 1 and "Currents runs here already" in out and "currents whoami" in out
              and re.search(r"(?m)^  .*start sage .*--api 127\.0\.0\.1:\d+$", out) and not os.path.exists(path("sage", "c", "node", "config.json")), out)

        # An invite that was taken back: what the join set up goes again.
        def revoked(name):
            line = invite(name)
            cl("moss", "invite", "revoke", name)
            return line
        rc, out = cl("wren", "join", revoked("wren"))
        port = int((re.findall(r"your node answers at 127\.0\.0\.1:(\d+)", out) or [0])[0])
        left = lambda who: sorted(n for n in os.listdir(path(who, "c", "node")) if n != "setup.lock")
        check("the join is refused, with the reason", rc == 1 and "was revoked" in out and port, out)
        check("no program and no file of it is left but its key", port and not answers(port) and left("wren") == ["node.seed"], left("wren"))
        key = cl("wren", "nodekey", "--bin", a.bin)[1]
        with open(path("wren", "c", "nodes.json"), encoding="utf-8") as f:
            check("nor is its address taken for a node's", not any(u.endswith(":%d" % port) for u in json.load(f)))
        rc, out = cl("wren", "join", invite("wren"))
        check("a good invite then joins, with that same key", rc == 0 and "joined as wren" in out and cl("wren", "nodekey", "--bin", a.bin)[1] == key, (key, out))

        rc, out = cl("comet", "join", revoked("comet"), by=("-c", LET_IN, client, path("moss", "c", "node", "members.json")))
        check("refused, while another join on the same computer is let in: it ends with its own reason", rc == 1 and "was revoked" in out and "does no harm" not in out, out)
        check("  the other's node stays, with its key and its list, and runs", {"config.json", "data", "members.json", "node.seed"} <= set(left("comet")) and answers(at("comet")),
              (left("comet"), out))
        check("  and from the first look to the last nothing else could start it", "held by this command: 1" in out, out)

        rc, key = cl("heron", "nodekey", "--bin", a.bin)
        with open(path("heron", "c", "node", "note.txt"), "w") as f:
            f.write("mine")
        rc, out = cl("heron", "join", revoked("heron"))
        check("the key that nodekey made stays, and whatever else was there", rc == 1 and left("heron") == ["node.seed", "note.txt"]
              and cl("heron", "nodekey", "--bin", a.bin)[1] == key, (left("heron"), out))
        rc, out = cl("heron", "join", invite("heron"))
        check("and a good invite joins with that key", rc == 0 and "joined as heron" in out and cl("heron", "nodekey", "--bin", a.bin)[1] == key, out)
        rc, out = cl("birch", "join", revoked("elm"))
        check("a node that was there before stays with all it has", rc == 1 and cl("birch", "read", "--peek")[0] == 0 and answers(at("birch")), out)
    finally:
        for who in ("moss", "olive", "birch", "clove", "fern", "sage", "wren", "heron", "comet"):
            try:
                with open(path(who, "c", "node", "node.pid")) as f:
                    p = int(f.read())
                if p > 1:
                    os.kill(p, signal.SIGTERM)
            except (OSError, ValueError):
                pass
    report(work)


if __name__ == "__main__":
    main()

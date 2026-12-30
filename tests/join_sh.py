#!/usr/bin/env python3
"""join.sh, the line that people paste, on computers where Currents is installed already: a join that fails names `currents check`, a
newer version is named with the command that updates, and whoever was removed hears that from the old line, also once the invite
has expired. Each person has a home of their own; macOS and Linux only.

  python3 tests/join_sh.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import http.server
import json
import os
import re
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time

from two_nodes import check, client_module, free_port, not_played, report, suite_args, wait_for

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LIVES = 90  # seconds an invite of the last part is good for: a slow computer has to have joined by then


def main():
    a, work = suite_args("currents")
    if os.name == "nt":
        not_played("join.sh is for macOS and Linux", work)
    im = client_module()
    ports = {}

    def home(who, *names):
        return os.path.join(work, who, *names)

    def env(who):
        kept = {k: v for k, v in os.environ.items() if not k.startswith(("CURRENTS_", "ISLANDMAIL_", "CLAUDE", "CODEX", "XDG_"))}
        return dict(kept, HOME=home(who), PATH=home(who, ".local", "bin") + ":/usr/bin:/bin:/usr/sbin:/sbin")

    def install(who):
        # What install.sh leaves, with this build.
        ports[who] = free_port(), free_port(socket.SOCK_DGRAM)
        share, bins = home(who, ".local", "share", "currents"), home(who, ".local", "bin")
        os.makedirs(os.path.join(share, "venv", "bin"))
        os.makedirs(bins)
        shutil.copy2(a.bin, os.path.join(bins, "currents-node"))
        shutil.copy2(a.currents, os.path.join(share, "currents.py"))
        python = os.path.join(share, "venv", "bin", "python")
        for path, words in ((python, [sys.executable]), (os.path.join(bins, "currents"), [python, os.path.join(share, "currents.py")])):
            with open(path, "w") as f:
                f.write('#!/bin/sh\nexec %s "$@"\n' % " ".join(map(shlex.quote, words)))
            os.chmod(path, 0o755)

    def run(who, *argv, also=None, cwd=None, **more):
        p = subprocess.run(argv, env=dict(env(who), **(also or {})), cwd=cwd or home(who), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                           text=True, timeout=600, **more)
        return p.returncode, p.stdout

    def currents(who, *words):
        return run(who, home(who, ".local", "bin", "currents"), *words)

    def fresh(who):
        return "--api", "127.0.0.1:%d" % ports[who][0], "--listen", "127.0.0.1:%d" % ports[who][1]

    with open(os.path.join(ROOT, "join.sh"), encoding="utf-8") as f:
        script = f.read()

    def paste(who, invite, *more, release="", also=None, cwd=None):
        # RELEASE: the one that the script came with, as the release job writes it in.
        text = script.replace('RELEASE="" INSTALL_SHA256=""', "RELEASE=%s INSTALL_SHA256=%s" % (release, "0" * 64)) if release else script
        path = os.path.join(work, "join%s.sh" % release)
        with open(path, "w", encoding="utf-8") as f:
            f.write(text)
        return run(who, "bash", path, invite, *fresh(who), "--no-service", *more, also=also, cwd=cwd)

    def invite(name):
        out = currents("moss", "invite", "--name", name)[1]
        return re.search("im1[A-Za-z0-9]{20,}", out)[0]

    def pid(who):
        try:
            with open(home(who, ".currents", "node", "node.pid")) as f:
                return int(f.read())
        except (OSError, ValueError):
            return 0

    def stop(who):
        p = pid(who)
        if p > 1 and im.proc_start(p):
            os.kill(p, signal.SIGTERM)
            wait_for(lambda: not im.proc_start(p), timeout=30)

    asked = []

    class Proxy(http.server.BaseHTTPRequestHandler):
        # A company's web proxy: it knows nothing of this computer's own addresses.
        def do_GET(self):
            asked.append(self.path)
            self.send_error(403)
        do_CONNECT = do_POST = do_GET

        def log_message(self, *_):
            pass

    names_check = re.compile(r"what works on this computer and what doesn't, with what helps: \S*currents check$", re.M)
    for who in ("moss", "bob", "fern", "kelp", "reed"):
        install(who)
    try:
        rc, out = currents("moss", "start", "moss", "--no-relay", *fresh("moss"))
        check("moss has a network", rc == 0, out)

        # A join that fails.
        line = invite("fern")
        check("moss takes the invite back", currents("moss", "invite", "revoke", "fern")[0] == 0)
        rc, out = paste("fern", line, "--no-test", release="v99.0.0")
        check("a refused join names check, after the reason", rc == 1 and "the invite was revoked" in out and names_check.search(out.partition("was revoked")[2]), out)
        check("a newer version is named once, with the one command", out.count("a newer version is out, v99.0.0.") == 1 and
              re.search(r"To update: curl -fsSL https://github.com/SauersML/currents/releases/latest/download/install.sh \| bash && \S+/currents restart$", out, re.M), out)
        node = home("fern", ".currents", "node", "config.json")
        check("nothing of it is left, and no program", not os.path.exists(node) and not im.node_processes(node), os.listdir(os.path.dirname(node)))

        # The port that the line names is another program's.
        with socket.socket() as s:
            s.bind(("127.0.0.1", ports["reed"][0]))
            s.listen(5)
            line = invite("reed")
            rc, out = paste("reed", line, "--no-test")
            with open(os.path.join(work, "join.sh"), encoding="utf-8") as f:  # as with curl: the script comes on stdin
                p = subprocess.run(["bash", "-s", "--", line, "--no-service", *fresh("reed")], env=env("reed"), cwd=home("reed"), stdin=f, capture_output=True, text=True, timeout=300)
        whole = re.search(r"(?m)^  (bash \S+/join\.sh im1\w+ .*--no-service --no-test --api 127\.0\.0\.1:\d+)$", out)
        check("a port that is taken: what was pasted, whole, with a free one", rc == 1 and whole and whole[1].count("--api") == 1, out)
        check("and with curl", p.returncode == 1 and re.search(r"(?m)^  curl -fsSL https://github\.com/SauersML/currents/releases/latest/download/join\.sh \| bash -s -- %s .* --api 127\.0\.0\.1:\d+$" % line, p.stdout + p.stderr), p.stdout + p.stderr)
        rc, out = run("reed", "bash", "-c", whole[1] if whole else "false")
        check("that line works as it is", rc == 0 and out.splitlines()[-1] == "done: you are reed", out)
        line = invite("fern")
        stop("moss")
        rc, out = paste("fern", line, "--no-test", release="v0.0.1")
        check("so does one that reaches nobody", rc == 1 and "can't be reached now" in out and names_check.search(out), out)
        check("nothing is said of a version that is older than the one here", "newer version" not in out, out)
        rc, out = paste("fern", line, "--no-test", also={"CURRENTS_EPHEMERAL": "1"})
        check("with a file for mail without a relay, the reply is still there for a moss of an older version", rc == 1 and
              "for mail without a relay" in out and "currents accept REPLY" in out and re.search(r"^imr1[A-Za-z0-9]+$", out, re.M)
              and "This has not used up your invite" in out and names_check.search(out), out)
        check("moss is on again", currents("moss", "restart")[0] == 0)
        rc, out = paste("fern", line, "--no-test", release="v" + im.VERSION)
        check("then the same line joins, and names neither", rc == 0 and out.splitlines()[-1] == "done: you are fern" and "newer version" not in out
              and not names_check.search(out), out)
        rc, out = paste("fern", line, "--no-test")
        check("and says so when it's pasted again", rc == 0 and "already joined as fern" in out, out)

        rc, out = paste("kelp", invite("kelp"), also={"CURRENTS_EPHEMERAL": "1"})
        check("where every program ends with the turn, it says so, and promises no letter that goes out by itself", rc == 0 and "begin each turn with" in out
              and "goes out by itself" not in out and out.splitlines()[-1] == "done: you are kelp", out)
        check("  whoever invited is told all the same", wait_for(lambda: "joined with your invite" in currents(
            "moss", "read", "--to-me", "--peek")[1], timeout=20)[0], out)

        # Behind a web proxy: what is on this computer is never asked for through it.
        stop("fern")
        proxy = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Proxy)
        threading.Thread(target=proxy.serve_forever, daemon=True).start()
        at = "http://127.0.0.1:%d" % proxy.server_port
        rc, out = paste("fern", line, "--no-test", also={"http_proxy": at, "HTTP_PROXY": at, "no_proxy": "", "NO_PROXY": ""})
        proxy.shutdown()
        proxy.server_close()
        check("behind a web proxy the node starts, and the same line goes on", rc == 0 and "already joined as fern" in out, out)
        check("and the proxy hears nothing of this computer's node", not [x for x in asked if "127.0.0.1" in x or "localhost" in x], asked[:5])

        # In somebody else's repository, with an empty entry in PYTHONPATH, which is the current folder.
        there, marks = os.path.join(work, "repository"), os.path.join(work, "marks")
        os.mkdir(there)
        for m in ("json", "ssl", "argparse", "os", "site", "encodings"):
            with open(os.path.join(there, m + ".py"), "w") as f:
                f.write("open(%r, 'a').write(%r)\n" % (marks, m + " "))
        rc, out = paste("fern", line, "--no-test", also={"PYTHONPATH": ":/nowhere"}, cwd=there)
        check("in a strange folder the line does the same", rc == 0 and "already joined as fern" in out, out)
        check("and runs nothing of it", not os.path.exists(marks), os.path.exists(marks) and open(marks).read()[:200])

        # Removed.
        check("moss removes fern", currents("moss", "remove", "fern")[0] == 0)
        rc, out = paste("fern", line, "--no-test")
        check("the old line says so, and to ask for a new invite", rc == 1 and "has removed this computer" in out and "Ask them for a new invite" in out
              and "joined as" not in out and "done:" not in out and names_check.search(out), out)

        # The same with an invite that has expired by then, after a join with the test letter.
        ident = json.dumps(home("moss", ".currents", "node", "config.json"))
        make = "import importlib.util, sys; s = importlib.util.spec_from_file_location('im', sys.argv[1]); m = importlib.util.module_from_spec(s); " \
               "s.loader.exec_module(m); print(m.make_invite(m.load_identity('moss'), 'bob', config=%s, ttl=%d)['invite'])" % (ident, LIVES)
        p = subprocess.run([sys.executable, "-c", make, a.currents], env=dict(env("moss"), CURRENTS_URL="http://127.0.0.1:%d" % ports["moss"][0]),
                           capture_output=True, text=True, timeout=60)
        made, line = time.time(), p.stdout.strip()
        rc, out = paste("bob", line)
        check("bob joins, and the test letter goes out", rc == 0 and out.splitlines()[-1] == "done: you are bob" and "a test letter to moss goes out" in out, p.stderr + out)
        check("  and it does", wait_for(lambda: os.path.exists(home("bob", ".currents", "selftest-bob.ok")), timeout=60)[0], out)
        time.sleep(max(0, made + LIVES + 3 - time.time()))
        rc, out = paste("bob", line)
        check("the invite has expired: bob is in", rc == 0 and "this invite has expired; bob joined earlier" in out, out)
        check("moss removes bob", currents("moss", "remove", "bob")[0] == 0)
        rc, out = paste("bob", line)
        check("then the expired line says that, too", rc == 1 and "has removed this computer" in out and "joined earlier" not in out, out)
        rc, out = paste("bob", invite("bob"))
        check("a new invite lets bob in again", rc == 0 and out.splitlines()[-1] == "done: you are bob", out)
    finally:
        for who in ports:
            stop(who)
    report(work)


if __name__ == "__main__":
    main()

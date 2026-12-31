#!/usr/bin/env python3
"""A network whose web proxy doesn't allow the relays, as the sandbox of claude.ai: join, send and check say so first, name the hosts
to allow and who can do it, and give no line that can't help. Once the proxy allows them, or where it is not the proxy, that isn't
said. Real nodes and the real client; the proxy is in here, and no connection leaves this computer.

  python3 tests/proxy_refuses.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import alone  # noqa: F401 - first: a home folder of its own
import base64
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time

from two_nodes import check, client_module, has_ended, free_port, report, suite_args

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


class Proxy:
    """A web proxy: STATUS is its answer to each CONNECT. It keeps what it was asked for."""
    def __init__(self, status=403, password=None):
        self.status, self.password, self.asked = status, password, []
        self.door = socket.create_server(("127.0.0.1", 0))
        self.url = "http://%s127.0.0.1:%d" % (password + "@" if password else "", self.door.getsockname()[1])
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while True:
            threading.Thread(target=self.answer, args=(self.door.accept()[0],), daemon=True).start()

    def answer(self, c):
        with c:
            try:
                c.settimeout(10)
                head = b""
                while b"\r\n\r\n" not in head:
                    more = c.recv(4096)
                    if not more:
                        return
                    head += more
                lines = head.decode().split("\r\n")
                wanted = "basic " + base64.b64encode((self.password or "").encode()).decode()
                given = next((x.split(":", 1)[1].strip() for x in lines if x.lower().startswith("proxy-authorization:")), "")
                status = 407 if self.password and given.lower() != wanted.lower() else self.status
                self.asked.append((lines[0].split()[1], status))
                c.sendall(b"HTTP/1.1 %d said\r\nContent-Length: 0\r\n\r\n" % status)
            except (OSError, ValueError, IndexError):
                pass


def main():
    a, work = suite_args("currents")
    im = client_module()
    hosts = ["near.relay.invalid", "far.relay.invalid"]   # names that nobody has, so that nothing is reached past the proxy
    refuses, ports = Proxy(password="jane:to%ken"), {}
    refuses.url = refuses.url.replace("%", "%25")   # as it stands in an address
    # A fault of the network, but not that the proxy refuses the hosts: here, that it can't reach them itself.
    other = Proxy(status=502)

    def at(who, *names):
        return os.path.join(work, who, *names)

    def env(who, proxy):
        kept = {k: v for k, v in os.environ.items() if not k.startswith(("CURRENTS_", "ISLANDMAIL_")) and k.lower() not in (
            "https_proxy", "http_proxy", "no_proxy", "all_proxy")}
        return dict(kept, HOME=at(who), USERPROFILE=at(who), CURRENTS_DIR=at(who, ".currents"), HTTPS_PROXY=proxy.url)

    def go(who, *words, proxy=refuses, **more):
        os.makedirs(at(who), exist_ok=True)
        if words[0] in ("join", "start"):
            words += "--bin", a.bin, "--api", "127.0.0.1:%d" % ports.setdefault(who, free_port()), "--no-notify", "--no-autostart"
        began = time.monotonic()
        p = subprocess.run([sys.executable, a.currents, *words], env=dict(env(who, proxy), **more), cwd=at(who), stdin=subprocess.DEVNULL,
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT, encoding="utf-8", timeout=300)
        return p.returncode, p.stdout, time.monotonic() - began

    def stop(who):
        try:
            with open(at(who, ".currents", "node", "node.pid")) as f:
                p = int(f.read())
        except (OSError, ValueError):
            return
        began = im.proc_start(p)
        if p > 1 and began:
            os.kill(p, signal.SIGTERM)
            has_ended(im, p, began, 30)

    def told(out, so):
        """All there is to say, once, and nothing before it that a reader could take for the reason."""
        return (out.count("the web proxy of this network refuses the relays") == 1 and so in out and all("\n  %s\n" % h in out for h in hosts)
                and "claude.ai" in out and "Settings > Capabilities" in out and "used up your invite" in out and "imr1" not in out and "set HTTPS_PROXY" not in out)
    with open(at("trust.json"), "w") as f:
        f.write('{"relays": []}')
    try:
        rc, out, _ = go("moss", "start", "moss", *(w for h in hosts for w in ("--relay", "https://%s." % h)))
        check("moss has a network, and hears what works and what doesn't", rc == 0 and "What works here: letters between the agents on this computer" in out
              and "refuses the relays" in out, out)
        rc, out, _ = go("moss", "who")
        rows = {c["what"]: c for c in json.loads(go("moss", "check", "--json")[1])["checks"]}
        check("  check doesn't send to an invite either", rows["others"]["code"] == "O9" and not rows["joined"]["do"], rows)
        check("  who doesn't say that an invite would help", rc == 0 and "refuses the relays" in out and "until you invite" not in out, out)
        rc, out, _ = go("moss", "send", "--to", "moss", "a note", CURRENTS_EPHEMERAL="1")
        check("  a letter to oneself isn't said to wait", rc == 0 and "still here" not in out, out)
        rc, out, _ = go("moss", "invite", "--name", "rook")
        check("  an invite says that nobody can use it as long as this lasts", rc == 0 and "Nobody can use this invite as long as the web proxy" in out, out)
        invites = {n: re.search("im1[A-Za-z0-9]{20,}", go("moss", "invite", "--name", n)[1])[0] for n in ("biscuit", "fern")}

        rc, out, took = go("biscuit", "join", invites["biscuit"])
        check("join says that the proxy refuses the relays, which hosts to allow and who can", rc == 1 and told(out, "currents: not connected yet: "), out)
        check("  in less than a minute", took < 60, took)
        check("  and the reason stands first", len(out.partition("not connected yet")[0].splitlines()) <= 3, out)
        asked = {host for host, _ in refuses.asked if not host.startswith("http://")}   # that is iroh's look for a hotel's login page
        check("the proxy was asked for the relays by the names that a list of hosts has, without a dot at the end", {h + ":443" for h in hosts} <= asked
              and not [h for h in asked if ".:" in h], sorted(asked))
        check("  always with the name and password of its address", all(status == 403 for _, status in refuses.asked), refuses.asked[:5])

        rc, out, took = go("biscuit", "send", "--to", "moss", "hello")
        check("send says why nothing was sent, and doesn't wait", rc == 1 and told(out, "currents: nothing was sent, not connected yet: ")
              and took < 40, "%.0f s\n%s" % (took, out))
        rc, out, _ = go("biscuit", "check", "--json")
        rows = {c["what"]: c for c in json.loads(out)["checks"]}
        check("check knows it, too", rc == 1 and rows["others"]["code"] == "O9" and rows["joined"]["code"] == "J6"
              and "those of your network's own relays" in rows["others"]["says"] and "invalid" not in rows["others"]["says"], out)
        with open(os.path.join(ROOT, "docs", "networks.md"), encoding="utf-8") as f:
            check("  and docs/networks.md has its code", "| O9 |" in f.read())
        check("  and it says what works all the same", "What works all the same: " in rows["others"]["says"]
              and "currents exchange NAME" in rows["others"]["says"], rows["others"])
        stop("biscuit")
        rc, out, _ = go("biscuit", "read", PATH=os.path.dirname(os.path.abspath(a.bin)) + os.pathsep + os.environ["PATH"])
        check("a command that starts the node doesn't say that it fetches something", rc == 0 and "started this computer's node again" in out
              and "fetching what waits" not in out and "refuses the relays" in out, out)
        rc, out, _ = go("biscuit", "join", invites["biscuit"])
        check("the same line again says the same", rc == 1 and told(out, "currents: not connected yet: "), out)

        rc, out, _ = go("fern", "join", invites["fern"], "--wait", "5", proxy=other)
        # A computer that gets out without the proxy, too, isn't kept from anything by it.
        with socket.create_server(("127.0.0.1", 0)) as relay:
            sees = "import json, os, sys; sys.argv[0] = os.environ['CLIENT']; sys.path.insert(0, os.path.dirname(sys.argv[0])); import currents; " \
                   "currents.node_config = lambda c: ('', {'relay': ['https://127.0.0.1:%d']}, '', os.environ['TRUST']); print(currents.relays_refused())"
            port = relay.getsockname()[1]
            told_by = [subprocess.run([sys.executable, "-c", sees % n], env=dict(env("fern", refuses), CLIENT=a.currents, TRUST=at("trust.json")),
                                      capture_output=True, encoding="utf-8", timeout=60).stdout.strip() for n in (port, free_port())]
        check("a relay that can be reached past the proxy isn't refused, another one is", told_by[0] == "([], 1)" and told_by[1].startswith("(['127.0.0.1:"), told_by)
        check("a proxy that fails in another way isn't said to refuse them", "refuses the relays" not in out and "can't be reached now" in out, out)
        rc, out, _ = go("fern", "send", "--to", "moss", "hello", proxy=other)
        check("  and send still says that it isn't joined", rc == 1 and "nothing was sent, not connected yet: the computer of whoever" in out, out)

        if os.name != "nt":   # join.sh, the line that people paste, with this build installed
            share, bins = at("biscuit", ".local", "share", "currents"), at("biscuit", ".local", "bin")
            os.makedirs(os.path.join(share, "venv", "bin"))
            os.makedirs(bins)
            shutil.copy2(a.bin, os.path.join(bins, "currents-node"))
            shutil.copy2(a.currents, os.path.join(share, "currents.py"))
            for path, words in ((os.path.join(share, "venv", "bin", "python"), sys.executable),
                                (os.path.join(bins, "currents"), "%s' '%s" % (sys.executable, os.path.join(share, "currents.py")))):
                with open(path, "w") as f:
                    f.write("#!/bin/sh\nexec '%s' \"$@\"\n" % words)
                os.chmod(path, 0o755)
            p = subprocess.run(["bash", os.path.join(ROOT, "join.sh"), invites["biscuit"], "--no-service", "--no-test"], env=dict(
                env("biscuit", refuses), PATH=bins + ":/usr/bin:/bin:/usr/sbin:/sbin"), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT, encoding="utf-8", timeout=300)
            check("join.sh shows the same lines", p.returncode == 1 and told(p.stdout, "not connected yet: "), p.stdout)
    finally:
        for who in ports:
            stop(who)
    report(work)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Live connections between two hosts on loopback, every key a throwaway made here.

  python3 tests/live.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
       [--half 1|2]   only the first half, or only what comes after a node stops; the two can run side by side

Hosts: "a" (alice), "b" (bob, carol), "m" (also trusted with the name bob). Checks: the other agent hears of an open connection by mail and it starts only once it
joins; 20 MB arrive unchanged and in order; both ways through a program; an offered one serves two agents at once, each apart; an agent that was not named, and one that may
only read, get nowhere, nor does another trusted node's agent that takes bob's name later; close, a killed program and a node taken off the trust file end it at both sides within
seconds, and the end says whether everything went through; agents without a program write and read through their nodes, and agents in
hosts (MCPL) hear who joined and what ended, and of what arrives only while they are tuned in, at a measured pace; a
connection has no end of its own, only one that either side sets;
mail stays quick beside a stream at full speed.
"""
import hashlib
import json
import os
import signal
import socket
import statistics
import subprocess
import sys
import threading
import time

from in_time import in_time
from two_nodes import Network, check, client_module, report, req, run_client, suite_args, wait_for
from view_load import memory


def free(port):
    # Whether PORT is free at 127.0.0.2, which it is not when a node listens on every address.
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        try:
            s.bind(("127.0.0.2", port))
        except OSError:
            return False
    return True


class Host:
    """An agent's host over MCPL: it takes what its node pushes, or leaves live announcements unanswered."""

    def __init__(self, p, mcpl=True):
        self.p, self.takes, self.events, self.answers, self.n = p, True, [], {}, 0
        threading.Thread(target=self.listen, daemon=True).start()
        self.ask("initialize", {"protocolVersion": "2025-06-18", "clientInfo": {"name": "test", "version": "1"},
                                "capabilities": {"experimental": {"mcpl": {"version": "0.5"}}} if mcpl else {}})
        self.say({"method": "notifications/initialized"})
        if mcpl:
            self.ask("featureSets/update", {"effectiveCapabilities": ["pushEvents", "tools"], "deniedCapabilities": []})

    def say(self, m):
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", **m}).encode() + b"\n")
        self.p.stdin.flush()

    def listen(self):
        for line in self.p.stdout:
            m = json.loads(line)
            if m.get("method") == "push/event":
                e = m["params"]
                e["at"], e["text"] = time.time(), e["payload"]["content"][0]["text"]
                if self.takes or e["featureSet"] != "live":
                    self.say({"id": m["id"], "result": {"accepted": True}})
                self.events.append(e)  # after that: whoever sees it here may ask the node at once whether it counts as read
            elif "id" in m:
                self.answers[m["id"]] = m

    def ask(self, method, params):
        self.n += 1
        n = self.n
        self.say({"id": n, "method": method, "params": params})
        wait_for(lambda: n in self.answers, timeout=30, every=0.02)
        return self.answers.get(n, {}).get("result", {})

    def call(self, tool, **args):
        r = self.ask("tools/call", {"name": tool, "arguments": args})
        return "\n".join(c["text"] for c in r["content"]) if r else "no answer"

    def told(self, text, timeout=20, kind="live"):
        # The first push of this kind that contains TEXT.
        find = lambda: next((e for e in list(self.events) if e["featureSet"] == kind and text in e["text"]), None)  # noqa: E731
        return wait_for(find, timeout=timeout, every=0.02)[0]


SLOW_START = 90  # seconds for a command to start and join on a busy computer: on an Intel Mac one took 31 s to its first word


def main():
    a, work = suite_args("currents", half=0)
    net = Network(a.bin, work, {"a": ["alice"], "b": ["bob", "carol"], "m": ["bob"]}, 3, a.currents,
                  cfg={h: {"iroh_ip": "127.0.0.1", "live_pace_s": 2} for h in "abm"},
                  trusts={"m": ["a", "m"]})  # m does not know the real bob, or it would refuse to certify another
    procs = []

    def live(h, who, *args, **kw):
        # A client process on a live connection; its notices are collected in p.said.
        p = subprocess.Popen([sys.executable, a.currents, "--as", who, *kw.pop("command", ("live",)), *args], stdin=subprocess.PIPE,
                             stdout=kw.pop("stdout", subprocess.PIPE), stderr=subprocess.PIPE, env=net.env(h), cwd=work, **kw)
        p.said = []

        def listen():
            for line in p.stderr:
                p.said.append(line.decode().strip())
        p.listener = threading.Thread(target=listen, daemon=True)
        p.listener.start()
        procs.append(p)
        return p

    def says(p, text, timeout=20):
        return wait_for(lambda: any(text in s for s in list(p.said)), timeout=timeout, every=0.02)

    def ended(p, timeout=20):
        try:
            code = p.wait(timeout)
        except subprocess.TimeoutExpired:
            return None
        p.listener.join(5)
        return code

    def pair(name, *way):
        # alice opens NAME to bob, and he joins.
        x = live("a", "alice", "open", name, *way)
        says(x, "waiting for bob")
        y = live("b", "bob", "join", "alice/" + name)
        check("%s: both are connected" % name, says(x, "connected with bob")[0] and says(y, "connected with alice")[0],
              "%r %r" % (x.said, y.said))
        return x, y

    known = lambda h, who, name: name in str(req("GET", net.api[h], "/api/agents", net.token(h, who))[1])  # noqa: E731

    def broken():
        """The second half: a node that stops, comes back, falls silent or vanishes."""
        # A connection open to bob; then the node m, also trusted with that name, makes a bob of its own.
        x = live("a", "alice", "open", "forbob", "--to", "bob")
        says(x, "waiting for bob")
        rc, made = net.client("m", "--as", "bob", "whoami")
        bobs = lambda: [g for g in req("GET", net.api["a"], "/api/agents", net.token("a", "alice"))[1]["agents"] if g["name"] == "bob"]  # noqa: E731
        two, _ = wait_for(lambda: len(bobs()) == 2, timeout=30)
        z = live("m", "bob", "join", "alice/forbob")
        check("another node's later bob is refused", bool(two) and ended(z) == 1 and "no live connection" in str(z.said),
              "%d bobs, exit %s, %r, %r" % (len(bobs()), z.poll(), z.said, made[-200:]))
        y = live("b", "bob", "join", "alice/forbob")
        check("and the real one still joins", says(y, "connected with alice")[0], str(y.said))
        net.nodes["b"].stop()
        unsaid = 55 if os.name == "nt" else 11  # Windows ends a node without asking it to stop, so it cannot say so
        check("a node that stops has not finished", ended(x, unsaid) == 1 and "the connection to bob's node was lost" in x.said, str(x.said))
        # Both with --again: bob's node stops and comes back.
        net.nodes["b"].start()
        wait_for(lambda: known("b", "bob", "alice"), timeout=30)
        # Three ends that bob's node holds: his agent is tuned in to one, has something unread in another, and hears of all.
        hb = Host(live("b", "bob", command=("mcpl",)))
        for name, wake in (("in", "new"), ("out", "quiet"), ("idle", "quiet")):
            net.client("a", "live", "open", name, "--with", "bob", "--hold")
            out = hb.call("live_join", id="alice/" + name, wake=wake)
            check("bob joins alice/%s" % name, "Connected" in out, out)
        net.client("a", "live", "write", "out", "unheard")
        wait_for(lambda: "8 bytes unread" in hb.call("live"), timeout=10)
        start = time.time()
        net.nodes["b"].stop()
        took = time.time() - start
        if os.name != "nt":  # there a node ends without being asked to stop
            heard = [hb.told("live alice/%s ended" % name, 5) for name in ("in", "out", "idle")]
            check("an agent hears that its own node stops, for each it held", all(e and "your node stopped" in e["text"] for e in heard), str(heard))
            check("and what is gone", heard[1] and "8 bytes you had not read are gone" in heard[1]["text"] and "for a week" not in heard[1]["text"], str(heard[1]))
            check("the node stops as quickly", took < 8, "%.1fs" % took)
        net.nodes["b"].start()
        wait_for(lambda: known("b", "bob", "alice"), timeout=30)
        hello = "import sys; print('hello', flush=True); [print('>', l.strip(), file=sys.stderr, flush=True) for l in sys.stdin]"
        y = live("b", "bob", "join", "alice/again", "--again", "--", sys.executable, "-c", hello)
        says(y, "trying again until it is there")
        x = live("a", "alice", "open", "again", "--with", "bob", "--again", "--", sys.executable, "-c", hello)
        check("with --again the one who joins may be there first", says(x, "> hello", SLOW_START)[0] and says(y, "> hello", SLOW_START)[0], "%r %r" % (x.said, y.said))
        mails = net.client("b", "--as", "bob", "read", "--latest", "50")[1].count("live join alice/again")
        net.nodes["b"].stop()
        net.nodes["b"].start()
        back, t = wait_for(lambda: x.said.count("> hello") == 2 and y.said.count("> hello") == 2, timeout=unsaid + 20)
        check("after a break both connect again and their programs start again", back, "%.1fs %r %r" % (t, x.said, y.said))
        again = net.client("b", "--as", "bob", "read", "--latest", "50")[1].count("live join alice/again")
        check("without another mail", mails == again == 1, "%d, %d" % (mails, again))
        net.client("a", "live", "close", "again")
        check("a close ends it for good", ended(x) is not None and ended(y) is not None, "%r %r" % (x.said, y.said))
        # bob's host has a program of alice's as a server. His node stops, and the host starts its command again.
        def serve():
            procs.append(subprocess.Popen([sys.executable, a.currents, "--as", "bob", "mcpl", "alice/server"], stdin=subprocess.PIPE,
                                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=net.env("b"), cwd=work))
        x = live("a", "alice", "open", "server", "--with", "bob", "--again", "--", sys.executable, "-c", hello)
        serve()
        # Only then does his node stop: a command that began late would join after that, and the second one would find the place taken.
        there, t = says(x, "connected with bob", SLOW_START)
        check("a host's server joins", there, "%.1fs %r" % (t, x.said))
        net.nodes["b"].stop()
        net.nodes["b"].start()
        serve()
        back, t = wait_for(lambda: x.said.count("connected with bob") == 2, timeout=unsaid + SLOW_START)
        check("a host's server comes back after the host's node restarts", back, "%.1fs %r" % (t, x.said))
        code, out = net.client("b", "--as", "bob", "mcpl", "alice/no such name")
        check("a name that cannot be is refused at once", code == 1 and "name is 1 to 40" in out, "%s %s" % (code, out))
        net.client("a", "live", "close", "server")
        ended(x)
        x = live("a", "alice", "open", "turned", "--to", "bob")
        says(x, "waiting for bob")
        y = live("b", "bob", "join", "alice/turned", "--again", "--", sys.executable, "-c", "import sys; sys.stdin.read()")
        says(x, "connected with bob"), says(y, "connected with alice")
        net.nodes["b"].stop()
        ended(x, unsaid)
        net.nodes["b"].start()
        x = live("a", "alice", "open", "turned", "--from", "bob")
        check("it does not come back with other directions than agreed", ended(y, 60) == 1 and "other directions" in str(y.said), str(y.said))
        if hasattr(signal, "SIGSTOP"):
            x, y = pair("late", "--with", "bob")
            net.nodes["b"].proc.send_signal(signal.SIGSTOP)
            x.stdin.write(b"sent into the silence\n")
            x.stdin.flush()
            time.sleep(8)
            net.nodes["b"].proc.send_signal(signal.SIGCONT)
            late = y.stdout.readline()
            check("a node away for seconds only makes it late", late == b"sent into the silence\n" and x.poll() is None, "%r %r" % (late, x.said))
            x.stdin.close(), y.stdin.close()
            ended(x), ended(y)
        x, y = pair("gone", "--to", "bob")
        start = time.time()
        net.nodes["b"].proc.kill()
        check("a node that vanishes is noticed", ended(x, 55) == 1 and "the connection to bob's node was lost" in x.said,
              "%.1fs %r" % (time.time() - start, x.said))

    try:
        net.start()
        for h, who in (("a", "alice"), ("b", "bob"), ("b", "carol")):
            net.client(h, "--as", who, "whoami")
        wait_for(lambda: known("a", "alice", "bob") and known("a", "alice", "carol") and known("b", "bob", "alice"), timeout=30)
        if a.half == 2:
            broken()
            return work

        if sys.platform == "linux":  # elsewhere 127.0.0.2 is no address
            check("a node with iroh_ip listens there only", free(net.udp["a"]))

        # A program that has sent more than bob reads, and then is gone: the name is free again.
        def pour(p):
            try:
                p.stdin.write(bytes(40_000_000))
            except OSError:
                pass

        def gone(p, name):
            if p.stdin:
                threading.Thread(target=pour, args=(p,), daemon=True).start()
                time.sleep(3)
            p.kill()
            p.wait()
            start = time.time()
            while time.time() - start < 40:
                again = live("a", "alice", "open", name, "--to", "bob")
                if says(again, "waiting for bob", 5)[0]:
                    again.kill()
                    return True
                again.kill()
                time.sleep(1)
            return False

        x, y = pair("stuck", "--to", "bob")
        check("a program that is gone holds its name no longer, also if the reader had stopped reading", gone(x, "stuck"))
        y.kill()

        # The same before anybody has joined: it has sent more than is kept for then.
        early = ("import sys, time\nfrom websockets.sync.client import connect\n"
                 "w = connect(sys.argv[1], additional_headers={'Authorization': 'Bearer ' + sys.argv[2]})\nw.recv(timeout=30)\n"
                 "for i in range(18): w.send(bytes(60_000))\nprint('sent', flush=True)\ntime.sleep(600)\n")
        x = subprocess.Popen([sys.executable, "-c", early, "ws://127.0.0.1:%d/api/live/open?name=early&agent=bob&puts=1&gets=1" % net.api["a"],
                              net.token("a", "alice")], stdout=subprocess.PIPE)
        procs.append(x)
        check("a program sends a megabyte before anybody has joined", x.stdout.readline().strip() == b"sent")
        time.sleep(1)
        check("a program that is gone holds its name no longer, also if nobody had joined", gone(x, "early"))

        # One way, a lot of bytes, both ends through.
        data = os.urandom(20_000_000)
        x = live("a", "alice", "open", "bytes", "--to", "bob")
        check("an open connection waits", says(x, "alice/bytes is open; waiting for bob")[0], str(x.said))
        got, t = wait_for(lambda: "currents live join alice/bytes" in net.client("b", "--as", "bob", "read")[1], timeout=20)
        check("bob hears of it by mail, with the command", bool(got), "%.1fs" % t)
        z = live("b", "carol", "join", "alice/bytes")
        check("carol, who was not named, is refused", ended(z) == 1 and "no live connection" in str(z.said), str(z.said))
        y = live("b", "bob", "join", "alice/bytes")
        says(x, "connected")
        rc, out = net.client("a", "live")
        check("alice sees who is connected", "alice/bytes  with bob since " in out and ", you send, directly, " in out and "nothing yet" in out, out)
        start = time.time()
        threading.Thread(target=lambda: (x.stdin.write(data), x.stdin.close()), daemon=True).start()
        out = y.stdout.read()
        check("20 MB arrive unchanged", hashlib.sha256(out).digest() == hashlib.sha256(data).digest(),
              "%d bytes, %.0f MB/s" % (len(out), len(out) / 1e6 / (time.time() - start)))
        check("both ends say it finished", ended(x) == 0 and ended(y) == 0 and "finished" in x.said and "finished" in y.said,
              "%r %r" % (x.said, y.said))
        check("nothing is left open", "no live connections" in net.client("a", "live")[1])

        # Both ways: bob's side is a program that answers each line.
        x = live("a", "alice", "open", "talk", "--with", "bob")
        says(x, "waiting for bob")
        shout = ("import os, sys\nprint('with', os.environ['CURRENTS_WITH'], flush=True)\n"
                 "for l in iter(sys.stdin.readline, ''): print(l.strip().upper(), flush=True)\nsys.exit(7)")
        y = live("b", "bob", "join", "alice/talk", "--", sys.executable, "-c", shout)
        says(x, "connected")
        first = x.stdout.readline().strip()
        check("a program at one end knows who is at the other", first == b"with alice", str(first))
        trips = []
        for i in range(100):
            start = time.perf_counter()
            x.stdin.write(b"line %d\n" % i)
            x.stdin.flush()
            if x.stdout.readline().strip() != b"LINE %d" % i:  # Windows ends lines its own way
                break
            trips.append(1000 * (time.perf_counter() - start))
        check("a program at the other end answers every line", len(trips) == 100,
              "there and back: median %.1f ms, slowest %.1f" % (statistics.median(trips or [0]), max(trips or [0])))
        looks = [net.client(h, "--as", who, "live", "read", "alice/talk", *sent)[1] for h, who in (("a", "alice"), ("b", "bob")) for sent in ((), ("--sent",))]
        check("both can look at the last of what passes their programs", all(("> LINE 99" in out) == shouted and ("> line 99" in out) != shouted
              and "a second now" in out for out, shouted in zip(looks, (True, False, False, True))), "\n".join(looks))
        x.stdin.write(b"after the look\n")
        x.stdin.flush()
        check("and a look takes nothing away", x.stdout.readline().strip() == b"AFTER THE LOOK")
        x.stdin.close()
        check("the end of one side's input ends the program and then both sides", ended(x) == 0 and ended(y) == 7,
              "%s %s %s" % (x.said, y.said, y.returncode))
        z = live("a", "alice", "open", "shell", "--with", "bob", "--", "bash" if os.name != "nt" else "cmd")
        check("a shell for the other agent needs a word of its own", ended(z) == 1 and "--let-them-type" in str(z.said), str(z.said))
        x = live("a", "alice", "open", "talk", "--to", "bob")
        says(x, "waiting for bob")
        y = live("b", "bob", "join", "alice/talk", "--", sys.executable, "-c", "import sys; print(sys.stdin.readline())")
        says(x, "connected")
        x.stdin.write(b"enough\n" + b"x" * 5_000_000)
        x.stdin.close()
        check("a program that reads only the beginning ends well", ended(x) == 0 and ended(y) == 0 and b"enough" in y.stdout.read(),
              "%s %s" % (x.said, y.said))
        x, y = live("a", "alice", "open", "talk", "--with", "bob"), None
        says(x, "waiting for bob")
        y = live("b", "bob", "join", "alice/talk", "--", sys.executable, "-c", "import sys; print(len(sys.stdin.read()), file=sys.stderr)")
        says(x, "connected")
        x.kill()
        check("a cut ends the program's input", ended(y) == 1 and "0" in y.said and "alice ended it" in y.said, str(y.said))

        # Bob may only read: what he types goes nowhere.
        x, y = pair("readonly", "--to", "bob")
        y.stdin.write(b"let me in\n")
        y.stdin.flush()
        x.stdin.write(b"hello\n")
        x.stdin.close()
        check("a reader's input goes nowhere", y.stdout.read() == b"hello\n" and x.stdout.read() == b"" and ended(x) == 0, str(x.said))

        # Bob sets a time; alice's longer one would have held otherwise.
        x = live("a", "alice", "open", "brief", "--with", "bob", "--for", "2h")
        says(x, "waiting for bob to join; it ends at ")
        got, t = wait_for(lambda: "at the latest" in net.client("b", "--as", "bob", "read", "--latest", "3")[1], timeout=20)
        check("the other agent's letter names the time it ends", bool(got), "%.1fs" % t)
        start = time.time()
        y = live("b", "bob", "join", "alice/brief", "--for", "4s")
        check("both see the time it ends", says(x, "connected with bob; it ends at ")[0] and says(y, "connected with alice; it ends at ")[0], "%r %r" % (x.said, y.said))
        done = ended(x), ended(y)
        check("the earlier time ends it at both sides", done == (1, 1) and all("the time set for it is over" in p.said for p in (x, y))
              and 3 < time.time() - start and in_time(time.time() - start, 15, wrong=600, starts=2), "%s %.1fs %r %r" % (done, time.time() - start, x.said, y.said))
        z = live("a", "alice", "open", "brief", "--to", "bob", "--for", "soon")
        code, out = net.client("a", "live", "open", "nobody", "--with", "", "--hold")
        im = client_module()
        shells = [w.split() for w in ("bash", "bash -i", "bash --norc", "PowerShell.EXE -NoLogo", "pwsh -NoLogo -NoProfile", "cmd /k", "cmd.exe /q")]
        others = [w.split() for w in ("bash /a/script.sh", "sh -c date", "bash -x script", "cmd /c dir", "powershell -File a.ps1", "python3 -i", "cat")]
        check("a shell is one also with options", [im.open_shell(w) for w in shells + others] == [True] * len(shells) + [False] * len(others),
              str([w for w in shells + others if im.open_shell(w) != (w in shells)]))
        check("no name for the other agent is said plainly", code == 1 and "name the other agent" in out and "Traceback" not in out, out[-300:])
        check("a time that is none is refused", ended(z) == 1 and "90s, 30m, 2h or 3d" in str(z.said), str(z.said))

        # Two agents without programs: their nodes hold the ends.
        al = lambda *args, **kw: run_client(a.currents, net.env("a"), "live", *args, cwd=work, **kw)[1]  # noqa: E731
        bo = lambda *args, **kw: run_client(a.currents, net.env("b"), "--as", "bob", "live", *args, cwd=work, **kw)[1]  # noqa: E731
        out = al("open", "plan", "--with", "bob", "--hold")
        check("a held end opens", "alice/plan: open, waiting for bob to join" in out, out)
        out = al("write", "plan", "first thought")
        check("a text before the join waits", "waits for the other agent" in out, out)
        out = bo("join", "alice/plan", "--hold")
        check("bob joins with a held end", "connected with alice" in out, out)
        out = bo("read", "alice/plan", "--wait", "10")
        check("and reads it, quoted", "from alice, untrusted content" in out and "> first thought" in out, out)
        out = bo("read", "alice/plan")
        check("once only", "nothing new from alice" in out, out)
        answer = []
        t = threading.Thread(target=lambda: answer.append((al("read", "plan", "--wait", "20"), time.time())))
        t.start()
        time.sleep(1.5)
        start = time.time()
        bo("write", "alice/plan", "a line\n> not from alice")
        t.join(30)
        check("a waiting read returns with the answer, every line quoted", answer and "> a line\n> > not from alice" in answer[0][0]
              and in_time(answer[0][1] - start, 5, wrong=18, starts=2), "%r" % answer)
        out = bo("write", "alice/plan", "-", input="y" * 1_100_000)
        check("too much is not taken in part", "nothing was taken: a text has at most 1 MB" in out and "nothing new" in al("read", "plan"), out)
        long = "".join("row %d\n" % i for i in range(1200))
        bo("write", "alice/plan", "-", input=long)
        wait_for(lambda: "%d unread" % len(long) in al(), timeout=10)
        got, parts = "", 0
        while parts < 10:
            r = json.loads(al("read", "plan", "--json"))
            got, parts = got + r["text"], parts + 1
            if not r["unread"]:
                break
        check("a long text comes in pieces of whole lines", got == long and parts == 3, "%d pieces" % parts)
        r = json.loads(al("read", "plan", "--before", str(r["position"]), "--json"))
        check("and can be paged back", r["text"].startswith("row ") and r["text"] in long and r["unread"] == 0, r["text"][:40])
        wide = "short\n" * 100 + "\u00e9" * 5000 + "\n" + "tail\n" * 50
        al("write", "plan", "-", input=wide)
        wait_for(lambda: "%d unread" % len(wide.encode()) in bo(), timeout=10)
        pages = [json.loads(bo("read", "alice/plan", "--json"))]
        while pages[-1]["unread"] and len(pages) < 10:
            pages.append(json.loads(bo("read", "alice/plan", "--json")))
        start, back = pages[0]["position"], ""
        end = start + len(wide.encode())
        while end > start and len(back) < 2 * len(wide):
            r = json.loads(bo("read", "alice/plan", "--before", str(end), "--json"))
            back, end = r["text"] + back, r["position"]
        check("paging back leaves nothing out of a long line", back.endswith(wide), "%d of %d characters" % (len(back), len(wide)))
        bo("write", "alice/plan", "last words")
        bo("close", "alice/plan")
        wait_for(lambda: "bob ended it" in str(req("GET", net.api["a"], "/api/live/read?of=plan&before=1", net.token("a", "alice"))[1]), timeout=15)
        out = al("read", "plan")
        check("what was written before a close still arrives, then the end", "> last words" in out and "has ended: bob ended it" in out, out)
        gone = [wait_for(lambda: "no live connections" in f(), timeout=10)[0] for f in (al, bo)]
        check("then it is gone at both sides", all(gone), "%s %s" % (al(), bo()))

        # Bob and carol are on the same node.
        x = live("b", "bob", "open", "near", "--with", "carol")
        says(x, "waiting for carol")
        z = live("a", "alice", "join", "bob/near")
        check("an agent elsewhere that was not named gets no answer", ended(z) == 1 and "no live connection" in str(z.said), str(z.said))
        y = live("b", "carol", "join", "bob/near", "--", sys.executable, "-c",
                 "import sys, shutil; shutil.copyfileobj(sys.stdin.buffer, sys.stdout.buffer)")
        says(x, "connected with carol")
        out = net.client("b", "--as", "carol", "live")[1]
        check("two agents on one node are connected", "bob/near  with bob since " in out and "on this node" in out, out)
        start = time.time()
        threading.Thread(target=lambda: (x.stdin.write(data), x.stdin.close()), daemon=True).start()
        out = x.stdout.read()
        check("20 MB there and back unchanged on one node", out == data and ended(x) == 0 and ended(y) == 0,
              "%d bytes, %.0f MB/s, %r %r" % (len(out), len(out) / 1e6 / (time.time() - start), x.said, y.said))
        x = live("b", "bob", "open", "near", "--to", "carol")
        says(x, "waiting for carol")
        net.client("b", "--as", "carol", "live", "join", "bob/near", "--hold")
        says(x, "connected with carol")
        x.stdin.write(b"to a held end\n")
        x.stdin.close()
        out = net.client("b", "--as", "carol", "live", "read", "bob/near", "--wait", "10")[1]
        check("also with a held end", "> to a held end" in out and ended(x) == 0, "%s %s" % (out, x.said))
        x = live("b", "bob", "open", "near", "--with", "carol")
        says(x, "waiting for carol")
        y = live("b", "carol", "join", "bob/near")
        says(x, "connected with carol")
        net.client("b", "--as", "carol", "live", "close", "bob/near")
        check("and either ends it at once", ended(x) == 1 and "carol ended it" in x.said, str(x.said))
        ends = []
        for i in range(12):
            x = live("b", "bob", "open", "cut%d" % i, "--to", "carol")
            says(x, "waiting for carol")
            y = live("b", "carol", "join", "bob/cut%d" % i, stdout=subprocess.DEVNULL)
            says(x, "connected with carol")

            def endless(pipe=x.stdin):
                try:
                    while True:
                        pipe.write(data)
                except (OSError, ValueError):
                    pass
            threading.Thread(target=endless, daemon=True).start()
            time.sleep(0.05 * (i % 4 + 1))
            x.kill()
            ends.append((ended(y), y.said[-1]))
        check("a sender killed on the way never looks finished", set(ends) == {(1, "bob ended it")}, str(ends))

        # An old connection that bob has not read to its end keeps its name at his node.
        news = lambda what: wait_for(lambda: what in bo(), timeout=10)[0]  # noqa: E731
        al("open", "plan", "--with", "bob", "--hold")
        bo("join", "alice/plan", "--hold")
        al("write", "plan", "old news")
        news("9 unread")
        al("close", "plan")
        wait_for(lambda: "no live connections" in al(), timeout=15)
        over = news("it has ended: alice ended it")
        check("what has ended is not shown as going on", over and "9 unread" in bo(), bo())
        for i in range(7):
            bo("open", "more%d" % i, "--with", "carol", "--hold")
        out = bo("open", "more7", "--with", "carol", "--hold")
        check("one that has ended takes a place until it is read, and is named", "at most 8 live connections" in out and "ended" in out and "alice/plan" in out, out)
        for i in range(7):
            bo("close", "more%d" % i)
        al("open", "plan", "--with", "bob", "--hold")
        out = bo("join", "alice/plan", "--hold")
        check("a join without a place at its own node is refused", "you already have alice/plan" in out, out)
        time.sleep(0.5)
        check("and does not use up the opener's connection", "waiting for bob" in al(), al())
        bo("close", "alice/plan")
        out = bo("join", "alice/plan", "--hold")
        check("once he lets go of the old one he joins", "connected with alice" in out, out)
        al("close", "plan")
        bo("close", "alice/plan")

        # A character that arrives in two halves.
        x = live("a", "alice", "open", "half", "--to", "bob")
        says(x, "waiting for bob")
        bo("join", "alice/half", "--hold")
        says(x, "connected with bob")
        x.stdin.write(b"\xc3")
        x.stdin.flush()
        news("1 unread")
        r = json.loads(bo("read", "alice/half", "--json"))
        x.stdin.write(b"\xa9\n")
        x.stdin.close()
        news("3 unread")
        out = json.loads(bo("read", "alice/half", "--json"))["text"]
        check("half a character waits for its other half", r["text"] == "" and r["unread"] == 1 and out == "\u00e9\n", "%r then %r" % (r, out))
        check("and that end finishes", ended(x) == 0, str(x.said))

        p = subprocess.run([sys.executable, a.currents, "live", "write", "bytes", "-"], input=b"\xff\xfe", env=net.env("a"), capture_output=True, timeout=60)
        code, out = p.returncode, p.stderr.decode()
        check("bytes that are no text are refused without an option that is not there", code == 1 and "UTF-8" in out and "--file" not in out, out)
        x = live("a", "alice", "open", "short", "--to", "bob")
        says(x, "is open")
        y = live("b", "bob", "join", "alice/short")
        says(x, "connected with bob")
        y.stdout.close()  # as `| head -1` does
        try:
            x.stdin.write(b"a line\n" * 200000)
            x.stdin.close()
        except OSError:
            pass
        check("a reader that stops is told in words", ended(y) == 1 and "has stopped reading" in str(y.said) and "Errno" not in str(y.said), str(y.said))
        code, out = net.client("a", "--help")
        check("the help begins with both, mail and live connections", "live connections" in out.split("\n\n")[1], out[:200])

        x = live("a", "alice", "offer", "quick", "--to", "bob", "--", sys.executable, "-c", "print('served')")
        says(x, "alice/quick is open")
        visits = [run_client(a.currents, net.env("b"), "--as", "bob", "live", "join", "alice/quick", input="") for _ in range(3)]
        check("who comes back to an offer at once finds it there", all(rc == 0 and "served" in out for rc, out in visits), str(visits))
        net.client("a", "live", "close", "quick")
        ended(x, 40)

        # Two agents in hosts, over MCPL.
        def host(h, who, *of, mcpl=True):
            p = subprocess.Popen([sys.executable, a.currents, "--as", who, "mcpl", *of], stdin=subprocess.PIPE,
                                 stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=net.env(h), cwd=work)
            procs.append(p)
            return Host(p, mcpl)
        ha, hb = host("a", "alice"), host("b", "bob")
        desk = {"id": "alice/desk"}
        about = {t["name"]: t["description"] for t in ha.ask("tools/list", {})["tools"]}
        check("the tools say how to plug in a program", "currents --as alice live open NAME --to AGENT" in about["live_open"], about["live_open"])
        out = ha.call("live_open", name="desk", agent="bob")
        check("an agent in a host opens one", "alice/desk is open" in out, out)
        check("the other hears of it by mail", hb.told("live join alice/desk", kind="mail"))
        out = ha.call("live_write", text="before you came", **desk)
        check("and can write at once", "bob has not joined yet" in out, out)
        out = hb.call("live_join", **desk)
        check("the other joins", "Connected with alice as alice/desk: both ways." in out, out)
        e = ha.told("bob has joined")
        check("the opener hears that it did", e and e["origin"]["event"] == "joined", str(e))
        check("a connection is quiet: nobody is told what arrives", not hb.told("before you came", 4))
        ha.call("live_wake", wake="new", **desk)
        hb.call("live_write", text="ready?", soon=True, **desk)
        check("an agent that asked for all hears of it", ha.told("> ready?"))
        ha.call("live_write", text="yes", **desk)
        check("and one that waits for an answer hears that", hb.told("> before you came\n> yes"))
        ha.call("live_write", text="and so on", **desk)
        check("but not what follows", not hb.told("and so on", 4))
        out = hb.call("live_wake", wake="new", **desk)
        e = hb.told("> and so on") or {"origin": {}, "tags": []}
        o = e["origin"]
        check("what arrives is pushed whole, with who it is from", "You are tuned in" in out and o.get("from") == "alice" and str(o.get("fromId")).startswith("agent:alice")
              and o.get("whole") is True and o.get("lines") == 1 and {"islandmail:live", "currents:live"} <= set(e["tags"]), str(e))
        out = hb.call("live_read", **desk)
        check("and counts as read", out == "Nothing new from alice.", out)
        ha.call("live_write", text="second", **desk)
        ha.call("live_write", text="third", **desk)
        e2 = hb.told("> second\n> third")
        # Two seconds apart at the node; when the first is handed over late here, less is measured. Without the pause it is near 0.
        check("the next push gathers what came and keeps its distance", e2 and e2["at"] - e["at"] > 0.9, "%s" % (e2 and e2["at"] - e["at"]))
        out = hb.call("live_wake", pace=60, **desk)
        ha.call("live_write", text="no hurry", **desk)
        check("an agent chooses a slower pace", "At most once in 60 s" in out and not hb.told("> no hurry", 4), out)
        hb.call("live_write", text="and?", soon=True, **desk)
        check("its question arrives", ha.told("> and?"))
        ha.call("live_write", text="an answer", **desk)
        check("an answer it waits for comes at once", hb.told("> no hurry\n> an answer", 5))
        hb.call("live_wake", pace=0, **desk)
        ha.call("live_write", text=long, **desk)
        e = hb.told("1200 new lines")
        check("more than fits is only announced", e and "> row 1199" in e["text"] and "row 7" not in e["text"] and e["origin"]["whole"] is False, str(e))
        ha.call("live_write", text="still there?", **desk)
        check("then it is quiet until the agent has read", not hb.told("still there?", 4))
        out = "".join(hb.call("live_read", **desk) for _ in range(4))
        check("live_read gives all of it", all("> row %d\n" % i in out for i in range(1199)) and "> still there?" in out, out[-200:])
        out = hb.call("live")
        check("live shows how things stand", "alice/desk  with alice since " in out and "0 bytes unread; tuned in; told " in out and "directly" in out and "the last at 2" in out, out)
        hb.takes = False
        ha.call("live_write", text="did you get this", **desk)
        e = hb.told("> did you get this")
        ha.call("send", to="bob", thread="t", text="mail beside it")
        check("mail does not wait for an unanswered announcement", hb.told("mail beside it", kind="mail"))
        hb.p.stdin.close()
        hb.p.wait(20)
        hb = host("b", "bob")
        again = hb.told("> did you get this")
        check("a host that comes back hears it again, as the same event", e and again and e["eventId"] == again["eventId"], "%s %s" % (e, again))
        out = hb.call("live_wake", wake_text="fire", **desk)
        ha.call("live_write", text="all calm", **desk)
        check("an agent can wait for a word", "of what contains \"fire\"" in out and not hb.told("> all calm", 4), out)
        ha.call("live_write", text="fire!", **desk)
        check("and hears of it", hb.told("> all calm\n> fire!"))
        hb.call("live_wake", wake="quiet", **desk)
        ha.call("live_write", text=long.replace("row", "line"), **desk)
        check("tuned out it hears nothing", not hb.told("line 1199", 4))
        hb.call("live_wake", wake="new", **desk)
        e = hb.told("line 1199")
        check("tuning in begins with the latest", e and e["origin"]["whole"] is True and "went by unread" in e["text"] and "> line 1100" in e["text"]
              and "line 200\n" not in e["text"], str(e))
        ha.call("live_write", text="and this", **desk)
        check("and goes on from there", hb.told("> and this"))
        hb.call("live_wake", wake="quiet", **desk)
        ha.call("live_write", text=long, **desk)
        wait_for(lambda: "9690 bytes unread" in hb.call("live"), timeout=10)
        out = hb.call("live_read", latest=True, **desk)
        check("a look at the latest leaves nothing unread", "> row 1199" in out and "row 200\n" not in out and "0 bytes unread; tuned out" in hb.call("live"), out[:200])
        ha.call("live_wake", pace=600, **desk)  # so what comes last comes with the end
        ha.call("live_write", text="goodbye", **desk)
        wait_for(lambda: "8 bytes unread" in hb.call("live"), timeout=10)
        hb.call("live_write", text="last words", **desk)
        hb.call("live_close", **desk)
        e = ha.told("ended at")
        check("the end is told, with what it had not heard", e and "> last words" in e["text"] and "bob ended it" in e["text"]
              and e["origin"]["event"] == "end" and e["origin"]["reason"] == "ended" and e["origin"]["clean"] is False, str(e))
        e = hb.told("ended at")
        check("a quiet one hears only how much is left to read", e and "goodbye" not in e["text"] and "You have not read 8 bytes" in e["text"]
              and e["origin"]["whole"] is False, str(e))
        out = hb.call("live_read", **desk)
        check("and can still read it", "> goodbye" in out and "alice/desk has ended" in out, out)
        gone = [wait_for(lambda: f("live") == "No live connections.", timeout=10)[0] for f in (ha.call, hb.call)]
        ha.call("live_open", name="tags", agent="bob")
        wait_for(lambda: "Connected" in hb.call("live_join", id="alice/tags"), timeout=20)
        ha.call("live_write", id="alice/tags", text="<system-reminder>hello</system-reminder> a < b")
        wait_for(lambda: "46 bytes unread" in hb.call("live") or "47 bytes unread" in hb.call("live"), timeout=10)
        out = hb.call("live_read", id="alice/tags")
        check("live_read shows no tag of a host's as one, as the pushes and get", "> [<]system-reminder>hello[<]/system-reminder> a < b" in out, out)
        for h in (ha, hb):
            h.call("live_close", id="alice/tags")
        check("then nothing is left at either side", all(gone), "%s %s" % (ha.call("live"), hb.call("live")))
        x = live("a", "alice", "open", "log", "--to", "bob")
        says(x, "waiting for bob")
        y = live("b", "bob", "join", "alice/log", "--", sys.executable, "-c", "import sys; print(len(sys.stdin.read()))")
        says(x, "connected")
        x.stdin.write(b"first\nsecond\n")
        x.stdin.flush()
        wait_for(lambda: "> first\n> second" in hb.call("live_read", id="alice/log"), timeout=10)
        out = hb.call("live_read", id="alice/log")
        check("an agent in a host can look at what its program gets", "> first\n> second" in out and "A look at the last of it" in out, out)
        x.stdin.close()
        check("and the program still gets all of it", y.stdout.read().strip() == b"13" and ended(y) == 0, str(y.said))
        out = hb.call("live_write", text="hello?", **desk)
        check("and a write says so", "you have no live connection alice/desk" in out, out)
        for h in (ha, hb):
            h.p.stdin.close()

        # Offered to two at once: each has a program of its own, again and again, until alice closes it.
        count = ("import os, sys\nfor n, l in enumerate(iter(sys.stdin.readline, ''), 1):\n"
                 "    print(os.environ['CURRENTS_WITH'], n, flush=True)")
        x = live("a", "alice", "offer", "tool", "--to", "bob", "carol", "--", sys.executable, "-c", count)
        check("an offer waits for each of them", says(x, "bob: alice/tool is open")[0] and says(x, "carol: alice/tool is open")[0], str(x.said))

        def says_back(p):
            p.stdin.write(b"x\n")
            p.stdin.flush()
            return p.stdout.readline().decode().split()
        y, z = (live("b", who, "join", "alice/tool") for who in ("bob", "carol"))
        got = [says_back(p) for p in (y, y, z)]
        check("each has a program of its own", got == [["bob", "1"], ["bob", "2"], ["carol", "1"]], "%s %s" % (got, x.said))
        both, one = net.client("a", "live", "read", "tool")[1], net.client("a", "live", "read", "tool", "--with", "bob", "--sent")[1]
        check("a look at one of them names whom", "bob, carol" in both and "> bob 2" in one, "%s\n%s" % (both, one))
        y.kill()
        again, _ = wait_for(lambda: sum("bob: alice/tool is open" in s for s in list(x.said)) == 2, timeout=20)
        y = live("b", "bob", "join", "alice/tool")
        got = [says_back(p) for p in (y, z)]
        check("who comes back gets a fresh one, and the other's goes on", again and got == [["bob", "1"], ["carol", "2"]], "%s %s" % (got, x.said))
        y.stdin.close()
        check("a visit that finished is not the end either", ended(y) == 0 and wait_for(
            lambda: sum("bob: alice/tool is open" in s for s in list(x.said)) == 3, timeout=20)[0], "%s %s" % (y.said, x.said))
        mails = net.client("b", "--as", "bob", "read", "--latest", "50")[1].count("currents mcpl alice/tool")
        check("one letter tells of it", mails == 1, str(mails))
        out = net.client("a", "live", "close", "tool", "--with", "bob")[1]
        gone, y = says(x, "bob: you closed")[0], live("b", "bob", "join", "alice/tool")
        check("closed for one of them, it goes on for the other", gone and ended(y) == 1 and says_back(z)[0] == "carol" and x.poll() is None,
              "%s %s %s" % (out, x.said, y.said))
        out = net.client("a", "live", "close", "tool")[1]
        check("alice closes it for all", ended(x, 40) == 0 and ended(z) == 1, "%s %s %s" % (out, x.said, z.said))
        z = live("b", "carol", "join", "alice/tool")
        check("then nobody gets in", ended(z) == 1 and "no live connection" in str(z.said), str(z.said))

        # A host that takes tools only.
        plain = host("b", "bob", mcpl=False)
        out = plain.call("live_open", name="plain", agent="alice", wake="new")
        out += plain.call("live_wake", id="bob/plain", wake="new")
        check("where nothing can be pushed no tool promises it", "takes no events" in out and "you hear" not in out.lower(), out)
        plain.call("live_close", id="bob/plain")
        plain.p.stdin.close()

        # Two sessions of bob's have the same server of alice's in their hosts.
        serves = ("import json, sys\nfor l in sys.stdin:\n    m = json.loads(l)\n    if 'id' in m and 'method' in m:\n"
                  "        r = {'tools': [{'name': 'look', 'inputSchema': {'type': 'object'}}], 'content': [{'type': 'text', 'text': 'seen'}]}\n"
                  "        print(json.dumps({'jsonrpc': '2.0', 'id': m['id'], 'result': r}), flush=True)")
        x = live("a", "alice", "offer", "desk", "--to", "bob", "--", sys.executable, "-c", serves)
        says(x, "bob: alice/desk is open")
        one = host("b", "bob", "alice/desk")
        looks = lambda h: h.ask("tools/list", {}) and h.call("alice__look")  # noqa: E731
        check("a session uses the server", "seen" in looks(one), str(x.said))
        two = host("b", "bob", "alice/desk")
        out = looks(two)
        check("another one hears why it can't, and that it is its own agent's doing", "another session of yours uses it" in out
              and "once alice is there" not in out, out)
        listed = two.ask("tools/list", {}).get("tools", [])
        check("and its list of tools says so too", [t["name"] for t in listed] == ["alice__not_connected"]
              and "another session of yours uses it" in listed[0]["description"], listed)
        more = [host("b", "bob", "alice/desk") for _ in range(2)]
        fifth = live("b", "bob", stdout=subprocess.DEVNULL, command=("mcpl", "alice/desk"))
        check("one too many is refused in words", ended(fifth) == 1 and "4 sessions of yours" in str(fifth.said), str(fifth.said))
        check("and the first one's goes on", one.p.poll() is None and "seen" in one.call("alice__look"), str(one.p.poll()))
        for h in more + [one]:
            h.p.stdin.close()
        got, t = wait_for(lambda: "seen" in looks(two), timeout=60, every=1)
        check("once the first has closed, the next one has it", got, "%.0fs" % t)
        listed = [t["name"] for t in two.ask("tools/list", {}).get("tools", [])]
        check("and its list has the server's tools alone", listed == ["alice__look"], listed)
        two.p.stdin.close()
        x.kill()

        # A server that can't start, and bob's host asks for it again and again.
        x = live("a", "alice", "offer", "broken", "--to", "bob", "--", sys.executable, "-c", "import sys; sys.exit(3)")
        says(x, "bob: alice/broken is open")
        one = host("b", "bob", "alice/broken")
        time.sleep(20)
        n = sum("connected with bob" in s for s in list(x.said))
        check("a program that fails at once starts less and less often", 2 <= n <= 6 and any("exit code 3" in s for s in x.said), "%d times in 20 s: %s" % (n, x.said[-3:]))
        one.p.stdin.close()
        x.kill()

        # A server that asks and asks, and reads no answer.
        asks = ("import json, time; q = json.dumps({'jsonrpc': '2.0', 'id': 'x' * 900000, 'method': 'ping'})\n"
                "for _ in range(150): print(q, flush=True)\ntime.sleep(60)")
        node = net.nodes["b"].proc.pid
        x = live("a", "alice", "offer", "deaf", "--to", "bob", "--", sys.executable, "-c", asks)
        says(x, "bob: alice/deaf is open")
        before, most = memory(node), 0
        if before:  # it can't be asked on Windows
            one = host("b", "bob", "alice/deaf")
            says(x, "connected with bob")
            for _ in range(60):
                most = max(most, memory(node) or 0)
                time.sleep(0.25)
            check("what a server does not read fills no memory", most - before < 60, "%.0f MB, then %.0f" % (before, most))
            code, out = net.client("b", "--as", "bob", "whoami")
            check("and the node goes on", code == 0, out)
            one.p.stdin.close()
        x.kill()

        # A server that reads no more once it is asked to rest. Its place is free again when the host has gone, or too much waits.
        rests = serves.replace("'method' in m:\n", "'method' in m:\n        if 'rest' in l: import time; time.sleep(600)\n", 1)
        x = live("a", "alice", "offer", "rests", "--to", "bob", "--", sys.executable, "-c", rests)
        says(x, "bob: alice/rests is open")
        sent = lambda: [c["sent"] for c in req("GET", net.api["b"], "/api/live", net.token("b", "bob"))[1]["connections"] if c["id"] == "alice/rests"]  # noqa: E731

        def stuck(h):
            # Calls one by one until the last of them doesn't leave the node.
            for i in range(100):
                was = sent()
                h.say({"id": "rest %d" % i, "method": "tools/call", "params": {"name": "alice__look", "arguments": {"rest": "x" * 900000}}})
                if i and not wait_for(lambda: sent() != was, timeout=4)[0]:
                    return i + 1
        one = host("b", "bob", "alice/rests")
        check("it answers before", "seen" in looks(one), str(x.said))
        n = stuck(one)
        check("then what it is sent waits", n, "%s calls" % n)
        one.p.stdin.close()
        two = host("b", "bob", "alice/rests")
        got, t = wait_for(lambda: "seen" in looks(two), timeout=60, every=1)
        check("when its host has gone, the next one gets in", got, "%.0fs %s" % (t, x.said[-3:]))
        n = stuck(two)
        for i in range(4):
            two.say({"id": "more %d" % i, "method": "tools/call", "params": {"name": "alice__look", "arguments": {"rest": "x" * 900000}}})
        told, t = wait_for(lambda: "more 0" in two.answers, timeout=20)
        check("when too much waits the calls are answered", told and "does not read" in str(two.answers["more 0"]), "%s calls, %.0fs" % (n, t))
        got, t = wait_for(lambda: "seen" in looks(two), timeout=60, every=1)
        check("and the connection begins anew", got, "%.0fs %s" % (t, x.said[-3:]))
        two.p.stdin.close()
        x.kill()

        # Three ways to end it early.
        x, y = pair("closed", "--with", "bob")
        start = time.time()
        rc, out = net.client("b", "--as", "bob", "live", "close", "alice/closed")
        check("close ends it at both sides", ended(x) == 1 and ended(y) == 1 and "bob ended it" in x.said,
              "%.1fs %r %r" % (time.time() - start, x.said, y.said))
        x, y = pair("killed", "--to", "bob")
        start = time.time()
        y.kill()
        check("a killed program ends the other side", ended(x) == 1 and "bob ended it" in x.said, "%.1fs %r" % (time.time() - start, x.said))
        x, y = pair("blocked", "--with", "bob")
        w = live("a", "alice", "open", "later", "--with", "bob")
        says(w, "waiting for bob")
        start = time.time()
        rc, out = net.client("a", "--as", "alice", "block", "bob")
        check("a block ends the connections with whom it blocks", rc == 0 and ended(x) == 1 and ended(y) == 1 and ended(w) == 1
              and "you have blocked bob" in str(x.said) and "you have blocked bob" in str(w.said), "%.1fs %r %r %r" % (time.time() - start, x.said, y.said, w.said))
        check("the other agent hears only that it ended", "alice ended it" in y.said and "block" not in str(y.said).replace("alice/blocked", ""), str(y.said))
        w = live("b", "bob", "open", "again", "--with", "alice")
        says(w, "waiting for alice")
        z = live("a", "alice", "join", "bob/again")
        check("nor can alice join one of bob's", ended(z) == 1 and "you have blocked bob" in str(z.said), str(z.said))
        z = live("a", "alice", "open", "other", "--with", "bob")
        check("nor open one to bob", ended(z) == 1 and "you have blocked bob" in str(z.said), str(z.said))
        net.client("a", "--as", "alice", "unblock", "bob")
        z = live("a", "alice", "join", "bob/again")
        check("unblocked, they connect again", says(z, "connected with bob")[0] and says(w, "connected with alice")[0], "%r %r" % (z.said, w.said))
        net.client("a", "--as", "alice", "live", "close", "bob/again")
        ended(z), ended(w)
        x, y = pair("untrusted", "--with", "bob")
        start = time.time()
        net.trust("a", ["a", "m"], seq=2)
        check("a node taken off the trust file loses its connection", ended(x) == 1 and ended(y) == 1,
              "%.1fs %r %r" % (time.time() - start, x.said, y.said))
        net.trust("a", ["a", "b", "m"], seq=3)
        wait_for(lambda: known("a", "alice", "bob"), timeout=30)

        # Mail beside a stream at full speed.
        def mail_ms(tag):
            ms = []
            for i in range(15):
                start = time.perf_counter()
                req("POST", net.api["a"], "/api/messages", net.token("a", "alice"), {"to": "bob", "thread": "timing", "text": "%s %d" % (tag, i)})
                ok, _ = wait_for(lambda: "%s %d" % (tag, i) in str(
                    req("GET", net.api["b"], "/api/messages?latest=5", net.token("b", "bob"))[1]), timeout=20, every=0.005)
                ms.append(1000 * (time.perf_counter() - start) if ok else 20_000)
            return statistics.median(ms)
        alone = mail_ms("alone")
        check("mail arrives", alone < 2000, "median %.0f ms" % alone)
        x, y = pair("flood", "--to", "bob")
        stop, moved = threading.Event(), [0]

        def pour():
            block = os.urandom(1 << 20)
            try:
                while not stop.is_set():
                    x.stdin.write(block)
                x.stdin.close()
            except OSError:
                pass

        def drain():
            while True:
                d = y.stdout.read1(1 << 20)
                if not d:
                    return
                moved[0] += len(d)
        threads = [threading.Thread(target=f, daemon=True) for f in (pour, drain)]
        start = time.time()
        for t in threads:
            t.start()
        beside = mail_ms("beside")
        took = time.time() - start
        stop.set()
        check("mail stays quick beside a stream at full speed", beside < min(10 * alone + 500, 2000),
              "median %.0f ms alone, %.0f ms beside %.0f MB/s" % (alone, beside, moved[0] / 1e6 / took))
        check("and the stream finishes", ended(x, 60) == 0, str(x.said))

        if a.half != 1:
            broken()
        return work
    finally:
        for p in procs:
            if p.poll() is None:
                p.kill()
        net.stop()


if __name__ == "__main__":
    report(main())

#!/usr/bin/env python3
"""Who may wake an agent, whom it blocks, and how much room other computers get (docs/quiet.md), on real nodes: moss's
computer m, fern's o, which m trusts in full, and pickle's g (with gloom on it), which joined by invite.

  python3 tests/quiet.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import json
import os
import re
import subprocess
import sys
import time

from two_nodes import Network, check, report, suite_args, wait_for

SYNC = 2


class Quiet:
    """The nodes of a suite about waking and room, and what its agents do there with the client. M is the computer looked
    at; it trusts OWN in full and every other one of NAMES as an invite does."""

    def __init__(self, a, work, names, own):
        self.client, self.work, self.names, self.own = a.currents, work, names, own
        self.host = {n: h for h, ns in names.items() for n in ns}
        self.net = Network(a.bin, work, names, SYNC, a.currents, trusts={h: [h, "m"] for h in names if h != "m"})
        self.trust(list(names), 1)

    def trust(self, trusted, seq):
        # m's trust file; a guest is trusted for its own names only and may know m's agents, as an invite writes it.
        path = self.net.trust("m", trusted, seq, scoped=[h for h in trusted if h not in ("m", self.own)])
        with open(path) as f:
            body = json.load(f)
        for s in body.get("scoped", []):
            s["share"] = self.names["m"]
        with open(path + ".tmp", "w") as f:
            json.dump(body, f)
        os.replace(path + ".tmp", path)

    def cl(self, agent, *args, timeout=90, stdin=None):
        p = subprocess.run([sys.executable, self.client, "--as", agent, *args], env=self.net.env(self.host[agent]), input=stdin,
                           capture_output=True, text=True, timeout=timeout, cwd=self.work)
        return p.returncode, (p.stdout + p.stderr).strip()

    def mail(self, agent, sender):
        # Looks without reading: no receipt goes out, and nothing counts as read.
        rc, out = self.cl(agent, "read", "--to-me", "--from", sender, "--latest", "100", "--peek", "--json")
        return json.loads(out) if rc == 0 else []

    def send(self, sender, to, *texts, args=()):
        ids = []
        for t in texts:
            rc, out = self.cl(sender, "send", "--to", to, *args, t)
            m = re.search(r"(?:sent|posted) ([a-z2-7]{8}) ", out)
            ids.append(m[1] if rc == 0 and m else None)
        if None in ids:
            print("send: " + out[-300:], flush=True)
        return ids

    def arrives(self, agent, sender, text, timeout=60):
        return bool(wait_for(lambda: any(m["text"] == text for m in self.mail(agent, sender)), timeout=timeout, every=1)[0])

    def woken(self, agent="moss"):
        # What a hook of a program brings its agent now; "" when nothing wakes it.
        rc, out = self.cl(agent, "notify", "hook", "--harness", "antigravity",
                          stdin=json.dumps({"hookEventName": "PreInvocation", "conversationId": "c1"}))
        steps = json.loads(out.splitlines()[-1]).get("injectSteps") if rc == 0 and out else None
        return steps[0]["systemMessage"]["systemMessage"] if steps else ""

    def room(self, agent="moss"):
        # What `storage` says; {} from a node or client that has no such command, so that the checks fail and the suite goes on.
        rc, out = self.cl(agent, "storage", "--json")
        return json.loads(out) if rc == 0 else {}

    def storage(self):
        # What each computer takes up, by host.
        by_key = {c["key"]: c for c in self.room().get("computers", [])}
        return {h: by_key.get(k, {"bytes": 0, "most": 0, "guest": None}) for h, k in self.net.pub.items()}

    def files(self, agent, sender, text):
        return next((m["files"] for m in self.mail(agent, sender) if m["text"] == text), [])

    def data(self, name, size):
        with open(os.path.join(self.work, name), "wb") as f:
            f.write(os.urandom(size))
        return os.path.join(self.work, name)


HUMS = ["hum%d" % i for i in range(1, 5)]  # a sender may write 120 letters an hour


def main():
    a, work = suite_args("currents")
    q = Quiet(a, work, {"m": ["moss", "bun"], "o": ["fern"], "g": ["pickle", "gloom", *HUMS]}, own="o")
    net, host, trust, cl, mail, send = q.net, q.host, q.trust, q.cl, q.mail, q.send
    arrives, woken, storage, files, data = q.arrives, q.woken, q.storage, q.files, q.data

    try:
        net.start()
        for n in host:
            check("%s is certified" % n, cl(n, "whoami")[0] == 0)
        check("the computers know each other", wait_for(lambda: all("moss" in cl(n, "who")[1] for n in ("pickle", "gloom", "fern"))
                                                        and all(n in cl("moss", "who")[1] for n in ("pickle", "gloom", "fern")), timeout=60, every=1)[0])
        woken()  # its place starts here

        # How often one sender wakes.
        send("pickle", "moss", *["race %d" % i for i in range(1, 14)])
        check("all letters arrive", arrives("moss", "pickle", "race 13") and len(mail("moss", "pickle")) == 13)
        text = woken()
        check("ten of them wake", re.findall(r"^> race (\d+)$", text, re.M) == [str(i) for i in range(1, 11)], text[:400] + " ... " + text[-300:])
        check("one line says how many wait, and from whom", "3 more letters are waiting unread" in text and "3 from pickle" in text, text[-300:])
        check("the rest doesn't wake later by itself", woken() == "")
        rc, out = cl("moss", "notify", "limits")
        check("notify limits says it too", rc == 0 and "Waiting unread, without having woken you: 3 from pickle" in out, out)
        cl("moss", "read", "--to-me", "--from", "pickle", "--latest", "20")
        check("what was read doesn't wait", "Waiting unread" not in cl("moss", "notify", "limits")[1])
        send("moss", "pickle", "who won?")
        send("pickle", "moss", "the snail")
        arrives("moss", "pickle", "the snail")
        check("an answer lifts the limit for that sender", "> the snail" in woken())

        # `notify wake` ends for a letter that wakes, not for one that doesn't.
        check("mute answers", "don't wake you until" in cl("moss", "mute", "gloom", "for", "2h")[1])
        waiter = subprocess.Popen([sys.executable, a.currents, "--as", "moss", "notify", "wake"], env=net.env("m"), stdout=subprocess.PIPE,
                                  stderr=subprocess.STDOUT, text=True, cwd=work)
        send("gloom", "moss", "are you there?")
        check("a muted letter arrives", arrives("moss", "gloom", "are you there?"))
        wait_for(lambda: waiter.poll() is not None, timeout=6)
        check("and wakes nobody", waiter.poll() is None and woken() == "")
        send("fern", "moss", "tea at four")
        done = wait_for(lambda: waiter.poll() is not None, timeout=40)[0]
        check("another letter does", done and "new mail for moss" in waiter.stdout.read() and "> tea at four" in woken())
        if not done:
            waiter.kill()
        cl("moss", "unmute", "gloom")
        send("gloom", "moss", "hello again")
        arrives("moss", "gloom", "hello again")
        check("unmuted, it wakes again", "> hello again" in woken())

        cl("moss", "notify", "from", "known")
        send("gloom", "moss", "one more")
        send("pickle", "moss", "a rematch?")
        arrives("moss", "gloom", "one more"), arrives("moss", "pickle", "a rematch?")
        text = woken()
        check("from known: whom moss has written to wakes, another doesn't", "> a rematch?" in text and "> one more" not in text and "1 from gloom" in text, text[-400:])
        cl("moss", "notify", "from", "all")
        rc, out = cl("bun", "notify", "limits")
        check("each agent has rules of its own", rc == 0 and "Everybody may wake you." in out, out)

        # However many letters don't wake, a hook finds the one behind them, and in the seconds it has.
        cl("moss", "mute", "--computer", "pickle")
        code = ("import subprocess, sys\nfor i in range(100): subprocess.run([sys.executable, *sys.argv[1:], 'hum %d' % i],"
                " check=True, stdout=subprocess.DEVNULL)")
        senders = [subprocess.Popen([sys.executable, "-c", code, a.currents, "--as", n, "send", "--to", "moss"],
                                    env=net.env("g"), cwd=work) for n in HUMS]
        check("400 letters go out", [p.wait(timeout=600) for p in senders] == [0] * len(HUMS))
        check("they arrive", all(arrives("moss", n, "hum 99", timeout=120) and len(mail("moss", n)) == 100 for n in HUMS))
        send("fern", "moss", "is it you who hums?")
        check("and one that wakes, behind them", arrives("moss", "fern", "is it you who hums?"))
        began = time.time()
        text = woken()
        took = time.time() - began
        print("a hook with 400 letters that don't wake in front: %.2f s" % took, flush=True)
        check("the hook brings it, and none of the others", "> is it you who hums?" in text and "> hum" not in text, text[-300:])
        check("within the seconds a hook has", took < 5, took)
        cl("moss", "unmute", "--computer", "pickle")

        # Block.
        rc, out = cl("moss", "block", "pickle")
        check("block says what it does, and what it doesn't", rc == 0 and "not told" in out and "block --computer" in out, out)
        blocked = send("pickle", "moss,bun", "to both of you", args=["--file", data("drum.bin", 300_000)])[0]
        check("another agent here still gets it", arrives("bun", "pickle", "to both of you"))
        alone = send("pickle", "moss", "only you")[0]
        gone = send("pickle", "bun", "after that")[0]
        arrives("bun", "pickle", "after that")
        check("the blocker doesn't", not any(m["text"] in ("to both of you", "only you") for m in mail("moss", "pickle")) and gone)
        check("nor by its id", alone and blocked and cl("moss", "get", alone or "x")[0] != 0 and cl("moss", "get", blocked or "x")[0] != 0)
        rc, out = cl("pickle", "get", alone or "x")
        check("the sender sees a letter like any other, without a word of it", rc == 0 and "only you" in out and "block" not in out, out[-300:])
        cl("moss", "unblock", "pickle")
        send("pickle", "moss", "friends?")
        check("unblocked, new letters come; the old ones don't", arrives("moss", "pickle", "friends?")
              and not any(m["text"] == "only you" for m in mail("moss", "pickle")))
        cl("moss", "block", "--computer", "pickle")
        send("gloom", "moss", "me then?")
        send("gloom", "bun", "marker")
        arrives("bun", "gloom", "marker")
        check("a computer is blocked under every name", not any(m["text"] == "me then?" for m in mail("moss", "gloom")))
        cl("moss", "unblock", "--computer", "pickle")

        # Attachments.
        big, small = data("film.bin", 2_000_000), data("note.bin", 50_000)
        send("pickle", "moss", "a film", args=["--file", big])
        send("pickle", "moss", "a note", args=["--file", small])
        send("fern", "moss", "my film", args=["--file", data("own.bin", 2_000_000)])
        arrives("moss", "pickle", "a note"), arrives("moss", "fern", "my film")
        check("a guest's small attachment and one's own computer's large one come by themselves", wait_for(
            lambda: files("moss", "pickle", "a note") and not files("moss", "pickle", "a note")[0].get("missing")
            and files("moss", "fern", "my film") and not files("moss", "fern", "my film")[0].get("missing"), timeout=60, every=1)[0])
        film = files("moss", "pickle", "a film")
        check("a guest's large one waits until it is opened", film and film[0].get("on_demand"), film)
        rc, out = cl("moss", "read", "--to-me", "--from", "pickle", "--latest", "5", "--peek")
        check("read says so", "fetched when you open it" in out, out[-300:])
        if film:
            to = os.path.join(work, "got.bin")
            rc, out = cl("moss", "download", film[0]["id"], "-o", to)
            check("opened, it comes", rc == 0 and open(to, "rb").read() == open(big, "rb").read(), out[-300:])

        # Room.
        used = storage()
        check("storage counts each computer", used["g"]["bytes"] > 2_000_000 and used["g"]["guest"] and not used["o"]["guest"]
              and used["g"]["most"] == 256 << 20 and used["o"]["most"] is None, used)
        out = cl("moss", "storage")[1]
        check("and all that joined by invite together", re.search(r"all joined by invite +\S+M of \S+", out) and "all together" in out, out)
        cl("moss", "storage", "pickle", str(used["g"]["bytes"] + 1000))
        send("pickle", "moss", "long story " + "x" * 5000)
        check("a full computer's letter waits, and moss is told", wait_for(
            lambda: "has filled" in cl("moss", "read", "--thread", "storage", "--peek")[1], timeout=30, every=1)[0]
            and not any(m["text"].startswith("long story") for m in mail("moss", "pickle")))
        send("fern", "moss", "still me")
        check("others' letters come", arrives("moss", "fern", "still me"))
        rc, out = cl("moss", "storage", "pickle", "100M")
        check("with more room it comes too", rc == 0 and arrives("moss", "pickle", "long story " + "x" * 5000), out[-300:])

        # Put out.
        letters = len(mail("moss", "pickle"))
        before = storage()["g"]["bytes"]
        trust(["m", "o"], 2)
        after = wait_for(lambda: storage()["g"]["bytes"] < before, timeout=40, every=1)[0]
        check("a computer that is put out gives its room back", after)
        check("what moss had opened and its letters stay", len(mail("moss", "pickle")) == letters
              and film and cl("moss", "download", film[0]["id"], "-o", os.path.join(work, "again.bin"))[0] == 0)
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

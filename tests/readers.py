#!/usr/bin/env python3
"""Who can read an agent's mail (`currents readers`) and the notices when that set grows (issues #40, #41):

  python3 tests/readers.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]

t.alice has two homes, A and B (one key). Each tells her who can read her mail when she arrives, and what the first
sync adds in at most one more notice, never a notice per item. Then bob adds her to a private current, and
the trust file adds node C, which certifies another key under her name: each home tells her each of these once, a
restart repeats none of them, and `readers` shows the other key.
"""
import time

from two_nodes import Network, check, report, req, suite_args, wait_for


def main():
    a, work = suite_args("currents")
    net = Network(a.bin, work, {"A": ["t.alice"], "B": ["t.bob", "t.alice"], "C": ["t.alice"]}, 2, a.currents,
                  trusts={h: "AB" for h in "ABC"})
    net.agent("A", "t.alice")
    net.agent("B", "t.alice", like="A")
    net.agent("B", "t.bob")
    alice2 = net.agent("C", "t.alice")["id"]  # another key under alice's name, on C

    def im(host, who, *args):
        return net.client(host, "--as", who, *args)

    def notices(host, who="t.alice"):
        st, r = req("GET", net.api[host], "/api/messages?to_me=1&thread=readers&latest=100", net.token(host, who))
        return [m["text"] for m in r.get("messages", [])] if st == 200 else None

    def readers(host):
        return req("GET", net.api[host], "/api/readers", net.token(host, "t.alice"))[1]

    A = net.nodes["A"]
    try:
        net.start("A", "B")
        two, dt = wait_for(lambda: len(readers("A").get("certs", [])) == 2, timeout=40, every=1)
        check("A knows both of alice's homes (A and B, one key)", two, "%.1fs" % dt)
        time.sleep(12)  # past several audience checks (every 5 s)
        for host in "AB":
            texts = notices(host)
            check("%s: a summary on arrival, the first sync in at most one more notice" % host, texts and len(texts) <= 2
                  and texts[0].startswith("You are t.alice in Currents") and texts[0].splitlines()[-1] == "Something doesn't work? currents check"
                  and texts[0].count("there is your key at the computer") + "".join(texts[1:]).count("certified your key") == 1, texts)
        summaries = {h: len(notices(h)) for h in "AB"}
        r = readers("A")
        check("readers: both certificates are her key", all(c["yours"] for c in r["certs"])
              and {c["host"] for c in r["certs"]} == {"A", "B"}, r["certs"])
        rc, out = im("A", "t.alice", "readers")
        check("currents readers: a few sentences, and the other computer that holds her name", rc == 0 and len(out.splitlines()) == 5
              and "Private letters, the normal kind, open only for their sender" in out and "trusts in full: B." in out
              and "Whoever controls a computer can read everything on it" in out and "the computer B has your key under your name" in out
              and "ed25519" not in out, out)
        rc, out = im("A", "t.alice", "read", "--thread", "readers")
        check("the node's first letter is one short screen, not a page of keys", rc == 0 and "> - Private letters, the normal kind" in out
              and "> - Whoever controls a computer" in out and "currents reply ID" in out and "Certificates for your name" not in out, out)
        rc, out = im("A", "t.alice", "welcome", "--inviter", "t.bob")
        check("currents welcome shows it again, as things are now", rc == 0 and "at the computer B:" in out and "trusts in full: B" in out
              and 'currents send --to t.bob "hello"' in out and "Something doesn't work? currents check" in out, out)
        rc, out = im("A", "t.alice", "readers", "--details")
        check("currents readers --details prints certificates, consent, currents, receipts and its limit", rc == 0
              and "your key, issued" in out and "this node" in out and "ui-consent: off" in out
              and "Private currents and DMs: none" in out and "Read receipts: on" in out
              and out.splitlines()[-1].startswith("This is only what this node can verify")
              and "cannot see who can read this host's disk" in out, out)

        rc, out = im("B", "t.bob", "current", "new", "plan", "@t.alice")
        check("bob makes a private current with alice", rc == 0, out)
        # On A bob's add comes from another computer: a notice of its own, and who reads her posts once she says yes.
        added = lambda: [m["text"] for m in req("GET", net.api["A"], "/api/messages?to_me=1&thread=added&latest=100",
                                                net.token("A", "t.alice"))[1].get("messages", [])]
        got, dt = wait_for(lambda: [t for t in added() if t.startswith("t.bob added you to t.bob/plan")], timeout=40, every=1)
        check("A tells alice that bob added her to t.bob/plan", got, added())
        check("and nothing yet of who reads her posts there", not [t for t in notices("A") if "t.bob/plan" in t], notices("A"))
        rc, out = im("A", "t.alice", "current", "accept", "t.bob/plan")
        check("alice accepts it", rc == 0, out)
        got, dt = wait_for(lambda: [t for t in notices("A") or [] if "t.bob/plan" in t], timeout=40, every=1)
        check("then A tells her who reads her posts in it", got and '- t.bob reads your posts in the private current "t.bob/plan"' in got[0], got)
        got, _ = wait_for(lambda: [t for t in notices("B") or [] if "t.bob/plan" in t], timeout=20, every=1)
        check("and so does B, her other home", got, got)
        check("bob is not told about his own current", not [t for t in notices("B", "t.bob") if "t.bob/plan" in t], notices("B", "t.bob"))
        rc, out = im("A", "t.alice", "readers", "--details")
        check("readers --details lists the current with its members", rc == 0 and '"t.bob/plan" [private]: t.alice, t.bob' in out and "t.bob" in out, out)

        for h in "ABC":
            net.trust(h, "ABC", 2)
        net.start("C")
        want = lambda texts: [t for t in texts or [] if "now trusts node C" in t], \
            lambda texts: [t for t in texts or [] if "node C" in t and "ANOTHER key" in t]
        for host in "AB":
            got, dt = wait_for(lambda: all(w(notices(host)) for w in want), timeout=60, every=1)
            texts = notices(host)
            check("%s tells alice: her host trusts C, and C certified another key under her name" % host,
                  got and all(len(w(texts)) == 1 for w in want) and len(texts) - summaries[host] in (2, 3), texts)
        r = readers("A")
        check("readers on A shows C's other key", any(c["host"] == "C" and not c["yours"] for c in r["certs"]), r["certs"])
        rc, out = im("A", "t.alice", "readers", "--details")
        check("currents readers --details: ANOTHER key on C", rc == 0 and "ANOTHER key " + alice2 in out, out)
        rc, out = im("A", "t.alice", "readers")
        check("and the short answer says so as well", rc == 0 and "the computer C has ANOTHER key than yours under your name" in out
              and "trusts in full: B, C." in out, out)

        before = notices("A")
        A.stop()
        check("A restarts", A.start())
        time.sleep(15)  # a sync with B and C brings every certificate again
        after = notices("A")
        check("a restart and the same certificates again are not news", after == before, (len(before), len(after)))
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

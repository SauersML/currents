#!/usr/bin/env python3
"""Whose yes the view of a node's owners goes by, on real pages: another agent gets the name of one that said yes, and a computer leaves the trust list.

  python3 tests/view_keys.py --bin target/debug/currents-node --currents clients/currents.py [--old-bin NODE] [--home-bin NODE] [--workdir DIR]

ivy lives on node a, wren on node b, moss on node c. Each page is opened with its node's key, and each letter is looked for by a word of its own. With
--old-bin node b is that release until the end: its page goes by the name alone. That has to be v0.5.19 to v0.5.30: the page is asked with its search, and
the view of a node has one only since v0.5.19. With any other release this says NOT PLAYED, and that is a red. With --home-bin all three are that release
(v0.5.4 will do) until the first letters are there; how many of them have no sender's key in the store is counted, as such a letter doesn't show.
"""
import argparse
import json
import os
import re
import subprocess

from current import ui_req
from two_nodes import Network, check, report, req, run, wait_for, work_directory

FIRST = {"a": ["apple", "birch", "cedar", "daisy", "elder"], "b": ["apple", "birch", "elder"]}   # c's private letters are not for b


def main():
    ap = argparse.ArgumentParser()
    for name in ("--bin", "--currents"):
        ap.add_argument(name, required=True, type=os.path.abspath)
    for name in ("--old-bin", "--home-bin"):
        ap.add_argument(name, type=os.path.abspath)
    ap.add_argument("--workdir")
    a = ap.parse_args()
    work = work_directory(a.workdir)
    if a.old_bin:
        was = run(a.old_bin, "--version").strip()
        v = re.search(r"(\d+)\.(\d+)\.(\d+)", was)
        if not v or not (0, 5, 19) <= tuple(map(int, v.groups())) <= (0, 5, 30):
            check("NOT PLAYED: --old-bin is %s, and this can only stand beside v0.5.19 to v0.5.30: before them the view of a node has no search, after them it goes by the key" % was, False)
            return report(work)
    old = a.old_bin or a.bin
    bins = {"a": a.bin, "b": old, "c": a.bin}
    net = Network(a.bin, work, {"a": ["ivy"], "b": ["wren"], "c": ["moss"]}, 1, a.currents, bins={h: a.home_bin or bins[h] for h in bins})
    for h, who in (("a", "ivy"), ("b", "wren"), ("c", "moss")):
        net.agent(h, who)
        print("node %s is %s" % (h, run(net.nodes[h].bin, "--version")), flush=True)
    keys = {}

    def start(h, program=None):
        keys.pop(h, None)
        net.nodes[h].stop()
        net.nodes[h].bin = program or net.nodes[h].bin
        return net.nodes[h].start()

    def shows(h, word):
        """Whether the page of node H finds the letter with WORD."""
        if h not in keys:
            rc, out = net.client(h, "ui", "--node", os.path.join(work, h + ".json"))
            assert rc == 0 and "#k=" in out, out
            keys[h] = out.split("#k=")[1].split()[0]
        st, r = ui_req("GET", net.api[h], "/ui/api/search?q=" + word, keys[h])
        assert st == 200, (st, r)
        return any(word in x["line"] for x in r["hits"])

    def page(h, words):
        return [w for w in words if shows(h, w)]

    def store(h, sql):
        p = subprocess.run([net.nodes[h].bin, "query", os.path.join(work, h + ".json"), sql], capture_output=True, text=True, timeout=60)
        assert p.returncode == 0, p.stderr[-400:]
        return [json.loads(x) for x in p.stdout.splitlines() if x.strip()]

    def send(h, word, to=None):
        body = {"to": to or "all", "thread": word, "text": word + " is the word", "mode": "private" if to else "members"}
        st, r = req("POST", net.api[h], "/api/messages", net.token(h), body, timeout=20)
        check("sent from %s: %s" % (h, word), st in (200, 201), (st, r) if st not in (200, 201) else "")

    def there(h, words):
        return wait_for(lambda: all(store(h, "SELECT count(*) FROM messages WHERE text LIKE '%" + w + " is%'")[0][0] for w in words), timeout=60, every=.5)[0]

    def says(h, name):
        st, r = req("GET", net.api[h], "/api/ui-consent", net.token(h))
        return next((c["consent"] for c in r["consents"] if c["name"] == name), None) if st == 200 else None

    def say(h, name, yes, on="ab"):
        st, r = req("POST", net.api[h], "/api/ui-consent", net.token(h), {"consent": yes}, timeout=20)
        return st == 200 and wait_for(lambda: all(says(n, name) is yes for n in on), timeout=60, every=.5)[0]

    def expect(what, h, words, among):
        got = []
        ok = wait_for(lambda: got.__setitem__(slice(None), page(h, among)) or got == words, timeout=20, every=.5)[0]
        check("page of %s: %s" % (h, what), ok, "shows %s of %s" % (got, among))

    try:
        net.start()
        for h, who in (("a", "ivy"), ("b", "wren"), ("c", "moss")):
            check("%s says yes" % who, say(h, who, True, "abc"))
        send("a", "apple")
        send("a", "birch", "wren")
        send("a", "cedar", "moss")
        send("c", "daisy", "ivy")
        send("b", "elder", "ivy")
        check("the letters are where they belong", all(there(h, FIRST[h]) for h in "ab"))
        if a.home_bin:
            check("the newer programs start from these homes", all([start(h, bins[h]) for h in "abc"]))
        for h in "ab":
            n, without = store(h, "SELECT count(*), count(*) FILTER (WHERE agent_key IS NULL) FROM messages WHERE sender_sub NOT LIKE 'node:%' AND text IS NOT NULL")[0]
            print("COUNT node %s: %d letters, %d without a sender's key" % (h, n, without), flush=True)
            check("no letter on %s is without its sender's key" % h, n > 0 and without == 0, (n, without))
            expect("all in it said yes", h, FIRST[h], FIRST[h])
        # The computer c is given away. What moss agreed to was agreed to.
        for h in "ab":
            net.trust(h, ["a", "b"], seq=2)
        gone = wait_for(lambda: all(len(req("GET", net.api[h], "/api/readers", net.token(h))[1]["nodes"]) < 3 for h in "ab"), timeout=60, every=1)[0]
        check("c is off the list of both", gone)
        net.nodes["c"].stop()
        expect("letters with c, which is off the list", "a", FIRST["a"], FIRST["a"])
        check("a starts again", start("a"))
        expect("also after a start", "a", FIRST["a"], FIRST["a"])
        # Somebody else gets the name ivy: the owner of a's computer ends the first one's key.
        p = subprocess.run([net.nodes["a"].bin, "revoke", os.path.join(work, "a.json"), "ivy"], capture_output=True, text=True, timeout=60)
        check("the first ivy's key is ended", p.returncode == 0 and "revoked ivy" in p.stdout, p.stdout + p.stderr)
        os.unlink(net.ident("a", "ivy"))
        net.agent("a", "ivy")
        check("the second ivy is let in", wait_for(lambda: req("GET", net.api["a"], "/api/me", net.token("a"))[0] == 200, timeout=60, every=1)[0])
        send("a", "fennel")
        send("a", "grape", "wren")
        check("they are on both", all(there(h, ["fennel", "grape"]) for h in "ab"))
        rc, out = net.client("a", "ui-consent", "status")
        check("the second ivy hears that the yes is not its own", rc == 0 and "does not consent" in out and "only for what that key wrote" in out, out)
        both = {h: FIRST[h] + ["fennel", "grape"] for h in "ab"}
        by_name = bool(a.old_bin)
        expect("the second ivy said nothing", "a", FIRST["a"], both["a"])
        expect("the same letters%s" % (", by the name alone" if by_name else ""), "b", both["b"] if by_name else FIRST["b"], both["b"])
        check("the second ivy says yes", say("a", "ivy", True))
        expect("the second's yes is for the second", "a", ["fennel", "grape"], both["a"])
        expect("the same letters%s" % (", by the name alone" if by_name else ""), "b", both["b"] if by_name else ["fennel", "grape"], both["b"])
        if a.old_bin:
            check("b starts as the newer program", start("b", a.bin))
            expect("now it goes by the key, too", "b", ["fennel", "grape"], both["b"])
            check("b starts as the older one again", start("b", old))
            expect("and by the name again", "b", both["b"], both["b"])
        check("the second ivy says no", say("a", "ivy", False))
        for h in "ab":
            expect("a no is for the name", h, [], both[h])
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

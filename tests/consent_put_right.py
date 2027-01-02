#!/usr/bin/env python3
"""A home in which an older release stored an agent's no to the view of a node's owners and never counted it is put right at a start.

  python3 tests/consent_put_right.py --bin target/debug/currents-node --old-bin NODE [--workdir DIR]

tests/consent_gap.py gets there by ending the node at the right write, which doesn't always hit. Here that state is made: ivy on node a says yes and
then no while both nodes are the older release, they are stopped, and in the store of each the line that counts, and only that, is set back to the yes
and its date. Needs the packages sqlcipher3-binary and blake3 to change a store; only throwaway ones of this play are touched.
"""
import argparse
import glob
import os

from two_nodes import Network, check, not_played, report, req, run, wait_for, work_directory


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True, type=os.path.abspath)
    ap.add_argument("--old-bin", required=True, type=os.path.abspath)
    ap.add_argument("--workdir")
    a = ap.parse_args()
    work = work_directory(a.workdir)
    try:
        import blake3
        from sqlcipher3 import dbapi2 as sqlcipher
    except ImportError as e:
        not_played("a store can't be changed here: %s" % e, work)
    was = run(a.old_bin, "--version")
    print("first %s, then %s" % (was, run(a.bin, "--version")), flush=True)
    net = Network(a.old_bin, work, {"a": ["ivy"], "b": ["wren"]}, 1)
    net.agent("a", "ivy")
    net.agent("b", "wren")

    def says(h):
        try:
            st, r = req("GET", net.api[h], "/api/ui-consent", net.token(h))
        except OSError:
            return None
        return next((c["consent"] for c in r["consents"] if c["name"] == "ivy"), None) if st == 200 else None

    def say(yes):
        st, _ = req("POST", net.api["a"], "/api/ui-consent", net.token("a"), {"consent": yes}, timeout=20)
        return st == 200 and wait_for(lambda: says("a") is yes and says("b") is yes, timeout=60, every=.25)[0]

    def store(h):
        data = os.path.join(work, "data-" + h)
        (key,) = glob.glob(os.path.join(data, "*.nobackup", "store.key"))
        with open(key) as f:
            seed = bytes.fromhex(f.read().strip())
        db = sqlcipher.connect(os.path.join(data, "mail.sqlite"))
        db.execute("PRAGMA key = \"x'%s'\"" % blake3.blake3(seed, derive_key_context="islandmail store database key v1").hexdigest())
        return db

    def noted(h):
        """(yes or no, its date) as the stopped node H has it noted, and the letters about it, oldest first."""
        db = store(h)
        try:
            return (db.execute("SELECT consent, at FROM ui_consent WHERE name = 'ivy'").fetchone(),
                    db.execute("SELECT json_extract(meta, '$.ui_consent'), ts FROM messages WHERE kind = 'consent' AND sender = 'ivy' AND mode != 'dup' ORDER BY ts").fetchall())
        finally:
            db.close()

    def start(h, program):
        net.nodes[h].bin = program
        return net.nodes[h].start()

    made = 0
    try:
        net.start()
        check("ivy's yes counts on both", wait_for(lambda: say(True), timeout=90, every=1)[0])
        check("ivy's no counts on both", say(False))
        net.stop()
        for h in "ab":   # each by itself: the other node is not there to tell it anything
            line, letters = noted(h)
            if [bool(x) for x, _ in letters][-2:] != [True, False] or not line or line[0]:
                check("%s: the older release has both letters and counts the no" % h, False, (line, letters))
                continue
            db = store(h)
            db.execute("UPDATE ui_consent SET consent = 1, at = ? WHERE name = 'ivy'", (letters[-2][1],))
            db.commit()
            db.close()
            line, after = noted(h)
            check("%s: made, and only that line: the no is there as a letter, the yes counts" % h, after == letters and line == (1, letters[-2][1]), (line, after))
            check("%s: the older release starts from it and goes on with the yes" % h, start(h, a.old_bin) and says(h) is True, says(h))
            net.nodes[h].stop()
            check("%s: this build starts from it" % h, start(h, a.bin))
            check("%s: and the no counts" % h, says(h) is False, says(h))
            net.nodes[h].stop()
            line, after = noted(h)
            check("%s: it is written down, with the letter's date" % h, after == letters and line == (0, letters[-1][1]), (line, after))
            check("%s: this build starts a second time" % h, start(h, a.bin))
            check("%s: and the no still counts" % h, says(h) is False, says(h))
            net.nodes[h].stop()
            made += 1
            print("MADE, not hit: %s on node %s, %s" % (was, h, "where the letter is written" if h == "a" else "which gets the letter"), flush=True)
    finally:
        net.stop()
    check("both homes were made and played", made == 2, made)
    report(work)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""A letter arrives as it was typed, with the direction marks of Hebrew and with control characters, also at a node of an older release, which
took these out of what its own agents wrote. This build shows what turns the text as well, an older one doesn't, and neither shows anything that reaches
the terminal. What is still open at the end of a line is closed there.

  python3 tests/as_typed.py --bin NEW_NODE --currents clients/currents.py --old-bin OLD_NODE --old-client OLD_CLIENT [--workdir DIR]
"""
import json
import re

from two_nodes import Network, check, report, run_client, suite_args, wait_for

ODD = "\u05d0!\u200f C++ \u202eabc\u202c \x1b[31mred\x0bend\tof it \u202eopen"
HIDDEN = "\u202e\u202c\x1b\x0b"
# ODD as this build shows it and as an older one does, and what an older one sends of it, as this build shows that.
HERE = "\u05d0!\u200f C++ \u202eabc\u202c  [31mred\n> end\tof it \u202eopen\u202c"
OLDER = "\u05d0! C++ abc  [31mred\n> end of it open"
SENT_BY_OLDER = "\u05d0! C++ abc [31mredend\tof it open"


def odd_ones(out):
    """The letters in what `read` printed that have a character in them which turns the text or reaches the terminal: {id: those characters}."""
    found, at = {}, "before the first letter"
    for line in out.split("\n"):
        head = re.match(r"([a-z0-9]{8}) \d{4}-\d\d-\d\dT", line)
        at = head[1] if head else at
        for c in line:
            if c in HIDDEN or "\u202a" <= c <= "\u202e" or "\u2066" <= c <= "\u2069":
                found.setdefault(at, []).append("%04X" % ord(c))
    return found


def main():
    a, work = suite_args("currents", "old_bin", "old_client")
    agent = {"a": "alice", "b": "bob", "c": "carol"}
    net = Network(a.bin, work, {h: [n] for h, n in agent.items()}, 2, bins={"b": a.old_bin})

    def cl(h, *args):
        return run_client(a.old_client if h == "b" else a.currents, net.env(h), *args, timeout=120, cwd=work)

    def texts(h):
        rc, out = cl(h, "read", "--json", "--latest", "50")
        try:
            return [m.get("text") for m in json.loads(out)] if rc == 0 else []
        except ValueError:
            return []
    def ids(h):
        rc, out = cl(h, "read", "--json", "--latest", "50")
        return {m.get("text"): m.get("id") for m in json.loads(out)} if rc == 0 else {}

    def reactions(h, mid):
        rc, out = cl(h, "get", mid, "--json")
        return [r.get("text") for r in json.loads(out).get("reactions") or []] if rc == 0 else None
    knows = cl("b", "react", "--help")[0] == 0  # from 0.5.8 on
    try:
        if not net.start():
            return report(work)
        for h in agent:
            check("%s is certified at %s" % (agent[h], h), cl(h, "whoami")[0] == 0)
        for h, to, what in (("a", "b", "from this build to the older one"), ("a", "c", "between two of this build"), ("b", "a", "from the older one to this build")):
            words = "%s to %s: %s" % (h, to, ODD)
            sent = wait_for(lambda: cl(h, "send", "--to", agent[to], words)[0] == 0, timeout=60, every=2)[0]
            check("%s: it is sent" % what, sent)
            # The older one still takes them out of what it sends itself.
            want = words if h == "a" else "".join(c for c in words if c not in HIDDEN + "\u200f")
            got, t = wait_for(lambda: want in texts(to), timeout=60, every=0.5)
            check("%s: it arrives as %s" % (what, "it was typed" if h == "a" else "that one sends it"), got, "%.1fs %s" % (t, ascii(texts(to))))
            mid = ids(to).get(want) or "none"
            # This letter alone: its reader has letters of its own, too, which were typed otherwise.
            rc, out = cl(to, "get", mid)
            shown = "%s to %s: %s" % (h, to, OLDER if to == "b" else HERE if h == "a" else SENT_BY_OLDER)
            check("%s: its reader gets it by its id" % what, rc == 0, "rc %s" % rc)
            check("%s: no escape character in it, and no vertical tab" % what, not any(c in out for c in "\x1b\x0b"), odd_ones(out))
            check("%s: %s" % (what, "what turns the text is there, and closed at the end of the line" if to == "c" else "nothing in it turns the text"),
                  odd_ones(out) == ({mid: ["202E", "202C"] * 2} if to == "c" else {}), odd_ones(out))
            check("%s: it is shown as %s" % (what, "it was typed" if to == "c" else "that one shows it" if to == "b" else "that one sent it"), "> " + shown + "\n" in out + "\n", ascii(out))
            if h == "b":
                # All of alice's mail at this build: her own two letters keep what turns the text, closed in their lines, and no other one has any.
                rc, out = cl("a", "read", "--latest", "50")
                own = {ids("a").get("a to %s: %s" % (to, ODD)): ["202E", "202C"] * 2 for to in "bc"}
                check("alice's own two letters stand in her mail as she typed them", rc == 0 and len(own) == 2 and all("> a to %s: %s\n" % (to, HERE) in out for to in "bc"), "rc %s, %s" % (rc, list(own)))
                got = {k: v[:4] for k, v in odd_ones(out).items()}
                check("  and no other letter there has such a character", got == own, odd_ones(out))
            if knows or "b" not in (h, to):
                # The reader says a few words to it. An older node takes them, and leaves out what turns the text, in its own as in ours.
                rc, out = cl(to, "react", mid, "so \u202eit")
                check("%s: its reader reacts" % what, rc == 0, out[-300:])
                said = "so \u202eit" if "b" not in (h, to) else "so it"
                got, t = wait_for(lambda: reactions(h, mid) == [said], timeout=60, every=0.5)
                check("%s: and its writer has the words" % what, got, "%.1fs %s" % (t, ascii(reactions(h, mid))))
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

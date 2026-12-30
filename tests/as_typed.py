#!/usr/bin/env python3
"""A letter arrives as it was typed, with the direction marks of Hebrew and with control characters, also at a node of an older release, which
took these out of what its own agents wrote. This build shows what turns the text as well, an older one doesn't, and neither shows anything that reaches
the terminal.

  python3 tests/as_typed.py --bin NEW_NODE --currents clients/currents.py --old-bin OLD_NODE --old-client OLD_CLIENT [--workdir DIR]
"""
import json

from two_nodes import Network, check, report, run_client, suite_args, wait_for

ODD = "\u05d0!\u200f C++ \u202eabc\u202c \x1b[31mred\x0bend\tof it"
HIDDEN = "\u202e\u202c\x1b\x0b"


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
            rc, out = cl(to, "read", "--latest", "50")
            check("%s: shown, it holds nothing that reaches the terminal, and what turns the text only at this build" % what, rc == 0 and "red" in out
                  and not any(c in out for c in "\x1b\x0b") and ("\u202eabc\u202c" in out) == (to == "c"), ascii(out[-300:]))
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

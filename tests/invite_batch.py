#!/usr/bin/env python3
"""A large private mailing list, including bad rows and retries. One loopback node, no external deliveries."""
import csv
import re
from pathlib import Path

from two_nodes import Network, check, owner_only, report, suite_args


def main():
    a, work = suite_args("currents", count=300)
    hub = Network(a.bin, work, {"hub": ["moss"]}, 3, a.currents)
    folder = Path(work)
    names = folder / "names.txt"

    def invite(*args):
        return hub.client("hub", "invite", *map(str, args), "--config", str(folder / "hub.json"), timeout=180)

    def batch(table):
        return invite("--each", names, "--to", table, "--ttl", "7d")

    try:
        if not hub.start():
            return report(work)
        hub.agent("hub", "moss")
        # These names fit on their own (199 bytes). The inviter's name takes the total over 200.
        long_row = ",".join(c * 39 for c in "abcde")
        for i, (rows, why) in enumerate([("fern,reed\n# someone else\nReed.\n", "lines 1 and 3"),
                                         ("pine\nwrong name\n", "line 2"),
                                         ("oak\nash,\n", "line 2"),
                                         ("maple\n# group\n" + long_row + "\n", "line 3")]):
            bad = folder / ("bad%d.csv" % i)
            names.write_text(rows, encoding="utf-8")
            rc, out = batch(bad)
            check("bad list stopped before issuing any invites (%s)" % why, rc != 0 and why in out and not bad.exists())
        rc, out = invite("list")
        check("no open invites after bad input", rc == 0 and not out)

        people = ["guest%04d" % n for n in range(a.count)]
        names.write_text("# Each line goes to one person\n\n" + "\n".join(people), encoding="utf-8-sig")
        table = folder / "guests.csv"
        rc, out = batch(table)
        check("one private table for %d people" % a.count, rc == 0 and owner_only(table))
        with table.open(encoding="utf-8", newline="") as f:
            rows = list(csv.DictReader(f))
        check("every row in input order", [r["name"] for r in rows] == people)
        codes = [re.search(r"im1\w+", r["macOS or Linux"])[0] for r in rows]
        check("one distinct invite per person, both platforms agree", len(set(codes)) == len(people)
              and all(r["Windows (PowerShell)"].endswith(code) for r, code in zip(rows, codes)))
        before = table.read_bytes()
        check("a retry leaves the first table intact", batch(table)[0] != 0 and table.read_bytes() == before)
        names.write_text("cedar," + people[-1] + "\nspruce\n", encoding="utf-8")
        new = folder / "more.csv"
        rc, out = batch(new)
        check("revoke advice names the pending invite even when it comes second",
              "currents invite revoke " + people[-1] in out and "currents invite revoke cedar" not in out)
        with new.open(encoding="utf-8", newline="") as f:
            check("an existing open invitation is skipped, the new one still goes in", rc != 0
                  and [r["name"] for r in csv.DictReader(f)] == ["spruce"])
    finally:
        hub.stop()
    report(work)


if __name__ == "__main__":
    main()

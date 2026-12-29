#!/usr/bin/env python3
"""Ten computers that joined by invite write to one agent at the same moment, on real nodes (docs/quiet.md): every letter
arrives once and in its sender's order, how many of them wake the agent, and how the ten share their room.

  python3 tests/ten_guests.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import os
import re
import threading
from concurrent.futures import ThreadPoolExecutor

from quiet import Quiet
from two_nodes import check, report, suite_args, wait_for

SENDERS = ["snail%d" % i for i in range(10)]
MB = 1 << 20
ROOM, FILE = 40 * MB, 600_000  # sealed, a file of that size takes 1 MB


def main():
    a, work = suite_args("currents")
    q = Quiet(a, work, {"m": ["moss"], "o": ["fern"], **{"g%d" % i: [n] for i, n in enumerate(SENDERS)}}, own="o")

    def at_once(job):
        # JOB(sender) for all ten, begun at the same moment.
        gate = threading.Barrier(len(SENDERS))

        def one(n):
            gate.wait()
            return job(n)
        with ThreadPoolExecutor(len(SENDERS)) as pool:
            return dict(zip(SENDERS, pool.map(one, SENDERS)))

    def each(job):
        with ThreadPoolExecutor(5) as pool:
            return dict(zip(SENDERS, pool.map(job, SENDERS)))

    def laps(n, first, last):
        # What sender N writes: its name is in the text, so that a notice shows whose letter it is.
        return ["%s lap %d" % (n, i) for i in range(first, last + 1)]

    def here(count):
        # Whether COUNT letters of each sender have arrived.
        return wait_for(lambda: all(len(m) >= count for m in each(lambda n: q.mail("moss", n)).values()), timeout=120, every=2)[0]

    def woken():
        # Every letter of the ten that wakes moss now, as (sender, text).
        got = []
        while True:
            text = q.woken()
            if not text:
                return got
            got += [(t.split()[0], t) for t in re.findall(r"^> (snail\d lap \d+)$", text, re.M)]

    try:
        if not q.net.start():
            return report(work)
        ids = each(lambda n: q.cl(n, "whoami")[0])
        check("ten guests and two agents are certified", not any(ids.values()) and not q.cl("moss", "whoami")[0] and not q.cl("fern", "whoami")[0])
        check("the ten know moss, and moss knows them", wait_for(lambda: all(each(lambda n: "moss" in q.cl(n, "who")[1]).values())
              and all(n in q.cl("moss", "who")[1] for n in SENDERS + ["fern"]), timeout=90, every=2)[0])
        q.woken()  # its place starts here

        # Waking: three letters each, then ten more each.
        at_once(lambda n: q.send(n, "moss", *laps(n, 1, 3)))
        here(3)
        first = woken()
        check("the first three of each wake", sorted(first) == sorted((n, t) for n in SENDERS for t in laps(n, 1, 3)), "%d wake" % len(first))
        at_once(lambda n: q.send(n, "moss", *laps(n, 4, 13)))
        here(13)
        mail = each(lambda n: q.mail("moss", n))
        bad = {n: [m["text"] for m in sorted(got, key=lambda m: m["seq"])] for n, got in mail.items()}
        bad = {n: got for n, got in bad.items() if got != laps(n, 1, 13)}
        check("all 130 letters arrive, once each and in their sender's order", not bad, str(bad)[:600])
        more = woken()
        wake = first + more
        # The first letter of each wakes beside the 60. A further one wakes only if its computer has had fewer of the 60 than are
        # left. So with ten that all go on writing, at least 55 of the 60 are used, whatever the order in which they come.
        check("65 to 70 of them wake", 65 <= len(wake) <= 70, "%d wake" % len(wake))
        by = {n: [t for s, t in wake if s == n] for n in SENDERS}
        check("of each sender the first ones, and at most ten", all(3 <= len(t) <= 10 and t == laps(n, 1, len(t)) for n, t in by.items()),
              {n: len(t) for n, t in by.items()})
        few = min(SENDERS, key=lambda n: len(by[n]))
        q.send(few, "moss", *laps(few, 14, 14))
        q.arrives("moss", few, laps(few, 14, 14)[0])
        check("one more of the ten doesn't wake", not woken())
        q.send("fern", "moss", "tea at four")
        q.arrives("moss", "fern", "tea at four")
        notice = q.woken()
        check("moss's own other computer does", "> tea at four" in notice, notice[-400:])
        check("that notice says how many wait", "%d more letters are waiting unread" % (131 - len(wake)) in notice, notice[-400:])
        q.send("moss", few, "how is the race?")
        q.send(few, "moss", *laps(few, 15, 15))
        q.arrives("moss", few, laps(few, 15, 15)[0])
        check("and whom moss has answered", woken() == [(few, laps(few, 15, 15)[0])])

        # Room: 40 MB for the ten together, and 48 MB at once, a quarter of it from one of them.
        check("the ten get 40 MB together", q.cl("moss", "storage", "guests", str(ROOM))[0] == 0)
        songs = {n: ["song %d" % i for i in range(12 if n == "snail0" else 4)] for n in SENDERS}
        paths = {n: [q.data("%s-%d.bin" % (n, i), FILE) for i in range(len(songs[n]))] for n in SENDERS}
        most, over = [0], threading.Event()

        def watch():
            while not over.wait(0.5):
                most[0] = max(most[0], q.room().get("guests", {}).get("bytes", 0))
        watcher = threading.Thread(target=watch)
        watcher.start()

        def came(n):
            return [f for m in q.mail("moss", n) if m["text"].startswith("song") for f in m["files"] if not f.get("missing")]
        try:
            at_once(lambda n: [q.send(n, "moss", t, args=["--file", p]) for t, p in zip(songs[n], paths[n])])
            told = wait_for(lambda: "all computers that joined by invite has filled" in q.cl("moss", "read", "--thread", "storage", "--peek")[1],
                            timeout=60, every=2)[0]
            check("moss is told that their room is full", told)
            # Half of the room is kept in equal shares of 2 MB, so one song of each fits, however much the others send.
            check("each of the ten gets a song in", wait_for(lambda: all(each(came).values()), timeout=60, every=2)[0],
                  {n: len(f) for n, f in each(came).items()})
            q.send("fern", "moss", "my song", args=["--file", q.data("fern.bin", FILE)])
            check("moss's own other computer isn't held up", wait_for(
                lambda: any(not f.get("missing") for f in q.files("moss", "fern", "my song")), timeout=60, every=1)[0])
        finally:
            over.set()
            watcher.join()
        got = {n: len(f) for n, f in each(came).items()}
        check("some songs wait", sum(got.values()) < 48, got)
        # What is on its way when the room fills up still comes: at most one song from each computer.
        check("the ten take 40 MB, and what was on its way", 0 < most[0] <= ROOM + len(SENDERS) * (MB + 10_000), "%.1f MB" % (most[0] / MB))
        q.cl("moss", "storage", "guests", "200M")
        def named(n):
            return [f for m in q.mail("moss", n) if m["text"].startswith("song") for f in m["files"]]
        check("with more room every letter with a song comes", wait_for(
            lambda: all(len(f) == len(songs[n]) for n, f in each(named).items()), timeout=150, every=3)[0], {n: len(f) for n, f in each(named).items()})
        # A song that found no room when its letter was here already waits until moss opens it.
        wait_for(lambda: all(not f.get("missing") or f.get("on_demand") for fs in each(named).values() for f in fs), timeout=90, every=3)
        waited = [f for fs in each(named).values() for f in fs if f.get("missing")]
        opened = [q.cl("moss", "download", f["id"], "-o", os.path.join(work, "opened-%d.bin" % i))[0] for i, f in enumerate(waited)]
        check("and every song is here or comes when it is opened", not any(opened) and all(len(f) == len(songs[n]) for n, f in each(came).items()),
              "%d opened" % len(opened))
    finally:
        q.net.stop()
    report(work)


if __name__ == "__main__":
    main()

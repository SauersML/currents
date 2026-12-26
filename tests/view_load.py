#!/usr/bin/env python3
"""Large requests to the browser view's address, which is open to every program on the computer: without a live link's key none is
kept in memory, with one two at once are, and small calls go on meanwhile. One node, loopback only.

  python3 tests/view_load.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import base64
import hashlib
import hmac
import os
import socket
import subprocess
import time
from concurrent.futures import ThreadPoolExecutor

from current import ui_call, ui_req
from two_nodes import Network, check, report, suite_args, wait_for

LARGE = 30 << 20


def memory(pid):
    """What the node takes, in MB; None where that can't be asked."""
    if os.name == "nt":
        return None
    out = subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True).stdout.split()
    return int(out[0]) / 1024 if out else None


class Sender:
    """A request that says it has LARGE bytes and sends them as it is told."""

    def __init__(self, port, first):
        self.s = socket.create_connection(("127.0.0.1", port), timeout=60)
        self.s.sendall(b"POST /ui/api/x HTTP/1.1\r\nHost: 127.0.0.1:%d\r\nContent-Type: application/octet-stream\r\nContent-Length: %d\r\n"
                       b"Connection: close\r\n\r\n" % (port, LARGE))
        self.left = LARGE
        self.send(len(first), first)

    def send(self, n, data=None):
        n = min(n, self.left)
        self.left -= n
        self.s.sendall(data if data is not None else bytes(n))

    def answer(self):
        got = b""
        try:
            while True:
                part = self.s.recv(65536)
                if not part:
                    break
                got += part
        except OSError as e:
            got = got or repr(e).encode()
        self.s.close()
        return got.decode("utf-8", "replace")


def main():
    a, work = suite_args("currents")
    net = Network(a.bin, work, {"m": ["moss"]}, 3, a.currents)
    port, open_now = net.api["m"], []
    try:
        net.start()
        check("moss has a key", net.client("m", "--as", "moss", "whoami")[0] == 0)
        key = net.client("m", "ui", "--post")[1].split()[0].split("#k=")[1]
        raw = base64.urlsafe_b64decode(key + "=" * (-len(key) % 4))
        # As ui_call makes it.
        vid = hmac.new(raw, b"islandmail ui id", hashlib.sha256).digest()[:16]
        pid = net.nodes["m"].proc.pid

        def small(times=5):
            took = []
            for _ in range(times):
                t = time.monotonic()
                st, _ = ui_req("GET", port, "/ui/api/me", key)
                took.append(time.monotonic() - t if st == 200 else 1000)
            return max(took)

        def begin(n, first):
            with ThreadPoolExecutor(n) as pool:
                out = list(pool.map(lambda _: Sender(port, first()), range(n)))
                open_now.extend(out)
                list(pool.map(lambda s: s.send(LARGE - (1 << 20)), out))
            return out
        check("a small call works", small() < 1000)
        before = memory(pid)

        # Ten without a key, each with 29 of its 30 MB sent.
        ten = begin(10, lambda: os.urandom(16))
        took, now = small(), memory(pid)
        check("small calls go on beside ten large requests without a key", took < 10, "%.2f s" % took)
        # Each may have up to 2 MB before it is refused, and connections have buffers of their own. All ten would be 290 MB.
        check("and these are not kept in memory", before is None or now - before < 80, "%s MB, then %s MB" % (before, now))
        for s in ten:
            s.send(s.left)
        said = [s.answer() for s in ten]
        check("each is refused as an old link is", all(x.startswith("HTTP/1.1 401") for x in said), said[0][:300])

        # With the key's id: two are kept, a third is told to wait, and small calls go on.
        two = begin(2, lambda: vid)
        third = begin(1, lambda: vid)[0]
        third.send(third.left)
        said = third.answer()
        check("a third large one is told to try again", said.startswith("HTTP/1.1 503") and "try again in some seconds" in said, said[:300])
        check("small calls go on beside the two", small() < 10)
        two[0].send(two[0].left)
        said = two[0].answer()
        check("one that doesn't open under the key is refused", said.startswith("HTTP/1.1 401"), said[:300])

        # A real file while the other still holds its place, then when it has stopped sending.
        data = os.urandom(12 << 20)

        def upload():
            return ui_call(port, key, "POST", "/ui/api/files", {"name": "sheet.bin", "type": "application/octet-stream", "data":
                                                                base64.urlsafe_b64encode(data).decode().rstrip("=")})
        st, inner, j, _, _ = upload()
        check("the place that is free again takes a file", (st, inner) == (200, 201) and j["file"]["size"] == len(data), (st, inner, str(j)[:200]))
        t = time.monotonic()
        said = two[1].answer()
        check("one that stops sending is ended", said.startswith("HTTP/1.1 408"), "%.0f s, %s" % (time.monotonic() - t, said[:200]))

        def both():
            with ThreadPoolExecutor(2) as pool:
                return [x[:2] for x in pool.map(lambda _: upload(), range(2))]
        got = wait_for(lambda: both() == [(200, 201)] * 2, timeout=60, every=1)[0]
        check("then there is room for two again", got)
        try:
            st = ui_call(port, key, "GET", "/ui/api/me", raw=vid + bytes(33 << 20))[0]
        except OSError:
            st = "closed"  # before all of it was sent
        check("more than a file of the page needs is refused", st in (413, "closed") and small() < 10, st)
    finally:
        for s in open_now:
            s.s.close()
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

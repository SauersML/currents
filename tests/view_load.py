#!/usr/bin/env python3
"""Large requests to the browser view's address, which is open to every program on the computer: without a live link's key none is
kept in memory, with one two at once are, and small calls go on meanwhile. One node, loopback only.

  python3 tests/view_load.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import base64
import hashlib
import hmac
import json
import os
import socket
import subprocess
import time
from concurrent.futures import ThreadPoolExecutor

from current import ui_call, ui_req
from two_nodes import Network, check, report, suite_args, wait_for

LARGE = 30 << 20
BUSY = "this computer is sending other files to its pages just now; try again in some seconds"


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
        try:
            self.s.sendall(data if data is not None else bytes(n))
        except OSError:
            pass  # it has been ended; answer() says how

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


def sealed_request(raw, path):
    """A sealed GET of PATH under the view key RAW, as the page makes it."""
    from cryptography.hazmat.primitives.ciphers.aead import AESGCM
    mac = lambda label: hmac.new(raw, b"islandmail ui " + label, hashlib.sha256).digest()  # noqa: E731
    vid, nonce = mac(b"id")[:16], os.urandom(12)
    inner = json.dumps({"t": int(time.time() * 1000), "r": base64.urlsafe_b64encode(os.urandom(16)).decode(), "p": path, "b": None}).encode()
    return vid + nonce + AESGCM(mac(b"request")).encrypt(nonce, (len(inner).to_bytes(4, "big") + inner).ljust(1024, b"\0"), vid)


def opened(raw, sealed):
    """(status, data) of a sealed answer under the view key RAW."""
    from cryptography.hazmat.primitives.ciphers.aead import AESGCM
    mac = lambda label: hmac.new(raw, b"islandmail ui " + label, hashlib.sha256).digest()  # noqa: E731
    plain = AESGCM(mac(b"response")).decrypt(sealed[:12], sealed[12:], mac(b"id")[:16])
    plain = plain[4:4 + int.from_bytes(plain[:4], "big")]
    n = 4 + int.from_bytes(plain[:4], "big")
    return json.loads(plain[4:n])["s"], plain[n:]


class Reader:
    """A sealed request whose answer is taken only when all() is called."""

    def __init__(self, port, sealed):
        self.s = socket.socket()
        self.s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 32768)
        self.s.settimeout(180)  # a file waits up to 60 s for its turn, and as long for room
        self.s.connect(("127.0.0.1", port))
        self.s.sendall(b"POST /ui/api/x HTTP/1.1\r\nHost: 127.0.0.1:%d\r\nContent-Type: application/octet-stream\r\nContent-Length: %d\r\n"
                       b"Connection: close\r\n\r\n" % (port, len(sealed)) + sealed)

    def all(self, rate=None):
        """(status, length of the body), read at RATE bytes a second."""
        status, body = self.whole(rate)
        return status, len(body)

    def whole(self, rate=None):
        """(status, body), read at RATE bytes a second."""
        got = bytearray()
        while True:
            part = self.s.recv(65536 if rate is None else rate // 10)
            if not part:
                break
            got += part
            if rate:
                time.sleep(len(part) / rate)
        end = got.index(b"\r\n\r\n")
        return int(got[:end].split(b" ")[1]), bytes(got[end + 4:])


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
        # They are read a few seconds longer, for the answer to arrive, and then ended.
        said = [s.answer() for s in ten]
        check("each is refused as an old link is, without waiting for the rest", all(x.startswith("HTTP/1.1 401") for x in said), [x[:60] for x in said])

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

        def upload(data=data):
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
        # A file asked for thirty times at once, by readers that take nothing yet, then by a phone on a slow line.
        file, before = j["file"]["id"], memory(pid)
        readers = [Reader(port, sealed_request(raw, "/ui/api/files/" + file)) for _ in range(30)]
        open_now.extend(readers)
        most = 0
        for _ in range(50):
            most = max(most, memory(pid) or 0)
            time.sleep(0.1)
        check("a file asked for thirty times at once does not fill the memory", before is None or most - before < 450, "%s MB, then up to %.0f MB" % (before, most))
        check("small calls go on beside them", small() < 10)
        began = time.monotonic()

        def reads(n):
            """What reader N gets in the end: the file whole, or the words of the answer. On a slow computer the node tells the last ones to
            try again: they do, for five minutes, and only when it says exactly that."""
            reader = readers[n]
            while True:
                st, body = reader.whole()
                if st == 200:
                    st, body = opened(raw, body)
                if st == 200 and body == data:
                    return "whole"
                said, took = "%s, %d bytes: %s" % (st, len(body), body[:300].decode("utf-8", "replace")), time.monotonic() - began
                print("reader %d after %.0f s: %s" % (n, took, said), flush=True)
                try:
                    busy = st == 503 and json.loads(body) == {"error": BUSY}
                except ValueError:
                    busy = False
                if not busy or took > 300:
                    return said
                time.sleep(3)
                reader = Reader(port, sealed_request(raw, "/ui/api/files/" + file))
                open_now.append(reader)
        with ThreadPoolExecutor(30) as pool:
            got = list(pool.map(reads, range(30)))
        check("and each gets it, when it reads", got == ["whole"] * 30, got)
        note = upload(os.urandom(200_000))[2]["file"]["id"]
        slow = Reader(port, sealed_request(raw, "/ui/api/files/" + note))
        open_now.append(slow)
        check("a phone at 20 kB/s gets a picture", slow.all(20_000) == (200, (1 << 18) + 28))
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

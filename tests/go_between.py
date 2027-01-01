#!/usr/bin/env python3
"""A program between a client and the node: the node has moved to another port, and at its old one a program hands everything
on, the node's proof too. It gets no token, letter or key, whichever way the client connects. A forward that the node's
owner names in the config ("api_also") works.

  python3 tests/go_between.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import json
import os
import socket
import subprocess
import threading

from two_nodes import Network, check, client_module, free_port, report, suite_args


class Between:
    """Hands each connection to PORT on to TARGET. With HIDES it writes the node's own address into Host."""

    def __init__(self, port, target, hides):
        self.port, self.target, self.hides, self.seen = port, target, hides, bytearray()
        self.server = socket.create_server(("127.0.0.1", port))
        self.server.settimeout(0.2)
        self.open = True
        self.thread = threading.Thread(target=self.accept, daemon=True)
        self.thread.start()

    def accept(self):
        while self.open:
            try:
                near = self.server.accept()[0]
            except (TimeoutError, socket.timeout):  # two of them before Python 3.10
                continue
            near.setblocking(True)
            far = socket.create_connection(("127.0.0.1", self.target))
            threading.Thread(target=self.pipe, args=(near, far, True), daemon=True).start()
            threading.Thread(target=self.pipe, args=(far, near, False), daemon=True).start()

    def pipe(self, a, b, asked):
        try:
            while data := a.recv(65536):
                if asked:
                    self.seen += data
                    if self.hides:
                        data = data.replace(b"127.0.0.1:%d" % self.port, b"127.0.0.1:%d" % self.target)
                b.sendall(data)
        except OSError:
            pass
        for s in (a, b):
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

    def close(self):
        self.open = False
        self.thread.join()
        self.server.close()


def main():
    a, work = suite_args("currents")
    net = Network(a.bin, work, {"a": ["fern", "moss"]}, 60, currents=a.currents)
    node, old, new = net.nodes["a"], net.api["a"], free_port()
    between = None

    def move(**cfg):
        node.stop()
        node.cfg.update(api_listen="127.0.0.1:%d" % new, **cfg)
        node.port = new
        return node.start()

    try:
        net.start()
        for n in ("fern", "moss"):
            net.agent("a", n)
        im = client_module()
        im.DIR, im.MAIL = net.dir("a"), "http://127.0.0.1:%d" % old
        ident = {}
        for n in ("fern", "moss"):
            with open(net.ident("a", n)) as f:
                ident[n] = json.load(f)
            im.api(ident[n], "GET", "/api/me")
        info = dict(im._node_info)  # what a client that runs all the time remembers of the node
        check("the node moves to another port", move())
        between = Between(old, new, hides=True)

        rc, out = net.client("a", "--as", "fern", "send", "--to", "moss", "the made-up secret")
        check("a letter: refused, and what to do is said", rc != 0 and "not its address" in out and "CURRENTS_URL" in out
              and "docs/node.md" in out, out[-600:])
        check("but no setting that would let the program in between through", "api_also" not in out, out[-600:])
        rc, out = net.client("a", "--as", "fern", "ui", "--post")
        check("ui --post: refused", rc != 0 and "not its address" in out, out[-300:])

        def refused(ask):
            im._node_info.update(info)
            token_for, im.token_for = im.token_for, lambda i, ttl=300: "MADE-UP-TOKEN"  # as if made just before
            try:
                ask()
                return "no failure"
            except im.Fail as e:
                return str(e)
            finally:
                im.token_for = token_for
        for what, ask in (
                ("a letter", lambda: im.http("POST", im.MAIL + "/api/messages", {"text": "the made-up secret"}, {"Authorization": "Bearer MADE-UP-TOKEN"})),
                ("the stream", lambda: im.open_stream(ident["moss"], 0, 5))):
            said = refused(ask)
            check("%s of a client that knew the node before it moved: refused" % what, "not its address" in said, said)
        api, im.api = im.api, lambda *a, **k: {}
        said = refused(lambda: im.node_socket(ident["moss"], "/mcpl", 60))
        im.api = api
        check("the MCPL socket: refused", "not its address" in said, said)
        near = socket.create_connection(("127.0.0.1", old))
        im._node_info.update(info)
        im.MAIL, url = "http://127.0.0.1:%d" % new, im.MAIL
        im._node_info[im.MAIL] = info[url]
        try:
            im.prove(near)
            said = "no failure"
        except im.Fail as e:
            said = str(e)
        im.MAIL = url
        near.close()
        check("the address is the connection's, also when the client's own setting names the node's", "not its address" in said, said)
        seen = bytes(between.seen)
        check("the program in between was asked for the proof", seen.count(b"GET /api/node?nonce=") >= 5, str(seen.count(b"GET ")))
        check("and got nothing else", seen.count(b" HTTP/1.1\r\n") == seen.count(b"GET /api/node?nonce=") and b"uthorization" not in seen
              and b"secret" not in seen and ident["fern"]["seed"].encode() not in seen, seen[-400:].decode(errors="replace"))
        check("at its new port the node takes the letter", net.client(
            "a", "--as", "fern", "send", "--to", "moss", "directly", CURRENTS_URL="http://127.0.0.1:%d" % new)[0] == 0)
        between.close()

        # The same forward, made by the node's owner, as `ssh -L OLD:127.0.0.1:NEW` does: it changes nothing on the way.
        between = Between(old, new, hides=False)
        rc, out = net.client("a", "--as", "fern", "send", "--to", "moss", "too early")
        check("a forward the config doesn't name: refused, in the same words", rc != 0 and "not its address" in out, out[-300:])
        check("the node starts with the forward in its config", move(api_also=["127.0.0.1:%d" % old]))
        rc, out = net.client("a", "--as", "fern", "send", "--to", "moss", "through the forward")
        check("now a letter goes through it", rc == 0, out[-300:])
        im._node_info.clear()
        with im.open_stream(ident["moss"], 0, 30) as r:
            texts = []
            for m in im.stream_messages(r):
                if m["from"] == "fern":  # not the node's own notices
                    texts.append(m.get("text"))
                if len(texts) == 2:
                    break
        check("and the stream", texts == ["directly", "through the forward"], str(texts))
        send, receive = im.node_socket(ident["moss"], "/mcpl", 60)
        send(json.dumps({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}).encode())
        check("and the MCPL socket", json.loads(receive()).get("id") == 1)
        node.stop()
        path = os.path.join(work, "a.json")
        with open(path, "w") as f:
            json.dump(dict(node.cfg, api_also=["192.0.2.1:%d" % old]), f)
        p = subprocess.run([a.bin, "run", path], capture_output=True, text=True, timeout=60)
        check("an address of another computer is not taken into the config", p.returncode != 0
              and "api_also must be a loopback address" in p.stdout + p.stderr, (p.stdout + p.stderr)[-300:])
    finally:
        if between:
            between.close()
        net.stop()
    return report(work)


if __name__ == "__main__":
    raise SystemExit(main())

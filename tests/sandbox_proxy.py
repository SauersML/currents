"""The web proxy of a sandbox such as claude.ai's, for tests/sandbox.py: the only way out, with a list of hosts and paths.

It lets through GitHub's release downloads, by their release's name, and the package indexes. To everything else it answers 403: the page
of the newest release (releases/latest), and the relays, until `relays` maps their names to addresses. It opens the connections to
github.com, as such proxies do, so its certificate has to be known to whoever uses it. A name with a dot at its end is not on its list.
"""
import base64
import http.client
import os
import re
import select
import socket
import ssl
import subprocess
import threading

OPEN = {"release-assets.githubusercontent.com", "objects.githubusercontent.com", "codeload.github.com", "pypi.org", "files.pythonhosted.org",
        "index.crates.io", "static.crates.io"}
PATHS = r"/[\w.-]+/[\w.-]+/releases/download/|/SauersML/currents(\.git)?/(info/refs|git-upload-pack)"


def certificate(folder, name, *names):
    """FOLDER/NAME.pem: a certificate for NAMES with its key, from the issuer FOLDER/issuer.crt, which is made if it isn't there."""
    def openssl(*words):
        subprocess.run(["openssl", *words], cwd=folder, check=True, capture_output=True)
    ec = "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes"
    if not os.path.exists(os.path.join(folder, "issuer.crt")):
        openssl("req", "-x509", *ec, "-days", "30", "-keyout", "issuer.key", "-out", "issuer.crt", "-subj", "/CN=sandbox",
                "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign")
    openssl("req", *ec, "-keyout", name + ".key", "-out", name + ".req", "-subj", "/CN=" + name)
    with open(os.path.join(folder, name + ".ext"), "w") as f:
        f.write("subjectAltName=%s\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n" % ",".join("DNS:" + n for n in names))
    openssl("x509", "-req", "-in", name + ".req", "-CA", "issuer.crt", "-CAkey", "issuer.key", "-CAcreateserial", "-days", "29", "-extfile", name + ".ext",
            "-out", name + ".crt")
    path = os.path.join(folder, name + ".pem")
    with open(path, "w") as out:
        for part in ("crt", "key"):
            with open(os.path.join(folder, "%s.%s" % (name, part))) as f:
                out.write(f.read())
    return path


def pump(a, b):
    def one(a, b):
        try:
            while True:
                d = a.recv(65536)
                if not d:
                    break
                b.sendall(d)
        except (OSError, ValueError):
            pass
        for s in (a, b):
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
    t = threading.Thread(target=one, args=(a, b), daemon=True)
    t.start()
    one(b, a)
    t.join()


def pump_opened(a, b):
    """As pump, for two TLS connections: in one thread, as one of them can't be read and written at the same time."""
    while True:
        ready = [s for s in (a, b) if s.pending()] or select.select([a, b], [], [])[0]
        for s in ready:
            s.setblocking(False)
            try:
                d = s.recv(65536)
            except (ssl.SSLWantReadError, ssl.SSLWantWriteError):
                continue
            finally:
                s.settimeout(30)
            if not d:
                return
            (b if s is a else a).sendall(d)


class Proxy:
    def __init__(self, folder, address, password, served=None, relays=None):
        """SERVED: {path at github.com: bytes}, instead of what GitHub has. RELAYS: {name: (host, port)}, the ones that are allowed."""
        self.folder, self.password, self.served, self.relays = folder, password, served or {}, relays or {}
        self.asked = []      # (what, status)
        self.github = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.github.load_cert_chain(certificate(folder, "github-%d" % address[1], "github.com"))
        self.relay = None    # set: it opens the connections to the relays, too
        self.door = socket.create_server(address, backlog=100)
        self.url = "http://%s@%s:%d" % (password, address[0], self.door.getsockname()[1])
        threading.Thread(target=self.serve, daemon=True).start()

    def open_relays(self):
        relay = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        relay.load_cert_chain(certificate(self.folder, "opened", *self.relays))
        self.relay = relay

    def serve(self):
        while True:
            threading.Thread(target=self.one, args=(self.door.accept()[0],), daemon=True).start()

    def say(self, c, what, status, more=b""):
        self.asked.append((what, status))
        c.sendall(b"HTTP/1.1 %d %s\r\n%s\r\n" % (status, {200: b"ok", 403: b"Forbidden", 407: b"Who are you"}[status], more or b"Content-Length: 0\r\n"))

    def one(self, c):
        with c:
            try:
                self.answer(c)
            except (OSError, ValueError, LookupError, http.client.HTTPException):
                pass

    def answer(self, c):
        c.settimeout(60)
        head = b""
        while b"\r\n\r\n" not in head:
            d = c.recv(4096)
            if not d:
                return
            head += d
        lines = head.decode().split("\r\n")
        method, to = lines[0].split()[:2]
        given = next((x.split(":", 1)[1].split()[-1] for x in lines if x.lower().startswith("proxy-authorization:")), "")
        if given != base64.b64encode(self.password.encode()).decode():
            return self.say(c, to, 407, b"Proxy-Authenticate: Basic\r\nContent-Length: 0\r\n")
        host, _, port = to.rpartition(":")
        if method != "CONNECT" or not (host == "github.com" or host in OPEN or host in self.relays) or port != "443":
            return self.say(c, to, 403, b"x-deny-reason: host_not_allowed\r\nContent-Length: 0\r\n")
        if host == "github.com":
            self.say(c, to, 200, b"x: y\r\n")
            with self.github.wrap_socket(c, server_side=True) as s:
                return self.page(s)
        with socket.create_connection(self.relays.get(host, (host, 443)), 20) as out:
            out.settimeout(None)
            c.settimeout(None)
            self.say(c, to, 200, b"x: y\r\n")
            if host in self.relays and self.relay:
                there = ssl.create_default_context()
                there.check_hostname, there.verify_mode = False, ssl.CERT_NONE
                with self.relay.wrap_socket(c, server_side=True) as s, there.wrap_socket(out, server_hostname=host) as o:
                    return pump_opened(s, o)
            pump(c, out)

    def page(self, s):
        """One request to github.com, by its path."""
        with s.makefile("rb") as f:
            method, path = f.readline().decode().split()[:2]
            http.client.parse_headers(f)
        end = b"Content-Length: %d\r\nConnection: close\r\n\r\n"
        if path in self.served:
            self.asked.append((path, 200))
            return s.sendall(b"HTTP/1.1 200 ok\r\n" + end % len(self.served[path]) + (self.served[path] if method == "GET" else b""))
        if method not in ("GET", "HEAD") or not re.match(PATHS, path):
            self.asked.append((path, 403))
            return s.sendall(b"HTTP/1.1 403 Forbidden\r\n" + end % 0)
        there = http.client.HTTPSConnection("github.com", timeout=60)
        there.request(method, path, headers={"User-Agent": "currents-tests"})
        r = there.getresponse()
        body = r.read()
        self.asked.append((path, r.status))
        where = r.getheader("Location")
        s.sendall(b"HTTP/1.1 %d said\r\n" % r.status + (b"Location: %s\r\n" % where.encode() if where else b"") + end % len(body) + body)

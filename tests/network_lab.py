"""Home networks on one Linux machine: each home has a router of its own that translates addresses, all on one "internet"
(.github/workflows/network-lab.yml, docs/testing.md).

  sudo python tests/network_lab.py [--public] OUT [CASE ...]

It changes the machine's network, so it runs only on GitHub's computers. First it proves its routers. Then in each case somebody
behind a router joins somebody else, with letters both ways, and it must come out as docs/networks.md says. The codes (W1, O5 and
so on) are those of `currents check`. It takes target/debug/currents-node and clients/currents.py from here.

Without --public there is a relay in here, and nothing leaves the machine but name lookups, and the question to GitHub whether
there is a newer version: RELAY is the program iroh-relay, LAB_CA_DIR has the ca.pem and ca.key that sign its certificate, and
the node must be built to trust that. --public takes iroh's public relays, which belong to somebody else: three cases, by hand.
"""
import argparse
import json
import os
import re
import signal
import subprocess
import sys
import time

if os.environ.get("GITHUB_ACTIONS") != "true" or os.geteuid():
    raise SystemExit("only on GitHub's computers, as root: it changes the machine's network")
args = argparse.ArgumentParser()
args.add_argument("--public", action="store_true")
args.add_argument("out")
args.add_argument("cases", nargs="*")
args = args.parse_args()
OUT = os.path.abspath(args.out)
REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
W = "/tmp/network-lab"
RELAY = "198.51.100.20"   # the first public address there is
os.makedirs(W)
os.makedirs(OUT, exist_ok=True)
log = open(OUT + "/lab.log", "w", buffering=1)
background = []


def say(*a):
    print(*a, flush=True)
    print(*a, file=log)


def sh(line):
    r = subprocess.run(line, shell=True, capture_output=True, text=True)
    if r.returncode:
        raise RuntimeError("%s\n%s%s" % (line, r.stdout, r.stderr))
    return r.stdout


def spawn(ns, *command, **k):
    p = subprocess.Popen(["ip", "netns", "exec", ns, *command], **k)
    background.append(p)
    return p


# ---- networks

addresses = iter(range(20, 250))


def internet():
    sh("ip link add br0 type bridge; ip addr add 198.51.100.1/24 dev br0; ip link set br0 up")
    sh("sysctl -qw net.ipv4.ip_forward=1 net.ipv4.conf.all.rp_filter=0 net.ipv4.conf.default.rp_filter=0")
    out = re.search(r"dev (\S+)", sh("ip route show default"))[1]
    sh("iptables -P FORWARD ACCEPT; iptables -t nat -A POSTROUTING -s 198.51.100.0/24 -o %s -j MASQUERADE" % out)
    if os.path.exists("/proc/sys/net/bridge/bridge-nf-call-iptables"):
        sh("sysctl -qw net.bridge.bridge-nf-call-iptables=0")


def netns(n):
    sh("ip netns add {n}; ip -n {n} link set lo up; mkdir -p /etc/netns/{n}; "
       "printf 'nameserver 1.1.1.1\\nnameserver 8.8.8.8\\n' > /etc/netns/{n}/resolv.conf".format(n=n))
    sh("ip netns exec %s sysctl -qw net.ipv4.ip_forward=1 net.ipv4.conf.all.rp_filter=0 net.ipv4.conf.default.rp_filter=0" % n)


def public(n):
    """The machine N, new, with an address of its own on the internet."""
    netns(n)
    ip = "198.51.100.%d" % next(addresses)
    sh("ip link add v{n} type veth peer name wan netns {n}; ip link set v{n} master br0 up; ip -n {n} addr add {ip}/24 dev wan; "
       "ip -n {n} link set wan up; ip -n {n} route add default via 198.51.100.1".format(n=n, ip=ip))
    return ip


def translate(r, hotspot=False):
    """R's translation of addresses. A home router keeps one port for all others; a hotspot takes another for each address."""
    x = "ip netns exec %s iptables " % r
    sh(x + "-t nat -A POSTROUTING -o wan -j MASQUERADE" + (" --random-fully" if hotspot else ""))
    for chain in ("INPUT", "FORWARD"):   # nothing comes in that nobody asked for, and nothing is said about it
        sh(x + "-A %s -i wan -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT; " % chain + x + "-A %s -i wan -j DROP" % chain)


def lan(r, h, net, dev="eth0"):
    """H behind R, on its device DEV: eth0, or wlan1, which is a second way out and off until move()."""
    sh("ip link add l{h}{d} netns {r} type veth peer name {dev} netns {h}; ip -n {r} addr add {net}.1/24 dev l{h}{d}; ip -n {r} link set l{h}{d} up; "
       "ip -n {h} addr add {net}.10/24 dev {dev}".format(r=r, h=h, net=net, dev=dev, d=dev[-1]))
    if dev != "wlan1":
        sh("ip -n {h} link set {dev} up; ip -n {h} route replace default via {net}.1".format(h=h, dev=dev, net=net))


def only(r, *rules):
    """What the router R lets out: this, and name lookups."""
    x = "ip netns exec %s iptables -I FORWARD 1 -o wan " % r
    sh(x + "-j REJECT")
    for rule in ("-p udp --dport 53", "-p tcp --dport 53") + rules:
        sh(x + rule + " -j ACCEPT")


def home(name, kind, sub):
    """The computer hNAME behind the router rNAME, on a network of the KIND."""
    r, h = "r" + name, "h" + name
    public(r)
    netns(h)
    translate(r, hotspot=kind == "hotspot")
    if kind == "double":   # behind two routers
        m = "m" + name
        netns(m)
        lan(r, m, "10.%d.0" % sub, "wan")
        translate(m)
        lan(m, h, "192.168.%d" % sub)
    else:
        lan(r, h, "192.168.%d" % sub)
    from_h = "ip netns exec %s iptables -t nat -I PREROUTING 1 -i l%s0 " % (r, h)
    to_proxy = "-p tcp -d %s --dport 3128" % PROXY
    if kind == "udp443":
        only(r, "-p tcp", "-p udp --dport 443")
    if kind == "company":
        only(r, "-p tcp --dport 443")
    if kind == "web":   # web pages, but no relay
        only(r, "-p tcp")
        sh("ip netns exec %s iptables -I FORWARD 1 -o wan -d %s -j REJECT" % (r, RELAY))
    if kind in ("proxy", "worker"):   # nothing but the company's proxy
        only(r, to_proxy)
    if kind == "opened":   # a company that opens TLS itself, with a certificate that isn't built in; UDP to the relay it lets through
        only(r, "-p tcp", "-p udp --dport 7842")
        sh(from_h + "-d %s -p tcp --dport 443 -j DNAT --to %s:4443" % (RELAY, PROXY))
    if kind == "portal":   # a hotel before the login: every web page is the hotel's
        only(r, "-p tcp -d %s" % PROXY)
        for port, page in ((443, 4444), (80, 8080)):
            sh(from_h + "-p tcp --dport %d -j DNAT --to %s:%d" % (port, PROXY, page))
    if kind == "bad":   # 300 ms there and back, 5 in 100 lost
        for ns, dev in ((r, "wan"), (h, "eth0")):
            sh("ip netns exec %s tc qdisc add dev %s root netem delay 150ms loss 2.5%%" % (ns, dev))
    if kind in ("moves", "worker", "commuter"):   # and another network, not used yet: a hotspot, a plain home, a company with a proxy
        q = "q" + name
        public(q)
        translate(q, hotspot=kind == "moves")
        lan(q, h, "172.20.%d" % sub, "wlan1")
        if kind == "commuter":
            only(q, to_proxy)
    return h


def move(name, sub):
    """The computer hNAME goes to its other network."""
    sh("ip -n {h} link set eth0 down; ip -n {h} link set wlan1 up; ip -n {h} route replace default via 172.20.{s}.1".format(h="h" + name, s=sub))


def prove():
    """The routers do what they are said to: which port others see, and that nothing comes in unasked."""
    echo = ("import socket\ns = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.bind(('', 5000))\n"
            "while 1:\n d, a = s.recvfrom(99); s.sendto(('%s:%d' % a).encode(), a)")
    ask = ("import socket, sys\ns = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.bind(('', 40000)); s.settimeout(3)\n"
           "for a in sys.argv[1:]: s.sendto(b'x', (a, 5000)); print(s.recv(100).decode())")
    knock = "import socket, sys\ns = socket.socket(); s.settimeout(2)\ntry: s.connect((sys.argv[1], 22)); print('open')\nexcept TimeoutError: print('silent')\nexcept OSError as e: print(e)"
    python = lambda ns, code, *a: subprocess.run(["ip", "netns", "exec", ns, "python3", "-c", code, *a], capture_output=True, text=True, check=True, timeout=30).stdout.split("\n")[:-1]
    others = [public("e1"), public("e2")]
    for n in ("e1", "e2"):
        spawn(n, "python3", "-c", echo)
    time.sleep(1)
    for kind, sub in (("home", 201), ("hotspot", 202), ("double", 203)):
        one, two = python(home("p" + kind[:3], kind, sub), ask, *others)
        knocked = python("e1", knock, one.split(":")[0])
        say("the router %s: others see %s and %s; whoever knocks unasked: %s" % (kind, one, two, knocked))
        if (one == two) != (kind != "hotspot") or knocked != ["silent"]:
            raise SystemExit("this router doesn't do what it should")


# ---- who else is on the internet

COMPANY = r"""
import http.server, socket, ssl, sys, threading
def pump(a, b):
    try:
        while d := a.recv(65536): b.sendall(d)
    except OSError: pass
    for x in (a, b):
        try: x.shutdown(2)
        except OSError: pass
def proxy(c):
    try:
        head = b""
        while b"\r\n\r\n" not in head:
            d = c.recv(4096)
            if not d: c.close(); return
            head += d
        method, to, _ = head.split(b"\r\n")[0].decode().split()
        if method != "CONNECT": c.sendall(b"HTTP/1.1 403 no\r\n\r\n"); c.close(); return
        host, port = to.rsplit(":", 1); o = socket.create_connection((host.strip("[]"), int(port)), 15); o.settimeout(None)
        c.sendall(b"HTTP/1.1 200 ok\r\n\r\n"); threading.Thread(target=pump, args=(c, o), daemon=True).start(); pump(o, c)
    except (OSError, ValueError): c.close()
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); ctx.load_cert_chain(sys.argv[1])
def hotel(c):
    try: ctx.wrap_socket(c, server_side=True).close()
    except OSError: c.close()
class Page(http.server.BaseHTTPRequestHandler):
    def do_GET(self): self.send_response(302); self.send_header("Location", "http://login.example/"); self.end_headers()
    do_HEAD = do_GET
    def log_message(self, *a): pass
def serve(port, how):
    s = socket.create_server(("", port), backlog=100)
    while True: threading.Thread(target=how, args=(s.accept()[0],), daemon=True).start()
threading.Thread(target=serve, args=(3128, proxy), daemon=True).start(); threading.Thread(target=serve, args=(4444, hotel), daemon=True).start()
http.server.ThreadingHTTPServer(("", 8080), Page).serve_forever()
"""
EC = "-newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes"


def certificate(name, ip, ca, key):
    """W/NAME.pem: a certificate for the address IP, from the issuer CA, and its key."""
    sh("cd {w} && openssl req {ec} -keyout {n}.key -out {n}.req -subj /CN={n} 2>&1 && printf 'subjectAltName=IP:{ip}\\nbasicConstraints=CA:FALSE\\n' > {n}.ext && "
       "openssl x509 -req -in {n}.req -CA {ca} -CAkey {key} -CAcreateserial -CAserial {n}.srl -days 29 -extfile {n}.ext -out {n}.crt 2>&1 && "
       "cat {n}.crt {n}.key > {n}.pem".format(w=W, ec=EC, n=name, ip=ip, ca=ca, key=key))


def start_relay(name):
    """The relay NAME, which is a machine there already: at first, and again after it was off."""
    with open("%s/%s.toml" % (W, name), "w") as f:
        f.write('enable_quic_addr_discovery = true\nhttp_bind_addr = "0.0.0.0:80"\nmetrics_bind_addr = "127.0.0.1:9090"\n[tls]\n'
                'cert_mode = "Manual"\nmanual_cert_path = "{0}.crt"\nmanual_key_path = "{0}.key"\n'.format(W + "/" + name))
    p = spawn(name, os.environ["RELAY"], "--config-path", "%s/%s.toml" % (W, name), stdout=open("%s/%s.log" % (OUT, name), "a"), stderr=subprocess.STDOUT)
    time.sleep(3)
    if p.poll() is not None:
        raise RuntimeError("the relay ended: " + open("%s/%s.log" % (OUT, name)).read())
    return p


def relays():
    """The relay that all take, and a second one, farther away, for the case tworelays: its process, and the second one's address."""
    ca = os.environ["LAB_CA_DIR"]
    ips = [public(n) for n in ("relay", "relay2")]
    if ips[0] != RELAY:
        raise SystemExit("the relay has to have the first address")
    sh("ip netns exec relay2 tc qdisc add dev wan root netem delay 60ms")
    for name, ip in zip(("relay", "relay2"), ips):
        certificate(name, ip, ca + "/ca.pem", ca + "/ca.key")
    start_relay("relay2")
    return start_relay("relay"), ips[1]


def start_company():
    """One machine with a web proxy (3128), a hotel's web pages (4444 and 8080), and what opens TLS on its way to the relay (4443)."""
    ip = public("company")
    sh("cd %s && openssl req -x509 %s -days 30 -keyout hotel.key -out hotel.crt -subj /CN=hotel 2>&1 && cat hotel.crt hotel.key > hotel.pem" % (W, EC))
    with open(W + "/company.py", "w") as f:
        f.write(COMPANY)
    spawn("company", "python3", W + "/company.py", W + "/hotel.pem")
    if not args.public:   # its certificate is from an issuer that this computer knows, and the node doesn't
        sh("cd %s && openssl req -x509 %s -days 30 -keyout issuer.key -out issuer.crt -subj /CN=company -addext basicConstraints=critical,CA:TRUE 2>&1 && "
           "cp issuer.crt /usr/local/share/ca-certificates/network-lab.crt && update-ca-certificates 2>&1" % (W, EC))
        certificate("opened", RELAY, "issuer.crt", "issuer.key")
        spawn("company", "socat", "OPENSSL-LISTEN:4443,cert=%s/opened.pem,verify=0,fork,reuseaddr" % W, "OPENSSL:%s:443,verify=0" % RELAY)
    time.sleep(1)
    return ip


# ---- people

class Person:
    def __init__(s, name, ns):
        s.name, s.ns, s.home = name, ns, "%s/%s" % (W, name)
        s.env = {"HOME": s.home, "PATH": s.home + "/.local/bin:/usr/bin:/bin:/usr/sbin:/sbin", "LANG": "C.UTF-8"}
        s.node = s.home + "/.currents/node/"
        s.program(".local/bin/currents-node", 'exec %s/target/debug/currents-node "$@"' % REPO)
        s.program(".local/bin/currents", 'exec %s %s/clients/currents.py "$@"' % (sys.executable, REPO))

    def program(s, name, text):
        path = os.path.join(s.home, name)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w") as f:
            f.write("#!/bin/sh\n" + text + "\n")
        os.chmod(path, 0o755)

    def currents(s, *words):
        with open(s.home + "/out", "wb+") as f:   # a file: a node left running holds no pipe open
            try:
                rc = subprocess.run(["ip", "netns", "exec", s.ns, "currents", *words], env=s.env, cwd=s.home, stdin=subprocess.DEVNULL,
                                    stdout=f, stderr=subprocess.STDOUT, timeout=420).returncode
            except subprocess.TimeoutExpired:
                rc = "timeout"
            f.seek(0)
            return rc, f.read().decode("utf-8", "replace")

    def start(s, *more):
        """More: the addresses of more relays."""
        rc, out = s.currents("start", s.name, "--no-notify", *(x for ip in (() if args.public else (RELAY, *more)) for x in ("--relay", "https://" + ip)))
        if rc:
            raise RuntimeError(out)
        return s

    def invite(s, who):
        rc, out = s.currents("invite", "--name", who)
        found = re.search(r"im1[A-Za-z0-9]{20,}", out)
        if rc or not found:
            raise RuntimeError("no invite: " + out)
        return found[0]

    def join(s, invite):
        t = time.time()
        rc, out = s.currents("join", invite, "--no-notify")
        say(re.sub(r"\b(imr?1)\w{16,}", r"\1...", out))
        return rc == 0 and "joined as" in out, round(time.time() - t, 1)

    def way(s, wanted, secs=90):
        """The code for the way to the others, as soon as it is WANTED, or the last one."""
        end = time.time() + secs
        while True:
            out = s.currents("check", "--json")[1]
            try:
                code = next(c["code"] for c in json.loads(out)["checks"] if c["what"] == "others")
            except (ValueError, KeyError, StopIteration):
                code = "unreadable: " + out[-300:]
            if code == wanted or time.time() > end:
                return code
            time.sleep(3)

    def has(s, text):
        return text in s.currents("read", "--to-me", "--peek", "--latest", "50")[1]

    def pid(s):
        return int(open(s.node + "node.pid").read())

    def stop(s):
        try:
            os.kill(s.pid(), signal.SIGTERM)
        except (OSError, ValueError):
            pass


def arrives(b, text, secs):
    """Seconds until B can read TEXT, or None."""
    t = time.time()
    while not b.has(text):
        if time.time() - t > secs:
            return None
        time.sleep(0.3)
    return time.time() - t


# ---- cases

# What it is, the guest's network, the host's if it isn't alice's plain home, and what has to come out: the way right after
# joining, and the way at the end if it is another; or that there is no joining, and what check says then.
CASES = {
    "home": ("a home router, to a home router", "home", None, "W1"),
    "double": ("two routers, one behind the other", "double", None, "W1"),
    "hotspot": ("a hotspot", "hotspot", None, "W2"),
    "hotspots": ("a hotspot, to somebody on a hotspot", "hotspot", "hotspot", "W2"),
    "udp443": ("UDP only to port 443", "udp443", None, "W2"),
    "company": ("only TCP 443 gets out", "company", None, "W2"),
    "companies": ("only TCP 443, on both sides", "company", "company", "W2"),
    "bad": ("300 ms there and back, 5 of 100 packets lost", "bad", None, "W1"),
    "moves": ("from Wi-Fi to a hotspot", "moves", None, "W1", "W2"),
    "hostmoves": ("whoever invited goes from Wi-Fi to a hotspot", "home", "moves", "W1", "W2"),
    "sleeps": ("the computer sleeps for 200 s", "home", None, "W1"),
    "relayoff": ("a hotspot, and the relay hangs for a while", "hotspot", None, "W2"),
    "tworelays": ("hotspots, two relays, and the near one goes off", "hotspot", "hotspot", "W2"),
    "proxied": ("only through a web proxy, HTTPS_PROXY set", "proxy", None, "W3"),
    "found": ("only through a web proxy, set in the system", "proxy", None, "W3"),
    "worker": ("HTTPS_PROXY at work, then home", "worker", None, "W3", "W1"),
    "commuter": ("home, then work, the proxy set in the system", "commuter", None, "W1", "W3"),
    "opened": ("a company opens TLS, the computer knows its certificate", "opened", None, "W4"),
    "proxy": ("only through a web proxy, set only after the first try", "proxy", None, "O3", "W3"),
    "web": ("web pages, but no relay", "web", None, "O5"),
    "portal": ("a hotel before the login", "portal", None, "O4"),
}
PUBLIC = ("home", "hotspot", "company")
GSETTINGS = """case "$2 $3" in *"proxy mode") echo "'manual'";; *"https host") echo "'%s'";; *"https port") echo 3128;; *port) echo 0;; *) echo "''";; esac"""


def case(n, key, row):
    """One case, with networks numbered N. It fills ROW."""
    global relay
    what, network, host_network, first, *last = CASES[key]
    last, bad, times = last[0] if last else first, row["bad"], row["times"]

    def check(what, ok):
        say("%s %s" % ("PASS" if ok else "FAIL", what))
        if not ok:
            bad.append(what)

    def letter(a, b, name, secs=60):
        """A writes to B, again if it is refused, as people would."""
        t, text = time.time(), "%s-%s" % (key, name)
        while True:
            rc, out = a.currents("send", "--to", b.name, text)
            if rc == 0 or time.time() - t > secs:
                break
            time.sleep(2)
        came = rc == 0 and arrives(b, text, secs) is not None
        times[name] = round(time.time() - t, 1)
        check("the letter %s, %.1f s" % (name, times[name]), came)
        if not came:
            say(out)

    def way(wanted):
        code = guest.way(wanted)
        row["ways"].append(code)
        check("check says %s, it has to be %s" % (code, wanted), code == wanted)

    host = alice
    people = []
    try:
        if host_network:
            host = Person("host" + key, home("a%d" % n, host_network, 100 + n))
            people.append(host)
            host.start(*([RELAY2] if key == "tworelays" else []))
        guest = Person("guest" + key, home("g%d" % n, network, n))
        people.append(guest)
        proxy = "http://%s:3128" % PROXY
        if key in ("proxied", "worker"):
            guest.env["HTTPS_PROXY"] = proxy
        if key in ("found", "commuter"):   # the system's settings, as GNOME keeps them
            guest.program(".local/bin/gsettings", GSETTINGS % PROXY)
        invite = host.invite(guest.name)
        joined, times["join"] = guest.join(invite)
        if first[0] == "O":
            check("no joining", not joined)
            way(first)
            if last == first:
                return
            guest.env["HTTPS_PROXY"] = proxy
            joined, times["join"] = guest.join(invite)
        check("joined, %.1f s" % times["join"], joined)
        if not joined:
            return
        letter(guest, host, "out")
        letter(host, guest, "in")
        if first[0] == "W":
            way(first)
        if network in ("moves", "worker", "commuter"):
            say("-- the guest is on the other network now")
            move("g%d" % n, n)
            letter(host, guest, "in, after moving", 180)
            letter(guest, host, "out, after moving", 180)
        if host_network == "moves":
            say("-- the host is on the other network now")
            move("a%d" % n, 100 + n)
            letter(guest, host, "out, after moving", 180)
            letter(host, guest, "in, after moving", 180)
        if key in ("sleeps", "relayoff"):
            pid = guest.pid() if key == "sleeps" else relay.pid
            os.kill(pid, signal.SIGSTOP)
            try:
                host.currents("send", "--to", guest.name, "meanwhile")
                if key == "sleeps":
                    time.sleep(200)
                else:
                    check("no letter without the relay", arrives(guest, "meanwhile", 30) is None)
            finally:
                os.kill(pid, signal.SIGCONT)
            came = arrives(guest, "meanwhile", 180)
            times["what waited"] = came and round(came, 1)
            check("what waited comes, %s s" % times["what waited"], came is not None)
        if key == "tworelays":
            relay.terminate()
            relay.wait(30)
            say("-- the near relay is off")
            try:
                letter(host, guest, "in, by the far relay", 180)
                letter(guest, host, "out, by the far relay", 180)
            finally:
                relay = start_relay("relay")
            say("-- the near relay is on again")
        letter(host, guest, "at the end")
        if last != first or key in ("sleeps", "relayoff", "tworelays"):
            way(last)
    except Exception as e:   # the other cases go on
        bad.append(repr(e)[-1500:])
        say("ERROR", repr(e))
    finally:
        for p in people:
            if bad:
                path = p.node + "node.log"
                say("-- %s\n%s" % (p.name, p.currents("check")[1]))
                say("-- the node's log\n%s" % (open(path, errors="replace").read()[-6000:] if os.path.exists(path) else "none"))
            p.stop()


wanted = args.cases or list(PUBLIC if args.public else CASES)
unknown = [c for c in wanted if c not in (PUBLIC if args.public else CASES)]
if unknown:
    raise SystemExit("no such case%s: %s. There are: %s" % (" with the public relays" if args.public else "", " ".join(unknown), " ".join(PUBLIC if args.public else CASES)))
rows = []
try:
    internet()
    relay, RELAY2 = (None, None) if args.public else relays()
    PROXY = start_company()
    prove()
    alice = Person("alice", home("a1", "home", 1)).start()
    for n, key in enumerate(wanted, 2):
        say("\n== %s: %s" % (key, CASES[key][0]))
        rows.append({"case": key, "what": CASES[key][0], "bad": [], "times": {}, "ways": []})
        case(n, key, rows[-1])
    alice.stop()
finally:
    for p in background:
        p.kill()
table = "| | network | check says | seconds |\n|---|---|---|---|\n" + "".join("| %s | %s | %s | %s |\n" % (
    "FAILED" if r["bad"] else "passed", r["what"], ", then ".join(w[:40] for w in r["ways"]), ", ".join("%s %s" % x for x in r["times"].items())) for r in rows)
say("\n" + table)
with open(OUT + "/summary.md", "w") as f:
    f.write(table)
failed = [r["case"] for r in rows if r["bad"]]
say("%d of %d failed%s" % (len(failed), len(rows), ": " + " ".join(failed) if failed else ""))
sys.exit(1 if failed else 0)

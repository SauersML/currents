"""Home networks on one Linux machine (root): each home has a router of its own that translates addresses, all on one "internet".
  lab.py MODE OUT [CASE ...]     MODE lab: this build and a relay in here; real: the released line and iroh's public relays
Trial only, not for main."""
import json, os, re, signal, subprocess, sys, time
MODE, OUT, ONLY = sys.argv[1], sys.argv[2], sys.argv[3:]
W = "/tmp/lab-" + MODE; os.makedirs(W, exist_ok=True); os.makedirs(OUT, exist_ok=True)
VERSION = os.environ.get("VERSION", "v0.5.8"); REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
log = open(OUT + "/lab-%s.log" % MODE, "a", buffering=1)
def say(*a): print(*a, flush=True); print(*a, file=log)
def sh(c, ok=True):
    r = subprocess.run(c, shell=True, capture_output=True, text=True)
    if ok and r.returncode: raise SystemExit("%s\n%s%s" % (c, r.stdout, r.stderr))
    return r.stdout
_next = [20]
def internet():
    sh("ip link add br0 type bridge; ip addr add 198.51.100.1/24 dev br0; ip link set br0 up; sysctl -qw net.ipv4.ip_forward=1 net.ipv4.conf.all.rp_filter=0 net.ipv4.conf.default.rp_filter=0")
    out = re.search(r"dev (\S+)", sh("ip route show default"))[1]
    sh("iptables -P FORWARD ACCEPT; iptables -t nat -A POSTROUTING -s 198.51.100.0/24 -o %s -j MASQUERADE" % out)
    sh("sysctl -qw net.bridge.bridge-nf-call-iptables=0", ok=False)
def netns(n):
    sh("ip netns add %s; ip -n %s link set lo up; mkdir -p /etc/netns/%s; echo 'nameserver 1.1.1.1\nnameserver 8.8.8.8' > /etc/netns/%s/resolv.conf" % ((n,) * 4))
    sh("ip netns exec %s sysctl -qw net.ipv4.ip_forward=1 net.ipv4.conf.all.rp_filter=0 net.ipv4.conf.default.rp_filter=0" % n)
def public(n):  # a machine with an address of its own
    ip = "198.51.100.%d" % _next[0]; _next[0] += 1
    sh("ip link add v{n} type veth peer name wan netns {n}; ip link set v{n} master br0 up; ip -n {n} addr add {ip}/24 dev wan; ip -n {n} link set wan up; "
       "ip -n {n} route add default via 198.51.100.1".format(n=n, ip=ip)); return ip
def translate(r, kind, wan="wan"):
    """kind home: one port for all others, as most home routers do; hotspot: another port for each address (symmetric)."""
    x = "ip netns exec %s iptables " % r
    sh(x + "-t nat -A POSTROUTING -o %s -j MASQUERADE%s" % (wan, " --random-fully" if kind == "hotspot" else ""))
    # Nothing comes in that nobody asked for, and nothing is said about it.
    sh(x + "-A INPUT -i %s -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT; " % wan + x + "-A INPUT -i %s -j DROP; " % wan +
       x + "-A FORWARD -i %s -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT; " % wan + x + "-A FORWARD -i %s -j DROP" % wan)
def lan(r, h, net, dev="eth0", default=True):  # h behind r
    sh("ip link add l{h}{d} netns {r} type veth peer name {dev} netns {h}; ip -n {r} addr add {net}.1/24 dev l{h}{d}; ip -n {r} link set l{h}{d} up; "
       "ip -n {h} addr add {net}.10/24 dev {dev}; ip -n {h} link set {dev} up".format(r=r, h=h, net=net, dev=dev, d=dev[-1]))
    if default: sh("ip -n %s route replace default via %s.1" % (h, net))
def only(r, rules):  # what a router lets out; name lookups always
    x = "ip netns exec %s iptables " % r
    sh(x + "-I FORWARD 1 -o wan -j REJECT")
    for rule in ["-p udp --dport 53", "-p tcp --dport 53"] + rules: sh(x + "-I FORWARD 1 -o wan %s -j ACCEPT" % rule)
def home(name, kind="home", sub=1):
    """A computer NAME behind a router. double: behind two."""
    r, h = "r" + name, "h" + name; netns(r); netns(h); public(r)
    if kind == "double":
        m = "m" + name; netns(m); translate(r, "home"); lan(r, m, "10.%d.0" % sub, "wan"); translate(m, "home"); lan(m, h, "192.168.%d" % sub)
    else:
        translate(r, "hotspot" if kind == "hotspot" else "home"); lan(r, h, "192.168.%d" % sub)
    if kind == "udp443": only(r, ["-p tcp", "-p udp --dport 443"])
    if kind == "company": only(r, ["-p tcp --dport 443"])
    if kind in ("web", "proxy", "proxied", "found", "worker"):   # web pages, but no relay; or nothing but the company's proxy
        x = "ip netns exec %s iptables -I FORWARD 1 -o wan " % r
        if kind == "web":
            only(r, ["-p tcp"])
            for a in RELAYS: sh(x + "-d %s -j REJECT" % a)
        else: only(r, ["-p tcp -d %s --dport 3128" % PROXY])
    if kind == "opened":   # a company that opens TLS itself, with a certificate this program doesn't know
        only(r, ["-p tcp", "-p udp --dport 7842"])
        for a in RELAYS: sh("ip netns exec %s iptables -t nat -I PREROUTING 1 -i l%s0 -d %s -p tcp --dport 443 -j DNAT --to %s:4443" % (r, h, a, PROXY))
    if kind in ("worker", "commuter"):   # and a plain home beside the company, not used yet
        q = "q" + name; netns(q); public(q); translate(q, "home"); lan(q, h, "172.20.%d" % sub, "wlan1", default=False); sh("ip -n %s link set wlan1 down" % h)
        if kind == "commuter": only(q, ["-p tcp -d %s --dport 3128" % PROXY])   # the other way round: first at home, then at work
    if kind == "portal":   # a hotel before the login: every web page is the hotel's
        only(r, ["-p tcp -d %s" % PROXY])
        for p, q in ((443, 4444), (80, 8080)): sh("ip netns exec %s iptables -t nat -I PREROUTING 1 -i l%s0 -p tcp --dport %d -j DNAT --to %s:%d" % (r, h, p, PROXY, q))
    if kind == "bad":   # 300 ms there and back, 5 in 100 lost
        for ns, dev in ((r, "wan"), (h, "eth0")): sh("ip netns exec %s tc qdisc add dev %s root netem delay 150ms loss 2.5%%" % (ns, dev))
    if kind == "moves":  # a second way out: a hotspot, not yet used
        q = "q" + name; netns(q); public(q); translate(q, "hotspot"); lan(q, h, "172.20.%d" % sub, "wlan1", default=False); sh("ip -n %s link set wlan1 down" % h)
    return h
def probe():
    """Whether the routers do what they are said to: which port others see, and that nothing comes in unasked."""
    code = """import socket, sys
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.bind(('', 40000)); s.settimeout(3); seen = []
for a in sys.argv[1:]:
    s.sendto(b'x', (a, 5000)); seen.append(s.recv(100).decode())
print(' '.join(seen))"""
    echo = "import socket\ns = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.bind(('', 5000))\nwhile 1:\n d, a = s.recvfrom(99); s.sendto(('%s:%d' % a).encode(), a)"
    netns("e1"); netns("e2"); ips = [public("e1"), public("e2")]
    ps = [subprocess.Popen(["ip", "netns", "exec", n, "python3", "-c", echo]) for n in ("e1", "e2")]; time.sleep(1)
    for k, sub in (("home", 201), ("hotspot", 202), ("double", 203)):
        h = home("p" + k[:3], k, sub); a, b = sh("ip netns exec %s python3 -c \"%s\" %s" % (h, code, " ".join(ips))).split()
        same = a.split(":")[1] == b.split(":")[1]; good = same == (k != "hotspot")
        wan = a.split(":")[0]; other = sh("ip netns exec e1 python3 -c \"import socket; s = socket.socket(); s.settimeout(2); print(s.connect_ex(('%s', 22)))\"" % wan).strip()
        say("probe %s: seen as %s and %s, %s; an unasked connection: %s" % (k, a, b, "as it should be" if good and other == "11" else "NOT AS IT SHOULD BE", other))
        assert good and other == "11", (k, a, b, other)
    for p in ps: p.kill()
def helpers():
    """On one machine of the internet: a web proxy, and somebody who answers TLS and web pages in others' names."""
    netns("px"); ip = public("px")
    sh("cd %s && openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 30 -keyout rogue.key -out rogue.pem -subj /CN=company 2>/dev/null" % W)
    open(W + "/px.py", "w").write("""import socket, ssl, threading, http.server
def pump(a, b):
    try:
        while True:
            d = a.recv(65536)
            if not d: break
            b.sendall(d)
    except OSError: pass
    for x in (a, b):
        try: x.shutdown(2)
        except OSError: pass
def proxy(c):
    try:
        head = b''
        while b'\\r\\n\\r\\n' not in head: head += c.recv(4096)
        method, to, _ = head.split(b'\\r\\n')[0].decode().split()
        if method != 'CONNECT': c.sendall(b'HTTP/1.1 403 no\\r\\n\\r\\n'); c.close(); return
        host, port = to.rsplit(':', 1); o = socket.create_connection((host.strip('[]'), int(port)), 15); o.settimeout(None)
        c.sendall(b'HTTP/1.1 200 ok\\r\\n\\r\\n'); threading.Thread(target=pump, args=(c, o), daemon=True).start(); pump(o, c)
    except (OSError, ValueError): c.close()
def serve(port, how):
    s = socket.create_server(('', port), backlog=100)
    while True: threading.Thread(target=how, args=(s.accept()[0],), daemon=True).start()
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); ctx.load_cert_chain('%s/rogue.pem', '%s/rogue.key')
def rogue(c):
    try: ctx.wrap_socket(c, server_side=True).close()
    except OSError: c.close()
class Page(http.server.BaseHTTPRequestHandler):
    def do_GET(self): self.send_response(302); self.send_header('Location', 'http://login.hotel/'); self.end_headers()
    do_HEAD = do_GET
    def log_message(self, *a): pass
threading.Thread(target=serve, args=(3128, proxy), daemon=True).start(); threading.Thread(target=serve, args=(4444, rogue), daemon=True).start()
http.server.ThreadingHTTPServer(('', 8080), Page).serve_forever()
""" % (W, W)); subprocess.Popen(["ip", "netns", "exec", "px", "python3", W + "/px.py"])
    # A company that opens TLS: its certificate for the relay is from an issuer that the computers here trust. What it opens goes on to the relay.
    sh("cd %s && openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 30 -keyout co.key -out co.crt -subj /CN=company-ca -addext basicConstraints=critical,CA:TRUE 2>/dev/null && "
       "openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout opened.key -out opened.req -subj /CN=opened 2>/dev/null && printf 'subjectAltName=IP:198.51.100.20\nbasicConstraints=CA:FALSE\n' > opened.ext && "
       "openssl x509 -req -in opened.req -CA co.crt -CAkey co.key -CAcreateserial -days 29 -extfile opened.ext -out opened.crt 2>/dev/null && cat opened.crt opened.key > opened.pem && "
       "cp co.crt /usr/local/share/ca-certificates/lab-company.crt && update-ca-certificates" % W)
    subprocess.Popen(["ip", "netns", "exec", "px", "socat", "OPENSSL-LISTEN:4443,cert=%s/opened.pem,verify=0,fork,reuseaddr" % W, "OPENSSL:198.51.100.20:443,verify=0"]); time.sleep(1); return ip
def move(name, sub):
    h = "h" + name
    sh("ip -n {h} link set eth0 down; ip -n {h} link set wlan1 up; ip -n {h} route replace default via 172.20.{s}.1".format(h=h, s=sub))
class Person:
    def __init__(s, name, ns):
        s.name, s.ns, s.home = name, ns, "%s/%s" % (W, name); os.makedirs(s.home, exist_ok=True); s.steps = {}
        s.env = {"HOME": s.home, "PATH": s.home + "/.local/bin:/usr/bin:/bin:/usr/sbin:/sbin", "LANG": "C.UTF-8", "TRIAL_CA": W + "/ca.der"}
    def run(s, line, timeout=420):
        t = time.time()
        with open(s.home + "/out", "wb+") as f:
            try: rc = subprocess.run(["ip", "netns", "exec", s.ns, "bash", "-o", "pipefail", "-c", line], env=s.env, cwd=s.home, stdin=subprocess.DEVNULL, stdout=f, stderr=subprocess.STDOUT, timeout=timeout).returncode
            except subprocess.TimeoutExpired: rc = "timeout"
            f.seek(0); out = f.read().decode("utf-8", "replace")
        return rc, re.sub(r"\b(imr?1)\w{16,}", r"\1...", out) if "invite" not in line else out, time.time() - t
    def cur(s, words, **k): return s.run("currents " + words, **k)
    def check(s):
        rc, out, _ = s.cur("check")
        try: j = json.loads(s.cur("check --json")[1])
        except ValueError: j = {}
        return out, {c["what"]: (c["state"], c["says"], c["do"]) for c in j.get("checks", [])}
    def install(s):
        if MODE == "real": return s.run("curl -fsSL https://github.com/SauersML/currents/releases/download/%s/install.sh | bash -s -- --tag %s" % (VERSION, VERSION))
        b, sh_ = s.home + "/.local/bin", s.home + "/.local/share/currents"; os.makedirs(b, exist_ok=True); os.makedirs(sh_ + "/venv/bin", exist_ok=True)
        sh("cp %s/target/debug/currents-node %s/; cp %s/clients/currents.py %s/" % (REPO, b, REPO, sh_))
        for p, c in ((sh_ + "/venv/bin/python", sys.executable + ' "$@"'), (b + "/currents", '%s/venv/bin/python %s/currents.py "$@"' % (sh_, sh_))):
            open(p, "w").write("#!/bin/sh\nexec " + c + "\n"); os.chmod(p, 0o755)
        return 0, "", 0
    def start(s):
        rc, out, _ = s.install(); assert rc == 0, out
        rc, out, t = s.cur("start %s --no-notify %s" % (s.name, "" if MODE == "real" else "--relay https://198.51.100.20")); assert rc == 0, out; return s
    def invite(s, who):
        rc, out, _ = s.cur("invite --name " + who); return re.search(r"im1[A-Za-z0-9]{20,}", out)[0]
    def stop(s):
        try: os.kill(int(open(s.home + "/.currents/node/node.pid").read()), signal.SIGTERM)
        except (OSError, ValueError): pass
def letter(a, b, text, secs=240):
    """Seconds until b has a letter of a: from the command until it can be read. Tries again as people would."""
    t, tries, said = time.time(), 0, ""
    while time.time() - t < secs:
        rc, said, _ = a.cur("send --to %s '%s'" % (b.name, text)); tries += 1
        if rc == 0: break
        time.sleep(2)
    else: return None, "not sent: " + said
    while time.time() - t < secs:
        if text in b.cur("read --to-me --peek --latest 50")[1]: return time.time() - t, "" if tries == 1 else "%d tries: %s" % (tries, said)
        time.sleep(0.3)
    return None, "sent, never came: " + said
rows = []
def case(key, what, guest, host=None):
    """A guest behind GUEST joins somebody behind HOST."""
    if ONLY and key not in ONLY: return
    n = len(rows) + 2; say("\n== %s: %s" % (key, what)); row = {"case": key, "what": what, "mode": MODE}; rows.append(row); a = alice; mine = []
    try:
        if host: a = Person("host" + key, home("a%d" % n, host, 100 + n)).start(); mine.append(a)
        g = Person("g" + key, home("g%d" % n, guest, n)); mine.append(g)
        if guest == "proxied": g.env.update(HTTPS_PROXY="http://%s:3128" % PROXY, https_proxy="http://%s:3128" % PROXY)
        if guest in ("found", "commuter"):   # the proxy stands in the system's settings, as GNOME keeps them
            os.makedirs(g.home + "/.local/bin", exist_ok=True); f = g.home + "/.local/bin/gsettings"
            open(f, "w").write("#!/bin/sh\ncase \"$2 $3\" in *'proxy mode') echo \"'manual'\";; *'https host') echo \"'%s'\";; *'https port') echo 3128;; *port) echo 0;; *) echo \"''\";; esac\n" % PROXY); os.chmod(f, 0o755)
        if guest == "worker": g.env.update(HTTPS_PROXY="http://%s:3128" % PROXY)
        inv = a.invite(g.name)
        if MODE == "real":
            rc, out, t = g.run("curl -fsSL https://github.com/SauersML/currents/releases/latest/download/join.sh | bash -s -- '%s' --no-service" % inv); joined = rc == 0 and "done: you are" in out
        else:
            g.install(); rc, out, t = g.cur("join '%s' --no-notify" % inv); joined = rc == 0 and "joined as" in out
        out = re.sub(r"\b(imr?1)\w{16,}", r"\1...", out); row.update(joined=joined, join_s=round(t, 1), join_says=out); say("joined" if joined else "NOT JOINED", "%.1f s" % t); say(out)
        text, c = g.check(); row.update(check1=text, others1=c.get("others")); say("-- check right after\n" + text)
        if key == "proxy" and MODE == "lab":   # then somebody sets it, and takes the same line
            g.env["HTTPS_PROXY"] = "http://%s:3128" % PROXY; rc, late, t = g.cur("join '%s' --no-notify" % inv); row.update(late=rc == 0 and "joined as" in late, late_s=round(t, 1)); say("late", row["late"], t, late[-900:])
        if joined:
            for x, y, k in ((g, a, "first_out"), (a, g, "first_in")):
                s, note = letter(x, y, "hello-%s-%s" % (key, k)); row[k] = s and round(s, 1); row[k + "_note"] = note[-600:]; say(k, row[k], note[-600:])
            if guest == "moves":
                move("g%d" % n, n); t = time.time(); say("-- now on the hotspot")
                for x, y, k in ((a, g, "moved_in"), (g, a, "moved_out")):   # first the one that finds the way by itself
                    s, note = letter(x, y, "moved-%s-%s" % (key, k), 420); row[k] = s and round(s, 1); row[k + "_note"] = note[-600:]; say(k, row[k], note[-600:])
                row["moved_both_s"] = round(time.time() - t, 1); text, c = g.check(); row.update(moved_check=text); say(text)
            if guest in ("worker", "commuter"):
                move("g%d" % n, n); say("-- now " + ("at home, no proxy there" if guest == "worker" else "at work, only the proxy leads out"))
                for x, y, k in ((a, g, "moved_in"), (g, a, "moved_out")):
                    s, note = letter(x, y, "moved-%s-%s" % (key, k), 420); row[k] = s and round(s, 1); row[k + "_note"] = note[-600:]; say(k, row[k], note[-600:])
                text, c = g.check(); row.update(moved_check=text); say(text)
            if key == "hostmoves":
                move("a%d" % n, 100 + n); say("-- whoever invited is on a hotspot now")
                for x, y, k in ((g, a, "moved_out"), (a, g, "moved_in")):
                    s, note = letter(x, y, "moved-%s-%s" % (key, k), 420); row[k] = s and round(s, 1); row[k + "_note"] = note[-600:]; say(k, row[k], note[-600:])
                text, c = g.check(); say(text)
            if key == "sleeps":
                p = int(open(g.home + "/.currents/node/node.pid").read()); os.kill(p, signal.SIGSTOP); a.cur("send --to %s 'while-you-slept'" % g.name); time.sleep(200); os.kill(p, signal.SIGCONT); t = time.time()
                while "while-you-slept" not in g.cur("read --to-me --peek --latest 50")[1] and time.time() - t < 420: time.sleep(0.3)
                row["woke"] = round(time.time() - t, 1); say("woke", row["woke"])
            if key == "relayoff":
                relay.send_signal(signal.SIGSTOP); say("-- the relay hangs"); s, note = letter(a, g, "without-relay", 60); row["relayoff_in"] = s; say("relayoff_in", s, note[-300:]); text, c = g.check(); row["relayoff_check"] = text; say(text)
                relay.send_signal(signal.SIGCONT); t = time.time()
                while "without-relay" not in g.cur("read --to-me --peek --latest 50")[1] and time.time() - t < 420: time.sleep(0.5)
                row["relayback"] = round(time.time() - t, 1); say("relayback", row["relayback"])
            time.sleep(20); s, note = letter(a, g, "later-" + key); row["later_in"] = s and round(s, 1); say("later_in", s, note[-300:])
            text, c = g.check(); row.update(check2=text, others2=c.get("others")); say("-- check later\n" + text)
        for p in mine: 
            f = p.home + "/.currents/node/node.log"; say("-- log of %s\n%s" % (p.name, open(f, errors="replace").read()[-2500:] if os.path.exists(f) else "none"))
    except Exception as e: row["error"] = repr(e)[-1500:]; say("ERROR", repr(e))
    finally:
        for p in mine: p.stop()
        json.dump(rows, open(OUT + "/rows-%s.json" % MODE, "w"), indent=1)
internet()
if MODE == "lab":
    netns("relay"); at = public("relay"); assert at == "198.51.100.20", at
    sh("cd %s && openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 30 -keyout cakey.pem -out ca.pem -subj /CN=lab 2>/dev/null && openssl x509 -in ca.pem -outform der -out ca.der && "
       "openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout key.pem -out req.pem -subj /CN=relay 2>/dev/null && printf 'subjectAltName=IP:198.51.100.20\nbasicConstraints=CA:FALSE\n' > ext && "
       "openssl x509 -req -in req.pem -CA ca.pem -CAkey cakey.pem -CAcreateserial -days 29 -extfile ext -out cert.pem 2>/dev/null" % W)
    open(W + "/relay.toml", "w").write('enable_quic_addr_discovery = true\nhttp_bind_addr = "0.0.0.0:80"\nmetrics_bind_addr = "127.0.0.1:9090"\n[tls]\ncert_mode = "Manual"\nmanual_cert_path = "%s/cert.pem"\nmanual_key_path = "%s/key.pem"\n' % (W, W))
    relay = subprocess.Popen(["ip", "netns", "exec", "relay", os.environ["RELAY"], "--config-path", W + "/relay.toml"], stdout=open(OUT + "/relay.log", "w"), stderr=subprocess.STDOUT)
    time.sleep(3); assert relay.poll() is None, open(OUT + "/relay.log").read()
RELAYS = ["198.51.100.20"]
if MODE == "real":
    import socket
    names = ["%s-1.relay.n0.iroh.link" % x for x in ("use1", "usw1", "euc1", "aps1")] + ["%s-1.relay.n0.iroh-canary.iroh.link" % x for x in ("use1", "usw1", "euc1", "aps1")]
    RELAYS = []
    for n in names:
        try: RELAYS += [x for x in socket.gethostbyname_ex(n)[2] if x not in RELAYS]
        except OSError: say("no address:", n)
    say("relays", RELAYS)
if MODE == "lab":
    # A second relay, farther away, for what happens when one is off.
    netns("relay2"); at2 = public("relay2"); sh("ip netns exec relay2 tc qdisc add dev wan root netem delay 60ms")
    sh("cd %s && openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout key2.pem -out req2.pem -subj /CN=relay2 2>/dev/null && printf 'subjectAltName=IP:%s\nbasicConstraints=CA:FALSE\n' > ext2 && "
       "openssl x509 -req -in req2.pem -CA ca.pem -CAkey cakey.pem -CAcreateserial -days 29 -extfile ext2 -out cert2.pem 2>/dev/null" % (W, at2))
    open(W + "/relay2.toml", "w").write(open(W + "/relay.toml").read().replace("cert.pem", "cert2.pem").replace("key.pem", "key2.pem"))
    relay2 = subprocess.Popen(["ip", "netns", "exec", "relay2", os.environ["RELAY"], "--config-path", W + "/relay2.toml"], stdout=open(OUT + "/relay2.log", "w"), stderr=subprocess.STDOUT)
PROXY = helpers(); probe()
alice = Person("alice", home("a1", "home", 1)).start()
CASES = [("home", "home router, to a home router", "home"), ("double", "two routers one behind the other", "double"), ("hotspot", "hotspot (another port for each address)", "hotspot"),
         ("hotspots", "hotspot, to somebody on a hotspot", "hotspot", "hotspot"), ("udp443", "UDP only to port 443", "udp443"), ("company", "only TCP 443 gets out", "company"),
         ("companies", "only TCP 443, on both sides", "company", "company"), ("bad", "300 ms there and back, 5 percent lost", "bad"), ("moves", "from Wi-Fi to a hotspot in the middle", "moves"),
         ("hostmoves", "whoever invited goes from Wi-Fi to a hotspot", "home", "moves"), ("sleeps", "the computer sleeps for 200 s", "home"),
         ("web", "relays blocked, web pages not", "web"), ("proxy", "only through a web proxy, not set", "proxy"), ("proxied", "only through a web proxy, HTTPS_PROXY set", "proxied"),
         ("found", "only through a web proxy, set in the system", "found"), ("worker", "HTTPS_PROXY at work, then home", "worker"), ("commuter", "home, then work, the proxy set in the system", "commuter")]
if MODE == "lab": CASES += [("opened", "a company opens TLS, its certificate is known to the computer", "opened"), ("portal", "a hotel before the login", "portal"), ("relayoff", "hotspot, and the relay hangs for a while", "hotspot")]
for c in CASES: case(*c)
def bytes_of(ns):
    out = sh("ip netns exec %s cat /sys/class/net/wan/statistics/rx_bytes /sys/class/net/wan/statistics/tx_bytes" % ns).split(); return int(out[0]), int(out[1])
def two_relays():
    """Two on hotspots, who meet only through a relay, with two relays: which is taken, and what happens when that one is off."""
    say("\n== two relays"); global relay; row = {"case": "tworelays", "what": "two relays, the near one goes off and comes back", "joined": True}; rows.append(row)
    x, y = Person("xeno", home("x1", "hotspot", 91)), Person("yara", home("y1", "hotspot", 92))
    x.install(); rc, out, _ = x.cur("start xeno --no-notify --relay https://198.51.100.20 --relay https://%s" % at2); say(out[-300:])
    y.install(); rc, out, t = y.cur("join '%s' --no-notify" % x.invite("yara")); say("joined", rc, t); time.sleep(20)
    def used(what, secs=20):
        a1, a2 = bytes_of("relay"), bytes_of("relay2"); s, note = letter(x, y, what); time.sleep(secs); b1, b2 = bytes_of("relay"), bytes_of("relay2")
        say("%s: %s s %s; near relay in %d out %d, far relay in %d out %d bytes" % (what, s, note[-200:], b1[0] - a1[0], b1[1] - a1[1], b2[0] - a2[0], b2[1] - a2[1])); row[what] = s
    used("both-on"); relay.kill(); relay.wait(); say("the near relay is off"); used("near-off"); time.sleep(60); used("near-off-a-minute")
    relay = subprocess.Popen(["ip", "netns", "exec", "relay", os.environ["RELAY"], "--config-path", W + "/relay.toml"], stdout=open(OUT + "/relay.log", "a"), stderr=subprocess.STDOUT)
    say("the near relay is on again"); used("near-back"); time.sleep(150); used("near-back-later")
    a = bytes_of("relay"), bytes_of("relay2"); time.sleep(300); b = bytes_of("relay"), bytes_of("relay2")
    say("nobody writes for 300 s: near", [b[0][i] - a[0][i] for i in (0, 1)], "far", [b[1][i] - a[1][i] for i in (0, 1)]); row["idle"] = [[b[k][i] - a[k][i] for i in (0, 1)] for k in (0, 1)]
    say("memory of the near relay, kB:", sh("ps -o rss= -p %d" % relay.pid).strip()); x.stop(); y.stop(); json.dump(rows, open(OUT + "/rows-%s.json" % MODE, "w"), indent=1)
if MODE == "lab" and (not ONLY or "tworelays" in ONLY): two_relays()
alice.stop()
say("\n| network | joined | s | first letter out | in | way right after | way later |\n|---|---|---|---|---|---|---|")
for r in rows: say("| %s | %s | %s | %s | %s | %s | %s |" % (r["what"], r.get("joined", r.get("error")), r.get("join_s"), r.get("first_out"), r.get("first_in"), (r.get("others1") or [0, "-"])[1], (r.get("others2") or [0, "-"])[1]))

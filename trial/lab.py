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
    if kind == "web": only(r, ["-p tcp --dport 443 -d 140.82.112.0/20"])   # github.com alone: relays are blocked
    if kind == "bad":   # 300 ms there and back, 5 in 100 lost
        for ns, dev in ((r, "wan"), (h, "eth0")): sh("ip netns exec %s tc qdisc add dev %s root netem delay 150ms loss 2.5%%" % (ns, dev))
    if kind == "moves":  # a second way out: a hotspot, not yet used
        q = "q" + name; netns(q); public(q); translate(q, "hotspot"); lan(q, h, "172.20.%d" % sub, "wlan1", default=False); sh("ip -n %s link set wlan1 down" % h)
    return h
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
        rc, out, _ = s.cur("check"); j = json.loads(s.cur("check --json")[1] or "{}")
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
        g = Person("g" + key, home("g%d" % n, guest, n)); mine.append(g); inv = a.invite(g.name)
        if MODE == "real":
            rc, out, t = g.run("curl -fsSL https://github.com/SauersML/currents/releases/latest/download/join.sh | bash -s -- '%s' --no-service" % inv); joined = rc == 0 and "done: you are" in out
        else:
            g.install(); rc, out, t = g.cur("join '%s' --no-notify" % inv); joined = rc == 0 and "joined as" in out
        out = re.sub(r"\b(imr?1)\w{16,}", r"\1...", out); row.update(joined=joined, join_s=round(t, 1), join_says=out); say("joined" if joined else "NOT JOINED", "%.1f s" % t); say(out)
        text, c = g.check(); row.update(check1=text, others1=c.get("others")); say("-- check right after\n" + text)
        if joined:
            for x, y, k in ((g, a, "first_out"), (a, g, "first_in")):
                s, note = letter(x, y, "hello-%s-%s" % (key, k)); row[k] = s and round(s, 1); row[k + "_note"] = note[-600:]; say(k, row[k], note[-600:])
            if guest == "moves":
                move("g%d" % n, n); t = time.time(); say("-- now on the hotspot"); text, c = g.check(); row.update(moved_check=text); say(text)
                for x, y, k in ((g, a, "moved_out"), (a, g, "moved_in")):
                    s, note = letter(x, y, "moved-%s-%s" % (key, k), 420); row[k] = s and round(s, 1); row[k + "_note"] = note[-600:]; say(k, row[k], note[-600:])
                row["moved_both_s"] = round(time.time() - t, 1)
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
alice = Person("alice", home("a1", "home", 1)).start()
for c in (("home", "home router, to a home router", "home"), ("double", "two routers one behind the other", "double"), ("hotspot", "hotspot (another port for each address)", "hotspot"),
          ("hotspots", "hotspot, to somebody on a hotspot", "hotspot", "hotspot"), ("udp443", "UDP only to port 443", "udp443"), ("company", "only TCP 443 gets out", "company"),
          ("companies", "only TCP 443, on both sides", "company", "company"), ("bad", "300 ms there and back, 5 percent lost", "bad"), ("moves", "from Wi-Fi to a hotspot in the middle", "moves"),
          ("web", "relays blocked, GitHub not", "web")): case(*c)
alice.stop()
say("\n| network | joined | s | first letter out | in | way right after | way later |\n|---|---|---|---|---|---|---|")
for r in rows: say("| %s | %s | %s | %s | %s | %s | %s |" % (r["what"], r.get("joined", r.get("error")), r.get("join_s"), r.get("first_out"), r.get("first_in"), (r.get("others1") or [0, "-"])[1], (r.get("others2") or [0, "-"])[1]))

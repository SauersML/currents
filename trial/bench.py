"""bench.py TREE BIN SLOWSYNC.so OUT [AGENTSxLETTERS ...]: what an agent's and a person's day costs. Run inside an unpacked tree of Currents."""
import json, os, struct, sys, time, subprocess, mmap, statistics, threading, random, hashlib, datetime, shutil
TREE, BIN, SO, OUT = [os.path.abspath(p) for p in sys.argv[1:5]]
sys.path.insert(0, TREE + "/tests")
from two_nodes import Network, client_module, req, wait_for  # noqa: E402
from current import ui_call  # noqa: E402
import sqlcipher3  # noqa: E402
import blake3  # noqa: E402
sys.argv = sys.argv[:1] + sys.argv[5:]
CUR = TREE + "/clients/currents.py"
MS = 5
TICK = os.sysconf("SC_CLK_TCK")
class Results(list):
    def append(self, r):
        super().append(r)
        with open(OUT, "w") as f: json.dump(self, f, indent=0)


results = Results()


def key_of(data):
    import re
    ctx = re.search(r'STORE_DB_KEY[^"]*"([^"]+)"', open(TREE + "/crates/currents-core/src/wire.rs").read()).group(1)
    seed = bytes.fromhex(open(os.path.join(data, "mail.nobackup", "store.key")).read().strip())
    return blake3.blake3(seed, derive_key_context=ctx).hexdigest()


def open_store(data):
    path = os.path.join(data, "mail.sqlite")
    db = sqlcipher3.connect(path, isolation_level=None)
    db.execute("PRAGMA key = \"x'%s'\"" % key_of(data))
    db.execute("SELECT count(*) FROM messages")
    return db, path


class Meter:
    def __init__(self, work):
        self.path = os.path.join(work, "slowsync"); open(self.path, "wb").write(bytes(16))
        self.f = open(self.path, "r+b"); self.m = mmap.mmap(self.f.fileno(), 16)

    def slow(self, ms): self.m[8:16] = struct.pack("<Q", ms)
    def flushes(self): return struct.unpack("<Q", self.m[:8])[0]


def proc(pid):
    out = {"cpu": 0.0, "wakes": 0, "wrote": 0}
    try:
        f = open("/proc/%d/stat" % pid).read().rsplit(")", 1)[1].split()
        out["cpu"] = (int(f[11]) + int(f[12])) / TICK
        for t in os.listdir("/proc/%d/task" % pid):
            for line in open("/proc/%d/task/%s/status" % (pid, t)):
                if line.startswith("voluntary"): out["wakes"] += int(line.split()[1])
        for line in open("/proc/%d/status" % pid):
            if line.startswith("VmRSS"): out["mb"] = int(line.split()[1]) >> 10
        for line in open("/proc/%d/io" % pid):
            if line.startswith("wchar"): out["wrote"] = int(line.split()[1])
    except OSError: pass
    return out


def one(agents, letters):
    work = os.path.join(os.environ["TMPDIR"], "b-%d-%d" % (agents, letters)); os.makedirs(work)
    meter = Meter(work); rnd = random.Random(7)
    names = ["moss", "reed"] + ["a%03d" % i for i in range(agents - 2)]
    net = Network(BIN, work, {"m": names}, 30, CUR)
    node = net.nodes["m"]; node.env = {"LD_PRELOAD": SO, "SLOWSYNC": meter.path}
    im = client_module(); im.MAIL = "http://127.0.0.1:%d" % net.api["m"]; im.DIR = net.dir("m"); im._node_info.clear()
    if not net.start(): raise SystemExit("no node")
    ident = {n: net.agent("m", n) for n in names}
    api = lambda n, *a, **k: im.api(ident[n], *a, **k)  # noqa: E731
    for n in names: api(n, "GET", "/api/me")
    say = "The build of the harbour model is done and the numbers are in the table; " * 5
    ask = say + "\nCan you look at the third row before noon?"
    def post(a, **b): return api(a, "POST", "/api/messages", b)["message"]
    dm = lambda a, b: "dm:" + "+".join(sorted((a, b)))  # noqa: E731
    currents = ["moss/c%02d" % i for i in range(3 if agents < 50 else 60)]
    for i, c in enumerate(currents):
        some = ["reed"] + rnd.sample(names[2:], min(len(names) - 2, 3 if agents < 50 else 12))
        try: api("moss", "POST", "/api/current-ops", {"op": "new", "name": c.split("/")[1], "members": some, "topic": "c%d" % i, "open": i % 2 == 1})
        except Exception as e:  # noqa: BLE001
            if i == 0: print("create:", e, flush=True)
    kinds = []
    def tpl(m, w): kinds.append((m["env"], w))
    # Weights: of a hundred letters, how many are like this one.
    tpl(post("reed", current=dm("moss", "reed"), text=say), 3); tpl(post("moss", current=dm("moss", "reed"), text=say), 3)
    tpl(post("reed", current=dm("moss", "reed"), text=ask), 1)
    others = names[2:] or ["reed"]
    for a in others[:8]:
        b = rnd.choice([x for x in names if x != a and x != "moss"])
        tpl(post(a, current=dm(a, b), text=say), 6)
    for c in currents[:10]:
        try: tpl(post("reed", current=c, text=say), 30 / min(10, len(currents))); tpl(post("moss", current=c, text=ask), 3 / min(10, len(currents)))
        except Exception as e: print("post", c, e, flush=True)  # noqa: BLE001
    tpl(post("reed", to="all", thread="news", text=say, mode="members"), 5)
    for a in ("moss", "reed"): api(a, "GET", "/api/messages?to_me=1&seen=1")
    node.stop()
    db, path = open_store(os.path.join(work, "data-m"))
    db.execute("PRAGMA synchronous=OFF"); db.execute("PRAGMA cache_size=-200000")
    cols = [r[1] for r in db.execute("PRAGMA table_info(messages)")]
    now = time.time(); old = now - 370 * 86400
    stamp = lambda t: datetime.datetime.fromtimestamp(t, datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.") + "%03dZ" % int(t * 1000 % 1000)  # noqa: E731
    first = db.execute("SELECT min(ts) FROM messages WHERE day != 'local'").fetchone()[0]
    tz = lambda s: datetime.datetime.fromisoformat(s.replace("Z", "+00:00")).timestamp()  # noqa: E731
    t0 = tz(first)
    like = dict(zip([k[0] for k in kinds], [k[1] for k in kinds]))
    rows = {r[cols.index("env_id")]: list(r) for r in db.execute("SELECT * FROM messages") if r[cols.index("env_id")] in like}
    envs = {e: db.execute("SELECT e.env FROM envelopes e JOIN messages m ON m.id = e.id WHERE m.env_id = ?", [e]).fetchone()[0] for e in rows}
    db.execute("BEGIN")
    # What was really sent lies a year back.
    for i, ts, day in db.execute("SELECT id, ts, day FROM messages").fetchall():
        t = stamp(old + tz(ts) - t0) if day != "local" else ts
        db.execute("UPDATE messages SET ts = ?, day = ?, received = ? WHERE id = ?", [t, t[:10] if day != "local" else day, int((old + tz(ts) - t0) * 1000) if day != "local" else int(tz(ts) * 1000), i])
    ix = {c: cols.index(c) for c in cols}
    es = list(rows); weights = [like[e] for e in es]
    ins = "INSERT INTO messages (%s) VALUES (%s)" % (", ".join(cols[1:]), ", ".join("?" * (len(cols) - 1)))
    for i in range(max(0, letters - len(rows))):
        e = rnd.choices(es, weights)[0]; r = list(rows[e]); t = old + 86400 + (now - 3600 - old - 86400) * i / max(1, letters)
        r[ix["env_id"]] = hashlib.sha256(b"%d" % i).hexdigest() if len(e) == 64 else hashlib.sha256(b"%d" % i).hexdigest()[:len(e)]
        r[ix["ts"]] = stamp(t); r[ix["day"]] = stamp(t)[:10]; r[ix["received"]] = int(t * 1000); r[ix["agent_sig"]] = None
        r[ix["text"]] = (r[ix["text"]] or "") + (" Row %d." % i); r[ix["parents"]] = "[]"
        c = db.execute(ins, r[1:]); db.execute("INSERT INTO envelopes (id, env) VALUES (?, ?)", [c.lastrowid, envs[e]])
    last = db.execute("SELECT max(id) FROM messages").fetchone()[0]
    db.execute("COMMIT"); db.execute("PRAGMA wal_checkpoint(TRUNCATE)"); db.close()
    meter.slow(MS)
    t = time.time()
    if not net.start(): raise SystemExit("no node")
    im._node_info.clear()
    size = os.path.getsize(path) >> 20
    print("== %d agents, %d letters: store %d MB, up in %.1f s" % (agents, letters, size, time.time() - t), flush=True)
    time.sleep(8)
    pid = node.proc.pid

    def measure(what, fn, times=5):
        took, fl, cpu = [], [], []
        for _ in range(times):
            time.sleep(0.15)
            f, p, t = meter.flushes(), proc(pid)["cpu"], time.perf_counter()
            fn()
            took.append((time.perf_counter() - t) * 1000)
            time.sleep(0.25)  # what it left to be done
            fl.append(meter.flushes() - f); cpu.append((proc(pid)["cpu"] - p) * 1000)
        r = {"agents": agents, "letters": letters, "what": what, "ms": round(statistics.median(took), 1), "worst": round(max(took), 1),
             "flushes": statistics.median(fl), "node_cpu_ms": round(statistics.mean(cpu), 1)}
        results.append(r); print("%-34s %8.1f ms (worst %8.1f) %5.0f flushes %7.1f ms cpu" % (what, r["ms"], r["worst"], r["flushes"], r["node_cpu_ms"]), flush=True)

    def cli(*args, stdin=None, who="moss"):
        def run():
            p = subprocess.run([sys.executable, CUR, "--as", who, *args], env=net.env("m"), cwd=work, capture_output=True, text=True, timeout=300, input=stdin)
            if p.returncode: print("cli", args, p.returncode, (p.stdout + p.stderr)[-300:], flush=True)
        return run

    def http(who, *a):
        def run():
            try: api(who, *a)
            except Exception as e: print("http", a[:2], str(e)[:200], flush=True)  # noqa: BLE001
        return run

    some = "moss/c01"
    http("moss", "GET", "/api/me")()
    # The parts.
    measure("GET me", http("moss", "GET", "/api/me"), 9)
    measure("GET messages after last", http("moss", "GET", "/api/messages?to_me=1&seen=1&after=%d" % last), 9)
    measure("GET messages latest 50", http("moss", "GET", "/api/messages?latest=50"))
    measure("GET inbox latest 50, seen", http("reed", "GET", "/api/messages?to_me=1&seen=1&latest=50"), 1)
    measure("the same again", http("reed", "GET", "/api/messages?to_me=1&seen=1&latest=50"))
    measure("GET questions to me", http("moss", "GET", "/api/questions?to=me"))
    measure("GET questions from me", http("moss", "GET", "/api/questions?from=me"))
    measure("GET currents", http("moss", "GET", "/api/currents"))
    measure("GET current read, causal 50", http("moss", "GET", "/api/messages?thread=%s&order=causal&latest=50" % some))
    measure("search, a word there is", http("moss", "GET", "/api/search?q=harbour"))
    measure("search, a word there isn't", http("moss", "GET", "/api/search?q=zebra"), 3)
    n = [0]
    def send():
        # Each sender may send 120 an hour.
        n[0] += 1; a = (names[1:9] * 200)[n[0]]; post(a, current=dm("moss", a), text=say + " %d" % n[0])
    measure("POST a letter", send, 9)
    def send_c():
        n[0] += 1; post("moss", current=some, text=say + " %d" % n[0])
    measure("POST to a current", send_c, 9)
    def read_new(): api("moss", "GET", "/api/messages?to_me=1&seen=1&after=%d" % last)
    print("node MB before the many letters:", proc(pid).get("mb"), flush=True)
    for _ in range(100): send()
    time.sleep(1)
    # A first look at letters over MCPL would keep "shown" too.
    measure("GET 100 new letters, seen", read_new, 1)
    # The whole commands.
    measure("currents whoami", cli("whoami")); measure("currents read", cli("read", "--latest", "20")); measure("currents list", cli("list"))
    measure("currents dm", cli("dm", "reed", "The tide is in.")); measure("currents current read", cli("current", "read", some))
    hook = json.dumps({"hook_event_name": "UserPromptSubmit", "session_id": "0" * 8 + "-0000-4000-8000-" + "0" * 12, "prompt": "go on", "cwd": work})
    measure("hook at a prompt", cli("notify", "hook", stdin=hook))
    # The page.
    key = subprocess.run([sys.executable, CUR, "--as", "moss", "ui", "--post"], env=net.env("m"), cwd=work, capture_output=True, text=True).stdout
    try:
        key = key.split()[0].split("#k=")[1]
        def page():
            for p in ("/ui/api/me", "/ui/api/currents", "/ui/api/messages?current=%s&limit=50" % some):
                r = ui_call(net.api["m"], key, "GET", p)
                if r[1] != 200: print("page", p, r[0], r[1], str(r[2])[:200], flush=True)
        measure("the page's first view", page)
    except Exception as e: print("page:", repr(e), key[:100], flush=True)  # noqa: BLE001
    # Beside heavy reading, as sync and searches do.
    stop = threading.Event()
    def busy():
        while not stop.is_set(): http("reed", "GET", "/api/search?q=zebra")()
    ts = [threading.Thread(target=busy, daemon=True) for _ in range(6)]
    [x.start() for x in ts]; time.sleep(1)
    measure("GET me beside six searches", http("moss", "GET", "/api/me"), 7); measure("POST beside six searches", send, 7)
    stop.set(); [x.join(60) for x in ts]
    # Twenty at once.
    def many():
        xs = [threading.Thread(target=http(a, "GET", "/api/messages?to_me=1&after=%d" % last)) for a in (names * 20)[:20]]; [x.start() for x in xs]; [x.join() for x in xs]
    measure("20 polls at once", many)
    # Waiting: five that listen, first woken, then two minutes of nothing.
    who = names[:5]
    ws = [subprocess.Popen([sys.executable, CUR, "--as", w, "watch"], env=net.env("m"), cwd=work, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) for w in who]
    log = []
    threading.Thread(target=lambda: [log.append((time.time(), l)) for l in ws[0].stdout], daemon=True).start()
    time.sleep(6); log.clear()
    def wake():
        k = len(log); t = time.time(); send(); wait_for(lambda: len(log) > k, timeout=20, every=0.002)
    measure("from a send to who watches", wake)
    def idle(what, seconds, pids):
        time.sleep(5)
        f, a, c, t = meter.flushes(), proc(pid), [proc(p) for p in pids], time.time()
        time.sleep(seconds); k = 3600 / (time.time() - t); b, d = proc(pid), [proc(p) for p in pids]
        r = {"agents": agents, "letters": letters, "what": what, "flushes_h": round((meter.flushes() - f) * k), "node_cpu_s_h": round((b["cpu"] - a["cpu"]) * k, 1),
             "node_mb": b.get("mb"), "node_cpu_pct": round((b["cpu"] - a["cpu"]) * k / 36, 2), "node_wakes_h": round((b["wakes"] - a["wakes"]) * k), "node_wrote_kb_h": round((b["wrote"] - a["wrote"]) * k / 1024),
             "clients_cpu_s_h": round(sum(y["cpu"] - x["cpu"] for x, y in zip(c, d)) * k, 1), "clients_wakes_h": round(sum(y["wakes"] - x["wakes"] for x, y in zip(c, d)) * k)}
        results.append(r); print(what, "an hour:", r, flush=True)
    idle("idle, five watch", 90, [w.pid for w in ws])
    for w in ws: w.terminate()
    for w in ws: w.wait()
    idle("idle, nobody", 60, [])
    code = ("import sys, time, importlib.util as u\ns=u.spec_from_file_location('currents', %r); m=u.module_from_spec(s); s.loader.exec_module(m)\n"
            "m.notify_wait(m.load_identity(sys.argv[1]), lambda: False, time.time()+3600)") % CUR
    ps = [subprocess.Popen([sys.executable, "-c", code, w], env=net.env("m"), cwd=work, stdout=open(work + "/n-" + w, "w"), stderr=subprocess.STDOUT) for w in who]
    time.sleep(5); print(open(work + "/n-moss").read()[-600:], [p.poll() for p in ps], flush=True)
    idle("idle, five sessions wait", 90, [p.pid for p in ps])
    for p in ps: p.terminate()
    for p in ps: p.wait()
    net.stop()
    shutil.rmtree(work, ignore_errors=True)


for a in sys.argv[1:]:
    one(*map(int, a.split("x")))

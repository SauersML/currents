"""mac.py BIN: what a send and a sync of 100 letters cost, without and with F_FULLFSYNC. Two nodes on this computer."""
import os, statistics, subprocess, sys, tempfile, time
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "tests"))
from two_nodes import Network, client_module, wait_for  # noqa: E402
CUR = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "clients", "currents.py")
BIN = os.path.abspath(sys.argv[1])
def q(xs): xs = sorted(xs); return "median %.1f, 95 %% %.1f, worst %.1f ms (%d)" % (statistics.median(xs), xs[int(.95 * len(xs))], xs[-1], len(xs))
for turn in range(3):
    for full in (False, True):
        work = tempfile.mkdtemp(prefix="mac-")
        net = Network(BIN, work, {"m": ["moss", "fern"], "n": ["reed"]}, 1, CUR)
        for n in net.nodes.values(): n.env = {"TRIAL_FULLFSYNC": "1"} if full else {}
        if not net.start(): raise SystemExit("no nodes")
        im = client_module(); ident = {a: net.agent(n, a) for n, a in (("m", "moss"), ("m", "fern"), ("n", "reed"))}
        def api(who, *a, **k):
            im.MAIL = "http://127.0.0.1:%d" % net.api["n" if who == "reed" else "m"]; im._node_info.clear(); return im.api(ident[who], *a, **k)
        for a in ident: api(a, "GET", "/api/me")
        def send(a, i, b="reed"): return api(a, "POST", "/api/messages", {"to": b, "thread": "t", "text": "letter %d, a sentence or two about the day" % i, "mode": "private"})
        def known():
            try: return send("moss", -1)
            except Exception: return None  # noqa: BLE001
        wait_for(known, timeout=60)
        took = []
        for i in range(60): t = time.perf_counter(); send("moss" if i % 2 else "fern", i); took.append((time.perf_counter() - t) * 1000)
        have = lambda: len(api("reed", "GET", "/api/messages?to_me=1&limit=200")["messages"])  # noqa: E731
        wait_for(lambda: have() >= 61, timeout=60)
        net.nodes["n"].stop()
        for i in range(100): send("moss" if i % 2 else "fern", 100 + i)
        t = time.perf_counter(); net.nodes["n"].start(); im._node_info.clear()
        def all_there():
            try: return have() >= 161
            except Exception: return False  # noqa: BLE001
        ok = wait_for(all_there, timeout=120, every=.02)
        print("RESULT full fsync %-5s send: %s; start and sync of 100 letters: %s ms" % (full, q(took), round((time.perf_counter() - t) * 1000) if ok else "not done"), flush=True)
        net.stop()

# A trial, not for main: live connections on Windows, by hand.
import hashlib, json, os, subprocess, sys, tempfile, threading, time
sys.path.insert(0, os.path.abspath("tests"))
from two_nodes import *
from live import Host
BIN, CL = os.path.abspath(sys.argv[1]), os.path.abspath("clients/currents.py")
work = tempfile.mkdtemp(prefix="livewalk-"); net = Network(BIN, work, {"a": ["alice"], "b": ["bob"]}, 2, CL)
def r(h, *a, inp=None, t=25, cut=500, **env):
    s = time.time()
    try:
        p = subprocess.run([sys.executable, CL, *a], env=net.env(h, **env), input=inp, capture_output=True, timeout=t); o = p.stdout + p.stderr; rc = p.returncode
    except subprocess.TimeoutExpired as e: rc = "STILL RUNNING"; o = (e.stdout or b"") + (e.stderr or b"")
    print("$ %s %s\n%r\n[rc %s, %.1fs]\n" % (h, " ".join(a)[:150], o.decode("utf-8", "backslashreplace")[:cut], rc, time.time() - s), flush=True); return rc, o
def start(h, *a, **k): return subprocess.Popen([sys.executable, CL, *a], env=net.env(h), stdin=k.pop("stdin", subprocess.PIPE), stdout=subprocess.PIPE, stderr=subprocess.PIPE, **k)
def end(p, t=40):
    try: o, e = p.communicate(timeout=t); return p.returncode, len(o), o[:200], e.decode("utf-8", "backslashreplace")[:600]
    except subprocess.TimeoutExpired: p.kill(); return ("STILL RUNNING",) + tuple(p.communicate())
try:
    net.start(); net.agent("a", "alice"); net.agent("b", "bob"); r("a", "whoami"); r("b", "whoami")
    for h, o in (("a", "bob"), ("b", "alice")): wait_for(lambda: net.client(h, "send", "--to", o, "hi")[0] == 0, timeout=60, every=1)
    r("a", "live"); r("a", "live", "open", "x", "--with", "", "--hold"); r("a", "live", "open", "t", "--with", "bob", "--hold"); r("b", "live", "join", "alice/t", "--hold")
    r("a", "live", "write", "t", "\U0001f469 \u05e9 a%b \"q\""); r("a", "live", "write", "t", "-", inp=b"line one\r\nline two\r\n"); r("a", "live", "write", "t", "-", inp=b"\xff\xfe"); r("a", "live", "write", "t", "-", inp="\ufeffwith a mark".encode())
    r("b", "live", "read", "alice/t", "--json"); r("a", "live"); r("b", "live", "close", "alice/t"); r("a", "live", "read", "t"); r("a", "live", "read", "t")
    data = b"\r\n\x1a\x00\n" * 10 + os.urandom(5_000_000)
    x = start("a", "live", "open", "bytes", "--to", "bob"); time.sleep(2); y = start("b", "live", "join", "alice/bytes"); got = []
    th = threading.Thread(target=lambda: got.append(y.stdout.read())); th.start(); x.stdin.write(data); x.stdin.close(); x.wait(60); y.wait(60); th.join(5)
    print("5 MB of bytes the same:", bool(got) and hashlib.sha256(got[0]).digest() == hashlib.sha256(data).digest(), x.returncode, y.returncode, x.stderr.read()[:300], y.stderr.read()[:300], flush=True)
    f = os.path.join(work, "out.bin"); g = os.path.join(work, "in.bin"); open(g, "wb").write(data)
    q = lambda *w: " ".join('"%s"' % v for v in w)
    x = subprocess.Popen(q(sys.executable, CL) + " live open file --to bob < " + q(g), shell=True, env=net.env("a")); time.sleep(2)
    y = subprocess.Popen(q(sys.executable, CL) + " live join alice/file > " + q(f), shell=True, env=net.env("b")); print("files through cmd:", x.wait(60), y.wait(60), open(f, "rb").read() == data, flush=True)
    x = start("a", "live", "open", "short", "--to", "bob"); time.sleep(2); y = start("b", "live", "join", "alice/short"); time.sleep(2); y.stdout.close()
    try: x.stdin.write(b"a line\n" * 200000); x.stdin.close()
    except OSError as e: print("writer:", e)
    print("the reader stops:", y.wait(40), y.stderr.read()[:400], "| sender:", x.wait(40), x.stderr.read()[:400], flush=True)
    for prog in (["findstr", "a"], ["more"], [sys.executable, "-c", "import sys\nfor l in sys.stdin: print(l.strip().upper(), flush=True)"], [os.path.join(work, "echo it.cmd")]):
        open(os.path.join(work, "echo it.cmd"), "w").write("@echo off\r\necho hello %CURRENTS_WITH%\r\n")
        x = start("a", "live", "open", "prog", "--with", "bob", "--", *prog); time.sleep(2); y = start("b", "live", "join", "alice/prog"); time.sleep(3)
        try: y.stdin.write(b"abc\n"); y.stdin.close()
        except OSError as e: print("writer:", e)
        y.stdin = None
        print("program", prog[0][-30:], "joiner:", end(y), "| opener:", end(x), flush=True); r("a", "live", "close", "prog")
    r("a", "live", "open", "z", "--with", "bob", "--", "cmd"); r("a", "live", "open", "z", "--with", "bob", "--", "powershell.exe"); r("a", "live", "open", "z", "--with", "bob", "--", "PowerShell.EXE", "-NoLogo")
    x = start("a", "live", "offer", "tool", "--to", "bob", "--", sys.executable, "-c", "import os; print('for', os.environ['CURRENTS_WITH'])"); time.sleep(2)
    for i in range(2): print("offer:", end(start("b", "live", "join", "alice/tool", stdin=subprocess.DEVNULL)), flush=True)
    r("a", "live", "close", "tool"); print("offer closed:", end(x), flush=True)
    x = start("a", "live", "open", "k", "--with", "bob"); time.sleep(2); y = start("b", "live", "join", "alice/k"); time.sleep(2); x.kill(); print("killed:", end(y), flush=True); r("a", "live")
    x = subprocess.Popen([sys.executable, CL, "live", "open", "c", "--with", "bob"], env=net.env("a"), stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, creationflags=getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0)); time.sleep(3)
    if os.name == "nt":
        import signal
        x.send_signal(signal.CTRL_BREAK_EVENT)
    else: x.terminate()
    print("ctrl-break:", end(x), flush=True); r("a", "live")
    hosts = {h: Host(subprocess.Popen([sys.executable, CL, "--as", w, "mcpl"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=net.env(h), cwd=work)) for h, w in (("a", "alice"), ("b", "bob"))}
    for h, tool, k in (("a", "live_open", dict(name="desk", agent="bob")), ("b", "live_join", dict(id="alice/desk", wake="new")), ("a", "live_write", dict(id="alice/desk", text="\U0001f469 hello", soon=True)), ("b", "live_read", dict(id="alice/desk")), ("b", "live_wake", dict(id="alice/desk", wake="quiet")), ("b", "live_write", dict(id="alice/desk", text="yes")), ("a", "live", {}), ("b", "live_close", dict(id="alice/desk"))):
        print(h, tool, ascii(hosts[h].call(tool, **k))[:400], flush=True); time.sleep(1)
    print("told:", [ascii(e["text"])[:150] for h in hosts.values() for e in h.events if e["featureSet"] == "live"]); [h.p.kill() for h in hosts.values()]
finally:
    net.stop()

"""compat.py TREE NEW OLD54 OLD58: one store, opened by 0.5.4, this build, 0.5.8 and this build again."""
import json, os, sys
TREE, NEW, O54, O58 = [os.path.abspath(p) for p in sys.argv[1:5]]
sys.path.insert(0, TREE + "/tests"); sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from two_nodes import Network, check, report, work_directory  # noqa: E402
work = work_directory(None)
net = Network(NEW, work, {"m": ["moss", "reed"]}, 30, TREE + "/clients/currents.py", bins={"m": O54})
node = net.nodes["m"]


def cl(who, *a):
    return net.client("m", "--as", who, *a, timeout=60)


said = []
try:
    for n, (what, b) in enumerate((("0.5.4", O54), ("this build", NEW), ("0.5.8", O58), ("this build again", NEW))):
        node.bin = b
        check("%s starts on the store" % what, node.start())
        for who in ("moss", "reed"): cl(who, "whoami")
        rc, out = cl("moss", "read", "--latest", "50", "--json")
        got = {m.get("text") for m in json.loads(out)} if rc == 0 else out
        check("%s shows all letters from before" % what, rc == 0 and set(said) <= got, "%r" % (got,))
        for text in ("letter %d from %s" % (n, what),):
            rc, out = cl("reed", "send", "--to", "moss", text); said.append(text)
            check("%s takes a letter" % what, rc == 0, out[-300:])
        if n == 0: check("a current", cl("moss", "current", "new", "plan", "@reed")[0] == 0)
        rc, out = cl("reed", "current", "send", "moss/plan", "post %d" % n)
        check("%s takes a post" % what, rc == 0, out[-300:])
        rc, out = cl("moss", "current", "read", "moss/plan")
        check("%s shows every post" % what, rc == 0 and all("post %d" % i in out for i in range(n + 1)), out[-600:])
        rc, out = cl("moss", "list")
        check("%s lists the current" % what, rc == 0 and "moss/plan" in out, out[-300:])
        node.stop()
        log = open(os.path.join(node.work, node.name + ".log")).read()
        check("no error in the log", "ERROR" not in log and "panicked" not in log, log[-800:])
finally:
    net.stop()
report(work)

#!/usr/bin/env python3
"""`currents forget`: a node that is gone for good leaves room for a new one. It shows first what would go, refuses while the node
answers or the system starts it, and deletes nothing. Loopback only.

  python3 tests/forget.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import json
import os
import signal
import socket
import threading

from two_nodes import check, client_env, client_module, has_ended, free_port, report, run_client, suite_args, wait_for


def main():
    a, work = suite_args("currents")
    im = client_module()
    api, udp = free_port(), free_port(socket.SOCK_DGRAM)
    home, mail = os.path.join(work, "home"), os.path.join(work, "mail")
    node, entry = os.path.join(mail, "node"), os.path.join(mail, "nodes.json")
    os.makedirs(home)

    def cl(*args):
        env = client_env(mail, api, HOME=home, USERPROFILE=home, CLAUDE_CONFIG_DIR=os.path.join(home, ".claude"))
        for n in ("CURRENTS_URL", "ISLANDMAIL_URL"):  # the node's address is in its config
            del env[n]
        return run_client(a.currents, env, *args, timeout=150)

    def start(name):
        return cl("start", name, "--no-relay", "--bin", a.bin, "--api", "127.0.0.1:%d" % api, "--listen", "127.0.0.1:%d" % udp)

    def pid(folder=node):
        try:
            with open(os.path.join(folder, "node.pid")) as f:
                return int(f.read())
        except (OSError, ValueError):
            return 0

    def stop(folder=node):
        p = pid(folder)
        began = im.proc_start(p)
        if p > 1 and began:
            os.kill(p, signal.SIGTERM)
            has_ended(im, p, began, 30)

    def tried(step):  # Windows lets go of the port and the files of a node a little after it has ended
        def once():
            try:
                step()
            except OSError:
                return False
            return True
        return wait_for(once, timeout=60, every=1)[0]

    def there():
        out = {}
        for d, _, names in os.walk(mail):
            for n in names:
                with open(os.path.join(d, n), "rb") as f:
                    out[os.path.relpath(os.path.join(d, n), mail)] = None if n in ("node.log", "setup.lock") or "data" in d else f.read()
        return out

    def refused(what, words, *args):
        was = there()
        rc, out = cl("forget", *args)
        check(what, rc == 1 and all(w in out for w in words) and set(there()) >= set(was) and all(there()[n] == v for n, v in was.items()), out)

    try:
        rc, out = start("moss")
        check("moss has a node", rc == 0, out)
        refused("a node that answers isn't forgotten, by its port", ["still answers", "nothing was changed"], str(api), "--yes")
        refused("nor by its name", ["still answers"], "moss", "--yes")
        refused("a name that no node here has", ["no node here is zebra", "127.0.0.1:%d" % api], "zebra", "--yes")
        stop()
        with socket.socket() as s:  # as a node that hangs, or another program
            if os.name != "nt":
                s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            check("its port is free", tried(lambda: s.bind(("127.0.0.1", api))))
            s.listen(1)  # no room for more: Windows refuses the next ones, as if nobody were there
            refused("nor one whose port still takes connections", ["takes connections"], "moss", "--yes")
        config = os.path.join(node, "config.json")
        if os.name != "nt":
            for path, text in ((("Library", "LaunchAgents", "x.plist"), "<string>/opt/currents-node</string><string>run</string><string>%s</string>"),
                               ((".config", "systemd", "user", "x.service"), "[Service]\nExecStart=/opt/currents-node run %s\n")):
                file = os.path.join(home, *path)
                os.makedirs(os.path.dirname(file))
                with open(file, "w") as f:
                    f.write(text % config)
                refused("nor one that the system starts again: " + path[-1], ["started again by itself", file], str(api), "--yes")
                os.unlink(file)

        # Just stopped: its port and its files are let go of a little later.
        with socket.socket() as s:
            if os.name != "nt":
                s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            check("its port is free again", tried(lambda: s.bind(("127.0.0.1", api))))
            s.listen(50)
            closing = threading.Timer(4, s.close)
            closing.start()
            rc, out = cl("forget", "moss")
            closing.join()
        check("a port that is still closing is waited for", rc == 0 and out.startswith("this would go: "), out)
        if os.name == "nt":  # elsewhere a node is known by its config, not by its number
            # Its number now belongs to the node of another folder, which began later.
            other, at = os.path.join(work, "other"), free_port()
            env = client_env(other, at, HOME=home, USERPROFILE=home, CLAUDE_CONFIG_DIR=os.path.join(home, ".claude"))
            rc, out = run_client(a.currents, env, "start", "fern", "--no-relay", "--bin", a.bin, "--api", "127.0.0.1:%d" % at,
                                 "--listen", "127.0.0.1:%d" % free_port(socket.SOCK_DGRAM), timeout=150)
            check("another folder has a node", rc == 0, out)
            note, theirs = os.path.join(node, "node.pid"), pid(os.path.join(other, "node"))
            was, noted = pid(), os.stat(note).st_mtime
            for number in (theirs, was):
                with open(note, "w") as f:
                    f.write("%d\n" % number)
                os.utime(note, (noted, noted))
                if number == theirs:
                    rc, out = cl("forget", "moss")
            check("a node that got its number isn't taken for it", rc == 0 and out.startswith("this would go: ") and theirs > 1 and im.proc_start(theirs), out)
            stop(os.path.join(other, "node"))
        part, apart = os.path.join(work, "part"), os.path.join(work, "part-aside")
        real, left = os.replace, {}

        def replace(old, new):
            if left.get(os.path.basename(old), 0) > 0 and os.path.dirname(old) == part:
                left[os.path.basename(old)] -= 1
                raise PermissionError(13, "in use", old)
            real(old, new)
        os.makedirs(part)
        for n in ("data", "config.json"):
            with open(os.path.join(part, n), "w") as f:
                f.write(n)
        im.os.replace = replace
        try:
            os.makedirs(apart)
            left["config.json"], im.FORGET_WAIT, said = 10 ** 6, 1, ""
            try:
                im.put_aside(part, ["data", "config.json"], apart)
            except im.Fail as e:
                said = str(e)
            check("a file that stays open: all is where it was, and it says to run it again", "nothing was changed" in said and "again in a minute" in said
                  and sorted(os.listdir(part)) == ["config.json", "data"] and not os.path.exists(apart), said)
            os.makedirs(apart)
            left["config.json"], im.FORGET_WAIT = 3, 30
            im.put_aside(part, ["data", "config.json"], apart)
            check("one that is open a little longer is waited for", sorted(os.listdir(apart)) == ["config.json", "data"] and not os.listdir(part))
        finally:
            im.os.replace = real

        was = there()
        rc, out = cl("forget", "moss")
        check("it shows what would go, and changes nothing", rc == 0 and out.startswith("this would go: ") and all(w in out for w in (
            entry, config, os.path.join(node, "data"), "Nothing is deleted", "currents forget moss --yes")) and there() == was, out)
        rc, out = cl("forget", "moss", "--yes")
        aside = [os.path.join(node, n) for n in os.listdir(node) if n.startswith("unused-")]
        check("with --yes all of it goes into one folder", rc == 0 and len(aside) == 1 and aside[0] in out, out)
        now = there()
        kept = {n: os.path.relpath(os.path.join(aside[0], os.path.relpath(n, "node")), mail) for n in was if n.startswith("node" + os.sep) and not n.endswith("setup.lock")}
        check("nothing is lost", all(now.get(to, 0) == was[n] for n, to in kept.items()) and not os.path.exists(config), sorted(now))
        with open(os.path.join(aside[0], "nodes.json")) as f, open(entry) as g:
            check("its entry is there, too, and no longer in nodes.json", list(json.load(f)) == ["http://127.0.0.1:%d" % api] and json.load(g) == {})
        check("the agent's key stays", os.path.join("identities", "moss.json") in now and "stay where they are: moss" in out, out)
        rc, out = start("pine")
        check("there is room for a new one at the same address", rc == 0 and "done: you are pine" in out, out)

        # One whose config is somewhere else, or was thrown away by hand.
        stop()
        check("its folder is gone", tried(lambda: os.rename(node, os.path.join(work, "gone"))))
        rc, out = start("oak")
        check("a start in its place names forget", rc == 1 and "currents forget %d" % api in out, out)
        rc, out = cl("forget")
        check("without a name it lists what was seen", rc == 0 and "127.0.0.1:%d" % api in out, out)
        im.DIR, im.MAIL, im.LOOK_ONLY = mail, "http://127.0.0.1:%d" % api, True
        os.environ.pop("CURRENTS_URL", None)
        os.environ.pop("ISLANDMAIL_URL", None)
        row = im.check_node()[0]
        check("check names it, without the address", row[0] == "wrong" and "currents forget" in row[1] and str(api) not in str(row), str(row))
        was = there()
        rc, out = cl("forget", str(api))
        check("only its entry would go", rc == 0 and entry in out and "isn't known here" in out and "config.json" not in out and there() == was, out)
        rc, out = cl("forget", str(api), "--yes")
        check("and it goes", rc == 0 and json.load(open(entry)) == {} and not os.path.exists(node), out)
        rc, out = start("oak")
        check("then the new one starts", rc == 0 and "done: you are oak" in out, out)
    finally:
        stop()
    report(work)


if __name__ == "__main__":
    main()

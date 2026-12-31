#!/usr/bin/env python3
"""What a computer keeps for its person alone: keys, config, trust file and mail store, in a folder that lets everybody read what is made in
it. On a new computer, after a second start, and with --old-bin and --old-client (a release's node and client) after an update from that
release, letters and keys kept. On Windows the lists are read with icacls. Loopback only.

  python3 tests/private_files.py --bin NODE --currents CLIENT [--old-bin NODE --old-client CLIENT] [--workdir DIR] [--numbers]

--numbers says only how many checks there were and the numbers of those that failed, in the order in which they are played. On Windows
it is played only with that, in a step of its own (system.yml), and not among the suites.
"""
import glob
import json
import os
import re
import signal
import socket
import stat
import subprocess
import sys

from two_nodes import check, client_env, client_module, has_ended, free_port, not_played, report, run_client, suite_args, wait_for

WINDOWS = os.name == "nt"


def system(name, *args):
    p = subprocess.run([os.path.join(os.environ["SystemRoot"], "System32", name), *args], capture_output=True)
    if p.returncode:
        raise SystemExit("%s %s: %s" % (name, args, (p.stdout + p.stderr).decode(errors="replace")))
    return p.stdout.decode(errors="replace")


def others(path, me, note):
    """Who else is named as let in to PATH, as the system itself tells."""
    if not WINDOWS:
        mode = stat.S_IMODE(os.stat(path).st_mode)
        return ["mode %o" % mode] if mode & 0o077 else []
    system("icacls.exe", path, "/save", note)
    with open(note, encoding="utf-16-le") as f:
        said = f.read()
    if "D:" not in said or "NO_ACCESS_CONTROL" in said:
        return ["everybody: " + said]
    let_in = re.findall(r"\((?:A|OA|XA|ZA);[^;]*;[^;]*;[^;]*;[^;]*;([^;)]+)", said)
    return [w for w in let_in if w != me and not (w == "LA" and me.endswith("-500"))] if let_in else ["nobody at all: " + said]


def everybody(path, inside=False):
    if WINDOWS:
        system("icacls.exe", path, "/grant", "*S-1-1-0:%s(RX)" % ("(OI)(CI)" if inside else ""))
    else:
        os.chmod(path, 0o755 if inside else 0o644)


def option(name):
    if name not in sys.argv:
        return None
    at = sys.argv.index(name)
    value = os.path.abspath(sys.argv[at + 1])
    del sys.argv[at:at + 2]
    return value


def numbers():
    """Plays it all in another process and says of each check no more than its number."""
    p = subprocess.run([sys.executable, os.path.abspath(__file__), "--played"] + [x for x in sys.argv[1:] if x != "--numbers"],
                       stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    said = [line[:4] for line in p.stdout.decode("utf-8", "replace").splitlines() if line.startswith(("PASS ", "FAIL "))]
    failed = [str(n) for n, s in enumerate(said, 1) if s == "FAIL"]
    ended = p.returncode == 0 or p.returncode == 1 and b" checks, " in p.stdout
    print("%d checks, %d failed%s%s" % (len(said), len(failed), ": " + " ".join(failed) if failed else "", "" if ended else "; it stopped after the last of them"))
    sys.exit(0 if p.returncode == 0 and said and not failed else 1)


def main():
    if "--numbers" in sys.argv:
        numbers()
    if "--played" in sys.argv:
        sys.argv.remove("--played")
    elif WINDOWS:
        not_played("on Windows it has a step of its own in system.yml", suite_args("currents")[1])
    old_bin, old_client = option("--old-bin"), option("--old-client")
    a, work = suite_args("currents")
    im = client_module()
    me = re.search(r"S-1-[0-9-]+", system("whoami.exe", "/user", "/fo", "csv", "/nh"))[0] if WINDOWS else ""
    note = os.path.join(work, "list")
    wide = os.path.join(work, "wide")
    os.mkdir(wide)
    everybody(wide, inside=True)
    if not WINDOWS:
        os.umask(0)  # what a program makes without saying more is for everybody
    ports = {h: (free_port(), free_port(socket.SOCK_DGRAM)) for h in "ab"}
    client = {h: old_client or a.currents for h in "ab"}

    def path(host, *names):
        return os.path.join(wide, host, *names)

    def cl(host, *args):
        return run_client(client[host], client_env(path(host), ports[host][0], CLAUDE_CONFIG_DIR=os.path.join(work, host + "-claude")), *args, timeout=150)

    def fresh(host):
        return "--bin", old_bin or a.bin, "--api", "127.0.0.1:%d" % ports[host][0], "--listen", "127.0.0.1:%d" % ports[host][1], "--no-notify"

    def pid(host):
        try:
            with open(path(host, "node", "node.pid")) as f:
                return int(f.read())
        except (OSError, ValueError):
            return 0

    def stop(host):
        p = pid(host)
        began = im.proc_start(p)
        if p > 1 and began:
            os.kill(p, signal.SIGTERM)
        return bool(began) and has_ended(im, p, began, 30)

    def reads(host, text):
        return wait_for(lambda: "> " + text in cl(host, "read", "--peek", "--latest", "20")[1].splitlines(), timeout=60, every=1)[0]

    def private(when, host):
        with open(path(host, "node", "config.json"), encoding="utf-8") as f:
            cfg = json.load(f)
        here = lambda p: os.path.join(path(host, "node"), p)
        data = here(cfg["data_dir"])
        store = os.path.join(data, "mail.sqlite")
        want = {"the node's key": here(cfg["node_key_file"]), "the config": path(host, "node", "config.json"), "the trust file": here(cfg["members_file"]),
                "the data folder": data, "the store": store, "the store's lock": store + ".lock", "the store's log": store + "-wal"}
        for what, pattern in (("the store's key", os.path.join(data, "*.nobackup", "store.key")), ("a key for letters", os.path.join(data, "encryption-keys", "*.seed")),
                              ("the agent's key", path(host, "identities", "*.json"))):
            found = glob.glob(pattern)
            check("%s: %s is there" % (when, what), found, pattern)
            want.update({what + " %d" % i: f for i, f in enumerate(found)})
        for what, file in want.items():
            named = others(file, me, note) if os.path.exists(file) else ["it isn't there"]
            check("%s: %s is for this person alone" % (when, what), not named, "%s %s" % (file, named or ""))

    def seen():
        with open(path("a", "node", "node.seed"), "rb") as f:
            return f.read(), cl("a", "--as", "moss", "whoami")[1].split(";")[0]

    try:
        plain = os.path.join(wide, "plain")
        with open(plain, "w") as f:
            f.write("x")
        check("what is made in that folder without more is for everybody", others(plain, me, note), "")
        rc, out = cl("a", "start", "moss", "--no-relay", *fresh("a"))
        check("a new node from nothing", rc == 0, out)
        rc, out = cl("a", "invite", "--name", "biscuit")
        invite = re.search("im1[A-Za-z0-9]{20,}", out)
        check("moss invites biscuit", rc == 0 and invite, out)
        rc, out = cl("b", "join", invite[0], *fresh("b"))  # moss's node writes its trust file anew
        check("biscuit joins", rc == 0 and "joined as biscuit" in out, out)
        rc, out = cl("b", "send", "--to", "moss", "the first letter")
        check("moss has a letter", rc == 0 and reads("a", "the first letter"), out)
        if not old_bin:
            private("new", "a")
            private("joined", "b")
        was = seen()

        check("the node ends", stop("a"))
        store = path("a", "node", "data", "mail.sqlite")
        check("the store lies where it is looked for", os.path.exists(store), store)
        everybody(store)
        check("somebody lets everybody read the store", others(store, me, note), "")
        client["a"] = a.currents
        rc, out = cl("a", "restart", "--bin", a.bin)
        again = "updated" if old_bin else "started again"
        check("the node %s on the same folder" % again, rc == 0, out)
        check("the letter is still there", reads("a", "the first letter"))
        check("the keys are the same", seen() == was, seen()[1])
        private(again, "a")
        rc, out = cl("b", "send", "--to", "moss", "the second letter")
        check("a new letter comes in", rc == 0 and reads("a", "the second letter"), out)
        rc, out = cl("a", "send", "--to", "biscuit", "an answer")
        check("and one goes out", rc == 0 and reads("b", "an answer"), out)
        check("the node ends once more", stop("a"))
        rc, out = cl("a", "restart", "--bin", a.bin)
        check("and starts once more, with every letter", rc == 0 and reads("a", "the first letter") and reads("a", "the second letter"), out)
        private("the last time", "a")
    finally:
        for h in "ab":
            stop(h)
    report(work)


if __name__ == "__main__":
    main()

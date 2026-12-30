#!/usr/bin/env python3
"""The node at login. On macOS and Linux: join.sh's service files get this session's web proxy and nothing else in them changes;
one with a password is written only when asked for. On Windows: `autostart` makes an entry in this user's Run key; its command,
started as Windows starts it (no console, another folder, no PATH of ours), brings the node back, once, also after its program was renamed
or moved; `autostart off` ends that.

  python3 tests/autostart.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import contextlib
import json
import os
import plistlib
import re
import shutil
import socket
import subprocess
import urllib.request

from two_nodes import check, client_env, free_port, report, run_client, suite_args, wait_for

ODD = "http://proxy.example.org:8080/a%20b"
SECRET = "http://ann:p%40ss\"w\\d'$x@proxy.example.org:8080"
NONE = ("HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy")


def files(a, work):
    config = os.path.join(work, "Jane O'Neil", "node", "config.json")
    line = "@reboot /home/jane/currents-node run '%s' >>/x/node.log 2>&1" % config.replace("'", "'\\''")
    plist = plistlib.dumps({"Label": "org.currents.node", "ProgramArguments": ["/x/currents-node", "run", config], "KeepAlive": True,
                            "EnvironmentVariables": {"RUST_LOG": "info"}})
    unit = "[Unit]\nDescription=currents node\n\n[Service]\nExecStart=/x/currents-node run /y\nRestart=always\n\n[Install]\nWantedBy=default.target\n"
    cron = "MAILTO=\"\"\n@reboot /usr/bin/other run something\n" + line + "\n"

    def go(kind, path, *more, **env):
        full = {k: v for k, v in client_env(os.path.dirname(os.path.dirname(config)), 1).items() if k not in NONE}
        rc, out = run_client(a.currents, dict(full, **env), "service-proxy", kind, path, *more)
        with open(path, "rb") as f:
            return out if rc == 0 else "exit %d: %s" % (rc, out), f.read()

    def value(kind, raw):  # HTTPS_PROXY as the service would get it
        if kind == "plist":
            return plistlib.loads(raw)["EnvironmentVariables"].get("HTTPS_PROXY")
        if kind == "systemd":  # systemd.syntax(7): quoted, C escapes, %% for a percent sign
            m = re.search(r'(?m)^Environment="HTTPS_PROXY=(.*)"$', raw.decode())
            return m and re.sub(r"\\(.)", r"\1", m[1]).replace("%%", "%")
        got = next(x for x in raw.decode().splitlines() if config.partition("'")[0] in x)[len("@reboot "):].replace("\\%", "%")
        # cron gives the line to a shell
        words = got.partition(" /home/jane")[0] if "PROXY" in got else ":"
        return subprocess.run(["sh", "-c", words + " sh -c 'printf %s \"$HTTPS_PROXY\"'"], capture_output=True, text=True).stdout or None

    for kind, first in (("plist", plist), ("systemd", unit.encode()), ("cron", cron.encode())):
        path = os.path.join(work, kind)
        with open(path, "wb") as f:
            f.write(first)
        said, raw = go(kind, path)
        check("%s: without a proxy nothing changes" % kind, said == "same" and raw == first, said)
        said, raw = go(kind, path, HTTPS_PROXY=SECRET)
        check("%s: one with a password is not written, and it says so" % kind, said == "password HTTPS_PROXY" and raw == first, said)
        said, raw = go(kind, path, HTTPS_PROXY=ODD, http_proxy=ODD)
        check("%s: a proxy is written" % kind, said == "changed HTTPS_PROXY, http_proxy" and value(kind, raw) == ODD, said + repr(raw))
        said, again = go(kind, path, HTTPS_PROXY=ODD, http_proxy=ODD)
        check("%s: a second time changes nothing" % kind, said == "same" and again == raw, said)
        said, again = go(kind, path)
        check("%s: a session without one leaves it" % kind, said == "same" and again == raw, said)
        new = path + ".new"
        with open(new, "wb") as f:
            f.write(first)
        said, again = go(kind, new, "--old", path)
        check("%s: a new file takes it over from the old one" % kind, said.startswith("changed") and again == raw, said)
        said, raw = go(kind, path, "--keep-proxy-password", HTTPS_PROXY=SECRET)
        check("%s: with a password when asked for, for this user alone" % kind, said == "changed HTTPS_PROXY" and value(kind, raw) == SECRET
              and b"http_proxy" not in raw and os.stat(path).st_mode & 0o777 == 0o600, said + repr(raw))
        said, raw = go(kind, path, HTTPS_PROXY="")
        same = plistlib.loads(raw) == plistlib.loads(first) if kind == "plist" else raw == first
        check("%s: an empty one takes it out, and the rest is as before" % kind, said == "removed HTTPS_PROXY" and same, said + repr(raw))


def windows(a, work):
    import winreg
    folder, api, udp = os.path.join(work, "home of moss"), free_port(), free_port(socket.SOCK_DGRAM)
    config, pid_file = os.path.join(folder, "node", "config.json"), os.path.join(folder, "node", "node.pid")
    env = {k: v for k, v in client_env(folder, api).items() if k.upper() not in NONE}
    cl = lambda *args, **more: run_client(a.currents, dict(env, **more), *args, timeout=150)

    def entries():
        found = {}
        with winreg.CreateKey(winreg.HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Run") as k:
            for i in range(winreg.QueryInfoKey(k)[1]):
                n, v, _ = winreg.EnumValue(k, i)
                found[n] = v
        return {n: v for n, v in found.items() if folder in v}

    def up():
        try:
            return bool(urllib.request.urlopen("http://127.0.0.1:%d/api/node" % api, timeout=2).read())
        except OSError:
            return False

    def pid():
        with open(pid_file) as f:
            return int(f.read())

    def end():  # os.kill ends only what this suite started (one_process), and this node was started by Windows
        subprocess.run(["taskkill", "/F", "/FI", "PID eq %d" % pid(), "/FI", "IMAGENAME eq currents-node.exe"], capture_output=True)

    def stop():
        end()
        return wait_for(lambda: not up(), timeout=20)[0]

    def login():  # the entry as Windows starts it: a new process without our console, folder or PATH
        line = next(iter(entries().values()))
        ps = "$r = Invoke-CimMethod Win32_Process -MethodName Create -Arguments @{CommandLine = $env:LINE; CurrentDirectory = 'C:\\'}; exit $r.ReturnValue"
        return subprocess.run(["powershell", "-NoProfile", "-Command", ps], env=dict(os.environ, LINE=line)).returncode == 0

    try:
        rc, out = cl("start", "moss", "--no-relay", "--listen", "127.0.0.1:%d" % udp, "--api", "127.0.0.1:%d" % api, "--bin", a.bin)
        check("a node in a folder of its own makes no entry by itself", rc == 0 and not entries(), out)
        rc, out = cl("autostart", "--config", config, "--bin", a.bin, HTTPS_PROXY=SECRET)
        check("a proxy with a password: no entry, and it says why", rc == 0 and "holds a password" in out and not entries()
              and not os.path.exists(os.path.join(folder, "node", "autostart.json")), out)
        rc, out = cl("autostart", "--config", config, "--bin", a.bin, HTTPS_PROXY=ODD)
        with open(os.path.join(folder, "node", "autostart.json")) as f:
            kept = json.load(f)
        check("autostart makes one entry and keeps the proxy", rc == 0 and len(entries()) == 1 and kept == {"env": {"HTTPS_PROXY": ODD}, "bin": a.bin}, out)
        before = pid()
        check("it does nothing while the node runs", login() and not wait_for(lambda: pid() != before, timeout=6)[0] and up())
        for time_ in ("first", "second"):
            check("the node is stopped", stop())
            check("the entry starts it, the %s time" % time_, login() and wait_for(up, timeout=40)[0])
        # The program is renamed, then moved: `restart --bin` says once where it is, and that is enough for a restart, a stop and the next login.
        noted = lambda: json.load(open(os.path.join(folder, "node", "autostart.json")))
        same = lambda path: os.path.normcase(noted()["bin"]) == os.path.normcase(path)  # PATHEXT has .EXE: another spelling of the same file
        state = lambda out: (out, "noted: %s" % noted(), "the node answers: %s" % up())
        mine = [os.path.join(work, *names) for names in (("my node", "currents-node-x86_64-windows.exe"), ("my node", "currents-node.exe"), ("elsewhere", "currents-node.exe"))]
        for path in mine[0], mine[2]:
            os.makedirs(os.path.dirname(path))
        shutil.copy(a.bin, mine[0])
        rc, out = cl("restart", "--bin", mine[0])
        check("restart --bin notes the program for the next login, and the proxy stays", rc == 0 and noted() == {"env": {"HTTPS_PROXY": ODD}, "bin": mine[0]}, (out, noted()))
        for was, now, what in ((mine[0], mine[1], "renamed"), (mine[1], mine[2], "moved")):
            rc, out = cl("stop")
            check("%s: the node is stopped first" % what, rc == 0 and not up(), out)
            check("%s: the system lets go of the file" % what, wait_for(lambda: not os.path.exists(was) or os.replace(was, now) is None, timeout=20, every=1)[0])
            rc, out = cl("restart")
            check("%s: a plain restart says where the program was, and what helps" % what, rc == 1 and "isn't at %s any more" % was in out and "--bin PATH" in out
                  and noted()["bin"] == was, out)
            rc, out = cl("restart", "--bin", now)
            check("%s: restart --bin" % what, rc == 0 and noted() == {"env": {"HTTPS_PROXY": ODD}, "bin": now} and len(entries()) == 1, (out, noted()))
            rc, out = cl("restart")
            check("%s: then without it" % what, rc == 0 and up(), out)
            rc, out = cl("stop")
            check("%s: and the next login starts it" % what, rc == 0 and login() and wait_for(up, timeout=40)[0], out)
        rc, out = cl("restart", "--bin", mine[2][:-4])
        check("a path without .exe: the file that runs is noted", rc == 0 and same(mine[2]), state(out))
        rc, out = cl("restart")
        check("  and a plain restart goes on", rc == 0 and up(), out)
        with contextlib.suppress(FileNotFoundError):   # a note as an older client leaves it, which is read where this one isn't; that client writes no other
            os.unlink(os.path.join(folder, "node", "program.json"))
        with open(os.path.join(folder, "node", "autostart.json"), "w") as f:
            json.dump({"env": {"HTTPS_PROXY": ODD}, "bin": mine[2][:-4]}, f)
        rc, out = cl("restart")
        check("  also with an older note like that", rc == 0 and up(), out)
        rc, out = cl("stop")
        check("  and the next login", rc == 0 and login() and wait_for(up, timeout=40)[0], out)
        cl("restart", "--bin", mine[2])
        rc, out = cl("restart", "--bin", "currents-node", PATH=os.pathsep.join((os.path.dirname(mine[2]), os.environ["PATH"])))
        check("a name without a folder: the file on PATH is noted, whole", rc == 0 and same(mine[2]), state(out))
        rc, out = cl("restart")
        check("  and a plain restart goes on", rc == 0 and up(), out)
        # Whatever spelling the note has: the same with .EXE.
        with contextlib.suppress(FileNotFoundError):   # a note as an older client leaves it, which is read where this one isn't; that client writes no other
            os.unlink(os.path.join(folder, "node", "program.json"))
        with open(os.path.join(folder, "node", "autostart.json"), "w") as f:
            json.dump({"env": {"HTTPS_PROXY": ODD}, "bin": mine[2][:-4] + ".EXE"}, f)
        old = pid()
        rc, out = cl("restart")
        check("a note that ends in .EXE: a plain restart ends the node and starts it", rc == 0 and up() and pid() != old, state(out))
        rc, out = cl("stop")
        check("  stop finds it", rc == 0 and not up(), state(out))
        check("  and the next login starts it", login() and wait_for(up, timeout=40)[0], state(""))
        rc, out = cl("restart", "--bin", mine[2])
        check("  one node runs after restart --bin with the other spelling", rc == 0 and up() and same(mine[2]), state(out))
        rc, out = cl("restart", "--bin", "nobody-has-this")
        check("a name that nobody finds leaves the note and the node", rc == 1 and same(mine[2]) and up(), state(out))
        broken = os.path.join(work, "broken.exe")
        with open(broken, "w") as f:
            f.write("no program")
        rc, out = cl("restart", "--bin", broken)
        check("a file that doesn't start isn't noted, and the node runs on", rc == 1 and same(mine[2]) and up(), state(out))
        rc, out = cl("autostart", "off", "--config", config)
        check("autostart off takes out the entry and the proxy", rc == 0 and not entries()
              and not os.path.exists(os.path.join(folder, "node", "autostart.json")), out)
        rc, out = cl("autostart", "off", "--config", config)
        check("and can be said twice", rc == 0, out)
        rc, out = cl("restart", "--bin", mine[2])
        check("restart --bin doesn't turn the start at login on again", rc == 0 and not entries()
              and not os.path.exists(os.path.join(folder, "node", "autostart.json")), out)
    finally:
        cl("autostart", "off", "--config", config)
        try:
            end()
        except (OSError, ValueError):
            pass


def main():
    a, work = suite_args("currents")
    (windows if os.name == "nt" else files)(a, work)
    report(work)


if __name__ == "__main__":
    main()

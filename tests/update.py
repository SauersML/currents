#!/usr/bin/env python3
"""`currents update`: looks, checks the installer of the newest release before it runs, installs, starts the node again; and when
something is wrong nothing has changed. A server here stands for GitHub; the installer and the check are small stand-ins (the real ones are
tested in signed_install.py). Loopback only.

  python3 tests/update.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import contextlib
import http.server
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import threading

from two_nodes import check, client_env, client_module, has_ended, free_port, in_use, report, suite_args, wait_for

CHECKER = '''import os, sys
folder, names = sys.argv[-3], sys.argv[-2:]
tag = sys.argv[sys.argv.index("--tag") + 1]
right = all(open(os.path.join(folder, n), "rb").read().endswith(b"SIGNED " + tag.encode() + b"\\n") for n in names)
print("signature is right: built by SauersML/currents from " + tag if right else "%s is not the file that was signed" % names[1])
sys.exit(not right)
'''


class GitHub(http.server.BaseHTTPRequestHandler):
    newest, files, asked = "", {}, []

    def do_HEAD(self):
        self.send_response(302)
        self.send_header("Location", "https://github.com/SauersML/currents/releases/tag/v" + GitHub.newest)
        self.end_headers()

    def do_GET(self):
        GitHub.asked.append(self.path)
        data = GitHub.files.get(self.path.rpartition("/download/")[2])
        self.send_response(200 if data is not None else 404)
        self.end_headers()
        self.wfile.write(data or b"")

    def log_message(self, *a):
        pass


def main():
    a, work = suite_args("currents")
    im = client_module()
    web = http.server.ThreadingHTTPServer(("127.0.0.1", 0), GitHub)
    threading.Thread(target=web.serve_forever, daemon=True).start()
    home = os.path.join(work, "home")
    share, bins, mail = os.path.join(home, ".local", "share", "currents"), os.path.join(home, ".local", "bin"), os.path.join(home, ".currents")
    os.makedirs(share)
    os.makedirs(bins)
    api, udp, ran_in = free_port(), free_port(socket.SOCK_DGRAM), os.path.join(work, "ran-in")
    shutil.copy2(a.bin, os.path.join(bins, "currents-node" + (".exe" if os.name == "nt" else "")))
    with open(a.currents, encoding="utf-8") as f:
        text = f.read()
    text = re.sub(r'(?m)^RELEASES = .*$', 'RELEASES = "http://127.0.0.1:%d/latest"' % web.server_port, text)
    client, new = os.path.join(share, "currents.py"), im.VERSION
    ours = text.replace('VERSION = "%s"' % new, 'VERSION = "0.4.9"')
    assert ours != text

    def put(path, data):
        with open(path, "wb") as f:
            f.write(data.encode())

    def installed():
        put(client, ours)
        put(os.path.join(share, "check_release.py"), CHECKER)

    def cl(*args):
        env = client_env(mail, api, HOME=home, USERPROFILE=home, CLAUDE_CONFIG_DIR=os.path.join(home, ".claude"), PATH=bins + os.pathsep + os.environ["PATH"])
        for n in ("CURRENTS_URL", "ISLANDMAIL_URL"):
            del env[n]
        p = subprocess.run([sys.executable, client, *args], env=env, capture_output=True, encoding="utf-8", timeout=300, cwd=work)
        return p.returncode, (p.stdout + p.stderr).strip()

    def pid():
        try:
            with open(os.path.join(mail, "node", "node.pid")) as f:
                return int(f.read())
        except (OSError, ValueError):
            return 0

    def here():
        out = {}
        for d in (share, bins):
            for n in sorted(os.listdir(d)):
                if os.path.isfile(os.path.join(d, n)):
                    with open(os.path.join(d, n), "rb") as f:
                        out[n] = f.read()
        return out

    def release(tag, end=None, stops=False):
        # An installer that puts the new client there, as the real one would, and notes the folder it runs in.
        source = os.path.join(work, "new.py")
        put(source, text)
        if os.name == "nt":
            script = "param([string]$Tag)\r\n" + ("Write-Host 'no room on the disk'; exit 1\r\n" if stops else "Write-Host 'currents: the mail tools are renewed'\r\nCopy-Item -LiteralPath '%s' -Destination '%s' -Force\r\n(Get-Location).Path | Out-File -Encoding utf8 '%s'\r\n" % (source, client, ran_in))
            end, hash_ = end or "# SIGNED %s\n" % tag, "install.ps1"
        else:
            script = "set -e\n[ \"$1 $2\" = '--tag %s' ]\n" % tag + ("echo 'no room on the disk'; exit 1\n" if stops else "echo 'currents: the mail tools are renewed'\ncp '%s' '%s'\npwd >'%s'\n" % (source, client, ran_in))
            end, hash_ = end or "# SIGNED %s\n" % tag, "install.sh"
        GitHub.files = {"%s/%s" % (tag, hash_): (script + end).encode(), tag + "/SHA256SUMS": ("SIGNED %s\n" % tag).encode(), tag + "/release.sigstore.json": b"{}"}

    installed()
    try:
        rc, out = cl("start", "moss", "--no-relay", "--no-notify", "--api", "127.0.0.1:%d" % api, "--listen", "127.0.0.1:%d" % udp)
        check("moss has a node", rc == 0, out)
        old, was = (pid(), im.proc_start(pid())), here()

        GitHub.newest = "0.4.9"
        rc, out = cl("update")
        check("nothing newer: it says so, also that the node runs another version", rc == 1 and "0.4.9 is installed, the newest" in out
              and "the node still runs %s" % new in out and here() == was, out)
        GitHub.newest = new
        rc, out = cl("update", "--check")
        check("--check only looks", rc == 1 and "0.4.9 is installed, and %s is out" % new in out and "currents update" in out and here() == was and not GitHub.asked, out)

        GitHub.newest = "99.0.0-rc1"
        release("v99.0.0-rc1")
        rc, out = cl("update")
        check("a trial isn't taken for the newest release", rc == 1 and "99.0.0-rc1, a trial" in out and here() == was and not GitHub.asked, out)
        GitHub.newest = new

        for what, kw, said in (("a changed installer isn't run", {"end": "# somebody else\n"}, "is not the file that was signed"),
                               ("an installer that stops says why", {"stops": True}, "> no room on the disk")):
            release("v" + new, **kw)
            rc, out = cl("update")
            check(what, rc == 1 and said in out and here() == was and (pid(), im.proc_start(pid())) == old, out)
        GitHub.files = {}
        rc, out = cl("update")
        check("a release without files: nothing was changed", rc == 1 and "could not download" in out and "Nothing was changed" in out and here() == was, out)

        release("v" + new)
        if os.name == "nt":  # Windows looks for a program in the current folder first
            shutil.copy2(a.bin, os.path.join(work, "powershell.exe"))
        rc, out = cl("update")
        check("it updates, says from what to what, and that the signature is right", rc == 0 and "updated from 0.4.9 to %s" % new in out
              and "signature is right" in out and "the node runs again" in out and here()["currents.py"] == text.encode(), out)
        check("it shows what the installer did to the agent programs' files", "currents: the mail tools are renewed" in out, out)
        with open(ran_in, encoding="utf-8-sig") as f:
            folder = f.read().strip()
        check("the installer doesn't run in the folder of whoever calls", "currents-update-" in os.path.basename(folder), folder)
        check("the node was started anew", wait_for(lambda: pid() and (pid(), im.proc_start(pid())) != old and im.proc_start(old[0]) != old[1], timeout=30)[0], (old, pid()))
        rc, out = cl("update")
        check("again: the newest", rc == 0 and out == "%s is installed, the newest" % new, out)
        GitHub.newest = "99.0.0"
        rc, out = cl("check", "--web")
        check("check names the update", "99.0.0 is out: currents update" in out, out)
        GitHub.newest = new

        # "updated" is only said when the node runs the new version: here it goes on from a file that no installer changed.
        installed()
        GitHub.newest = "98.0.0"
        release("v98.0.0")
        rc, out = cl("update")
        check("the node goes on with an older program: that is said, and not that it was updated", rc == 1 and "98.0.0 is installed, but the node still runs %s" % new in out
              and "To take the installed one: " in out and "updated from" not in out, out)
        GitHub.newest = new
        release("v" + new)

        # A node that is off stays off.
        installed()
        p = pid()
        began = im.proc_start(p)
        check("the node runs", began and in_use(api), (p, began))
        os.kill(p, signal.SIGTERM)
        has_ended(im, p, began, 30)
        rc, out = cl("update")
        check("a node that is off isn't started", rc == 0 and "The node wasn't running" in out and im.proc_start(p) != began
              and pid() == p and not in_use(api), (out, p, pid()))  # a start would write another number down, and its node would answer

        # A copy that the installer didn't put here, and a GitHub that can't be seen.
        installed()
        os.unlink(os.path.join(share, "check_release.py"))
        rc, out = cl("update")
        check("a copy without the check names the installer's line", rc == 1 and "This updates it: " in out and here()["currents.py"] == ours.encode(), out)
        web.shutdown()
        web.server_close()
        rc, out = cl("update", "--check")
        check("without the web it says so", rc == 1 and "github.com can't be reached" in out and "currents check" in out, out)
    finally:
        p = pid()
        if p > 1 and im.proc_start(p):
            with contextlib.suppress(ProcessLookupError):  # it was off already, and Windows gave its number to somebody else (one_process)
                os.kill(p, signal.SIGTERM)
    report(work)


if __name__ == "__main__":
    main()

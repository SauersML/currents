#!/usr/bin/env python3
"""Windows: the command `currents` through updates and back, by install.ps1 as people run it. currents.exe takes the place of the .cmd
of earlier releases, also while either of them runs, and currents.cmd passes on to it; a release from before it brings its .cmd back; a
program of that name that isn't ours stays.

  python3 tests/command_exe.py DIST [OLDER]      DIST: a build's files, as for -From. OLDER: those of a version before 0.5.13 that isn't
                                                 published, with its install.ps1, to go back to as well. It has a home folder of its own

At the end it prints how long a call takes with the .cmd of v0.5.9 and with currents.exe.
"""
import glob
import hashlib
import json
import os
import re
import shutil
import signal
import socket
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RELEASES = "https://github.com/SauersML/currents/releases/download/"
OLDER = ("v0.5.9", "v0.5.10")
LAST = "v0.5.13"   # the last that puts islandmail.cmd on every computer
FAILED = []


def check(what, ok, more=""):
    print("%s %s%s" % ("PASS" if ok else "FAIL", what, "" if ok else "\n" + str(more)[-2500:]), flush=True)
    if not ok:
        FAILED.append(what)
    return ok


def times(run, path, cmd_before, folder):
    """How long a call takes, each way in turn, with a node of our own on this computer; and the mail tools by either file."""
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        api = "127.0.0.1:%d" % s.getsockname()[1]
    code, said = run([path("currents.exe"), "start", "moss", "--api", api, "--no-autostart"])
    if not check("a node starts", code == 0, said):
        return
    try:
        with open(path("before.cmd"), "w", encoding="utf-8", newline="") as f:
            f.write(cmd_before)
        asked = [{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}},
                 {"jsonrpc": "2.0", "method": "notifications/initialized"},
                 {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "who", "arguments": {}}}]
        tools = "".join(json.dumps(x) + "\n" for x in asked).encode()
        ways = {"--version": (["--version"], None), "who": (["who"], None), "the mail tool who": (["mcp"], tools)}
        took = {}
        for _ in range(15):
            for what, (args, text) in ways.items():
                for name in ("before.cmd", "currents.exe", "currents.cmd"):
                    start = time.perf_counter()
                    code, said = run([path(name)] + args, text)
                    took.setdefault((what, name), []).append(time.perf_counter() - start)
                    if code or text and not re.search(r'"id": ?2\b.*"result"|"result".*"id": ?2\b', said):
                        return check("%s by %s" % (what, name), False, (code, said))
        check("the command and the mail tools answer by currents.exe and by currents.cmd", True)
        for (what, name), s in took.items():
            print("%-18s %-13s median %4.0f ms, %4.0f to %4.0f" % (what, name, *(1000 * x for x in (statistics.median(s), min(s), max(s)))), flush=True)
    finally:
        os.unlink(path("before.cmd"))
        with open(os.path.join(folder, "node", "node.pid")) as f:
            os.kill(int(f.read()), signal.SIGTERM)
        time.sleep(2)


def main():
    dist = os.path.abspath(sys.argv[1])
    work = tempfile.mkdtemp(prefix="command exe ")
    home = os.path.join(work, "home")
    bins, share = os.path.join(home, ".local", "bin"), os.path.join(home, ".local", "share", "currents")
    os.mkdir(home)
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith(("CURRENTS", "ISLANDMAIL", "PIP_", "UV_", "PSMODULEPATH"))}
    env.update(HOME=home, USERPROFILE=home, HOMEDRIVE=os.path.splitdrive(home)[0], HOMEPATH=os.path.splitdrive(home)[1], TEMP=work, TMP=work)
    ours, theirs = os.path.join(REPO, "install.ps1"), {}
    for tag in OLDER + (LAST,):
        for left in (3, 2, 1, 0):
            try:
                with urllib.request.urlopen(RELEASES + tag + "/install.ps1", timeout=60) as r, open(os.path.join(work, tag + ".ps1"), "wb") as f:
                    shutil.copyfileobj(r, f)
                theirs[tag] = f.name
                break
            except OSError as e:
                if isinstance(e, urllib.error.HTTPError) and e.code == 404:
                    print("not tried with %s: it isn't published" % tag, flush=True)
                    break
                if not left:
                    raise
                time.sleep(5)

    back = {tag: (script, ("-Tag", tag)) for tag, script in theirs.items() if tag != LAST}
    if sys.argv[2:]:
        older = os.path.abspath(sys.argv[2])
        back["the version in OLDER"] = (os.path.join(older, "install.ps1"), ("-From", older))

    def path(name):
        return os.path.join(bins, name)

    def run(argv, text=None):   # to a file: a program that goes on holds no pipe open
        with open(os.path.join(work, "said"), "wb+") as f:
            code = subprocess.run(argv, env=env, cwd=work, input=text, stdin=None if text else subprocess.DEVNULL, stdout=f, stderr=subprocess.STDOUT, timeout=900).returncode
            f.seek(0)
            return code, f.read().decode("utf-8", "replace")

    def shell(*args):
        return ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", *args]

    def install(what, script, *options):
        code, said = run(shell("-File", script, *options))
        check(what, code == 0, said)
        return said

    def there():
        """The commands in the folder, and whatever an update may have left."""
        return {n for n in os.listdir(bins) if not re.fullmatch(r"(currents|islandmail)-node\.exe", n)}

    # v0.5.9, which is there first, has the old name. There islandmail.exe is the same program as currents.exe, under the old name.
    NEW, BEFORE = {"currents.exe", "currents.cmd", "islandmail.exe", "islandmail.cmd"}, {"currents.cmd", "islandmail.cmd"}

    def starts(what, names):
        for n in sorted(names):
            code, said = run([path(n), "--help"])
            check("%s: %s starts the client" % (what, n), code == 0 and "usage" in said.lower(), (code, said))

    def while_it_runs(what, name):
        """NAME runs a client that installs DIST meanwhile, as `currents update` does, and then ends with 3."""
        with open(os.path.join(share, "currents.py"), "w", encoding="utf-8") as f:
            f.write("import subprocess, sys\nr = subprocess.run(%r)\nsys.exit(r.returncode or 3)\n" % shell("-File", ours, "-From", dist))
        code, said = run([path(name), "x"])
        check("%s: installed while %s runs, whose exit code comes back" % (what, name), code == 3, (code, said))
        starts(what, NEW)
        check("%s: nothing is left of what was there before" % what, there() == NEW, there())

    install("v0.5.9 by its own installer", theirs["v0.5.9"], "-Tag", "v0.5.9")
    check("it has the .cmd", there() == BEFORE, there())
    with open(path("currents.cmd"), encoding="utf-8") as f:
        cmd_before = f.read()
    while_it_runs("from v0.5.9", "currents.cmd")
    while_it_runs("from this build to the next", "currents.exe")
    while_it_runs("the same by a line that names currents.cmd", "currents.cmd")
    while_it_runs("the same by the old name", "islandmail.exe")
    with open(path("currents.exe"), "rb") as f, open(path("islandmail.exe"), "rb") as g:
        check("islandmail.exe is the same program", f.read() == g.read())
    with open(path("currents.exe"), "rb") as f, open(os.path.join(dist, "SHA256SUMS"), encoding="utf-8-sig") as sums:
        lines = dict(reversed(x.split()) for x in sums if x.strip())
        check("currents.exe is the program that SHA256SUMS names", hashlib.sha256(f.read()).hexdigest() == lines["currents-node-x86_64-windows.exe"])
    times(run, path, cmd_before, os.path.join(home, ".currents"))

    for tag, (script, options) in back.items():
        install("back to %s by today's installer" % tag, ours, *options)
        check("back: only the .cmd is there", there() == BEFORE, there())
        starts("back", BEFORE)
        install("this build again", ours, "-From", dist)
        install("back to %s by its own installer" % tag, script, *options)
        starts("back by its own", NEW)
        install("and this build again", ours, "-From", dist)
        starts("again", NEW)
        check("nothing is left of the way there and back", there() == NEW, there())

    # v0.5.13 has currents.exe, and its program can't be islandmail.exe.
    if LAST in theirs:
        install("back to %s by today's installer" % LAST, ours, "-Tag", LAST)
        check("back: islandmail.exe is gone, currents.exe stays", there() == NEW - {"islandmail.exe"}, there())
        starts("back", NEW - {"islandmail.exe"})
        install("this build again", ours, "-From", dist)
        check("islandmail.exe is there again", there() == NEW, there())
        install("back to %s by its own installer" % LAST, theirs[LAST], "-Tag", LAST)
        starts("back by its own", NEW)
        install("and this build again", ours, "-From", dist)
        starts("again", NEW)
        check("nothing is left of the way there and back", there() == NEW, there())

    # Stopped in the middle of the exchange of the packages, as by a power cut: some of another version, some of this one. The same line again mends it.
    lib, python = os.path.join(share, "venv", "Lib", "site-packages"), os.path.join(share, "venv", "Scripts", "python.exe")
    older = os.path.join(work, "older")
    subprocess.run([sys.executable, "-m", "pip", "install", "-q", "--no-deps", "--only-binary", ":all:", "--target", older, "cryptography==48.0.1"], check=True, timeout=300)

    def mix_files():   # the versions are right, half of the files aren't
        for n in ("__init__.py", "utils.py", "fernet.py"):
            shutil.copyfile(os.path.join(older, "cryptography", n), os.path.join(lib, "cryptography", n))

    def mix_packages():   # cryptography of the other version, cffi of this one, and what was moved aside
        for n in os.listdir(lib):
            if n.startswith("cryptography"):
                shutil.rmtree(os.path.join(lib, n))
        for n in os.listdir(older):
            if n.startswith("cryptography"):
                shutil.copytree(os.path.join(older, n), os.path.join(lib, n))
        os.makedirs(os.path.join(share, "old"), exist_ok=True)

    def nothing_there():   # the old ones are moved away, the new ones not there yet
        for n in os.listdir(lib):
            shutil.rmtree(os.path.join(lib, n)) if os.path.isdir(os.path.join(lib, n)) else os.unlink(os.path.join(lib, n))
    # It is used, and Python writes files of its own: with the same line again it stays the same environment.
    run([python, "-I", "-c", "import cffi, compileall, cryptography.x509, sys; compileall.compile_dir(sys.argv[1], quiet=1)", os.path.join(lib, "cryptography")])
    with open(os.path.join(share, "venv", "mark"), "w"):
        pass
    install("this build once more", ours, "-From", dist)
    check("an environment that is whole stays", os.path.exists(os.path.join(share, "venv", "mark")), os.listdir(os.path.join(share, "venv")))
    for what, mix in (("half of the files", mix_files), ("one package", mix_packages), ("no package", nothing_there)):
        def whole():
            return run([python, "-I", "-B", os.path.join(REPO, "clients", "get_packages.py"), "there"])[0] == 0
        before = whole()
        mix()
        check("stopped in the middle, %s: seen as not whole" % what, before and not whole(), before)
        install("stopped in the middle, %s: the same line again" % what, ours, "-From", dist)
        check("  the packages are whole again", whole(), sorted(os.listdir(lib)))
        check("  and nothing is left beside them", not [n for n in ("old", "venv.old", "venv.new") if os.path.exists(os.path.join(share, n))], os.listdir(share))
        starts("  after it", NEW)

    # An agent's mail tools run on from the environment that an update has replaced: that one stays, in part, while they run. A second update
    # meanwhile goes through and leaves no third. The next installation, or the next `currents restart`, takes it away once nobody uses it.
    def left():
        return sorted(n for n in os.listdir(share) if n == "old" or n.startswith("venv"))

    def in_use():
        p = subprocess.Popen([python, "-I", "-B", "-c", "import sys, _cffi_backend, cryptography.x509; print('runs', flush=True); sys.stdin.read()"], env=env, cwd=work, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        assert p.stdout.readline().strip() == b"runs"
        return p

    def older_one():   # its packages count as another version's, so that all is exchanged; none of these files is in use
        for n in glob.glob(os.path.join(glob.escape(lib), "cryptography-*.dist-info", "RECORD")):
            os.unlink(n)
    for how in ("installation", "restart"):
        users = [in_use()]
        try:
            older_one()
            install("a program runs from the environment: an update", ours, "-From", dist)
            check("  the packages are whole, and the old environment is still there", whole() and left() == ["venv", "venv.old"], left())
            users.append(in_use())   # and one from the new one
            older_one()
            install("  a second update, while both are in use", ours, "-From", dist)
            check("  the packages are whole, and there is no third environment", whole() and not set(left()) - {"venv", "venv.old", "old"}, left())
            install("  a third, with nothing to exchange", ours, "-From", dist)
            check("  still no third environment", whole() and not set(left()) - {"venv", "venv.old", "old"}, left())
            check("  the programs run on", all(p.poll() is None for p in users))
        finally:
            for p in users:
                p.stdin.close()
                p.wait()
        check("  something of the old one is left until then", "venv.old" in left(), left())
        if how == "installation":
            install("  the next installation, once nobody uses it", ours, "-From", dist)
        else:   # the node of times() starts again with it, and is stopped at once
            print("     restart: %s" % (run([path("currents.exe"), "restart"]),), flush=True)
            print("     stop: %s" % (run([path("currents.exe"), "stop"]),), flush=True)
        check("  the %s has taken the old environment away" % how, left() == ["venv"] and whole(), left())
        starts("  after it", NEW)

    os.rename(os.path.join(share, "currents.py"), os.path.join(work, "aside.py"))
    code, said = run([path("currents.exe"), "whoami"])
    check("without currents.py it says to install again", code == 1 and "Install again" in said, (code, said))

    # Another program under our name, as another installer may put one there.
    other = os.path.join(os.environ["SystemRoot"], "System32", "whoami.exe")
    with open(other, "rb") as f:
        whole = f.read()
    for name in ("currents.exe", "currents.exe.old"):
        shutil.copyfile(other, path(name))
    for options in (("-From", dist), ("-Tag", "v0.5.9")):
        said = install("currents.exe is another program, %s %s" % (options[0], os.path.basename(options[1])), ours, *options)
        check("  the installer says so", re.sub(r"\s+", "", said).count("isnottheinstaller's") == 1, said)
        for name in ("currents.exe", "currents.exe.old"):
            with open(path(name), "rb") as f:
                check("  %s stays" % name, f.read() == whole)
        starts("  beside it", BEFORE)
    os.unlink(path("currents.exe"))
    install("the whole of it once more", ours, "-From", dist)
    check("a file of another name stays", there() == NEW | {"currents.exe.old"}, there())
    os.unlink(path("currents.exe.old"))
    shutil.copyfile(other, path("islandmail.exe"))
    for options, others in ((("-From", dist), {"currents.exe", "currents.cmd", "islandmail.cmd"}), (("-Tag", "v0.5.9"), BEFORE)):
        said = install("islandmail.exe is another program, %s %s" % (options[0], os.path.basename(options[1])), ours, *options)
        check("  the installer says so", re.sub(r"\s+", "", said).count("islandmail.exeisnottheinstaller's") == 1, said)
        with open(path("islandmail.exe"), "rb") as f:
            check("  it stays", f.read() == whole)
        check("  and beside it is what belongs there", there() == others | {"islandmail.exe"}, there())
        starts("  beside it", others)
    os.unlink(path("islandmail.exe"))
    install("without it", ours, "-From", dist)
    check("islandmail.exe is ours again", there() == NEW, there())
    user = in_use()   # taken off with an old environment that had to stay
    try:
        older_one()
        install("a program runs from the environment: an update", ours, "-From", dist)
    finally:
        user.stdin.close()
        user.wait()
    check("  the old one is there", "venv.old" in left(), left())

    with open(os.path.join(REPO, "docs", "uninstall.md"), encoding="utf-8") as f:
        lines = [x for x in f.read().split("## 3.")[1].split("```powershell")[1].split("```")[0].splitlines() if x.strip()]
    with open(os.path.join(REPO, "docs", "old-name.md"), encoding="utf-8") as f:  # v0.5.9 put the old command there, too
        lines.insert(0, f.read().split("## Uninstalling")[1].split("```powershell")[1].strip().splitlines()[0])
    code, said = run(shell("-Command", "$ErrorActionPreference = 'Stop'; " + "; ".join(lines)))
    check("the page's lines for taking it off run", code == 0, said)
    check("and leave nothing of it", not os.listdir(bins) and not os.path.exists(share), (os.listdir(bins), os.path.exists(share)))

    # Somebody who began with v0.5.13: the .cmd by the old name, which every computer got, stays, and no second program comes.
    if LAST in theirs:
        install("%s on a computer that has nothing yet" % LAST, theirs[LAST], "-Tag", LAST)
        first = set(os.listdir(bins))
        check("it has islandmail.cmd, and the node's program once", "islandmail.cmd" in first and "islandmail-node.exe" not in first, first)
        for again in ("over it", "once more"):
            install("this build %s" % again, ours, "-From", dist)
            check("  the same commands as before, no others", set(os.listdir(bins)) == first, (first, os.listdir(bins)))
            starts("  " + again, {"currents.exe", "currents.cmd", "islandmail.cmd"})
        code, said = run(shell("-Command", "$ErrorActionPreference = 'Stop'; " + "; ".join(lines)))
        check("taken off again", code == 0 and not os.listdir(bins) and not os.path.exists(share), (code, said, os.listdir(bins)))

    install("this build on a computer that has nothing yet", ours, "-From", dist)
    check("nothing by the old name", set(os.listdir(bins)) == {"currents-node.exe", "currents.exe", "currents.cmd"}, os.listdir(bins))
    starts("a new computer", {"currents.exe", "currents.cmd"})
    print("%d failed" % len(FAILED))
    if not FAILED:
        shutil.rmtree(work, ignore_errors=True)
    return 1 if FAILED else 0


if __name__ == "__main__":
    sys.exit(main())

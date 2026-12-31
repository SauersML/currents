#!/usr/bin/env python3
"""An installation that ends in the middle, as by a closed window or a power cut, while the client's Python packages are exchanged:
the next run must repair it by itself. And one that can't exchange the programs any more: then all of it is as it was. The installer is ended before each step of the exchange, one after the other. The run after
it takes a release with a real signature (from GitHub), because only then the client's environment is used for checking one.

  python3 tests/broken_off.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]      as tests/run.py plays it
  python3 tests/broken_off.py DIST      DIST: a build's files, as for --from

It needs the network: that release, and the packages from pypi.org. All of it is in a home of its own; no node runs and nothing starts at
login. Only on Windows the installer writes the user's own Path, too: there tests/run.py leaves it out, and system.yml plays it with DIST, on
a computer that is thrown away afterwards.
"""
import argparse
import atexit
import glob
import hashlib
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request

import suite_end

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WINDOWS = os.name == "nt"
ENDED = 77
SIGNED = "https://github.com/SauersML/currents/releases/download/v0.5.9/"


def asset():
    if WINDOWS:
        return "currents-node-x86_64-windows.exe"
    return "currents-node-%s-%s" % ("aarch64" if platform.machine() in ("arm64", "aarch64") else "x86_64", "macos" if sys.platform == "darwin" else "linux")


def signed_release(to):
    node = asset()
    os.mkdir(to)
    for name in ("SHA256SUMS", "release.sigstore.json", node, "currents.py", "pi-currents.ts", "opencode-currents.js", "requirements.txt"):
        for left in (3, 2, 1, 0):
            try:
                with urllib.request.urlopen(SIGNED + name, timeout=60) as answer, open(os.path.join(to, name), "wb") as f:
                    shutil.copyfileobj(answer, f)
                break
            except OSError:
                if not left:
                    raise
                time.sleep(5)
    return to


def dist_of(node, client, to):
    """The files of a release, for --from, with the program NODE."""
    os.mkdir(to)
    clients = os.path.join(REPO, "clients")
    for file, name in ((node, asset()), (client, "currents.py"), (os.path.join(clients, "requirements.txt"), "requirements.txt"),
                       (os.path.join(clients, "pi-currents.ts"), "pi-currents.ts"), (os.path.join(clients, "opencode-currents", "index.js"), "opencode-currents.js")):
        shutil.copyfile(file, os.path.join(to, name))
    sums = []
    for name in sorted(os.listdir(to)):
        with open(os.path.join(to, name), "rb") as f:
            sums.append("%s  %s\n" % (hashlib.sha256(f.read()).hexdigest(), name))
    with open(os.path.join(to, "SHA256SUMS"), "w", newline="\n") as f:
        f.writelines(sums)
    return to


def once(text, old, new):
    assert text.count(old) == 1, (text.count(old), old)
    return text.replace(old, new)


def with_steps(text):
    """The installer, which ends itself before step BREAK_AT of the exchange, with nothing tidied up."""
    if WINDOWS:
        text = once(text, "function Put-Packages(", "$script:steps = 0\nfunction Step { $script:steps++; if (\"$script:steps\" -eq $env:BREAK_AT) { [Environment]::Exit(%d) } }\n"
                    "function Put-Packages(" % ENDED)
        # The packages alone, as while a program has a file of the environment open: then Windows doesn't rename the folder.
        text = once(text, "            foreach ($f in @(if ($one.PSIsContainer)", "            Step\n            foreach ($f in @(if ($one.PSIsContainer)")
        text = once(text, "            if ($one.PSIsContainer) { Remove-Item -Recurse", "            Step\n            if ($one.PSIsContainer) { Remove-Item -Recurse")
        text = once(text, "        foreach ($one in $new) {\n", "        foreach ($one in $new) {\n            Step\n")
        # The whole folder.
        text = once(text, "        try { [IO.Directory]::Move($venv, $old) } catch {", "        Step\n        try { [IO.Directory]::Move($venv, $old) } catch {")
        text = once(text, "        [IO.Directory]::Move($new, $venv)\n", "        Step\n        [IO.Directory]::Move($new, $venv)\n        Step\n")
        text = once(text, "    & $clear\n    Clear-Old $venv\n", "    & $clear\n    Step\n    Clear-Old $venv\n")
        # The programs, one after the other: in one way only, as there are many.
        return once(text, "            if ($new) { Again {", "            if ($env:PROGRAMS) { Step }\n            if ($new) { Again {")
    # Both shells are ended, so that nothing tidies up, as when the power goes. They count in a file, as one is the other's child.
    text = once(text, "own_python() {\n", "Step() { echo >>\"$tmp/steps\"; [ \"$(grep -c '' \"$tmp/steps\")\" != \"${BREAK_AT:-}\" ] || { kill -9 $$; sh -c 'kill -9 $PPID'; sleep 5; }; }\nown_python() {\n")
    text = once(text, 'mv "$tmp/packages"/* "$lib/"\n', 'for p in "$tmp/packages"/*; do Step; mv "$p" "$lib/"; done\n')
    # In one step, and in two as where the system or the disk can't do that.
    text = once(text, '    ! "$1/bin/python" -I -B -c \'import ctypes', '    Step\n    [ -n "${TWO_STEPS:-}" ] || ! "$1/bin/python" -I -B -c \'import ctypes')
    text = once(text, '&& exchange "$new" "$venv"; }', '&& exchange "$new" "$venv" && Step; }')
    text = once(text, '2>/dev/null || { mv "$1" "$2.old"; return $?; }', '2>/dev/null || { Step; mv "$1" "$2.old"; return $?; }')
    text = once(text, '    rm -rf "$2.old"\n    [ ! -e "$2.old" ]', '    Step\n    rm -rf "$2.old"\n    [ ! -e "$2.old" ]')
    text = once(text, '    mv "$2" "$2.old" || return 1\n    mv "$1" "$2" ||', '    Step\n    mv "$2" "$2.old" || return 1\n    Step\n    mv "$1" "$2" ||')
    # The programs, one after the other, and what is cleared away then.
    text = once(text, '    mv -f "$1" "$2"\n}\ntake_back', '    [ -z "${TWO_STEPS:-}" ] || Step\n    mv -f "$1" "$2"\n}\ntake_back')
    return once(text, 'changing=""\nfor f in', 'changing=""\nStep\nfor f in')


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("dist", nargs="?")
    ap.add_argument("--bin")
    ap.add_argument("--currents", default=os.path.join(REPO, "clients", "currents.py"))
    ap.add_argument("--workdir")
    a = ap.parse_args()
    if bool(a.dist) == bool(a.bin):
        ap.error("DIST or --bin")
    if a.bin and WINDOWS:
        print("not played here: on Windows the installer writes the user's own Path. system.yml plays it, on a computer that is thrown away")
        suite_end.reached()
        return 0
    if a.workdir:
        os.makedirs(a.workdir, exist_ok=True)
    work = tempfile.mkdtemp(prefix="broken off ", dir=os.path.abspath(a.workdir) if a.workdir else None)
    atexit.register(shutil.rmtree, work, ignore_errors=True)   # also when a check stops all
    dist = os.path.abspath(a.dist) if a.dist else dist_of(a.bin, a.currents, os.path.join(work, "dist"))
    home = os.path.join(work, "home")
    os.mkdir(home)
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CURRENTS", "ISLANDMAIL", "PIP_", "UV_", "XDG_"))}
    env.update(HOME=home, TMPDIR=work, TEMP=work, TMP=work)
    env["PATH"] = os.pathsep.join(d for d in env["PATH"].split(os.pathsep) if d and not any(os.path.exists(os.path.join(d, n)) for n in ("uv", "uv.exe")))
    if WINDOWS:
        env.update(USERPROFILE=home, HOMEDRIVE=os.path.splitdrive(home)[0], HOMEPATH=os.path.splitdrive(home)[1])
        env.pop("PSMODULEPATH", None)
    name = "install.ps1" if WINDOWS else "install.sh"
    with open(os.path.join(REPO, name), encoding="utf-8", newline="") as f:
        text = f.read().replace("\r\n", "\n")
    if not WINDOWS:   # a Mac's mktemp makes it in the user's own temp folder, whatever TMPDIR says, and an installer that is ended leaves it there
        text = once(text, "tmp=$(mktemp -d) ||", 'tmp=$(mktemp -d "$TMPDIR/tmp.XXXXXX") ||')
    script, ending = os.path.join(work, name), os.path.join(work, "ending-" + name)
    for path, t in ((script, text), (ending, with_steps(text))):
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write(t)
    venv = os.path.join(home, ".local", "share", "currents", "venv")
    python = os.path.join(venv, *(("Scripts", "python.exe") if WINDOWS else ("bin", "python")))
    bins = os.path.join(home, ".local", "bin")

    def client():   # as the shells find it; releases before 0.5.13 have only the .cmd
        return os.path.join(bins, "currents" if not WINDOWS else "currents.exe" if os.path.exists(os.path.join(bins, "currents.exe")) else "currents.cmd")

    def run(argv, **more):
        p = subprocess.run(argv, env=dict(env, **more), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=600, cwd=work)
        return p.returncode, p.stdout.decode("utf-8", "replace")

    shells = [n for n in ("powershell", "pwsh") if shutil.which(n)] if WINDOWS else ["bash"]
    shell = shells[0]

    def install(path, files, **more):
        return run([shell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", path, "-From", files] if WINDOWS else [shell, path, "--from", files], **more)

    signed = signed_release(os.path.join(work, "signed"))
    with open(os.path.join(signed, "requirements.txt"), "rb") as f, open(os.path.join(REPO, "clients", "requirements.txt"), "rb") as g:
        same = f.read().split() == g.read().split()   # else that release has other packages, and only the client is asked

    def whole(packages=True):
        with open(os.path.join(REPO, "clients", "get_packages.py"), encoding="utf-8") as f:
            there = os.path.join(work, "there.py")
            with open(there, "w", encoding="utf-8") as g:
                g.write(f.read())
        if not os.path.exists(python):   # ended between the two renames
            return False
        return (not packages or run([python, "-I", "-B", there, "there"])[0] == 0) and run([client(), "--help"])[0] == 0

    def make_older():
        """One package seems to be of an older version, so that they are all exchanged."""
        info = glob.glob(os.path.join(glob.escape(venv), "**", "cffi-*.dist-info"), recursive=True)
        info = sorted({os.path.realpath(i) for i in info})   # on Linux lib64 is a link to lib
        assert len(info) == 1, info
        meta = os.path.join(info[0], "METADATA")
        with open(meta, encoding="utf-8") as f:
            said = f.read()
        with open(meta, "w", encoding="utf-8") as f:
            f.write(re.sub(r"(?m)^Version: .*$", "Version: 1.0.0", said, count=1))
        os.rename(info[0], os.path.join(os.path.dirname(info[0]), "cffi-1.0.0.dist-info"))

    def runs_from_it(way):
        p = subprocess.Popen([python, "-I", "-B", "-c", "import sys, cryptography.x509; f = open(sys.argv[1]) if sys.argv[1:] else None; print('runs', flush=True); sys.stdin.read()"]
                             + ([os.path.join(venv, "pyvenv.cfg")] if way == held else []), stdin=subprocess.PIPE, stdout=subprocess.PIPE, cwd=work)
        assert p.stdout.readline().strip() == b"runs"
        return p

    def end(user):
        if user:
            user.stdin.close()
            user.wait()

    failed, done, between = 0, {}, set()
    # A first installation in which a program can't take its place: it speaks of no installed version, and what was there stays.
    os.makedirs(bins)
    way, theirs = script, os.path.join(bins, "currents.cmd")
    if WINDOWS:
        with open(theirs, "w") as f:
            f.write("theirs")
    else:
        way = os.path.join(work, "first-" + name)
        with open(way, "w", encoding="utf-8", newline="\n") as f:
            f.write(once(text, 'replace "$new_command" "$BIN_DIR/currents" ||', 'false ||'))
    with open(theirs if WINDOWS else os.devnull) as held:   # Python opens it so that nobody can move it
        code, said = install(way, dist)
    left = [f for f in os.listdir(bins) if f != "currents.cmd"]
    good = code != 0 and "nothing was installed" in said and "installed version goes on" not in said and not left and (not WINDOWS or open(theirs).read() == "theirs")
    failed += not good
    print("%s a first installation that can't end: nothing was installed, and it says so%s" % ("PASS" if good else "FAIL", "" if good else "\n%s %s\n%s" % (code, left, said[-2500:])), flush=True)
    code, said = install(script, dist)
    assert code == 0 and whole(), said
    # At least so many steps. Windows renames a folder from which a program runs, but not one in which a file is open.
    held = "only the packages, while a program has a file of the folder open"
    folder = ("the whole folder", "the whole folder, while a program runs from it")
    ways = {folder[0]: 3, folder[1]: 3, held: 8} if WINDOWS else {"in one step": 4, "in two steps": 8}
    for shell, way, step in ((s, w, n) for s in shells for w in ways for n in range(1, 100)):
        if (shell, way) in done:
            continue
        if WINDOWS and step == 1:
            print("---- %s, %s" % (shell, way), flush=True)
        make_older()
        user = None
        if way in (folder[1], held):   # with the packages loaded, as the client has them
            user = runs_from_it(way)
        code, said = install(ending, dist, BREAK_AT=str(step), **({"TWO_STEPS": "1"} if way == "in two steps" else {"PROGRAMS": "1"} if WINDOWS and way == folder[0] and shell == shells[0] else {}))
        if code == 0:   # there are no more steps
            end(user)
            done[shell, way] = step - 1
            good = step - 1 >= ways[way] and whole()
            failed += not good
            print("%s %s: %d steps, and the whole exchange goes through" % ("PASS" if good else "FAIL", way, step - 1), flush=True)
            continue
        ended = code == (ENDED if WINDOWS else -9)
        left = [] if WINDOWS else glob.glob(os.path.join(glob.escape(work), "tmp.*"))
        assert left or WINDOWS or not ended, "what the ended installer had downloaded isn't in this play's own folder"
        for d in left:   # 50 MB each time
            shutil.rmtree(d, ignore_errors=True)
        hurt = not whole()
        if not os.path.exists(python):   # between the two renames: the old one comes back even if the next run gets no further, as without a network
            code, again = install(script, signed, PIP_INDEX_URL="http://127.0.0.1:9/simple", PIP_RETRIES="0")
            back = code != 0 and run([client(), "--help"])[0] == 0
            failed += not back
            between.add(way)
            print("%s %s, ended before step %d: the client runs again after a run without a network%s" % ("PASS" if back else "FAIL", way, step, "" if back else "\n" + again[-1500:]), flush=True)
        code, again = install(script, signed)   # USER still runs, as somebody's agent does
        end(user)
        ok = ended and code == 0 and "not checked who built" not in again and whole(same)
        failed += not ok
        print("%s %s, ended before step %d%s: the next run repairs it%s" % ("PASS" if ok else "FAIL", way, step, ", when the client didn't run or was older" if hurt else "",
                                                                         "" if ok else "\n" + said[-1500:] + "\n----\n" + again[-1500:]), flush=True)
        if not ok:
            shutil.rmtree(venv, ignore_errors=True)
            code, said = install(script, dist)
            assert code == 0 and whole(), said
    # One step is really one, so with fewer places to end it; and only the way with two renames has a moment without an environment.
    right = len(done) == len(shells) * len(ways) and between == (set(folder) if WINDOWS else {"in two steps"}) and (WINDOWS or done["bash", "in one step"] < done["bash", "in two steps"])
    failed += not right
    print("%s each way is the one it should be: steps %s, without an environment in between: %s" % ("PASS" if right else "FAIL", done, sorted(between)))

    # The programs can't all be exchanged, after the environment was: then everything is as it was, the environment, too, file by file.
    # On Windows somebody has currents.py open; elsewhere the plugin's folder can't be written to, or the last exchange of all fails.
    def everything():
        out = {}
        for at, folders, files in os.walk(os.path.join(home, ".local")):
            folders[:] = [d for d in folders if d != "__pycache__"]
            for f in files:
                p = os.path.join(at, f)
                with open(p, "rb") as g:
                    out[os.path.relpath(p, home)] = os.readlink(p) if os.path.islink(p) else hashlib.sha256(g.read()).hexdigest()
        return out
    share, last = os.path.dirname(venv), os.path.join(work, "last-" + name)
    if WINDOWS:
        plays = [(s, None, w) for s in shells for w in ("nothing runs from the environment", folder[1], held)]
    else:
        with open(last, "w", encoding="utf-8", newline="\n") as f:
            f.write(once(text, 'replace "$new_command" "$BIN_DIR/currents" ||', 'false ||'))
        two = os.path.join(work, "two-" + name)
        with open(two, "w", encoding="utf-8", newline="\n") as f:
            f.write(once(once(text, 'replace "$new_command" "$BIN_DIR/currents" ||', 'false ||'), '    ! "$1/bin/python" -I -B -c \'import ctypes', '    ! false \'import ctypes'))
        plays = [("bash", script, "a folder can't be written to"), ("bash", last, "the last program, in one step"), ("bash", two, "the last program, in two steps")]
    for shell, by, way in plays:
        code, said = install(script, dist)
        assert code == 0 and whole(), said
        make_older()
        for p in (os.path.join(share, "currents.py"), os.path.join(share, "check_release.py")):   # as of an older release
            with open(p, "a", encoding="utf-8") as f:
                f.write("# older\n")
        was, user, open_file = everything(), None, None
        plugin = os.path.join(share, "opencode-currents")
        try:
            if WINDOWS:
                if way in (folder[1], held):
                    user = runs_from_it(way)
                open_file = open(os.path.join(share, "currents.py"), "rb")   # Python opens it so that nobody can move it
            elif by == script:
                os.chmod(plugin, 0o555)
            code, said = install(by or script, dist)
        finally:
            if open_file:
                open_file.close()
            if not WINDOWS:
                os.chmod(plugin, 0o755)
        now = everything()
        differs = sorted(n for n in set(was) | set(now) if was.get(n) != now.get(n))
        good = code != 0 and "nothing was changed" in said and not differs and run([client(), "--help"])[0] == 0 and (user is None or user.poll() is None)
        end(user)
        failed += not good
        print("%s %s: the programs can't be exchanged, %s: everything is as it was, file by file%s" % (
            "PASS" if good else "FAIL", shell, way, "" if good else "\n%s %s\n%s" % (code, differs[:20], said[-2500:])), flush=True)
    code, said = install(script, dist)
    good = code == 0 and whole()
    failed += not good
    print("%s after that the same line installs it%s" % ("PASS" if good else "FAIL", "" if good else "\n" + said[-1500:]))
    shutil.rmtree(work, ignore_errors=True)
    print("%d failed" % failed)
    suite_end.reached()
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())

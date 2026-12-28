#!/usr/bin/env python3
"""An installation that ends in the middle, as by a closed window or a power cut, while the client's Python packages are exchanged:
the next run must repair it by itself. The installer is ended before each step of the exchange, one after the other. The run after
it takes a release with a real signature (from GitHub), because only then the client's environment is used for checking one.

  python3 tests/broken_off.py DIST      DIST: a build's files, as for --from. For a computer that is thrown away afterwards (CI)
"""
import glob
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WINDOWS = os.name == "nt"
ENDED = 77
SIGNED = "https://github.com/SauersML/currents/releases/download/v0.5.9/"


def signed_release(to):
    if WINDOWS:
        node = "currents-node-x86_64-windows.exe"
    else:
        node = "currents-node-%s-%s" % ("aarch64" if platform.machine() in ("arm64", "aarch64") else "x86_64", "macos" if sys.platform == "darwin" else "linux")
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


def once(text, old, new):
    assert text.count(old) == 1, (text.count(old), old)
    return text.replace(old, new)


def with_steps(text):
    """The installer, which ends itself before step BREAK_AT of the exchange, with nothing tidied up."""
    if WINDOWS:
        text = once(text, "function Put-Packages(", "$script:steps = 0\nfunction Step { $script:steps++; if (\"$script:steps\" -eq $env:BREAK_AT) { [Environment]::Exit(%d) } }\n"
                    "function Put-Packages(" % ENDED)
        text = once(text, "        foreach ($f in @(if ($one.PSIsContainer)", "        Step\n        foreach ($f in @(if ($one.PSIsContainer)")
        text = once(text, "        if ($one.PSIsContainer) { Remove-Item -Recurse", "        Step\n        if ($one.PSIsContainer) { Remove-Item -Recurse")
        return once(text, "foreach ($one in $new) { Move-Item", "foreach ($one in $new) { Step; Move-Item")
    text = once(text, "own_python() {\n", "steps=0\nStep() { steps=$((steps + 1)); [ \"$steps\" != \"${BREAK_AT:-}\" ] || { kill -9 $$; exit 1; }; }\nown_python() {\n")
    text = once(text, 'mv "$tmp/packages"/* "$lib/" &&', 'for p in "$tmp/packages"/*; do Step; mv "$p" "$lib/"; done &&')
    return once(text, '{ rm -rf "$venv.old"; mv "$venv" "$venv.old"; mv "$new" "$venv"; rm -rf "$venv.old"; }',
                '{ Step; rm -rf "$venv.old"; Step; mv "$venv" "$venv.old"; Step; mv "$new" "$venv"; Step; rm -rf "$venv.old"; }')


def main():
    dist = os.path.abspath(sys.argv[1])
    work = tempfile.mkdtemp(prefix="broken off ")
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

    def install(path, files, **more):
        return run(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", path, "-From", files] if WINDOWS else ["bash", path, "--from", files], **more)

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

    failed = 0
    code, said = install(script, dist)
    assert code == 0 and whole(), said
    for step in range(1, 100):
        make_older()
        code, said = install(ending, dist, BREAK_AT=str(step))
        if code == 0:   # there are no more steps
            break
        ended = code == (ENDED if WINDOWS else -9)
        hurt = not whole()
        code, again = install(script, signed)
        ok = ended and code == 0 and "not checked who built" not in again and whole(same)
        failed += not ok
        print("%s ended before step %d%s: the next run repairs it%s" % ("PASS" if ok else "FAIL", step, ", when the client didn't run or was older" if hurt else "",
                                                                         "" if ok else "\n" + said[-1500:] + "\n----\n" + again[-1500:]), flush=True)
        if not ok:
            shutil.rmtree(venv, ignore_errors=True)
            code, said = install(script, dist)
            assert code == 0 and whole(), said
    enough = step > 8   # 9 on a Mac, 11 on Linux, 15 on Windows: as many as there are packages, and four renames or removals
    print("%s %d steps, and the whole exchange goes through" % ("PASS" if enough and whole() else "FAIL", step - 1))
    failed += not (enough and whole())
    shutil.rmtree(work, ignore_errors=True)
    print("%d failed" % failed)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())

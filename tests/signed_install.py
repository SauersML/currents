#!/usr/bin/env python3
"""The installers take a release only with its right signature, and a refused one changes nothing: the files of v0.5.2 with
its real signature, as the installers find them, then with something wrong. On Windows install.ps1, elsewhere install.sh and
join.sh. GitHub's downloads come from a folder here (what isn't in it, from GitHub), each run has a home of its own.

  python3 tests/signed_install.py [--no-node] [--pwsh]

--no-node  without the last case, in which join.sh starts a node
--pwsh     on Windows: with PowerShell 7 and not with Windows PowerShell
"""
import one_process  # noqa: F401 - no signal reaches more than the process it is for
import base64
import hashlib
import os
import platform
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WINDOWS = os.name == "nt"
NAME = "SauersML/currents"
TAG = "v0.5.2"
W = os.path.realpath(tempfile.mkdtemp(prefix="currents-signed-"))
if WINDOWS:
    NODE = "currents-node-x86_64-windows.exe"
    SHELL = "pwsh" if "--pwsh" in sys.argv else "powershell"
else:
    ARCH = "aarch64" if platform.machine() in ("arm64", "aarch64") else "x86_64"
    NODE = "currents-node-%s-%s" % (ARCH, "macos" if sys.platform == "darwin" else "linux")
FILES = ["SHA256SUMS", NODE, "currents.py", "pi-currents.ts", "requirements.txt"]
INSTALLER = "install.ps1" if WINDOWS else "install.sh"
failed = []


def check(what, ok, detail=""):
    print("%s %s%s" % ("PASS" if ok else "FAIL", what, "" if ok else "\n%s" % (detail,)), flush=True)
    if not ok:
        failed.append(what)


def write(path, data):
    with open(path, "wb") as f:
        f.write(data)


def read(path):
    with open(path, "rb") as f:
        return f.read()


def link(src, dst):
    """One copy of the downloaded programs for all the folders."""
    try:
        os.link(src, dst)
    except OSError:
        shutil.copy(src, dst)


def replace(path, data):   # a new file: the other folders keep theirs
    os.remove(path)
    write(path, data)


def folder(name, base=None, without=(), **changed):
    """A release's files, each changed one also in SHA256SUMS, as somebody would who swaps files."""
    d = os.path.join(W, name)
    shutil.copytree(base, d, copy_function=link) if base else os.mkdir(d)
    for f in without:
        os.remove(os.path.join(d, f))
    for f, data in changed.items():
        f = {"client": "currents.py", "signature": "release.sigstore.json"}[f]
        sums = read(os.path.join(d, "SHA256SUMS")).decode()
        replace(os.path.join(d, "SHA256SUMS"), sums.replace(hashlib.sha256(read(os.path.join(d, f))).hexdigest(), hashlib.sha256(data).hexdigest()).encode())
        replace(os.path.join(d, f), data)
    return d


def home(name):
    """A new home; the one before it goes away, with the programs installed there."""
    for d in os.listdir(W):
        if d.startswith("home-"):
            shutil.rmtree(os.path.join(W, d), ignore_errors=True)
    d = os.path.join(W, "home-J\u00fcrgen O " + name)
    os.makedirs(d, exist_ok=True)
    return d


def everything(d):
    return {os.path.relpath(os.path.join(p, f), d): None if os.path.islink(os.path.join(p, f)) else hashlib.sha256(read(os.path.join(p, f))).hexdigest()
            for p, _, files in os.walk(d) for f in files if not f.startswith("StartupProfileData")}   # PowerShell's own


def env_of(h, served):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CURRENTS", "ISLANDMAIL", "CLAUDE", "CODEX", "XDG", "PIP", "UV"))}
    tmp = os.path.join(W, "tmp of J\u00fcrgen")
    os.makedirs(tmp, exist_ok=True)
    env.update(HOME=h, SERVED=served, PYTHONUTF8="1", TMPDIR=tmp, TEMP=tmp, TMP=tmp)
    if WINDOWS:
        env.pop("PSMODULEPATH", None)   # PowerShell 7's, if that started this: Windows PowerShell takes its modules for its own
        env.update(USERPROFILE=h, HOMEDRIVE=os.path.splitdrive(h)[0], HOMEPATH=os.path.splitdrive(h)[1])
    else:   # without uv, Claude Code or Codex: only what a new computer has
        env["PATH"] = os.path.join(W, "bin") + ":/usr/bin:/bin:/usr/sbin:/sbin"
    return env


def install(h, served, *options, script=None, **env):
    script = script or os.path.join(REPO, INSTALLER)
    if WINDOWS:
        fake = ("function Invoke-WebRequest([switch]$UseBasicParsing, [int]$TimeoutSec, [Parameter(Position=0)][string]$Uri, [string]$OutFile) { "
                "$f = Join-Path $env:SERVED ($Uri -split '/')[-1]; "
                "if (Test-Path $f) { Copy-Item $f $OutFile } else { Microsoft.PowerShell.Utility\\Invoke-WebRequest -UseBasicParsing $Uri -OutFile $OutFile } }; ")
        said = " ".join({"--tag": "-Tag", "--from": "-From"}.get(o, "'%s'" % o) for o in options)
        argv = [SHELL, "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command",
                "$ErrorActionPreference = 'Stop'; " + fake + "& '%s' %s" % (script, said)]
    else:
        argv = ["bash", script] + list(options)
    p = subprocess.run(argv, env=dict(env_of(h, served), **env), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=600)
    return p.returncode, " ".join(p.stdout.decode("utf-8", "replace").split())


def refused(what, words, served, *options, **env):
    h = home("refused")
    code, said = install(h, served, *options, **env)
    check("refused: " + what, code != 0 and words in said and "othing was changed" in said, said)
    check("  and nothing is left behind", not everything(h), sorted(everything(h))[:20])


def main():
    if not WINDOWS:   # a curl that takes a release's files from the folder
        os.mkdir(os.path.join(W, "bin"))
        path = os.path.join(W, "bin", "curl")
        write(path, b"""#!/bin/bash
# Pairs of -o FILE URL with a file in $SERVED are answered from there; anything else goes to the real curl.
args=("$@"); out="" rest=() left=0
for ((i = 0; i < ${#args[@]}; i++)); do
    case "${args[i]}" in
        -o) out="${args[i+1]}"; i=$((i + 1)) ;;
        https://*/releases/latest) if [ -n "$NO_LATEST" ]; then echo "curl: (22) The requested URL returned error: 403" >&2; exit 22; fi
            rest+=(-o "$out" "${args[i]}"); left=1 ;;
        https://*/releases/download/*)
            if [ -f "$SERVED/${args[i]##*/}" ]; then cp "$SERVED/${args[i]##*/}" "$out"; else rest+=(-o "$out" "${args[i]}"); left=1; fi ;;
        https://*) rest+=(-o "$out" "${args[i]}"); left=1 ;;
        *) rest+=("${args[i]}") ;;
    esac
done
if [ "$left" = 1 ]; then exec /usr/bin/curl "${rest[@]}"; fi
case " $* " in *http_code*) printf 200 ;; esac
""")
        os.chmod(path, 0o755)

    right = folder("right")
    for f in FILES + [INSTALLER]:
        for wait in (5, 20, 60, None):   # GitHub answers 503 now and then
            try:
                with urllib.request.urlopen("https://github.com/%s/releases/download/%s/%s" % (NAME, TAG, f), timeout=300) as r:
                    write(os.path.join(right, f), r.read())
                break
            except OSError:
                if wait is None:
                    raise
                time.sleep(wait)
    shutil.copy(os.path.join(REPO, "tests", "data", TAG + ".sigstore.json"), os.path.join(right, "release.sigstore.json"))
    client = read(os.path.join(right, "currents.py"))
    swapped = folder("swapped", right, client=client + b"\n# changed\n")
    unsigned = folder("unsigned", right, without=["release.sigstore.json"])
    broken = folder("broken", right, signature=b"<html>")

    h = home("right")
    code, said = install(h, right, "--tag", TAG)
    check("a right signature installs", code == 0 and "signature is right: built by %s from %s" % (NAME, TAG) in said, said)
    before = everything(h)
    check("  the program is there", any("currents-node" in f for f in before))
    code, said = install(h, swapped, "--tag", TAG)
    check("refused: an update with a swapped file", code != 0 and "is not the file that was signed. Nothing was changed" in said, said)
    after = everything(h)
    check("  and what was installed is as before", before == after, sorted(k for k in set(before) | set(after) if before.get(k) != after.get(k))[:20])
    h = home("update")
    code, said = install(h, "", "--from", unsigned, script=os.path.join(right, INSTALLER))
    check("(%s's own installer)" % TAG, code == 0, said)
    # Its mail tools were a file that join.sh wrote; a client that has them itself takes their place, and going back brings it back.
    share = os.path.join(h, ".local", "share", "currents")
    tools = os.path.join(share, "currents_mcp.py")
    write(tools, b"# the mail tools of then\n")
    now = folder("now", unsigned, client=read(os.path.join(REPO, "clients", "currents.py")))
    code, said = install(h, "", "--from", now)
    check("a folder without a signature installs over it, and it says that it isn't checked", code == 0 and "not checked who built them" in said, said)
    if not WINDOWS:
        check("  the mail tools are the client's", b"runpy" in read(tools), read(tools))
        install(h, "", "--from", now)
    code, said = install(h, right, "--tag", TAG)
    check("going back by name works", code == 0 and "signature is right" in said, said)
    check("  with the mail tools of then", read(tools) == b"# the mail tools of then\n", read(tools))
    code, said = install(home("from"), "", "--from", right)
    check("a folder with a right signature installs, and it says what it is", code == 0 and "from " + TAG in said, said)
    code, said = install(home("old"), unsigned, "--tag", TAG)
    check("an old version without a signature file installs by name, and it says so", code == 0 and "is from before releases came with a signature file" in said, said)

    refused("a swapped file", "is not the file that was signed", swapped, "--tag", TAG)
    refused("an old version with a swapped file and no signature", "was published with", folder("both", swapped, without=["release.sigstore.json"]), "--tag", TAG)
    refused("another version's files and signature", "v9.9.9 is not installed: its signature is for %s, not for v9.9.9" % TAG, right, "--tag", "v9.9.9")
    refused("a version without a signature", "v9.9.9 is not installed: it has no signature", unsigned, "--tag", "v9.9.9")
    refused("a signature that isn't one", "its signature can't be checked: release.sigstore.json is broken", broken, "--tag", TAG)
    refused("a folder with a swapped file", "is not the file that was signed", "", "--from", swapped)
    refused("a folder that is another version", "not for v9.9.9", "", "--from", right, "--tag", "v9.9.9")

    refused("a trial version that was never signed", "v0.3.3 is not installed", "", "--tag", "v0.3.3")

    refused("no way to the Python package index", "from pypi.org: ", right, "--tag", TAG, HTTPS_PROXY="http://127.0.0.1:9", PIP_RETRIES="0")
    if WINDOWS:
        system = os.environ["SystemRoot"] + "\\System32"
        shells = os.path.dirname(shutil.which(SHELL))
        refused("no Python", "winget install", right, "--tag", TAG, PATH=";".join((system, shells)))

    h = home("newer")
    there = os.path.join(h, ".local", "bin", "currents-node" + (".exe" if WINDOWS else ""))
    os.makedirs(os.path.dirname(there))
    if WINDOWS:
        make = ("Add-Type -OutputType ConsoleApplication -OutputAssembly '%s' -TypeDefinition "
                "'public class P { public static void Main() { System.Console.WriteLine(\"currents-node 9.10.0\"); } }'" % there)
        subprocess.run(["powershell", "-NoProfile", "-EncodedCommand", base64.b64encode(make.encode("utf-16-le")).decode()], check=True, env=env_of(h, ""))
    else:
        write(there, b"#!/bin/sh\necho currents-node 9.10.0\n")
        os.chmod(there, 0o755)
    before = everything(h)
    code, said = install(h, "")
    check("refused: a newest release that is older than what is here", code != 0 and "v9.10.0 is here, and the newest release is said to be v" in said
          and "Nothing was changed" in said, said)
    check("  and nothing is changed", everything(h) == before)

    # A network that lets the downloads through and refuses the page of the newest release, as claude.ai's sandbox does.
    ours = read(os.path.join(REPO, INSTALLER)).decode()
    nowhere = ours.replace('$latest = "https://github.com/$Repo/releases/latest"', '$latest = "http://127.0.0.1:9/"')
    stamped = nowhere.replace('\n$Release = ""', '\n$Release = "%s"' % TAG).replace('\nRELEASE=""\n', '\nRELEASE="%s"\n' % TAG)
    check("the installer has the line that the release job fills in", stamped != nowhere and (nowhere != ours) == WINDOWS)
    of_release, of_clone = (os.path.join(W, n + os.path.splitext(INSTALLER)[1]) for n in ("of-release", "of-clone"))
    write(of_release, stamped.encode())
    write(of_clone, nowhere.encode())
    code, said = install(h, right, script=of_release, NO_LATEST="1")
    check("refused: its own release where a newer one is installed", code != 0 and "v9.10.0 is here, and which release is the newest can't be seen from here, "
          "and this script brings " + TAG in said and "Nothing was changed" in said, said)
    check("  and nothing is changed", everything(h) == before)
    refused("the newest can't be seen, and the installer is no release's", "could not find the newest release", right, script=of_clone, NO_LATEST="1")
    refused("its own release with a swapped file", "is not the file that was signed", swapped, script=of_release, NO_LATEST="1")
    h = home("own")
    code, said = install(h, right, script=of_release, NO_LATEST="1")
    check("a release's installer takes its own release where the newest can't be seen, and says so", code == 0 and "so this installs " + TAG in said and "error: 403" not in said
          and "signature is right: built by %s from %s" % (NAME, TAG) in said, said)

    if not WINDOWS:
        joins(right, swapped)
    print("%d failed" % len(failed))
    return 1 if failed else 0


def joins(right, swapped):
    """join.sh as the release job stamps it: it takes only the install.sh it came with."""
    script = read(os.path.join(REPO, "join.sh")).decode()
    ours = read(os.path.join(REPO, "install.sh"))
    for d in (right, swapped):
        replace(os.path.join(d, "install.sh"), ours)
    stamp = script.replace('RELEASE="" INSTALL_SHA256=""', "RELEASE=%s INSTALL_SHA256=%s" % (TAG, hashlib.sha256(ours).hexdigest()))
    check("join.sh has the line that the release job fills in", stamp != script)

    def join(h, served, text, *options):
        p = subprocess.run(["bash", "-s", "--"] + list(options), input=text.encode(), env=env_of(h, served), stdout=subprocess.PIPE,
                           stderr=subprocess.STDOUT, timeout=600, cwd=W)
        return p.returncode, p.stdout.decode("utf-8", "replace")

    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    assert port != 8787
    start = ["--start", "alice", "--no-service", "--no-test", "--api", "127.0.0.1:%d" % port]
    other = folder("other", right)
    replace(os.path.join(other, "install.sh"), ours + b"\n")
    for what, served, text, words, more in (
            ("another install.sh", other, stamp, "is not the one this join.sh came with", []),
            ("another install.sh in a folder", "", stamp, "is not the one this join.sh came with", ["--from", other]),
            ("a swapped file", swapped, stamp, "is not the file that was signed. Nothing was changed", []),
            ("a folder that is another version", "", stamp.replace("RELEASE=" + TAG, "RELEASE=v9.9.9"), "not for v9.9.9", ["--from", right]),
            ("an older version than it can set up", right, stamp, "not v0.5.2. Nothing was installed", ["--ref", TAG]),
            ("a branch", right, stamp, "not main. Nothing was installed", ["--ref", "main"]),
            ("the installer's word for it, --tag, too", right, stamp, "not main. Nothing was installed", ["--tag", "main"]),
            ("a join.sh that isn't a release's", right, script, "releases/latest/download/join.sh", [])):
        h = home("join-" + what.replace(" ", "-"))
        code, said = join(h, served, text, *start, *more)
        check("join.sh refuses " + what, code != 0 and words in said, said)
        check("  and only its log is left behind", set(everything(h)) == {os.path.join(".currents", "join.log")}, sorted(everything(h))[:20])
    if "--no-node" in sys.argv:
        return
    h = home("join")
    try:
        code, said = join(h, "", stamp, *start, "--from", right)   # as somebody tries a draft
        # What comes after is for a program as new as join.sh, which stops at this older one and says so.
        check("join.sh installs a folder with a right signature, and says so", "currents: signature is right: built by %s from %s" % (NAME, TAG) in said
              and os.path.exists(os.path.join(h, ".local", "bin", "currents-node")) and (code == 0 or "is older than this script" in said), said)
    finally:
        pid = os.path.join(h, ".currents", "node", "node.pid")
        if os.path.exists(pid):
            pid = int(read(pid))
            os.kill(pid, signal.SIGTERM)
            for _ in range(100):   # until it has ended, or its folder can't go
                if subprocess.run(["ps", "-p", str(pid)], stdout=subprocess.DEVNULL).returncode:
                    break
                time.sleep(0.2)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))   # stopped: tidy up as well
    try:
        sys.exit(main())
    finally:
        shutil.rmtree(W, ignore_errors=True)

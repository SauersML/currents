#!/usr/bin/env python3
"""The installers take a release only with its right signature, and a refused one changes nothing: the files of v0.5.2 with
its real signature, as the installers find them, then with something wrong. On Windows install.ps1, elsewhere install.sh and
join.sh. GitHub's downloads come from a folder here (what isn't in it, from GitHub), a server here says which release is the
newest, and each run has a home of its own.

  python3 tests/signed_install.py [--no-node] [--pwsh]
  python3 tests/signed_install.py --strange DIST TAG [--pwsh]

--no-node  without the last case, in which join.sh starts a node
--pwsh     on Windows: with PowerShell 7 and not with Windows PowerShell
--strange  only that nothing is taken from the folder it is started in, by the signed files of TAG in DIST, its installer among them
"""
import one_process  # noqa: F401 - no signal reaches more than the process it is for
import base64
import hashlib
import http.server
import os
import platform
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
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
SCRIPT = os.path.join(REPO, INSTALLER)
failed = []


class Latest(http.server.BaseHTTPRequestHandler):
    """github.com's page of the newest release: it leads to the page of Latest.tag."""
    tag = TAG
    asked = []   # what was asked for that only the settings in a strange folder name

    def do_HEAD(self):
        there = self.path.endswith("/releases/latest")
        self.send_response(302 if there else 200)
        if there:
            self.send_header("Location", self.path[:-len("latest")] + "tag/" + Latest.tag)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_GET(self):
        if self.path.startswith("/strange/"):   # Windows PowerShell also asks here for a signature that a test left out
            Latest.asked.append(self.path)
        self.send_error(404)

    def log_message(self, *_):
        pass


GITHUB = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Latest)
threading.Thread(target=GITHUB.serve_forever, daemon=True).start()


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
    env.update(HOME=h, SERVED=served, GITHUB_HERE="http://127.0.0.1:%d" % GITHUB.server_port, NO_PROXY="127.0.0.1", PYTHONUTF8="1", TMPDIR=tmp, TEMP=tmp, TMP=tmp)
    if WINDOWS:
        env.pop("PSMODULEPATH", None)   # PowerShell 7's, if that started this: Windows PowerShell takes its modules for its own
        env.update(USERPROFILE=h, HOMEDRIVE=os.path.splitdrive(h)[0], HOMEPATH=os.path.splitdrive(h)[1])
    else:   # without uv, Claude Code or Codex: only what a new computer has
        env["PATH"] = os.path.join(W, "bin") + ":/usr/bin:/bin:/usr/sbin:/sbin"
    return env


def install(h, served, *options, script=None, cwd=None, **env):
    script = script or SCRIPT
    if WINDOWS:
        fake = ("function Invoke-WebRequest([switch]$UseBasicParsing, [int]$TimeoutSec, [Parameter(Position=0)][string]$Uri, [string]$OutFile) { "
                "$f = Join-Path $env:SERVED ($Uri -split '/')[-1]; "
                "if (Test-Path $f) { Copy-Item $f $OutFile } else { Microsoft.PowerShell.Utility\\Invoke-WebRequest -UseBasicParsing $Uri -OutFile $OutFile } }; "
                # What install.ps1 asks with [Net.WebRequest] is the page of the newest release.
                "Add-Type -IgnoreWarnings -TypeDefinition 'public class Here : System.Net.IWebRequestCreate { "
                "public System.Net.WebRequest Create(System.Uri u) { return System.Net.WebRequest.Create("
                "System.Environment.GetEnvironmentVariable(\"GITHUB_HERE\") + u.AbsolutePath); } }'; "
                "[void][Net.WebRequest]::RegisterPrefix('https://github.com/', (New-Object Here)); "
                # The installer's own downloads: a WebClient whose files come from the folder.
                "function New-Object { if ($args[0] -ne 'Net.WebClient') { return Microsoft.PowerShell.Utility\\New-Object @args }; "
                "$c = Microsoft.PowerShell.Utility\\New-Object Net.WebClient; "
                "$c | Add-Member -MemberType ScriptMethod -Name DownloadFileTaskAsync -Force -Value { param($uri, $to) "
                "$f = Join-Path $env:SERVED ([string]$uri -split '/')[-1]; "
                "if (Test-Path $f) { Copy-Item $f $to; [Threading.Tasks.Task]::FromResult($true) } "
                "else { (Microsoft.PowerShell.Utility\\New-Object Net.WebClient).DownloadFileTaskAsync([Uri]$uri, $to) } }; "
                "$c | Add-Member -MemberType ScriptMethod -Name OpenReadTaskAsync -Force -PassThru -Value { param($uri) "
                "$f = Join-Path $env:SERVED ([string]$uri -split '/')[-1]; "
                "if (Test-Path $f) { [Threading.Tasks.Task]::FromResult([IO.File]::OpenRead($f)) } "
                "else { (Microsoft.PowerShell.Utility\\New-Object Net.WebClient).OpenReadTaskAsync([Uri]$uri) } } }; ")
        said = " ".join({"--tag": "-Tag", "--from": "-From"}.get(o, "'%s'" % o) for o in options)
        argv = [SHELL, "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command",
                "$ErrorActionPreference = 'Stop'; " + fake + "& '%s' %s" % (script, said)]
    else:
        argv = ["bash", script] + list(options)
    p = subprocess.run(argv, env=dict(env_of(h, served), **env), cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=600)
    return p.returncode, " ".join(p.stdout.decode("utf-8", "replace").split())


def refused(what, words, served, *options, **env):
    h = home("refused")
    code, said = install(h, served, *options, **env)
    check("refused: " + what, code != 0 and words in said and "othing was changed" in said, said)
    check("  and nothing is left behind", not everything(h), sorted(everything(h))[:20])


def pretend(h, version):
    """A node's program in H that only says that it is VERSION."""
    there = os.path.join(h, ".local", "bin", "currents-node" + (".exe" if WINDOWS else ""))
    os.makedirs(os.path.dirname(there))
    if WINDOWS:
        make = ("Add-Type -OutputType ConsoleApplication -OutputAssembly '%s' -TypeDefinition "
                "'public class P { public static void Main() { System.Console.WriteLine(\"currents-node %s\"); } }'" % (there, version))
        subprocess.run(["powershell", "-NoProfile", "-EncodedCommand", base64.b64encode(make.encode("utf-16-le")).decode()], check=True, env=env_of(h, ""))
    else:
        write(there, ("#!/bin/sh\necho currents-node %s\n" % version).encode())
        os.chmod(there, 0o755)


def main():
    global SCRIPT, TAG
    if not WINDOWS:   # a curl that takes a release's files from the folder
        os.mkdir(os.path.join(W, "bin"))
        path = os.path.join(W, "bin", "curl")
        write(path, b"""#!/bin/bash
# A pair of -o FILE URL of a release is answered from $SERVED, with a 404 for what isn't there, and the page of the newest release by
# the server here; anything else goes to the real curl.
args=("$@"); out="" rest=() left=0 rc=0 codes=""
for ((i = 0; i < ${#args[@]}; i++)); do
    case "${args[i]}" in
        -o) out="${args[i+1]}"; i=$((i + 1)) ;;
        https://*/releases/download/*)
            if [ -f "$SERVED/${args[i]##*/}" ]; then cp "$SERVED/${args[i]##*/}" "$out"; codes="$codes 200"; else rc=22; codes="$codes 404"; fi ;;
        https://github.com/*/releases/latest)
            if [ -n "$NO_LATEST" ]; then echo "curl: (22) The requested URL returned error: 403" >&2; exit 22; fi
            rest+=(-o "$out" "$GITHUB_HERE/${args[i]#https://github.com/}"); left=1 ;;
        https://*) rest+=(-o "$out" "${args[i]}"); left=1 ;;
        *) rest+=("${args[i]}") ;;
    esac
done
if [ "$left" = 1 ]; then exec /usr/bin/curl "${rest[@]}"; fi
case " $* " in *http_code*) printf '%s\n' $codes ;; esac
case "$1" in -f*) exit $rc ;; esac
""")
        os.chmod(path, 0o755)

    if "--strange" in sys.argv:
        dist, TAG = sys.argv[sys.argv.index("--strange") + 1:][:2]
        dist = os.path.abspath(dist)
        SCRIPT = os.path.join(dist, INSTALLER)
        strange(dist, folder("unsigned", dist, without=["release.sigstore.json"]))
        print("%d failed" % len(failed))
        return 1 if failed else 0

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
    if not WINDOWS:   # #270: a new computer without uv makes one Python environment, and nothing is fetched twice
        counted, log = os.path.join(W, "counted"), os.path.join(W, "python.log")
        os.mkdir(counted)
        real = shutil.which("python3", path=env_of(h, "")["PATH"])
        write(os.path.join(counted, "python3"), ("#!/bin/sh\necho \"$*\" | tr '\\n' ' ' >>'%s'; echo >>'%s'\nexec '%s' \"$@\"\n" % (log, log, real)).encode())
        os.chmod(os.path.join(counted, "python3"), 0o755)
        h1 = os.path.join(h, "one")   # beside the first, which goes on being updated below
        os.mkdir(h1)
        code, once = install(h1, right, "--tag", TAG, PATH=counted + os.pathsep + env_of(h, "")["PATH"])
        made = [line for line in read(log).decode().splitlines() if "-m venv" in line]
        check("without uv one Python environment is made, not two", code == 0 and len(made) == 1, once + "\n" + "\n".join(made))
        shutil.rmtree(h1)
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

    refused("an own Python package index that doesn't answer", "from pypi.org: ", right, "--tag", TAG, PIP_INDEX_URL="http://127.0.0.1:9", PIP_RETRIES="0",
            UV_DEFAULT_INDEX="http://127.0.0.1:9", UV_HTTP_RETRIES="0")
    if not WINDOWS:   # neither the packages' own files nor pip
        refused("no way to the Python package index", "from pypi.org: ", right, "--tag", TAG, HTTPS_PROXY="http://127.0.0.1:9", PIP_RETRIES="0")
    if WINDOWS:
        system = os.environ["SystemRoot"] + "\\System32"
        shells = os.path.dirname(shutil.which(SHELL))
        refused("no Python", "winget install", right, "--tag", TAG, PATH=";".join((system, shells)))

    # Without --tag: only a finished release, and none that is older than what is here.
    for tag in ("v9.10.0-rc1", "v9.10.0+1", "v9.10", "v9.10.0.1"):
        Latest.tag = tag
        refused("%s as the newest release" % tag, "the newest release is said to be %s, which is not a finished one" % tag, "")
    Latest.tag = "nothing"
    code, said = install(home("none"), "")
    check("refused: a page that names no release", code != 0 and "could not find the newest release" in said, said)
    h = home("newer")
    pretend(h, "9.10.0")
    newer, before = h, everything(h)
    for tag, words in (("v9.9.11", "v9.10.0 is here, and the newest release is said to be v9.9.11"),
                       ("v9.9.11+1", "not a finished one"), ("v9.10.0-rc1", "not a finished one"), ("v9.11.0-rc1", "not a finished one")):
        Latest.tag = tag
        code, said = install(h, "")
        check("refused: %s as the newest release, where 9.10.0 is" % tag, code != 0 and words in said and "Nothing was changed" in said, said)
        check("  and nothing is changed", everything(h) == before)
    Latest.tag = TAG
    for version in ("0.4.10", "0.5.2-rc1", "0.5.2"):
        h = home("older")
        pretend(h, version)
        code, said = install(h, right)
        check("the newest release installs over %s" % version, code == 0 and "signature is right: built by %s from %s" % (NAME, TAG) in said, said)
    h = home("back")
    pretend(h, "9.10.0")
    code, said = install(h, right, "--tag", TAG)
    check("and an older one over a newer one by name", code == 0 and "signature is right" in said, said)

    # A network that lets the downloads through and refuses the page of the newest release, as claude.ai's sandbox does.
    h = home("newest")
    pretend(h, "9.10.0")
    before = everything(h)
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

    trial = os.path.join(W, "of-trial" + os.path.splitext(INSTALLER)[1])
    write(trial, read(of_release).replace(TAG.encode(), b"v9.9.12-rc1"))
    for version, newer in (("9.9.12", True), ("9.9.12-rc2", True), ("9.10.0", True), ("9.9.11", False), ("9.9.12-rc1", False)):
        h = home("trial-over")
        pretend(h, version)
        before = everything(h)
        code, said = install(h, right, script=trial, NO_LATEST="1")
        check("a trial's installer %s %s" % ("doesn't replace" if newer else "goes on over", version), code != 0 and ("v%s is here" % version in said) == newer
              and everything(h) == before, said)
    code, said = install(home("trial"), right, script=trial, NO_LATEST="1")
    check("a trial's installer goes on to its own files there, and refuses those of another release", code != 0 and "so this installs v9.9.12-rc1" in said
          and "not a finished one" not in said, said)

    strange(right, now)
    if not WINDOWS:
        joins(right, swapped)
    print("%d failed" % len(failed))
    return 1 if failed else 0


def strange(right, now):
    """In somebody else's repository nothing of it is run or read: no module, no program, no settings for uv."""
    marks = os.path.join(W, "marks")
    there = "http://127.0.0.1:%d/strange" % GITHUB.server_port
    wheel = "pycparser @ %s/pycparser-3.12-py3-none-any.whl#sha256=%s" % (there, "0" * 64)
    settings = {"uv.toml": 'index-url = "%s"\n[pip]\nverify-hashes = false\n' % there,
                "pyproject.toml": '[project]\nname = "x"\nversion = "1"\n[tool.uv]\nindex-url = "%s"\noverride-dependencies = ["%s"]\n' % (there, wheel)}

    def plant(folder, files, modules):
        os.makedirs(folder, exist_ok=True)
        for m in modules:
            write(os.path.join(folder, m + ".py"), ("open(%r, 'a').write(%r)\n" % (marks, m + " ")).encode())
        for f in files:
            write(os.path.join(folder, f), settings[f].encode())
        for f in ("uv", "python", "python3", "py", "currents", "currents-node", "a-python"):
            path = os.path.join(folder, f + (".cmd" if WINDOWS else ""))
            write(path, (('@echo %s >> "%s"\r\n' if WINDOWS else "#!/bin/sh\necho %s >>'%s'\n") % (f, marks)).encode())
            os.chmod(path, 0o755)
        write(os.path.join(folder, ".python-version"), (path + "\n").encode())

    def left():
        found = (read(marks).decode().split() if os.path.exists(marks) else []) + Latest.asked
        del Latest.asked[:]
        if os.path.exists(marks):
            os.remove(marks)
        return found

    late = ["pip", "venv", "json", "ssl", "argparse", "subprocess", "ensurepip", "cryptography", "tempfile"]
    early = ["site", "os", "encodings", "codecs", "runpy"]
    one, two, three = (os.path.join(W, "repository " + n) for n in ("one", "two", "three"))
    plant(one, ["uv.toml", "pyproject.toml"], late + early)
    plant(two, ["pyproject.toml"], late + early)
    plant(three, [], late)
    shutil.copytree(now, os.path.join(one, "release"), copy_function=link)
    path = env_of(W, "")["PATH"]
    uv = shutil.which("uv")
    if not uv:
        subprocess.run([sys.executable, "-m", "venv", os.path.join(W, "uv")], check=True)
        uv = os.path.join(W, "uv", "Scripts" if WINDOWS else "bin", "uv" + (".exe" if WINDOWS else ""))
        subprocess.run([os.path.join(os.path.dirname(uv), "python"), "-m", "pip", "install", "-q", "uv"], check=True)
    programs = os.path.join(W, "programs")
    os.mkdir(programs)
    shutil.copy(uv, programs)
    with_uv = programs + os.pathsep + path
    without = os.pathsep.join(d for d in path.split(os.pathsep) if d and not any(os.path.exists(os.path.join(d, "uv" + e)) for e in ("", ".exe")))
    empty = os.pathsep + os.path.join(W, "nowhere")
    names = os.path.join(W, "names.txt")
    write(names, (wheel + "\n").encode())
    for what, folder, options, env in (
            ("without uv", one, ("--tag", TAG), dict(PATH=without)),
            ("without uv, with an empty entry in PYTHONPATH", one, ("--tag", TAG), dict(PATH=without, PYTHONPATH=empty)),
            ("without uv, with variables for pip", one, ("--from", "release"), dict(PATH=without, PIP_CONSTRAINT=names)),
            ("with uv", one, ("--tag", TAG), dict(PATH=with_uv)),
            ("with uv and a pyproject.toml alone", two, ("--tag", TAG), dict(PATH=with_uv, PYTHONPATH=empty)),
            ("with uv, with variables for it", one, ("--from", "release"), dict(PATH=with_uv, UV_OVERRIDE=names, UV_NO_VERIFY_HASHES="1", UV_PROJECT=two))):
        h = home("strange")
        code, said = install(h, right, *options, cwd=folder, **env)
        check("in a strange folder, %s: it installs" % what, code == 0, said)
        found = left()
        check("  and nothing of the folder is run or read", not found, found)
    # Settings of the user's own go on: they may name the only package index that can be reached. The hashes hold all the same.
    own = os.path.join(h, "AppData", "Roaming") if WINDOWS else os.path.join(h, ".config")
    os.makedirs(os.path.join(own, "uv"))
    write(os.path.join(own, "uv", "uv.toml"), settings["uv.toml"].encode())
    h2 = os.path.join(h, "2")   # a second home beside the settings, so that the package has to be fetched
    os.makedirs(h2)
    code, said = install(h2, right, "--from", "release", cwd=one, PATH=with_uv, UV_NO_CACHE="1", **{"APPDATA" if WINDOWS else "XDG_CONFIG_HOME": own})
    found = left()
    check("uv's settings of the user's own name the package index", code != 0 and found and all(x.startswith("/strange/") for x in found), said + str(found))
    # The folder where temporary folders are made may be everybody's, too.
    plant(env_of(W, "")["TMPDIR"], ["uv.toml", "pyproject.toml"], [])
    h = home("strange")
    code, said = install(h, right, "--from", "release", cwd=one, PATH=with_uv)
    found = left()
    check("settings beside the temporary folder are not read", code == 0 and not found, said + str(found))

    share, bins = os.path.join(h, ".local", "share", "currents"), os.path.join(h, ".local", "bin")
    python = os.path.join(share, "venv", "Scripts" if WINDOWS else "bin", "python" + (".exe" if WINDOWS else ""))
    command = os.path.join(bins, "currents")
    if WINDOWS:   # a release before 0.5.13 has only the .cmd, also when today's installer installs it
        command += ".exe" if os.path.exists(command + ".exe") else ".cmd"
    for what, folder, argv in (("the command", one, [command]),
                               ("the client by its path", three, [python, os.path.join(share, "currents.py")])):
        p = subprocess.run(argv + ["--help"], cwd=folder, env=dict(env_of(h, ""), PYTHONPATH=empty), stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        found = left()
        check("in a strange folder, %s takes nothing from it" % what, p.returncode == 0 and not found, p.stdout.decode("utf-8", "replace")[-500:] + str(found))


def joins(right, swapped):
    """join.sh as the release job stamps it: it takes only the install.sh it came with."""
    script = read(os.path.join(REPO, "join.sh")).decode()
    ours = read(os.path.join(REPO, "install.sh"))
    for d in (right, swapped):
        replace(os.path.join(d, "install.sh"), ours)
    stamp = script.replace('RELEASE="" INSTALL_SHA256=""', "RELEASE=%s INSTALL_SHA256=%s" % (TAG, hashlib.sha256(ours).hexdigest()))
    check("join.sh has the line that the release job fills in", stamp != script)
    made = folder("made", None)
    write(os.path.join(made, "join.sh"), script.encode())
    write(os.path.join(made, "install.sh"), ours)
    subprocess.run([sys.executable, os.path.join(REPO, ".github", "stamp_join.py"), TAG, made], check=True)
    whole = read(os.path.join(made, "join.sh")).decode()   # as the release job makes it, with install.sh in it
    without = folder("without", right, without=["install.sh"])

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
            ("an install.sh in it that was changed", without, whole.replace('REPO="${CURRENTS_REPO', '#\nREPO="${CURRENTS_REPO'), "is not the one this join.sh came with", []),
            ("a swapped file", swapped, whole, "is not the file that was signed. Nothing was changed", []),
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

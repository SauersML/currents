#!/usr/bin/env python3
"""Parts of the installers, taken out of install.sh and install.ps1 as they stand: a download that breaks off is fetched again and never
taken for a whole file; a file that a release doesn't have is left out; each download has its own time; when one part fails, nothing
goes on in the background; on Windows an environment that is in use gets its new packages. A server here stands for GitHub.

  python3 tests/installer.py [--workdir DIR]
"""
import http.server
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WINDOWS = os.name == "nt"
failed = []
WHOLE = b"whole " * 20000


def check(what, ok, said=""):
    print("%s %s%s" % ("PASS" if ok else "FAIL", what, "" if ok else "  " + str(said)[-900:]), flush=True)
    if not ok:
        failed.append(what)


class Files(http.server.BaseHTTPRequestHandler):
    breaks = {}   # name -> how often its line still breaks off after some bytes
    asked = []

    def do_GET(self):
        name = self.path.rpartition("/")[2]
        Files.asked.append(name)
        if name.startswith("reset") and Files.asked.count(name) == 1:   # as on a line that is full: no answer at all
            self.close_connection = True
            return None
        if name.startswith("missing"):
            return self.send_error(404)
        self.send_response(200)
        self.send_header("Content-Length", str(len(WHOLE)))
        self.end_headers()
        if name.startswith("never") or name.startswith("still") and Files.asked.count(name) == 1:
            time.sleep(60)
        cut = Files.breaks.get(name, 0)
        if cut:
            Files.breaks[name] = cut - 1
        try:
            self.wfile.write(WHOLE[:17] if cut else WHOLE)
        except OSError:
            pass
        self.close_connection = True

    def log_message(self, *a):
        pass


def text_of(name):
    with open(os.path.join(REPO, name), encoding="utf-8") as f:
        return f.read()


def whole(folder, name):
    try:
        with open(os.path.join(folder, name), "rb") as f:
            return f.read() == WHOLE
    except OSError:
        return False


def shell(base, work):
    script = text_of("install.sh").replace("--speed-time 30", "--speed-time 3")

    def part(start, end):
        m = re.search(r"(?ms)^%s.*?^%s" % (start, end), script)
        assert m, start
        return m[0] + "\n"
    head = ("set -euo pipefail\nFROM='' REPO=x TAG=v1 base='%s' tmp=\"$1\"\nmkdir -p \"$tmp\"\ndie() { echo \"error: $*\" >&2; exit 1; }\n" % base
            + part(r"CURL=", r"") .split("\n")[0] + "\n" + part(r"tidy\(\)", r"trap tidy EXIT") + part(r"step\(\)", r"get_program\(\)").rpartition("\nif [ -n \"$FROM\" ]")[0] + "\n")

    def run(name, body, **env):
        folder = os.path.join(work, name)
        keep = os.path.join(work, name + "-kept")
        p = subprocess.run(["bash", "-c", head + body + '\ncp -R "$tmp" "%s"\n' % keep, "x", folder], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                           stderr=subprocess.STDOUT, text=True, timeout=120, env=dict(os.environ, **env))
        return p.returncode, p.stdout, keep

    Files.breaks = {"once": 1}
    rc, out, there = run("a", "get_if_there once")
    check("a download that broke off is fetched again", rc == 0 and whole(there, "once"), out)
    Files.breaks = {"always": 99}
    rc, out, there = run("b", "get_if_there always")
    check("one that breaks off each time is said to be no download, not a wrong file", rc != 0 and "could not download" in out, (rc, out))
    Files.breaks = {"second": 1}
    rc, out, there = run("c", "get_if_there first missing-1 second")
    check("a file that isn't there is left out, beside one that broke off", rc == 0 and whole(there, "first") and whole(there, "second")
          and not os.path.exists(os.path.join(there, "missing-1")), out)

    Files.breaks = {"middle": 1}   # curl's exit code is that of the last file alone
    rc, out, there = run("g", "get_if_there one middle missing-1 last")
    check("one that broke off before others that arrived is noticed", rc == 0 and all(whole(there, n) for n in ("one", "middle", "last")), out)
    rc, out, there = run("f", "get_if_there reset-1 missing-1 fine\nget reset-2")
    check("a connection that ends before any answer is made again", rc == 0 and all(whole(there, n) for n in ("reset-1", "reset-2", "fine")), out)
    began = time.monotonic()
    rc, out, there = run("h", "get_if_there still-1 fine\nget still-2")
    check("a connection on which nothing comes any more is made again", rc == 0 and time.monotonic() - began < 45
          and all(whole(there, n) for n in ("still-1", "still-2", "fine")), (time.monotonic() - began, out))
    # The client's environment is there and right for the check, only older, and there is neither uv nor python3 to exchange its packages.
    own = os.path.join(work, "own", "venv", "bin")
    os.makedirs(own)
    with open(os.path.join(own, "python"), "w") as f:
        f.write('#!/bin/sh\ncase "$*" in *get_packages*) exit 1;; esac\n')
    os.chmod(os.path.join(own, "python"), 0o755)
    bare = os.path.join(work, "bare")
    os.mkdir(bare)
    for name in ("bash", "sh", "rm", "mkdir", "cat", "cp", "uname"):
        os.symlink(shutil.which(name), os.path.join(bare, name))
    rc, out, there = run("i", "WHAT_FOR='' os=Linux SHARE='%s'\n%s%s%sget_python" % (
        os.path.dirname(os.path.dirname(own)), part(r"need_python\(\)", r"\}"), part(r"find_python\(\)", r"\}"), part(r"get_python\(\)", r"\}")), PATH=bare)
    check("an older environment without uv and python3: said why, before anything is changed", rc != 0 and "needs Python" in out
          and not os.path.exists(os.path.join(there, "how")), (rc, out))
    compiled_once(work, script)
    one_environment(work, script)
    # The signature has no connection of its own: made while the program comes over a slow line, that one is refused.
    check("the signature comes with the other small files", re.search(r"(?m)^begin files get_if_there .*\brelease\.sigstore\.json\b", script)
          and "get_signature" not in script)

    # One part fails while another still downloads, on a computer without pkill.
    few = os.path.join(work, "few")
    os.mkdir(few)
    for name in ("bash", "sh", "curl", "rm", "mkdir", "cat", "cp", "sleep"):
        os.symlink(shutil.which(name), os.path.join(few, name))
    mark = "never-%d" % os.getpid()
    began = time.monotonic()
    rc, out, _ = run("d", "begin slow get_if_there %s\nsleep 1\nbegin bad false\nfinish bad 'the bad one'" % mark, PATH=few)
    took = time.monotonic() - began
    left = [line for line in subprocess.run(["ps", "-axww", "-o", "pid=,args="], capture_output=True, text=True).stdout.splitlines() if mark in line and "curl" in line]
    check("when one part fails, what still downloads ends with it", rc != 0 and not left and took < 20, (rc, took, left, out))

    # The packages' files: one fails, and the others don't go on.
    fetch = part(r"own_index\(\)", r"\}") + part(r"unpack_packages\(\)", r"\}")
    fake = "py=lists\nlists() { printf '%%s\\n' '%s/missing-2' '%s/%s-b'; }\n" % (base, base, mark)
    rc, out, _ = run("e", fetch + fake + "own_index() { return 1; }\nunpack_packages && echo unpacked || echo none\nsleep 0.5\n"
                     "ps -axww -o args= | grep -c '^curl .*%s-b' || true" % mark)
    check("a package's file that can't be had ends the others", rc == 0 and [line for line in out.splitlines() if line in ("unpacked", "none") or line.isdigit()] == ["none", "0"], out)   # bash may say "Terminated" in between


def compiled_once(work, script):
    """The command `currents` runs the client compiled, and never a compiled form of another one than the one that is there."""
    share, bins = os.path.join(work, "a home", "share"), os.path.join(work, "a home", "bin")
    os.makedirs(share)
    os.mkdir(bins)
    client, kept = os.path.join(share, "currents.py"), os.path.join(share, "__pycache__")
    os.makedirs(os.path.join(share, "venv", "bin"))
    with open(os.path.join(share, "venv", "bin", "python"), "w") as f:
        f.write("#!/bin/sh\nexec '%s' \"$@\"\n" % sys.executable)
    os.chmod(f.name, 0o755)
    part = re.search(r'(?ms)^start=.*?^EOF\nchmod 755 "\$BIN_DIR/currents"\n', script)
    keep = re.search(r"(?ms)^compile_client\(\) \{.*?^\}\n", script)
    if not (part and keep):
        return check("the command `currents` runs a client that is compiled once", False, "install.sh compiles nothing")
    text_ = "set -euo pipefail\nSHARE='%s' BIN_DIR='%s' venv='%s'\n" % (share, bins, os.path.join(share, "venv")) + keep[0] + part[0] + "compile_client\n"

    def write(what):
        with open(client, "w") as f:
            f.write("import sys\nprint(%r, sys.argv[1:], sys.flags.isolated, __file__)\n" % what)
        os.utime(client, (1700000000, 1700000000))   # each time the same time and size: only what is in it differs

    def install():
        return subprocess.run(["bash", "-c", "umask 000\n" + text_], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60)

    def says(*args):
        return subprocess.run([os.path.join(bins, "currents"), *args], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60).stdout
    write("one")
    p = install()
    there = os.listdir(kept) if os.path.isdir(kept) else []
    check("the client is compiled at the installation, into a folder that is only the user's",
          p.returncode == 0 and len(there) == 1 and os.stat(kept).st_mode & 0o777 == 0o700, (p.stdout, there))
    check("and runs with -I and what it is given", says("a b", "$c", "") == "one ['a b', '$c', ''] 1 %s\n" % client, says("a b", "$c", ""))
    before = os.stat(os.path.join(kept, there[0])).st_mtime_ns
    says()
    check("it isn't compiled again", os.stat(os.path.join(kept, there[0])).st_mtime_ns == before)
    write("two")   # as after an update or going back, by an installer that knows nothing of this
    check("another client of the same size and time is never run in the old one's form", says().startswith("two "), says())
    write("six")
    install()
    check("nor after an installation", says().startswith("six "), says())
    os.chmod(kept, 0o500)
    write("ten")
    check("a folder that can't be written to stops nothing", says().startswith("ten "), says())
    os.chmod(kept, 0o700)
    line = re.search(r'(?m)^start="(.*)"$', script)[1]
    with open(os.path.join(REPO, "clients", "currents.py"), encoding="utf-8") as f:
        check("it is started as the hooks start it", line == "".join(re.findall(r'"(.*?)"', re.search(r"(?ms)^START = \((.*?)\)\n", f.read())[1])), line)


def one_environment(work, script):
    """#270: the environment that was made for the check becomes the client's own. If it isn't right, or the release has other packages,
    one is made as before."""
    fn = "".join(m[0] for m in re.finditer(r"(?ms)^(own|new)_python\(\) \{.*?^\}\n", script))
    for name, same, right, earlier, want in (("a new computer", True, True, False, "checked "), ("an update", True, True, True, "checked "),
                                             ("one that is not right", True, False, True, "earlier made "), ("a release with other packages", False, True, False, "made "),
                                             ("such a release over an earlier one", False, True, True, "earlier made ")):
        base = os.path.join(work, "env " + name)
        os.makedirs(os.path.join(base, "tmp", "venv", "bin"))
        with open(os.path.join(base, "tmp", "venv", "bin", "python"), "w") as f:
            f.write("#!/bin/sh\nexit %d\n" % (0 if right else 1))
        os.chmod(f.name, 0o755)
        for file, text in (("requirements.txt", "a"), ("requirements-check.txt", "a" if same else "b"), ("venv/mark", "checked ")):
            with open(os.path.join(base, "tmp", file), "w") as f:
                f.write(text)
        venv = os.path.join(base, "venv")
        if earlier:
            os.mkdir(venv)
            with open(os.path.join(venv, "mark"), "w") as f:
                f.write("earlier ")
        p = subprocess.run(["bash", "-c", "set -euo pipefail\ntmp='%s' venv='%s' how=venv py=''\nmake_venv() { mkdir -p \"$1\"; printf 'made ' >>\"$1/mark\"; }\n%sown_python"
                            % (os.path.join(base, "tmp"), venv, fn)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60)
        with open(os.path.join(venv, "mark")) as f:
            got = f.read()
        left = [n for n in os.listdir(base) if n.startswith("venv.")]
        check("one Python environment, %s" % name, p.returncode == 0 and got == want and not left, (p.stdout, got, left))


def windows(base, work, exe):
    script = text_of("install.ps1").replace("$Quiet = 30 ", "$Quiet = 3 ")
    m = re.search(r"(?ms)^function Start-Download.*?^# A release file on its way", script)
    put = re.search(r"(?ms)^function Put-Packages.*?^\}", script)
    head = "$ErrorActionPreference = 'Stop'\nfunction Die([string]$m) { Write-Host \"error: $m\"; exit 1 }\n" + (m[0] if m else "") + "\n"

    def run(name, body):
        path = os.path.join(work, name + ".ps1")
        with open(path, "w", encoding="utf-8-sig") as f:
            f.write(head + body)
        p = subprocess.run([exe, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", path], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                           encoding="utf-8", errors="replace", timeout=180)
        return p.returncode, p.stdout
    at = lambda n: os.path.join(work, n)  # noqa: E731
    Files.breaks = {"once": 1}
    rc, out = run("a", "$r = Wait-Download (Start-Download '%s/once' '%s') 'it'; Write-Host \"got $r\"" % (base, at("once")))
    check("a download that broke off is fetched again", rc == 0 and "got True" in out and whole(work, "once"), out)
    rc, out = run("b", "$r = Wait-Download (Start-Download '%s/missing-1' '%s') 'it'; Write-Host \"got $r\"" % (base, at("missing-1")))
    check("a file that isn't there is left out", rc == 0 and "got False" in out, out)
    # Five minutes are over, as on a slow line, and one download breaks off.
    late = "$Began = [Diagnostics.Stopwatch]::StartNew()\n$Began | Add-Member -MemberType NoteProperty -Name Elapsed -Value ([TimeSpan]::FromSeconds(400)) -Force\n"
    Files.breaks = {"late": 1}
    rc, out = run("c", late + "$r = Wait-Download (Start-Download '%s/late' '%s') 'it'; Write-Host \"got $r\"" % (base, at("late")))
    check("a download that begins late has its own time", rc == 0 and "got True" in out and whole(work, "late"), out)

    began = time.monotonic()
    rc, out = run("s", "$r = Wait-Download (Start-Download '%s/still-%s' '%s') 'it'; Write-Host \"got $r\"" % (base, exe, at("still")))
    check("a download on which nothing comes any more is made again", rc == 0 and "got True" in out and whole(work, "still") and time.monotonic() - began < 45, out)

    # #270: the environment that was made for the check becomes the client's own, but not over one that is there.
    move = re.search(r"(?ms)^function Quiet.*?^\}\n", script)[0] + re.search(r"(?ms)^function Move-Venv.*?^\}\n", script)[0]
    subprocess.run([sys.executable, "-m", "venv", "--without-pip", at("checked venv")], check=True, timeout=120)
    ask = "$r = Move-Venv '%s' '%s'; Write-Host \"got $r\""
    rc, out = run("v", move + ask % (at("checked venv"), at("own venv")))
    said = subprocess.run([os.path.join(work, "own venv", "Scripts", "python.exe"), "-I", "-c", "import sys; print(sys.prefix)"], stdout=subprocess.PIPE, text=True, timeout=60).stdout.strip() if "got True" in out else ""
    check("one Python environment: the one for the check goes on as the client's", rc == 0 and os.path.normcase(os.path.realpath(said)) == os.path.normcase(os.path.realpath(at("own venv")))
          and not os.path.exists(at("checked venv")), (rc, out, said))
    os.makedirs(at("another"))
    rc, out = run("w1", move + ask % (at("another"), at("own venv")))
    check("one that is there stays", rc == 0 and "got False" in out and os.path.exists(at("another")) and os.path.exists(os.path.join(work, "own venv", "Scripts", "python.exe")), out)
    os.rename(at("own venv"), at("kept venv"))
    rc, out = run("w2", move + ask % (at("another"), at("own venv")))
    check("one that doesn't run is not taken", rc == 0 and "got False" in out and not os.path.exists(at("own venv")), out)
    os.makedirs(os.path.join(work, "third", "Scripts"))
    with open(os.path.join(work, "third", "Scripts", "python.exe"), "w") as f:
        f.write("cut off")
    rc, out = run("w3", move + ask % (at("third"), at("own venv")))
    check("nor one whose python is no program", rc == 0 and "got False" in out and not os.path.exists(at("own venv")), out)

    # The installer waits for the program twice: it comes once.
    for name, times in (("twice", 1), ("late-twice", 2)):
        Files.breaks = {"late-twice": 1}
        del Files.asked[:]
        rc, out = run("w", "$d = Start-Download '%s/%s' '%s'; $a = Wait-Download $d 'it'; $b = Wait-Download $d 'it'; Write-Host \"got $a $b\"" % (base, name, at(name)))
        check("waited for twice, a file is fetched once" + (", also after a new try" if times == 2 else ""),
              rc == 0 and "got True True" in out and whole(work, name) and len(Files.asked) == times, (Files.asked, out))

    # New packages while a program of the environment runs that has the old ones open.
    share, new = os.path.join(work, "share"), os.path.join(work, "new")
    lib = os.path.join(share, "venv", "Lib", "site-packages")
    for folder, version in ((lib, "1"), (new, "2")):
        os.makedirs(os.path.join(folder, "pack"))
        os.makedirs(os.path.join(folder, "pack-%s.dist-info" % version))
        for f in ("pack/__init__.py", "pack-%s.dist-info/METADATA" % version):
            with open(os.path.join(folder, *f.split("/")), "w") as g:
                g.write("version = %s\n" % version)
        shutil.copy(os.path.join(sys.base_prefix, "DLLs", "_ctypes.pyd"), os.path.join(folder, "pack", "part.pyd"))
        with open(os.path.join(folder, "pack", "part.pyd"), "ab") as g:
            g.write(version.encode())
    holder = subprocess.Popen([sys.executable, "-c", "import ctypes, sys; ctypes.WinDLL(sys.argv[1]); print('open', flush=True); sys.stdin.read()",
                               os.path.join(lib, "pack", "part.pyd")], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    try:
        holder.stdout.readline()
        rc, out = run("d", "$Share = '%s'\n%s\nPut-Packages '%s' '%s'\nWrite-Host 'put'" % (share, put[0] if put else "", new, lib))
        with open(os.path.join(lib, "pack", "__init__.py")) as f, open(os.path.join(lib, "pack", "part.pyd"), "rb") as g:
            now = f.read(), g.read()[-1:]
        check("packages in use are replaced", rc == 0 and "put" in out and now == ("version = 2\n", b"2") and sorted(os.listdir(lib)) == ["pack", "pack-2.dist-info"],
              (rc, out, now, os.listdir(lib)))
    finally:
        holder.stdin.close()
        holder.wait()


def half_an_environment(work):
    # An installation that broke off while the packages were exchanged: the next one must not take what is left for the check.
    folder = os.path.join(work, "half")
    os.makedirs(os.path.join(folder, "cryptography"))
    for name, text in (("__init__.py", "__version__ = '99.0'\n"), ("x509.py", "import part_of_cffi\n")):
        with open(os.path.join(folder, "cryptography", name), "w") as f:
            f.write(text)

    def usable(code):
        return subprocess.run([sys.executable, "-S", "-B", "-c", code], env=dict(os.environ, PYTHONPATH=folder), cwd=work, stderr=subprocess.DEVNULL).returncode == 0
    for name in ("install.sh", "install.ps1"):
        code = re.search(r"""(["'])([^"'\n]*\bimport cryptography, sys; sys\.exit\(.*? < 42\))\1""", text_of(name))
        code = code[2] if code else "import nothing_found"
        half = usable(code)
        with open(os.path.join(folder, "part_of_cffi.py"), "w"):
            pass
        whole_one = usable(code)
        os.unlink(os.path.join(folder, "part_of_cffi.py"))
        check("%s: an environment with half of its packages isn't used for the check, a whole one is" % name, whole_one and not half, (code, whole_one, half))


def main():
    with tempfile.TemporaryDirectory() as work:
        half_an_environment(work)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Files)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = "http://127.0.0.1:%d" % server.server_port
    if not WINDOWS:
        with tempfile.TemporaryDirectory() as work:
            shell(base, work)
    for exe in ("powershell", "pwsh") if WINDOWS else ():
        if shutil.which(exe):
            print("---- " + exe)
            with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as work:
                windows(base, work, exe)
    print("%d failed" % len(failed))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())

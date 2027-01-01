#!/usr/bin/env python3
"""Parts of the installers, taken out of install.sh and install.ps1 as they stand: a download that breaks off is fetched again and never
taken for a whole file; a file that a release doesn't have is left out; each download has its own time; when one part fails, nothing
goes on in the background; whatever fails while the client's Python environment is made, the installed client still runs; on Windows an environment that is in use gets its new packages. A server here stands for GitHub.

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

import suite_end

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
            + part(r"CURL=", r"") .split("\n")[0] + "\n" + part(r"full_disk\(\)", r"trap tidy EXIT") + part(r"step\(\)", r"get_program\(\)").rpartition("\nif [ -n \"$FROM\" ]")[0] + "\n")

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
    command_paths(work, script)
    old_commands(work, script)
    one_environment(work, script)
    old_one_answers(work, script)
    programs_stay(work, script)
    exchange_stops(work, script)
    names_the_folder(work, script)
    names_the_python(work, script)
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

    # On a full disk the reason of what failed is often lost, too: said at the end.
    rc, out, _ = run("j", "trap '' XFSZ\nulimit -f 100\nhead -c 900000 /dev/zero >\"$tmp/program\" 2>/dev/null || die 'the wrong sum'")
    check("where there is no room, that is said", rc != 0 and "no room left on the disk with %s." % work in out, out)
    rc, out, _ = run("k", "trap '' XFSZ\nulimit -f 100\nhead -c 900000 /dev/zero >\"$tmp/program\" 2>/dev/null || true\nlisted() { echo another; }\nsum() { echo one; }\n%s\nright_sum program" % part(r"right_sum\(\)", r"\}"))
    check("a file that was cut off by that isn't called a wrong one", rc != 0 and "no room left on the disk with %s." % work in out and "mismatch" not in out, out)
    rc, out, _ = run("l", "die 'the wrong sum'")
    check("and only there", rc != 0 and "wrong sum" in out and "no room" not in out, out)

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
    part = re.search(r'(?ms)^start=.*?^EOF\nchmod 755 "\$new_command"\n', script)
    keep = re.search(r"(?ms)^compile_client\(\) \{.*?^\}\n", script)
    if not (part and keep):
        return check("the command `currents` runs a client that is compiled once", False, "install.sh compiles nothing")
    text_ = "set -euo pipefail\nSHARE='%s' BIN_DIR='%s' venv='%s'\nnew_command=\"$BIN_DIR/currents\"\n" % (share, bins, os.path.join(share, "venv")) + keep[0] + part[0] + "compile_client \"$SHARE\"\n"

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
    # No room for all of it: Python writes a part and says nothing (`ulimit -f` does to a file what a full disk does).
    with open(client, "w") as f:
        f.write("print('big')\nmany = %r\n" % ["leaf %d" % n for n in range(40000)])
    p = subprocess.run(["bash", "-c", "trap '' XFSZ\n(ulimit -f 100\n%s) && echo whole || echo not whole" % text_], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60)
    check("a compiled form that was cut off for want of room is noticed, and does not stay", "not whole" in p.stdout and not os.listdir(kept), (p.stdout, os.listdir(kept)))
    check("and the client runs", says() == "big\n", says())
    line = re.search(r'(?m)^start="(.*)"$', script)[1]
    with open(os.path.join(REPO, "clients", "currents.py"), encoding="utf-8") as f:
        check("it is started as the hooks start it", line == "".join(re.findall(r'"(.*?)"', re.search(r"(?ms)^START = \((.*?)\)\n", f.read())[1])), line)


def command_paths(work, script):
    """The command and a new shell both need the literal name of the home folder."""
    home = os.path.join(work, """Pat's "$HOME" [one]""")
    bins, share = os.path.join(home, ".local", "bin"), os.path.join(home, ".local", "share", "currents")
    os.makedirs(bins)
    os.makedirs(os.path.join(share, "venv", "bin"))
    os.symlink(sys.executable, os.path.join(share, "venv", "bin", "python"))
    with open(os.path.join(share, "currents.py"), "w") as f:
        f.write('import os\nprint(__file__)\nprint(os.environ["PATH"])\n')
    command = re.search(r'(?ms)^start=.*?^EOF\nchmod 755 "\$new_command"\n', script)[0]
    profile = re.search(r'(?ms)^case ":\$PATH:" in.*?^esac\n', script)[0]
    body = ('set -euo pipefail\nsay() { :; }\nBIN_DIR="$HOME/.local/bin" SHARE="$HOME/.local/share/currents"\n'
            'venv="$SHARE/venv" new_command="$BIN_DIR/currents"\n' + command + profile + profile)
    env = dict(os.environ, HOME=home, SHELL="/bin/sh", PATH="/usr/bin:/bin")
    subprocess.run(["bash", "-c", body], env=env, check=True, timeout=60)
    p = subprocess.run(["/bin/sh", "-c", '. "$HOME/.profile" && currents'], env=env, capture_output=True, text=True, timeout=60)
    check("a home with quotes and a dollar sign: the shell and the command each put the right folder on PATH once",
          p.returncode == 0 and p.stdout.splitlines() == [os.path.join(share, "currents.py"), os.pathsep.join((bins, bins, env["PATH"]))],
          (p.stdout, p.stderr))


def old_commands(work, script):
    """Only the old installer's own commands become links to Currents."""
    part = re.search(r'(?ms)^# The old commands,.*?(?=^# Hooks, scripts)', script)[0]
    body = 'set -euo pipefail\nsay() { echo "$*"; }\nBIN_DIR="$HOME/bin" old_or_new=currents\n' + part
    for kind in ("link", "script", "installed"):
        home = os.path.join(work, "old " + kind)
        bins = os.path.join(home, "bin")
        os.makedirs(bins)
        names = (("islandmail", b"# installed by install.sh\n"), ("islandmail-node", b"\x00islandmail-node keygen SEED_FILE\n"))
        for name, old in names:
            path = os.path.join(bins, name)
            if kind == "link":
                os.symlink("mine", path)
            else:
                with open(path, "wb") as f:
                    f.write(old if kind == "installed" else b"#!/bin/sh\necho mine\n")
        p = subprocess.run(["bash", "-c", body], env=dict(os.environ, HOME=home), capture_output=True, text=True, timeout=60)
        for name, _ in names:
            path = os.path.join(bins, name)
            want = {"link": "mine", "script": "#!/bin/sh\necho mine\n", "installed": name.replace("islandmail", "currents")}[kind]
            got = os.readlink(path) if os.path.islink(path) else text_of(path)
            check("%s: %s" % (name, kind), p.returncode == 0 and got == want, (got, p.stdout, p.stderr))
    # The new version is in place by then, so a link that can't be made is said, and the installer goes on.
    for what, no in (("link", 'ln() { return 1; }\n'), ("move", 'mv() { return 1; }\n')):
        home = os.path.join(work, "old no " + what)
        os.makedirs(os.path.join(home, "bin"))
        with open(os.path.join(home, "bin", "islandmail"), "w") as f:
            f.write("# installed by install.sh\n")
        p = subprocess.run(["bash", "-c", no + body + "echo went on\n"], env=dict(os.environ, HOME=home), capture_output=True, text=True, timeout=60)
        notes = ["note: %s could not be led to %s" % (os.path.join(home, "bin", old), new)
                 for old, new in (("islandmail-node", "currents-node"), ("islandmail", "currents"))]
        check("an old command whose %s fails: the installer says so and goes on" % what,
              p.returncode == 0 and p.stdout.splitlines() == notes + ["went on"], (p.returncode, p.stdout, p.stderr))


def one_environment(work, script):
    """#270: the environment that was made for the check becomes the client's own. If it isn't right, or the release has other packages,
    one is made as before."""
    fn = "".join(m[0] for m in re.finditer(r"(?ms)^(?:(?:own|new)_python|exchange)\(\) \{.*?^\}\n", script))
    for name, same, right, earlier, want in (("a new computer", True, True, False, "checked "), ("an update", True, True, True, "checked "),
                                             ("one that is not right", True, False, True, "made "), ("a release with other packages", False, True, False, "made "),
                                             ("such a release over an earlier one", False, True, True, "made ")):
        base = os.path.join(work, "env " + name)
        os.makedirs(os.path.join(base, "tmp", "venv", "bin"))
        with open(os.path.join(base, "tmp", "venv", "bin", "python"), "w") as f:
            f.write("#!/bin/sh\ncase \"$*\" in *ctypes*) exit 1 ;; esac\nexit %d\n" % (0 if right else 1))   # no exchange in one step
        os.chmod(f.name, 0o755)
        for file, text in (("requirements.txt", "a"), ("requirements-check.txt", "a" if same else "b"), ("venv/mark", "checked ")):
            with open(os.path.join(base, "tmp", file), "w") as f:
                f.write(text)
        venv = os.path.join(base, "venv")
        if earlier:
            os.mkdir(venv)
            with open(os.path.join(venv, "mark"), "w") as f:
                f.write("earlier ")
        p = subprocess.run(["bash", "-c", "set -euo pipefail\ntmp='%s' venv='%s' how=venv py=''\nmake_venv() { mkdir -p \"$1/bin\"; printf 'made ' >>\"$1/mark\"; printf '#!/bin/sh\\ncase \"$*\" in *ctypes*) exit 1 ;; esac\\n' >\"$1/bin/python\"; chmod 755 \"$1/bin/python\"; }\n%sown_python"
                            % (os.path.join(base, "tmp"), venv, fn)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60)
        with open(os.path.join(venv, "mark")) as f:
            got = f.read()
        left = [n for n in os.listdir(base) if n.startswith("venv.") and not (earlier and n == "venv.old")]   # that one goes when the programs are exchanged
        check("one Python environment, %s" % name, p.returncode == 0 and got == want and not left, (p.stdout, got, left))


PACKAGE = (("3.9.0", True), ("3.9.1", True), ("3.9.2", False), ("3.12.1", False), (None, False))   # the Python, and whether it is what's in the way


def right_reason(check_name, rc, out, version, python):
    ok = ("the Python here is %s," % version in out and "3.9.2 and newer" in out and "proxy" not in out) if python else ("proxy" in out and "no such host" in out and "3.9.2" not in out)
    check("no package for Python %s%s: it names %s" % (version or "that doesn't answer", check_name, "the Python" if python else "the network"), rc != 0 and ok and out.count("error: ") == 1, out)


def names_the_python(work, script):
    """There is no cryptography for Python 3.9.0 and 3.9.1: no proxy helps there."""
    fn = re.search(r"(?ms)^no_package\(\) \{.*?^\}\n", script)[0]
    with open(os.path.join(work, "pip.log"), "w") as f:
        f.write("no such host\n")
    path = os.path.join(work, "a python")
    for version, python in PACKAGE:
        with open(path, "w") as f:
            f.write("#!/bin/sh\n%s\n" % ("echo " + version if version else "exit 1"))
        os.chmod(path, 0o755)
        p = subprocess.run(["bash", "-c", "set -euo pipefail\ntmp='%s' WHAT_FOR=''\ndie() { echo \"error: $*\"; exit 1; }\ncut_off() { :; }\n%sfalse || no_package '%s'" % (work, fn, path)],
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60)
        right_reason("", p.returncode, p.stdout, version, python)


def old_one_answers(work, script):
    """Whatever stops the making of the client's environment, the one that is in use stays whole, and nothing of a new one is left."""
    def body(name):
        return re.search(r"(?ms)^%s\(\) \{[^\n]*\}[^\n]*\n|^%s\(\) \{.*?^\}\n" % (name, name), script)[0]
    fn = "".join(map(body, ("full_disk", "cut_off", "replace", "take_back", "tidy", "step", "begin", "finish", "need_python", "no_package", "find_python", "right_python", "make_venv", "own_python", "exchange", "new_python")))
    tools = os.path.join(work, "without uv")
    os.mkdir(tools)
    for name in ("bash", "sh", "rm", "mv", "cp", "cat", "cmp", "grep", "head", "tail", "sed", "mkdir", "chmod", "sleep", "kill"):
        if shutil.which(name):
            os.symlink(shutil.which(name), os.path.join(tools, name))

    def program(name, text):
        with open(os.path.join(tools, name), "w") as f:
            f.write("#!/bin/sh\n" + text)
        os.chmod(f.name, 0o755)

    def packages(folder, version):
        os.makedirs(os.path.join(folder, "cryptography"))
        for file, text in (("__init__.py", "__version__ = '%s'\n" % version), ("x509.py", "")):
            with open(os.path.join(folder, "cryptography", file), "w") as f:
                f.write(text)
    real = "exec '%s' \"$@\"\n" % sys.executable
    no_venv = "case \"$*\" in *'-m venv'*) echo 'No module named venv' >&2; exit 1 ;; esac\n" + real
    n = [0]

    def arrives(tmp, same=True):
        os.makedirs(tmp)
        packages(os.path.join(tmp, "packages"), "2")
        for file, text in (("requirements.txt", "cryptography==0.0.1\n"), ("requirements-check.txt", "cryptography==0.0.1\n" if same else "another"), ("get_packages.py", "")):
            with open(os.path.join(tmp, file), "w") as f:
                f.write(text)

    def play(how, same=True, python=real, before="", cut="", after="", **env):
        n[0] += 1
        base = os.path.join(work, "a home %d" % n[0])
        tmp, venv = os.path.join(base, "tmp"), os.path.join(base, "share", "venv")
        os.makedirs(os.path.dirname(venv))
        subprocess.run([sys.executable, "-I", "-m", "venv", "--without-pip", venv], check=True, timeout=120)   # as the installer has made them since v0.5.10
        packages(next(os.path.join(d, "site-packages") for d, folders, _ in os.walk(venv) if "site-packages" in folders), "1")
        arrives(tmp, same)
        program("python3", python)
        text = ("set -euo pipefail\nchanging='' placed=0 places=()\ncd '%s'\ntmp=$PWD SHARE='%s' venv='%s' os=Linux WHAT_FOR='' how=%s py=python3\ndie() { echo \"error: $*\" >&2; exit 1; }\n%s%s\n%s\n"
                "begin own own_python\n%sfinish own 'making it'\n%secho done\n" % (tmp, os.path.dirname(venv), venv, how, fn, "trap tidy EXIT", before, cut, after))
        p = subprocess.run(["bash", "-c", text], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=180,
                           env=dict(os.environ, PATH=tools, PIP_RETRIES="0", PIP_INDEX_URL="http://127.0.0.1:9/simple", **env))
        return p.returncode, p.stdout, answers(venv), sorted(f for f in os.listdir(os.path.dirname(venv))), venv, text

    def answers(venv):
        p = subprocess.run([os.path.join(venv, "bin", "python"), "-I", "-B", "-c", "from cryptography import x509, __version__; print(__version__)"],
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60) if os.path.exists(os.path.join(venv, "bin", "python")) else None
        return p.stdout.strip() if p else "no environment"

    two_steps = re.sub(r"(?ms)^    ! .*?\|\| \{ mv [^\n]*\n", "", body("exchange"))
    assert two_steps != body("exchange")
    for name, how, same in (("the same packages", "old", True), ("going back to a release with other packages", "there", False)):
        for what, more, why in (("no venv in the Python here", {"python": no_venv}, "can't make an environment"), ("no network", {}, "could not get the Python package"),
                                ("a disk that is full", {"before": "ulimit -f 1\n"}, "error: ")):
            rc, out, got, left, *_ = play(how, same, **more)
            check("%s, %s: said, and the old environment is whole" % (name, what), rc != 0 and why in out and got == "1" and left == ["venv"], (rc, out, got, left))
    rc, out, got, left, *_ = play("packages", python=no_venv)
    check("the packages' own files, and no venv: the same", rc != 0 and "can't make an environment" in out and got == "1" and left == ["venv"], (rc, out, got, left))
    for name, more in (("in one step", {}), ("in two steps", {"before": two_steps})):
        rc, out, got, left, *_ = play("packages", **more)
        check("a new one takes its place, %s, and the old one is kept beside it" % name, rc == 0 and got == "2" and left == ["venv", "venv.old"], (rc, out, got, left))
        rc, out, got, left, *_ = play("packages", after="changing=environment; echo later; exit 1\n", **more)
        check("something fails after that, %s: the old one is back, and nothing beside it" % name, rc != 0 and "later" in out and got == "1" and left == ["venv"], (rc, out, got, left))
    refuses = "mv() { case \"$1\" in *venv.new) echo 'mv: no' >&2; return 1 ;; esac; command mv \"$@\"; }\n"
    rc, out, got, left, *_ = play("packages", before=two_steps + refuses)
    check("the second of two steps fails: the old one is put back", rc != 0 and "could not take its place" in out and got == "1" and left == ["venv"], (rc, out, got, left))
    # Stopped hard between the two steps, as when the computer goes off: the next installation puts the old one back first, also if it then fails.
    stops = "mv() { case \"$1\" in *venv.new) sh -c 'kill -9 $PPID'; sleep 5 ;; esac; command mv \"$@\"; }\n"
    rc, out, got, left, venv, text = play("packages", before=two_steps + stops)
    check("(stopped between the two: only the kept one is there)", rc != 0 and "venv.old" in left and "venv" not in left, (rc, out, left))
    program("python3", no_venv)
    arrives(os.path.join(os.path.dirname(os.path.dirname(venv)), "tmp"))
    p = subprocess.run(["bash", "-c", "SHARE='%s'\n%s\n" % (os.path.dirname(venv), re.search(r"(?m)^if \[ ! -e \"\$SHARE/venv\" \].*$", script)[0]) + text.replace(stops, "").replace("how=packages", "how=old")], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=180,
                       env=dict(os.environ, PATH=tools))
    check("stopped between the two steps: the next installation puts the old one back, though it can't make a new one", p.returncode != 0 and "can't make an environment" in p.stdout and answers(venv) == "1", (p.stdout, answers(venv)))
    # In one step there is no moment without an environment.
    other = venv + "-b"
    shutil.copytree(venv, other, symlinks=True)
    shutil.rmtree(venv + ".old", ignore_errors=True)
    looks = subprocess.Popen([sys.executable, "-c", "import os, sys\nn = gone = 0\nwhile not os.path.exists(sys.argv[2]):\n    n += 1\n    gone += not os.path.exists(sys.argv[1])\nprint(n, gone)",
                              os.path.join(venv, "bin", "python"), os.path.join(work, "enough")], stdout=subprocess.PIPE, text=True)
    p = subprocess.run(["bash", "-c", "set -euo pipefail\n%s\nmv() { echo 'two steps'; command mv \"$@\"; }\nfor i in 1 2 3 4 5 6 7 8 9 10; do exchange '%s' '%s'; command mv '%s.old' '%s'; done" % (
        re.search(r"(?ms)^exchange\(\) \{.*?^\}\n", script)[0], other, venv, venv, other)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=120)
    open(os.path.join(work, "enough"), "w").close()
    n_, gone = map(int, looks.communicate(timeout=60)[0].split())
    if "two steps" in p.stdout:
        print("     (this disk exchanges only in two steps)")
    else:
        check("exchanged ten times in one step: never a moment without one", p.returncode == 0 and gone == 0 and n_ > 100, (p.stdout, n_, gone))


def programs_stay(work, script):
    """A program that doesn't run on this system, and a disk that is full, replace nothing."""
    bins, share, tmp = (os.path.join(work, "kept", n) for n in ("bin", "share", "tmp"))
    for d in (bins, share, tmp):
        os.makedirs(d)
    m = re.search(r'(?ms)^mkdir -p "\$BIN_DIR" "\$SHARE"\n.*?^rm -rf "\$staged"\n(?=# The mail tools)', script)
    tidy = re.search(r"(?ms)^full_disk\(\) \{.*?^trap tidy EXIT\n", script)
    for name, new, limit, want in (("a program that doesn't run here", "exit 1", "", "stays"), ("a disk that is full", "exit 0", "ulimit -f 1\n", "stays"), ("a program that runs", "exit 0", "", "goes")):
        for folder, text in ((bins, "old"), (tmp, "#!/bin/sh\n%s\n%s" % (new, "# long\n" * 1000))):
            with open(os.path.join(folder, "currents-node"), "w") as f:
                f.write(text)
        for folder, text in ((share, "old"), (tmp, "new " * 1000)):
            for file in ("currents.py", "requirements.txt", "check_release.py"):
                with open(os.path.join(folder, file), "w") as f:
                    f.write(text)
        p = subprocess.run(["bash", "-c", "set -euo pipefail\nBIN_DIR='%s' SHARE='%s' tmp='%s' PROGRAM=currents-node CLIENT=currents.py REPO=x PI=none OPENCODE=none venv=none\ndie() { echo \"error: $*\" >&2; exit 1; }\nbegin() { :; }\nfinish() { :; }\ncompile_client() { :; }\n%s%s%s"
                            % (bins, share, tmp, limit, tidy[0].replace('rm -rf "$tmp"', "rm -rf"), m[0])], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60)
        now = [open(os.path.join(d, f)).read() == "old" for d, f in ((bins, "currents-node"), (share, "currents.py"), (share, "requirements.txt"))]
        left = [f for d in (bins, share) for f in os.listdir(d) if "new" in f]
        check("%s: the installed one %s" % (name, want), (p.returncode != 0) == (want == "stays") and now == [want == "stays"] * 3 and not left, (p.returncode, p.stdout, now, left))


def exchange_stops(work, script):
    """The exchange of the programs is stopped, by an error or by a signal: all is as it was, and what is said fits a first installation, too."""
    tidy = re.search(r"(?ms)^full_disk\(\) \{.*?^trap tidy EXIT\n", script)[0]
    fails = "mv() { case \"$*\" in *new/two*) return 1 ;; esac; command mv \"$@\"; }\n"
    # Stopped as soon as the old file is away. `ln` isn't there: as on a disk that knows no links.
    ends = "ln() { return 1; }\nmv() { command mv \"$@\"; case \"$*\" in *two.was) kill -TERM $$ ;; esac; }\ntrap 'exit 143' TERM\n"
    # And right before it goes.
    early = "ln() { return 1; }\nmv() { case \"$*\" in *two.was) kill -TERM $$ ;; esac; command mv \"$@\"; }\ntrap 'exit 143' TERM\n"
    for n, (name, here, how) in enumerate((("the second can't take its place", True, fails), ("the same in a first installation", False, fails), ("a signal while the old one is away", True, ends),
                                           ("a signal before the old one goes", True, early))):
        base = os.path.join(work, "stops %d" % n)
        share, new, tmp = (os.path.join(base, x) for x in ("share", "new", "tmp"))
        for d in (share, new, tmp):
            os.makedirs(d)
        for d, there, text in ((new, True, "new"), (share, here, "old")):
            for file in ("one", "two", "currents.py") if there else ():
                with open(os.path.join(d, file), "w") as f:
                    f.write(text)
        p = subprocess.run(["bash", "-c", "set -euo pipefail\nSHARE='%s' tmp='%s' venv='%s/venv'\n%s%schanging=programs\nfor f in one two currents.py; do replace '%s'/$f \"$SHARE/$f\" || exit 1; done\n"
                            % (share, tmp, share, tidy, how, new)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60)
        now = {f: open(os.path.join(share, f)).read() for f in sorted(os.listdir(share))}
        said, other = "nothing was changed, the installed version goes on", "nothing was installed"
        if not here:
            said, other = other, said
        check("the programs' exchange stops, %s: all is as it was, and it says so" % name, p.returncode != 0 and said in p.stdout and other not in p.stdout
              and now == (dict.fromkeys(("currents.py", "one", "two"), "old") if here else {}), (p.returncode, p.stdout, now))


def names_the_folder(work, script):
    """No folder for the downloads: the one that is named is the one where mktemp tried. A Mac's doesn't ask TMPDIR."""
    line = re.search(r"(?m)^tmp=\$\(mktemp -d\).*$", script)[0]
    for system, getconf, want in (("a Mac", "echo /var/folders/x/T/", "in /var/folders/x/T/;"), ("Linux", "echo 'Unrecognized variable' >&2; return 2", "in /my/own;")):
        p = subprocess.run(["bash", "-c", "set -euo pipefail\ndie() { echo \"error: $*\" >&2; exit 1; }\nmktemp() { return 1; }\ngetconf() { %s; }\n%s\necho goes on\n" % (getconf, line)],
                           env=dict(os.environ, TMPDIR="/my/own"), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60)
        check("no folder for the downloads, on %s: the right one is named" % system, p.returncode == 1 and want in p.stdout and p.stdout.count("\n") == 1, p.stdout)


def windows(base, work, exe):
    script = text_of("install.ps1").replace("$Quiet = 30 ", "$Quiet = 3 ")
    m = re.search(r"(?ms)^function Start-Download.*?^# A release file on its way", script)
    room = re.search(r"(?ms)^function Full-Disk.*?^function No-Room[^\n]*\n", script)
    put = re.search(r"(?ms)^function Try-Again.*?^\}\n.*?^function Move-Back.*?^\}", script)
    head = "$ErrorActionPreference = 'Stop'\nfunction Die([string]$m) { Write-Host \"error: $m\"; exit 1 }\n" + (room[0] if room else "") + (m[0] if m else "") + "\n"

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

    package = re.search(r"(?ms)^function No-Package.*?^\}\n", script)[0]
    fake = at("a python.cmd" if os.name == "nt" else "a python for ps")
    for version, python in PACKAGE:
        with open(fake, "w") as f:
            f.write(("@echo off\n" if os.name == "nt" else "#!/bin/sh\n") + ("echo %s\n" % version if version else "exit 1\n"))
        os.chmod(fake, 0o755)
        rc, out = run("p", "$WhatFor = ''; $LastLine = 'no such host'\n%sNo-Package '%s'" % (package, fake))
        right_reason(", " + exe, rc, out, version, python)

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

    # The downloads go on while Python gets ready: the file is whole before anybody waits for it.
    beside = re.search(r"(?m)^function Wait-Beside[^\n]*\n", script)[0]
    rc, out = run("m", beside + "$coming = @{}\n$coming['it'] = Start-Download '%s/meanwhile' '%s'\n$p = Start-Process '%s' '-NoProfile -Command Start-Sleep 4' -PassThru -NoNewWindow\n$null = $p.Handle\n"
                  "[void](Wait-Beside $p)\nWrite-Host \"there: $(Get-Size $coming['it'].Part)\"\n$r = Wait-Download $coming['it'] 'it'; Write-Host \"got $r\"" % (base, at("meanwhile"), exe))
    check("a download goes on while something else runs", rc == 0 and "there: %d" % len(WHOLE) in out and "got True" in out and whole(work, "meanwhile"), out)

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
        # The new ones don't run: what was there comes back, also what is in use.
        shutil.rmtree(new, ignore_errors=True)
        os.makedirs(os.path.join(new, "pack"))
        with open(os.path.join(new, "pack", "__init__.py"), "w") as g:
            g.write("version = 3\n")
        rc, out = run("d2", "$Share = '%s'\n%s\nPut-Packages '%s' '%s' { $false }\nWrite-Host 'put'" % (share, put[0] if put else "", new, lib))
        with open(os.path.join(lib, "pack", "__init__.py")) as f:
            now = f.read()
        check("packages that don't run are taken out again, and the old ones come back", rc != 0 and "do not run" in out and now == "version = 2\n"
              and sorted(os.listdir(lib)) == ["pack", "pack-2.dist-info"] and os.path.exists(os.path.join(lib, "pack", "part.pyd")), (rc, out, now, os.listdir(lib)))
        # One of the new files is held open for good: all others come back, and what can't is kept and named.
        shutil.rmtree(new, ignore_errors=True)
        os.makedirs(os.path.join(new, "pack"))
        for f, text in (("__init__.py", "version = 4\n"), ("part.pyd", "new")):
            with open(os.path.join(new, "pack", f), "w") as g:
                g.write(text)
        rc, out = run("d3", "$Share = '%s'\n%s\nPut-Packages '%s' '%s' { $script:held = [IO.File]::Open('%s', 'Open', 'Read', 'None'); $false }\nWrite-Host 'put'" % (
            share, put[0] if put else "", new, lib, os.path.join(lib, "pack", "__init__.py")))
        with open(os.path.join(lib, "pack", "part.pyd"), "rb") as g:
            back = g.read()[-1:]
        kept = [open(os.path.join(at_, f), "rb").read() for at_, _, files in os.walk(os.path.join(share, "old")) for f in files]
        check("what can't be put back is kept and named, and all the rest comes back", rc != 0 and "could not be put back" in re.sub(r"\s+", " ", out) and "not run" in out
              and back == b"2" and b"version = 2\n" in [k.replace(b"\r", b"") for k in kept], (rc, out, back, kept[:3]))
    finally:
        holder.stdin.close()
        holder.wait()
    rc, out = run("again", "%s\n$script:n = 0\n$a = Try-Again { $script:n++; if ($script:n -lt 4) { throw 'busy' } }\n$b = Try-Again { throw 'busy' }\nWrite-Host \"$a $b $script:n\"" % re.search(r"(?ms)^function Try-Again.*?^\}", script)[0])
    check("what is in the way for a moment is tried again", "True False 4" in out, (rc, out))

    # `irm | iex` runs in the user's own session: a variable of theirs with a name that the clean-up knows.
    theirs = os.path.join(work, "theirs")
    os.makedirs(theirs)
    os.makedirs(os.path.join(work, "nothing here"))
    rc, out = run("vars", "$ready = $newVenv = '%s'\n& ([scriptblock]::Create([IO.File]::ReadAllText('%s'))) -From '%s'" % (theirs, os.path.join(REPO, "install.ps1"), os.path.join(work, "nothing here")))
    check("an installation that ends early deletes nothing that the user's own variables name", rc != 0 and os.path.isdir(theirs), (rc, out))

    # The client's environment: a new one takes its place, or everything is as it was. Without a program that runs from it, with one,
    # and with one that has a file in it open: then Windows doesn't rename the folder, and only the packages are exchanged.
    change = move + "".join(re.search(r"(?ms)^function %s\b.*?^\}\n" % n, script)[0] for n in ("No-Package", "Find-Program", "Find-Python", "No-Python", "New-Venv", "Try-Again", "Put-Packages", "Move-Back", "Set-Venv", "Undo-Venv", "Clear-Old"))

    def environment(folder, version):
        subprocess.run([sys.executable, "-I", "-m", "venv", "--without-pip", folder], check=True, timeout=120)
        os.makedirs(os.path.join(folder, "Lib", "site-packages", "pack"))
        with open(os.path.join(folder, "Lib", "site-packages", "pack", "__init__.py"), "w") as g:
            g.write("version = %s\n" % version)

    def says(folder):
        python = os.path.join(folder, "Scripts", "python.exe")
        return subprocess.run([python, "-I", "-B", "-c", "import pack; print(pack.version)"], stdout=subprocess.PIPE, text=True, timeout=60).stdout.strip() if os.path.exists(python) else "none"
    for n, (used, right) in enumerate((u, r) for u in ("", "runs", "open") for r in (True, False)):
        home = os.path.join(work, "exchange %d" % n)
        venv = os.path.join(home, "venv")
        environment(venv, 1)
        environment(venv + ".new", 2)
        user = subprocess.Popen([os.path.join(venv, "Scripts", "python.exe"), "-c", "import sys; f = open(sys.argv[1]) if sys.argv[1:] else None; print('runs', flush=True); sys.stdin.read()"]
                                + ([os.path.join(venv, "pyvenv.cfg")] if used == "open" else []), stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) if used else None
        if user:
            user.stdout.readline()
        try:
            rc, out = run("x", change + "$Share = '%s'\nSet-Venv '%s.new' '%s' { $%s }\nClear-Old '%s'\nWrite-Host 'changed'" % (home, venv, venv, right, venv))
            got = says(venv)
            stays = used == "runs" and right   # what the program runs from can't be deleted while it runs
            check("a new environment %s, %s" % ("takes its place" if right else "that doesn't run: the old one is there again",
                                                {"": "and nothing runs from the old one", "runs": "while a program runs from the old one", "open": "while a program has a file of the old one open"}[used]),
                  (rc == 0) == right and got == ("2" if right else "1") and os.path.exists(venv + ".old") == stays and (user is None or user.poll() is None), (rc, out, got, os.listdir(home)))
        finally:
            if user:
                user.stdin.close()
                user.wait()
        if stays:
            environment(venv + ".new", 3)
            rc, out = run("x", change + "$Share = '%s'\nSet-Venv '%s.new' '%s' { $true }\nClear-Old '%s'" % (home, venv, venv, venv))
            check("  once that program has ended, the next exchange leaves nothing of it", rc == 0 and says(venv) == "3" and not os.path.exists(venv + ".old"), (rc, out, says(venv), os.listdir(home)))
    # No pip and no venv module, then no network: nothing but the folder for the new one is touched.
    venv = os.path.join(work, "exchange 0", "venv")
    for what, line in (("no venv module", "New-Venv '%s.new' @('-r', '%s') @('%s')" % (venv, at("one.txt"), os.path.join(os.environ["SystemRoot"], "System32", "where.exe"))),
                       ("no network", "$env:PIP_INDEX_URL = 'http://127.0.0.1:9/simple'; $env:UV_INDEX_URL = $env:PIP_INDEX_URL; $env:PIP_RETRIES = '0'; New-Venv '%s.new' @('-r', '%s') @('%s')" % (
                           venv, at("one.txt"), os.path.join(venv, "Scripts", "python.exe")))):
        with open(at("one.txt"), "w") as g:
            g.write("cryptography==0.0.1\n")
        shutil.rmtree(venv + ".new", ignore_errors=True)
        rc, out = run("y", change + "$tmp = '%s'; $WhatFor = ''\n%s" % (work, line))
        check("%s: said, and the old environment is whole" % what, rc != 0 and "error: " in out and says(venv) == "2", (rc, out, says(venv)))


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


def mixed_packages(work):
    # Stopped in the middle, as by a power cut: the versions can be right and the files not. Then it isn't taken for whole.
    from importlib import metadata
    was = os.path.join(work, "whole")
    for name in ("cryptography", "cffi", "typing_extensions"):
        try:
            files = metadata.files(name)
        except metadata.PackageNotFoundError:
            continue
        for f in files:
            if ".." not in f.parts and "__pycache__" not in f.parts:
                os.makedirs(os.path.dirname(os.path.join(was, *f.parts)), exist_ok=True)
                shutil.copyfile(f.locate(), os.path.join(was, *f.parts))
    info = next(n for n in os.listdir(was) if n.startswith("cryptography-"))
    version = metadata.version("cryptography")

    def says(folder):
        script = os.path.join(REPO, "clients", "get_packages.py")
        code = "import sys, runpy; m = runpy.run_path(%r); sys.exit(m['main']('whole') or not m['there']([('cryptography-%s-x', '')]))" % (script, version)
        return subprocess.run([sys.executable, "-S", "-B", "-c", code], env=dict(os.environ, PYTHONPATH=folder), cwd=work, timeout=60).returncode

    def file(folder, *path):
        return os.path.join(folder, *path)
    check("whole packages are taken for whole", says(was) == 0)
    # What Python writes later, and lines without a hash, as pip writes them for that.
    os.makedirs(os.path.join(was, "cryptography", "__pycache__"))
    for text, name in ((b"compiled", "utils.cpython-39.pyc"), (b"cache", "cache.tmp")):
        with open(os.path.join(was, "cryptography", "__pycache__", name), "wb") as f:
            f.write(text)
    with open(os.path.join(was, info, "RECORD"), "a") as f:
        f.write("cryptography/__pycache__/utils.cpython-39.pyc,,\ncryptography/__pycache__/gone.cpython-39.pyc,,\n%s/REQUESTED,,\n" % info)
    check("they stay whole when Python has written its own files there", says(was) == 0)
    for n, (what, change) in enumerate((
            ("a file of another version, of the same length", lambda f: open(file(f, "cryptography", "utils.py"), "r+").write("~")),
            ("a file is missing", lambda f: os.unlink(file(f, "cryptography", "x509", "name.py"))),
            ("a file is empty", lambda f: open(file(f, "cryptography", "fernet.py"), "w").close()),
            ("the list of another version beside it", lambda f: (shutil.copytree(file(f, info), file(f, "cryptography-1.0.dist-info")),
                                                                    open(file(f, "cryptography-1.0.dist-info", "METADATA"), "w").write("Metadata-Version: 2.1\nName: cryptography\nVersion: 1.0\n"))),
            ("its list is empty", lambda f: open(file(f, info, "RECORD"), "w").close()),
            ("its list is missing", lambda f: shutil.rmtree(file(f, info))),
            ("cffi is missing", lambda f: shutil.rmtree(file(f, "cffi"))))):
        folder = os.path.join(work, "mixed %d" % n)
        shutil.copytree(was, folder)
        change(folder)
        check("mixed packages aren't taken for whole: %s" % what, says(folder) == 1)


def main():
    with tempfile.TemporaryDirectory() as work:
        half_an_environment(work)
        mixed_packages(work)
        if not WINDOWS:
            theirs = os.path.join(work, "theirs")
            os.makedirs(theirs)
            os.makedirs(os.path.join(work, "home"))
            p = subprocess.run(["bash", os.path.join(REPO, "install.sh"), "--from", os.path.join(work, "nothing here")], env=dict(os.environ, HOME=os.path.join(work, "home"), new_node=theirs),
                               stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=120)
            check("install.sh that ends early deletes nothing that the user's own variables name", p.returncode != 0 and os.path.isdir(theirs), (p.returncode, p.stderr[-300:]))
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
    suite_end.reached()
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())

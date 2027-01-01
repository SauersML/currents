#!/usr/bin/env python3
"""An update on a disk that fills up. A small disk of its own holds the home folder; with less and less room left on it the installer brings a
next version. Either all of that is there, or everything is as it was and runs, and the disk is named. With room the same line again
installs it. Windows, where it needs an administrator, and Linux, where it needs sudo without a password.

  python tests/full_disk.py DIST [INSTALLER]      DIST: a build's files, as for -From. INSTALLER: another one than this one's
For a computer that is thrown away afterwards (CI): on Windows it writes to the user's PATH.
"""
import hashlib
import http.server
import importlib.util
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WINDOWS = os.name == "nt"
NODE = "currents-node-x86_64-windows.exe" if WINDOWS else "currents-node-%s-linux" % platform.machine()
EXE = ".exe" if WINDOWS else ""
MB = 1 << 20
failed = 0


def check(what, ok, more=""):
    global failed
    failed += not ok
    print("%s %s%s" % ("PASS" if ok else "FAIL", what, "" if ok else "\n     %s" % (more,)), flush=True)


def diskpart(work, *lines, must=True):
    path = os.path.join(work, "diskpart.txt")
    with open(path, "w") as f:
        f.write("\n".join(lines) + "\n")
    p = subprocess.run(["diskpart", "/s", path], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace", timeout=300)
    assert p.returncode == 0 or not must, p.stdout


def released_or_not(dist, to):
    """DIST, and whether its program is a debug one, as a pull request builds it: only such a one knows TEST_CLOCK, whatever its size. It is several
    times as large as any that is released, most of that for a debugger. So then a copy in TO without that part; DIST itself stays as it is."""
    with open(os.path.join(dist, NODE), "rb") as f:
        debug = b"TEST_CLOCK" in f.read()
    if not debug or WINDOWS:
        return dist, debug
    if not shutil.which("strip"):
        sys.exit("FAIL this is a debug program, and there is no `strip` here to take out what is for a debugger")
    shutil.copytree(dist, to)
    subprocess.run(["strip", os.path.join(to, NODE)], check=True)
    sums(to)
    return to, True


def next_version(dist, to):
    """DIST with another client and another program, which run as well."""
    shutil.copytree(dist, to)
    for name in ("currents.py", NODE):
        with open(os.path.join(to, name), "ab") as f:
            f.write(b"\n# the next version\n")
    sums(to)
    return to


def sums(to):
    """What is in TO was changed: its packed program goes, which is still the old one, and the list of hashes is made anew."""
    if os.path.exists(os.path.join(to, NODE + ".xz")):
        os.unlink(os.path.join(to, NODE + ".xz"))
    with open(os.path.join(to, "SHA256SUMS"), "w") as f:
        for name in sorted(os.listdir(to)):
            if name != "SHA256SUMS":
                with open(os.path.join(to, name), "rb") as g:
                    f.write("%s  %s\n" % (hashlib.sha256(g.read()).hexdigest(), name))


class Least:
    """The least room that was free on a disk while this ran, looked at every few milliseconds."""

    def __init__(self, disk):
        self.disk, self.least, self.ended = disk, shutil.disk_usage(disk).free, threading.Event()
        self.thread = threading.Thread(target=self.look)

    def look(self):
        while not self.ended.wait(0.003):
            self.least = min(self.least, shutil.disk_usage(self.disk).free)

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *_):
        self.ended.set()
        self.thread.join()


def main():
    dist = os.path.abspath(sys.argv[1])
    script = os.path.abspath(sys.argv[2]) if sys.argv[2:] else os.path.join(REPO, "install.ps1" if WINDOWS else "install.sh")
    work = tempfile.mkdtemp(prefix="full disk ")
    if WINDOWS:
        letter = next(c for c in "RSTUVW" if not os.path.exists(c + ":\\"))
        disk, vhd = letter + ":\\", os.path.join(work, "small.vhdx")
        diskpart(work, 'create vdisk file="%s" maximum=900 type=expandable' % vhd, "attach vdisk", "create partition primary", "format fs=ntfs quick label=small", "assign letter=%s" % letter)
    else:
        image, disk = os.path.join(work, "small.img"), os.path.join(work, "small")
        os.mkdir(disk)
        with open(image, "wb") as f:
            f.truncate(900 * MB)
        subprocess.run(["mkfs.ext4", "-q", "-F", "-m", "0", image], check=True)
        subprocess.run(["sudo", "-n", "mount", "-o", "loop", image, disk], check=True)
        subprocess.run(["sudo", "-n", "chown", "%d:%d" % (os.getuid(), os.getgid()), disk], check=True)
    try:
        number_in_place(disk)
        play(dist, script, work, disk)
    finally:
        if WINDOWS:
            diskpart(work, 'select vdisk file="%s"' % vhd, "detach vdisk", must=False)
        else:
            subprocess.run(["sudo", "-n", "umount", disk])
    print("%d failed" % failed)
    return 1 if failed else 0


def number_in_place(disk):
    """Up to where a waiter has announced mail is a number in a small file. When nothing new finds room on DISK, it can still go back."""
    spec = importlib.util.spec_from_file_location("currents", os.path.join(REPO, "clients", "currents.py"))
    client = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(client)
    folder = os.path.join(disk, "number")
    os.mkdir(folder)
    cursor, n = os.path.join(folder, "watch.last"), 0
    client.write_private(cursor, "1000")
    big = open(os.path.join(folder, "fill"), "wb", buffering=0)
    for size in (MB, 4096, 1):
        try:
            while True:
                big.write(b"x" * size)
        except OSError:
            pass
    try:   # small files can still find a place, on NTFS in the table of files itself
        while n < 300000:
            with open(os.path.join(folder, "small-%d" % n), "wb", buffering=0) as f:
                f.write(b"x" * 600)
            n += 1
    except OSError:
        pass
    said = []
    for seq in (998, 1001, 7):
        try:
            client.write_private(cursor + ".try", "1")
            said.append("a new file found room")
        except OSError as e:
            said.append("no new file: %s" % e.strerror)
        try:
            client.write_cursor(cursor, seq)
            said.append(client.read_cursor(cursor) == seq)
        except OSError as e:
            said.append(str(e))
    big.close()
    shutil.rmtree(folder)
    check("on a disk that is really full (%d small files, too) a waiter's number goes back in its place" % n,
          all(x is True for x in said[1::2]) and all(x.startswith("no new file") for x in said[::2]), said)
    print("     %s" % said, flush=True)


def play(dist, script, work, disk):
    home, fill = os.path.join(disk, "home"), os.path.join(disk, "fill")
    bins, share = os.path.join(home, ".local", "bin"), os.path.join(home, ".local", "share", "currents")
    os.makedirs(os.path.join(home, ".islandmail"))   # a computer that had the old name gets the most files
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith(("CURRENTS", "ISLANDMAIL", "PIP_", "UV_", "PSMODULEPATH"))}
    env.update(HOME=home, TEMP=work, TMP=work, TMPDIR=work)
    if WINDOWS:
        env.update(USERPROFILE=home, HOMEDRIVE=disk[:2], HOMEPATH=home[2:])
    FROM, TAG = ("-From", "-Tag") if WINDOWS else ("--from", "--tag")
    dist, debug = released_or_not(dist, os.path.join(work, "first"))
    second = next_version(dist, os.path.join(work, "next"))

    def run(argv, **more):
        with open(os.path.join(work, "said"), "wb+") as f:
            code = subprocess.run(argv, env=dict(env, **more), cwd=work, stdin=subprocess.DEVNULL, stdout=f, stderr=subprocess.STDOUT, timeout=900).returncode
            f.seek(0)
            return code, f.read().decode("utf-8", "replace")

    def install(*options, **more):
        return run([*(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File"] if WINDOWS else ["bash"]), script, *options], **more)

    def files():
        got = {}
        for at, folders, names in os.walk(os.path.join(home, ".local")):
            folders[:] = [d for d in folders if d not in ("venv", "__pycache__")]
            for name in names:   # through a link, as islandmail is one on Linux
                with open(os.path.join(at, name), "rb") as f:
                    got[os.path.relpath(os.path.join(at, name), home)] = hashlib.sha256(f.read()).hexdigest()
        return got

    def leave(room):
        """So many bytes stay free on the small disk."""
        for n in range(20):
            free = shutil.disk_usage(disk).free
            if free <= room + 4096:
                break
            to, size = "%s%d" % (fill, n), max(1, free - room)
            if WINDOWS:
                subprocess.run(["fsutil", "file", "createnew", to, str(size)], stdout=subprocess.DEVNULL)
            else:   # what stays of a file too large for the disk counts, too
                subprocess.run(["fallocate", "-l", str(size), to], stderr=subprocess.DEVNULL)
                os.sync()
        return shutil.disk_usage(disk).free

    def make_room():
        for name in os.listdir(disk):
            if name.startswith("fill"):
                os.unlink(os.path.join(disk, name))

    def broken():
        return [n for n in commands
                if not os.path.exists(os.path.join(bins, n)) or run([os.path.join(bins, n), "--version" if "node" in n else "--help"])[0] != 0]

    code, said = install(FROM, dist)
    first = files()
    commands = sorted(os.path.basename(n) for n in first if os.path.basename(os.path.dirname(n)) == "bin")   # before v0.5.14 there was no islandmail.exe
    check("the first version, with room", code == 0 and {n + EXE for n in ("currents", "currents-node", "islandmail-node")} <= set(commands) and not broken(), said)
    code, said = install(FROM, second)
    new = files()
    check("the next version, with room", code == 0 and not broken() and new.keys() == first.keys() and new != first, (said, sorted(first.keys() ^ new.keys())))
    size = os.path.getsize(os.path.join(dist, NODE))
    print("     the program has %.1f MB" % (size / MB), flush=True)

    def words(what, said):
        said = re.sub(r"\s+", " ", said)
        check("%s: the disk is named, and nothing else is given as the reason" % what, "no room left on the disk with " + disk in said
              and not re.search("mismatch|has that file open|open in a browser", said), said[-1500:])

    stopped = 0
    # On Windows a computer that had the old name has the program four times.
    rooms = (0, 200 << 10, 1500 << 10, size // 2, size + 300 * 1024, *((size + 3 * MB, 2 * size + 3 * MB, 3 * size + 3 * MB, 4 * size + 20 * MB) if WINDOWS else (size + 1200 * 1024, size + 20 * MB)))
    for room in rooms:
        code, said = install(FROM, dist)
        check("(the first version again)", code == 0 and files() == first, said)
        free = leave(room)
        what = "%.1f MB free" % (free / MB)
        code, said = install(FROM, second)
        now = files()
        if code == 0:
            check("%s: the next version is there" % what, now == new and not broken(), (sorted(now), broken()))
        else:
            stopped += 1
            check("%s: everything is as it was" % what, now == first, sorted(n for n in now.keys() | first.keys() if now.get(n) != first.get(n)))
            words(what, said)
        bad = broken()
        check("%s: every command runs" % what, not bad, bad)
        make_room()
        code, said = install(FROM, second)
        check("%s, then room: the same line again installs it" % what, code == 0 and files() == new and not broken(), said[-1500:])
    check("it was stopped for want of room, and once it wasn't", 0 < stopped < len(rooms), stopped)

    # The temporary folder is on the full disk, too. What it says is enough is enough, also where everything has to be made anew.
    other = os.path.join(disk, "tmp")
    os.mkdir(other)
    code, said = install(FROM, dist)
    leave(2 * MB)
    code, said = install(FROM, second, TEMP=other, TMP=other, TMPDIR=other)
    enough = re.search(r"\((\d+) MB are enough\)", re.sub(r"\s+", " ", said))
    check("it says how much is enough", code != 0 and enough, said[-1500:])
    make_room()
    shutil.rmtree(os.path.join(share, "venv"))
    free = leave(int(enough[1]) * MB if enough else 0)
    with Least(disk) as seen:
        code, said = install(FROM, second, TEMP=other, TMP=other, TMPDIR=other)
    ok = code == 0 and files() == new and not broken()
    check("and that is enough: %.1f MB free" % (free / MB), ok, said[-1500:])
    need = (free - seen.least) / MB
    print("     it needed %.1f MB%s, with a program of %.1f MB" % (need, "" if ok else " and more", os.path.getsize(os.path.join(second, NODE)) / MB), flush=True)
    if debug:
        print("     that is a debug program: whether the number is right for a released one is not shown here", flush=True)
    elif not WINDOWS:   # a program grows: this is red while the number is still right
        check("and the number is at least a fifth more than what it needed", ok and 1.2 * need <= int(enough[1]), "%.1f MB needed, %s named" % (need, enough and enough[1]))
    make_room()
    code, said = install(FROM, second, TEMP=other, TMP=other, TMPDIR=other)   # so that what comes now doesn't hang on what was before
    check("(the next version again, with room)", code == 0 and files() == new and not broken(), said[-1500:])

    # The downloads are cut off.
    was = files()
    for what, room, options in (("copied", 2 * MB, (FROM, second)), ("downloaded", 2 * MB, (TAG, "v0.5.13"))):
        leave(room)
        code, said = install(*options, TEMP=other, TMP=other, TMPDIR=other)
        check("no room for what is %s: everything is as it was" % what, code != 0 and files() == was and not broken(), said[-1500:])
        words("no room for what is %s" % what, said)
        print("     it ended with 0x%X" % (code & 0xFFFFFFFF), flush=True)
        make_room()
        check("no room for what is %s: nothing is left" % what, not os.listdir(other), os.listdir(other))
    if WINDOWS:
        in_pieces(script, disk, other, leave, make_room, run)


class Pieces(http.server.BaseHTTPRequestHandler):
    """8 MB in pieces of as many bytes as the address says."""

    def do_GET(self):
        size = int(self.path.strip("/"))
        self.send_response(200)
        self.send_header("Content-Length", str(8 * MB))
        self.end_headers()
        self.wfile.flush()
        time.sleep(0.2)
        try:
            for _ in range(8 * MB // size):
                self.wfile.write(b"x" * size)
                self.wfile.flush()
                time.sleep(0.002)
        except OSError:   # the other side has ended
            pass

    def log_message(self, *a):
        pass


def in_pieces(script, disk, other, leave, make_room, run):
    """The disk gets full in the middle of a piece, and at the end of one. Windows PowerShell's own way to download into a file could end the
    whole program without a word in the first case: v0.5.23's build, where it came by chance."""
    with open(script, encoding="utf-8-sig") as f:
        text = f.read()
    body = re.search(r"(?ms)^function Full-Disk.*?(?=^# A release file on its way)", text)[0]
    path = os.path.join(disk, "alone.ps1")
    with open(path, "w", encoding="utf-8-sig") as f:
        f.write("param([string]$Url, [string]$To)\n$ErrorActionPreference = 'Stop'\n$Share = $To\n$coming = @{}\nfunction Die([string]$m) { throw $m }\n" + body
                + "\n$code = 0\ntry { $d = Start-Download $Url $To; [void](Wait-Download $d 'it') } catch { \"caught: $_\"; $code = 3 } finally { 'finally ran' }\nexit $code\n")
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Pieces)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        for size in (3000, 4096) * 3:
            leave(300 << 10)
            code, said = run(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", path, "http://127.0.0.1:%d/%d" % (server.server_port, size), os.path.join(other, "file")],
                             TEMP=other, TMP=other, TMPDIR=other)
            make_room()
            said, left = re.sub(r"\s+", " ", said), os.listdir(other)
            check("the disk gets full in a download in pieces of %d: it is said, and nothing is left" % size,
                  code == 3 and "no room left on the disk" in said and "finally ran" in said and not left, ("0x%X" % (code & 0xFFFFFFFF), said[-1500:], left))
            for name in left:
                os.unlink(os.path.join(other, name))
    finally:
        server.shutdown()


if __name__ == "__main__":
    sys.exit(main())

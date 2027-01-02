#!/usr/bin/env python3
"""A node starts while its disk has a few KB of room, or some hundred. Its store lies on a small disk of its own, and there this build has to start
wherever v0.5.23 did, from the same store and with the same room. Where it can't, it waits and says why, and how much room is enough. With just that
it starts by itself, and no letter is lost. The part with the named room is not played on Windows. Both agents in that store have said yes to the node
view, while v0.5.23 ran: a start may not need room for what they said.

  python tests/little_room.py --bin NODE --currents clients/currents.py [--workdir DIR]

It makes the small disk itself: on Windows (NTFS) it has to be an administrator, on Linux (ext4) it needs sudo without a password, on a Mac (HFS+)
nothing. For a computer that is thrown away afterwards (CI). Each time the room is looked at right before the start: a file of just that size
fits, one block more doesn't. Where a disk doesn't keep to that, the size is not played, and the end says so. Not shown: APFS, which most Macs have,
as it takes room of its own for each change.

v0.5.24 didn't start on ext4 with 16 to 256 KB where v0.5.23 did, and there this test is red with it. On NTFS v0.5.24 started wherever v0.5.23 did,
and the test is green with it: on Windows it guards against new faults only. With v0.5.24 it was not played on a Mac.

At the edge a start is chance: on ext4 with 12 KB v0.5.23 started in 102 of 120 plays and v0.5.25 in 105 of 120, with 8 KB none did, with 16 KB all.
Why the same store with the same room starts one time and not the next isn't known. So where the first pair differs, and only there, both play that
size ten times more, by turns, and this build may start in at most four fewer of its ten. A build that is only a little worse isn't seen by that.
"""
import alone  # noqa: F401 - first: a home folder of its own
import hashlib
import json
import lzma
import os
import platform
import re
import shutil
import subprocess
import sys
import time
import urllib.request

from two_nodes import Network, check, not_played, report, req, run, run_client, suite_args, wait_for

BEFORE = "0.5.23"
SUMS = {"x86_64-linux": "806edaced3fb7351cd74e052655450548e71f945ed4bbaee425571609414cd75",
        "aarch64-linux": "e2fe840710068162c55fbca7f0337809e876ffbf1d14d9267283943e4cb3dce9",
        "x86_64-windows.exe": "c4fd2293bef384276ae2dbd28b9c7482c2e5733a3938d515b102be5acd8e9d62",
        "x86_64-macos": "197c0f638691dc25ec4b41f760576fcd58f1e5288b0b2bbcf6e7924452310a19",
        "aarch64-macos": "6b2093c63bba84ba25ded703212d4ef4d348311168d60aba0b30cc88e0e0b1b8"}
KB, BLOCK = 1024, 4096
ROOMS = [*range(0, 68, 4), 96, 128, 256, 512, 1024, 1280, 1536, 2048, 3072]
SMALL = [r for r in ROOMS if 0 < r <= 64]
LETTERS, MORE = 300, 20
MANY, FEWER = 10, 5   # plays of a size where the first pair differs, and so many fewer starts of this build are a red
WINDOWS, MAC = os.name == "nt", sys.platform == "darwin"


def published(to):
    """The program of v0.5.23 for this system, by its sum."""
    machine = {"amd64": "x86_64", "arm64": "aarch64"}.get(platform.machine().lower(), platform.machine().lower())
    asset = machine + ("-windows.exe" if WINDOWS else "-macos" if MAC else "-linux")
    with urllib.request.urlopen("https://github.com/SauersML/currents/releases/download/v%s/currents-node-%s.xz" % (BEFORE, asset), timeout=120) as r:
        program = lzma.decompress(r.read())
    if hashlib.sha256(program).hexdigest() != SUMS[asset]:
        raise SystemExit("the published %s has another sum" % BEFORE)
    path = os.path.join(to, "before.exe" if WINDOWS else "before")
    with open(path, "wb") as f:
        f.write(program)
    os.chmod(path, 0o700)
    return path


class Disk:
    """A disk of 100 MB in a file."""

    def __init__(self, work):
        self.work, self.image, self.at = work, os.path.join(work, "small.vhdx" if WINDOWS else "small.dmg" if MAC else "small.img"), os.path.join(work, "small")
        if WINDOWS:
            letter = next(c for c in "RSTUVW" if not os.path.exists(c + ":\\"))
            self.at = letter + ":\\"
            self.diskpart('create vdisk file="%s" maximum=100 type=fixed' % self.image, "attach vdisk", "create partition primary", "format fs=ntfs quick label=small",
                          "assign letter=%s" % letter)
        elif MAC:
            subprocess.run(["hdiutil", "create", "-quiet", "-size", "100m", "-fs", "HFS+", "-volname", "small", self.image], check=True, stdin=subprocess.DEVNULL)
            os.mkdir(self.at)
            subprocess.run(["hdiutil", "attach", "-quiet", "-nobrowse", "-mountpoint", self.at, self.image], check=True, stdin=subprocess.DEVNULL)
            open(os.path.join(self.at, ".metadata_never_index"), "w").close()   # nobody else writes there
            os.makedirs(os.path.join(self.at, ".fseventsd"), exist_ok=True)
            open(os.path.join(self.at, ".fseventsd", "no_log"), "w").close()
        else:
            os.mkdir(self.at)
            with open(self.image, "wb") as f:
                f.truncate(100 << 20)
            subprocess.run(["mkfs.ext4", "-q", "-F", "-m", "0", "-b", str(BLOCK), self.image], check=True)
            subprocess.run(["sudo", "-n", "mount", "-o", "loop", self.image, self.at], check=True)
            subprocess.run(["sudo", "-n", "chown", "%d:%d" % (os.getuid(), os.getgid()), self.at], check=True)
        self.fill, self.data = os.path.join(self.at, "fill"), os.path.join(self.at, "data")
        self.probe, self.filling = os.path.join(self.at, "probe"), None
        for path in (self.fill, self.probe):   # their names have their place in the folder from now on
            open(path, "w").close()

    def diskpart(self, *lines, must=True):
        path = os.path.join(self.work, "diskpart.txt")
        with open(path, "w") as f:
            f.write("\n".join(lines) + "\n")
        p = subprocess.run(["diskpart", "/s", path], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace", timeout=300)
        assert p.returncode == 0 or not must, p.stdout

    def free(self):
        return shutil.disk_usage(self.at).free

    def make_room(self):
        if self.filling:
            self.filling.close()
            self.filling = None
        os.truncate(self.fill, 0)

    def fits(self, size):
        """Whether a file of SIZE bytes finds room. Afterwards it is empty again."""
        try:
            with open(self.probe, "r+b", buffering=0) as f:
                try:
                    at = 0
                    while at < size:
                        at += f.write(b"x" * min(size - at, BLOCK))
                    os.fsync(f.fileno())
                    return True
                except OSError:
                    return False
                finally:
                    f.truncate(0)
                    os.fsync(f.fileno())
        except OSError:
            return False

    def leave(self, room):
        """Fills it up to ROOM bytes. None, or why it can't be left with just that."""
        why = None
        for _ in range(6):   # the look itself can give a block back or take one, as on NTFS
            why = self.leave_once(room)
            if why is None:
                break
        return why

    def leave_once(self, room):
        f = self.filling = self.filling or open(self.fill, "ab", buffering=0)   # stays open: closing it may change what is free
        for _ in range(2000):
            free = self.free()
            if free == room:
                break
            try:
                if free > room:
                    f.write(b"x" * min(free - room, 1 << 20))
                else:
                    f.truncate(max(0, os.path.getsize(self.fill) - (room - free)))
                os.fsync(f.fileno())
            except OSError:
                f.truncate(max(0, os.path.getsize(self.fill) - BLOCK))
        for size, right in ((room, True), (room + BLOCK, False)):
            if size and self.fits(size) != right:
                return "%d bytes free, and a file of %d %s" % (self.free(), size, "fits" if not right else "doesn't fit")
        wait_for(lambda: self.free() == room, timeout=5)
        return None if self.free() == room else "%d bytes free after the look, not %d" % (self.free(), room)

    def give(self, room):
        """Leaves ROOM bytes, up to the next block, where there are fewer, while a node waits there. How many there are then, or None if it can't."""
        free = 0
        for _ in range(5):   # the node writes a file of its own for a moment, to look for room
            free = max(free, self.free())
            time.sleep(0.2)
        more, filled = max(0, -(-room // BLOCK) * BLOCK - free), os.path.getsize(self.fill)
        if more > filled:
            return None
        self.filling.truncate(filled - more)
        os.fsync(self.filling.fileno())
        return free + more

    def away(self):
        if self.filling:
            self.filling.close()
        if WINDOWS:
            self.diskpart('select vdisk file="%s"' % self.image, "detach vdisk", must=False)
        else:
            wait_for(lambda: subprocess.run(["hdiutil", "detach", "-quiet", self.at] if MAC else ["sudo", "-n", "umount", self.at], stdin=subprocess.DEVNULL).returncode == 0,
                     timeout=30, every=2)


def main():
    a, work = suite_args("currents")
    if not (WINDOWS or MAC or sys.platform.startswith("linux")):
        not_played("no such system", work)
    before, disk = published(work), Disk(work)
    keep = os.path.join(work, "keep")
    net = Network(before, work, {"a": ["moss", "fern"]}, 2, a.currents, cfg={"a": {"data_dir": disk.data}})
    node, config, log = net.nodes["a"], os.path.join(work, "a.json"), os.path.join(work, "a.log")

    def said(since):
        with open(log, encoding="utf-8", errors="replace") as f:
            f.seek(since)
            return f.read()

    def begin(program):
        """up, waits or what else became of it, and what it said. Not Node.start: that waits 30 s and prints the log."""
        since = os.path.getsize(log)
        with open(log, "a") as f:
            node.proc = subprocess.Popen([program, "run", config], stdout=f, stderr=subprocess.STDOUT, env=dict(os.environ, RUST_LOG="currents_node=info,iroh=warn"))
        until = time.monotonic() + 60
        while time.monotonic() < until:
            if node._up():
                return "up", said(since)
            if "can't start: the disk is full" in said(since):
                return "waits", said(since)
            if node.proc.poll() is not None:
                return "ended with %s" % node.proc.returncode, said(since)
            time.sleep(.05)
        return "neither up nor a word in 60 s", said(since)

    def letters():
        """How many are in the store, if the newest can be read, too."""
        rc, out = run_client(a.currents, net.env("a"), "--as", "moss", "read", "--peek", "--latest", "3", timeout=120, cwd=work)
        if rc or "letter number %d." % (sent - 1) not in out:
            return out[-600:]
        return json.loads(run(before, "query", config, "SELECT count(*) FROM messages WHERE text LIKE 'letter number %'"))[0]

    def yeses():
        """How many yeses to the node view count, and how many letters with one there are."""
        return [json.loads(run(before, "query", config, "SELECT count(*) FROM " + what))[0] for what in ("ui_consent WHERE consent = 1", "messages WHERE kind = 'consent'")]

    def send(many):
        nonlocal sent
        for _ in range(many):
            st, out = req("POST", net.api["a"], "/api/messages", net.token("a", "fern"), {"to": "moss", "text": "letter number %d. %s" % (sent, "x" * 2000)})
            if st != 201:
                return check("letter %d goes out" % sent, False, (st, out))
            sent += 1
        return True

    def back():
        """The store as it was, on a disk with room."""
        disk.make_room()
        shutil.rmtree(disk.data)
        shutil.copytree(keep, disk.data)

    def left(room):
        """The store as it was, on a disk with just that much room. None, or why that can't be had. Now and then ext4 has the bytes free, and a file of
        that size doesn't fit all the same; with a new copy of the store it is tried again."""
        for n in range(4):
            back()
            why = disk.leave(room * KB)
            if not why:
                return None
            print("     %d KB, try %d: %s" % (room, n + 1, why), flush=True)
        return why

    def many(room):
        """How often each program starts with that room, in MANY pairs; None if the disk can't be left with it so often."""
        began, starts = time.monotonic(), {"v" + BEFORE: [], "this build": []}
        both = [("v" + BEFORE, before), ("this build", a.bin)]
        for n in range(MANY):
            for word, program in both[::-1] if n % 2 else both:
                why = left(room)
                if why:
                    unmeasured[room] = "in play %d of %d: %s" % (n + 1, MANY, why)
                    print("NOT MEASURED %d KB: %s" % (room, unmeasured[room]), flush=True)
                    return None
                state, out = begin(program)
                node.stop()
                if word == "this build" and state not in ("up", "waits"):
                    check("%d KB free, this build, play %d of %d: it is up, or waits and says why" % (room, n + 1, MANY), False, (state, out[-1500:]))
                starts[word].append(state == "up")
        counts = {word: sum(s) for word, s in starts.items()}
        print("     %d KB free, %d plays each in %.0f s: %s" % (room, MANY, time.monotonic() - began,
                                                                ", ".join("%s starts in %d" % c for c in counts.items())), flush=True)
        return counts

    unmeasured, seen, sent, wal = {}, {}, 0, os.path.join(disk.data, "mail.sqlite-wal")
    try:
        for name in ("moss", "fern"):
            net.agent("a", name)
        if not check("v%s starts, with room" % BEFORE, node.start()):
            return
        for name in ("moss", "fern"):
            check("%s is there" % name, net.client("a", "--as", name, "whoami")[0] == 0)
        # Before the copy of the store is made, so that no start of v0.5.23 has anything left to do about it.
        for name in ("moss", "fern"):
            st, out = req("POST", net.api["a"], "/api/ui-consent", net.token("a", name), {"consent": True})
            check("%s says yes to the node view" % name, st == 200, (st, out))
        if not check("v%s has both yeses, each with its letter" % BEFORE, yeses() == [2, 2], yeses()):
            return
        if not send(LETTERS):
            return
        check("%d letters are there" % sent, letters() == sent, letters())
        # A copy of the store has no log beside it. Then come some letters, and the node is ended at once: their pages are in the log alone, and
        # the store has yet to grow by them. In a log that had once been large the next start would write where older pages were.
        node.stop()
        run(before, "backup", config, os.path.join(work, "copy"))
        for name in ("mail.sqlite-wal", "mail.sqlite-shm"):
            if os.path.exists(os.path.join(disk.data, name)):
                os.unlink(os.path.join(disk.data, name))
        shutil.move(os.path.join(work, "copy"), os.path.join(disk.data, "mail.sqlite"))
        if not check("v%s starts from the copy" % BEFORE, node.start()):
            return
        if not send(MORE):
            return
        node.proc.kill()
        node.proc.wait()
        # At 1000 pages SQLite puts them into the store and writes the log from its start again.
        check("the log beside the store has some pages, and none was put into the store yet", 64 * KB < os.path.getsize(wal) < 1000 * BLOCK, os.path.getsize(wal))
        shutil.copytree(disk.data, keep)
        print("the store: %s" % ", ".join("%s %d" % (f, os.path.getsize(os.path.join(keep, f))) for f in sorted(os.listdir(keep)) if os.path.isfile(os.path.join(keep, f))), flush=True)
        by_itself = False
        for room in ROOMS:
            got = {}
            for word, program in (("v" + BEFORE, before), ("this build", a.bin)):
                why = left(room)
                if why:
                    unmeasured[room] = why
                    print("NOT MEASURED %d KB: %s" % (room, why), flush=True)
                    break
                got[word], out = begin(program)
                what = "%d KB free, %s" % (room, word)
                print("     %s: %s; the log beside the store %d bytes" % (what, got[word], os.path.getsize(wal) if os.path.exists(wal) else 0), flush=True)
                if word == "this build":
                    check(what + ": it is up, or waits and says why", got[word] in ("up", "waits"), out[-1500:])
                    if got[word] == "up":
                        check(what + ": every letter can be read", letters() == sent, letters())
                        check(what + ": the file that looks for room is gone", not os.path.exists(os.path.join(disk.data, "room.tmp")))
                    elif got[word] == "waits" and not WINDOWS:   # there the next try is another process, which nobody here could end
                        named = re.search(r" (\d+) MB are enough\.", out)
                        check(what + ": it says how much room is enough", named, "" if named else out[-1500:])
                        if named and by_itself:
                            given = disk.give(int(named[1]) * 10 ** 6)
                            then = "then the %s MB that it named, %s bytes" % (named[1], given)
                            if not check("%s, %s: the disk can give them" % (what, then), given):
                                node.stop()
                                continue
                        else:
                            by_itself, then = True, "then room"
                            disk.make_room()
                        began = time.monotonic()
                        check("%s, %s: it starts by itself" % (what, then), wait_for(node._up, timeout=90)[0], said(0)[-1500:])
                        print("     after %.0f s, and %d bytes are free" % (time.monotonic() - began, disk.free()), flush=True)
                        disk.make_room()
                        check("%s, %s: every letter can be read" % (what, then), letters() == sent, letters())
                node.stop()
            if len(got) == 2:
                if got["this build"] == "up" or got["v" + BEFORE] != "up":
                    seen[room] = got
                    check("%d KB free: this build starts if v%s does" % (room, BEFORE), True)
                    continue
                counts = many(room)
                if counts:
                    seen[room] = got
                    check("%d KB free: in %d plays each this build starts less than %d times fewer than v%s" % (room, MANY, FEWER, BEFORE),
                          counts["v" + BEFORE] - counts["this build"] < FEWER, counts)
        # That the sizes tell something: with the least of them v0.5.23 waits, with the most it starts.
        ups = [seen[r]["v" + BEFORE] == "up" for r in sorted(seen)]
        check("v%s waits with little room and starts with more" % BEFORE, ups and not ups[0] and ups[-1], seen)
        check("at least three quarters of the sizes up to 64 KB were measured to the block", sum(r in seen for r in SMALL) * 4 >= len(SMALL) * 3, unmeasured)
        back()
        check("with room this build starts from that store", begin(a.bin)[0] == "up")
        check("with room every letter is there", letters() == sent, letters())
        said_yes = [req("GET", net.api["a"], "/api/readers", net.token("a", name)) for name in ("moss", "fern")]
        check("and this build counts both yeses", [(st, out.get("ui_consent", {}).get("consent")) for st, out in said_yes] == [(200, True)] * 2, said_yes)
    finally:
        net.stop()
        disk.away()
        print("%d sizes played, %d not measured on this disk%s" % (len(seen), len(unmeasured), ": %s KB" % ", ".join(map(str, sorted(unmeasured))) if unmeasured else ""), flush=True)
    report(work)


if __name__ == "__main__":
    main()

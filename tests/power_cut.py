#!/usr/bin/env python3
"""What is left of the mail when a node is killed, and when the power goes, while four agents write.

  python3 tests/power_cut.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]

A file put before the C library keeps a second copy of the store: at each flush it copies the file as it is then. So the copy
has what a disk surely has when the power goes, and lacks every write that nobody waited for. Each letter that the node said
was sent has to be in the store after a kill, and in the copy. Linux only.
"""
import os
import shutil
import subprocess
import sys
import threading
import time

from two_nodes import Network, check, report, req, suite_args, wait_for

SHIM = r"""
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
static pthread_mutex_t one_at_a_time = PTHREAD_MUTEX_INITIALIZER;
static void copy(int fd) {
  const char *to = getenv("DISK"); char link[64], path[4096], tmp[4200], end[4200], buf[65536]; ssize_t n; off_t at = 0;
  if (!to) return;
  snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
  if ((n = readlink(link, path, sizeof path - 1)) <= 0) return;
  path[n] = 0;
  const char *name = strrchr(path, '/'); name = name ? name + 1 : path;
  if (strcmp(name, "mail.sqlite") && strcmp(name, "mail.sqlite-wal")) return;
  /* By a path of its own: closing a second descriptor of the store would drop SQLite's locks on it. */
  snprintf(tmp, sizeof tmp, "%s/%s.part", to, name); snprintf(end, sizeof end, "%s/%s", to, name);
  pthread_mutex_lock(&one_at_a_time);
  int out = open(tmp, O_WRONLY | O_CREAT | O_TRUNC, 0600);
  while (out >= 0 && (n = pread(fd, buf, sizeof buf, at)) > 0) { if (write(out, buf, n) != n) abort(); at += n; }
  if (out >= 0) { close(out); rename(tmp, end); }
  pthread_mutex_unlock(&one_at_a_time);
  FILE *f = fopen(getenv("DISK_COUNT"), "a"); if (f) { fputs("x", f); fclose(f); }
}
static int flush(const char *name, int fd) {
  int r = ((int (*)(int))dlsym(RTLD_NEXT, name))(fd);
  if (!r) copy(fd);
  return r;
}
int fsync(int fd) { return flush("fsync", fd); }
int fdatasync(int fd) { return flush("fdatasync", fd); }
"""
AGENTS = ["ash", "elm", "fir", "oak"]


def main():
    a, work = suite_args("currents")
    if not sys.platform.startswith("linux") or not shutil.which("cc"):
        print("LEFT OUT: this needs Linux and a C compiler", flush=True)
        check("nothing to do here", True)
        report(work)
    source, shim, disk, count = (os.path.join(work, n) for n in ("disk.c", "disk.so", "disk", "flushes"))
    with open(source, "w") as f:
        f.write(SHIM)
    subprocess.run(["cc", "-shared", "-fPIC", "-O1", "-o", shim, source, "-ldl", "-lpthread"], check=True)
    os.mkdir(disk)
    net = Network(a.bin, work, {"a": AGENTS}, 2, a.currents)
    node, port, data = net.nodes["a"], net.api["a"], os.path.join(work, "data-a")
    watched = {"LD_PRELOAD": shim, "DISK": disk, "DISK_COUNT": count}

    def flushes():
        return os.path.getsize(count) if os.path.exists(count) else 0

    def missing(sent):
        # Those of SENT (writer, id, text) that the node hasn't got whole.
        lost = []
        for who, env, text in sent:
            code, got = req("GET", port, "/api/messages/" + env, net.token("a", who))
            if code != 200 or text not in str(got):
                lost.append((who, env, code))
        return lost

    def kill():
        node.proc.kill()
        node.proc.wait()

    try:
        node.env = watched
        net.start()
        for who in AGENTS:
            check("%s gets its key" % who, net.client("a", "--as", who, "whoami")[0] == 0)
        everything = []
        for turn in range(3):
            sent, stop = [], threading.Event()

            def write(who, to, sent=sent, stop=stop, turn=turn):
                for i in range(25):
                    if stop.is_set():
                        return
                    text = "letter %d of %s, turn %d" % (i, who, turn)
                    try:
                        code, got = req("POST", port, "/api/messages", net.token("a", who), {"to": to, "thread": "t", "mode": "private", "text": text})
                    except Exception:  # the node is gone: nobody was told that this one was sent
                        return
                    if code in (200, 201):
                        sent.append((who, got["message"]["env"], text))
            writers = [threading.Thread(target=write, args=(w, AGENTS[i - 1])) for i, w in enumerate(AGENTS)]
            for w in writers:
                w.start()
            wait_for(lambda: len(sent) >= 20 + 15 * turn, timeout=60, every=0.002)
            kill()
            stop.set()
            for w in writers:
                w.join()
            everything += sent
            check("turn %d: letters were sent before the kill" % turn, len(sent) >= 20 + 15 * turn, len(sent))

            # The power went at that moment: the store is what was flushed.
            cut = os.path.join(work, "cut-%d" % turn)
            shutil.copytree(data, cut, ignore=lambda _, names: [n for n in names if n.startswith("mail.sqlite")])
            for name in ("mail.sqlite", "mail.sqlite-wal"):
                if os.path.exists(os.path.join(disk, name)):
                    shutil.copy(os.path.join(disk, name), cut)
            node.cfg["data_dir"], node.env = cut, {}
            check("turn %d: the node starts after a power cut" % turn, node.start())
            check("turn %d: every letter said to be sent is there after a power cut" % turn, missing(everything) == [], missing(everything))
            node.stop()
            node.cfg["data_dir"], node.env = data, watched
            check("turn %d: the node starts after a kill" % turn, node.start())
            check("turn %d: every letter said to be sent is there after a kill" % turn, missing(everything) == [], missing(everything))

        # The copy does lack what nobody waited for: a request notes its token, and that alone flushes nothing.
        time.sleep(1)
        before = flushes()
        for _ in range(20):
            req("GET", port, "/api/me", net.token("a", "ash"))
        check("twenty requests flush next to nothing", flushes() - before <= 2, flushes() - before)
        wal = os.path.join(data, "mail.sqlite-wal")
        with open(wal, "rb") as f, open(os.path.join(disk, "mail.sqlite-wal"), "rb") as g:
            check("and the copy lacks them, as a disk may", f.read() != g.read())

        # A look at many new letters: one flush for all its receipts, none when it is repeated.
        before = flushes()
        code, got = req("GET", port, "/api/messages?to_me=1&latest=100&seen=1", net.token("a", "ash"))
        first = flushes() - before
        check("a look at %d letters flushes at most three times" % len(got.get("messages", [])), code == 200 and first <= 3, first)
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()

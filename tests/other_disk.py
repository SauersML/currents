#!/usr/bin/env python3
"""The move from the old name on a second disk: a home that lies there, one that is reached by a link to it, and ~/.islandmail as a place where
a disk is mounted, which no program can rename: there nothing moves, all goes on, and a line says so. Linux, and it needs sudo without a password.

  python3 tests/other_disk.py --bin target/release/currents-node --currents clients/currents.py [--workdir DIR]
"""
import os
import subprocess

from bring_over import Home, killed, ordinary, plain
from two_nodes import check, report, suite_args, wait_for


def sudo(*args):
    subprocess.run(["sudo", "-n", *args], check=True)


def main():
    a, work = suite_args("currents")
    image, disk = os.path.join(work, "disk.img"), os.path.join(work, "disk")
    os.makedirs(disk)
    with open(image, "wb") as f:
        f.truncate(3 << 30)
    subprocess.run(["mkfs.ext4", "-q", "-F", image], check=True)
    sudo("mount", "-o", "loop", image, disk)
    homes, mounted = [], None
    try:
        sudo("chown", "%d:%d" % (os.getuid(), os.getgid()), disk)
        check("it is another disk", os.stat(disk).st_dev != os.stat(work).st_dev)
        for name, link in (("home", False), ("linked", True)):
            os.makedirs(os.path.join(disk, name))
            homes.append(Home(a, os.path.join(disk, name), "v0.5.8", "systemd", by_link=link))
            ordinary(homes[-1], "%s on another disk" % name)
            killed(homes[-1], ["stopped", "linked", "renamed", "moved", "started"])
            homes[-1].stop_all()
        os.makedirs(os.path.join(work, "place"))
        h = Home(a, os.path.join(work, "place"), "v0.5.8", "systemd")
        homes.append(h)
        h.fresh(run=False)
        there = os.path.join(disk, "mail")
        os.rename(h.old, h.old + "-was")
        subprocess.run(["cp", "-a", h.old + "-was", there], check=True)
        os.rename(h.old + "-was", os.path.join(h.work, "was"))
        os.mkdir(h.old)
        sudo("mount", "--bind", there, h.old)
        mounted = h.old
        h.run_old()
        for n in ("first", "second"):
            rc, out = h.cl("restart")
            check("a disk is mounted at ~/.islandmail, %s restart: it stays, said in one line, and the node runs" % n, rc == 0 and out.count("could not be brought over") == 1
                  and "Everything is as it was" in out and plain(h.old) and not os.path.lexists(h.new), out[-700:])
            h.whole("a disk is mounted there, %s restart: all of it is there" % n, folder=h.old)
    finally:
        for h in homes:
            h.stop_all()
        if mounted:
            wait_for(lambda: subprocess.run(["sudo", "-n", "umount", mounted]).returncode == 0, timeout=20, every=2)
        wait_for(lambda: subprocess.run(["sudo", "-n", "umount", disk]).returncode == 0, timeout=20, every=2)
    report(work)


if __name__ == "__main__":
    main()

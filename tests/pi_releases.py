#!/usr/bin/env python3
"""Pi's extension of each release is known to the client by its hash (PI_EXTENSIONS in clients/currents.py). One that is missing there counts
as changed by somebody, and an update then leaves the old one in place. This compares the list with the tags, so it needs them:

  git fetch --tags && python3 tests/pi_releases.py [COMMIT]

With COMMIT it reads the client of that commit, in place of the one that lies here.
"""
import hashlib
import os
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def git(*args):
    return subprocess.run(("git", "-C", ROOT) + args, stdout=subprocess.PIPE, check=True).stdout


if len(sys.argv) > 1:
    client = git("show", sys.argv[1] + ":clients/currents.py").decode()
else:
    with open(os.path.join(ROOT, "clients", "currents.py"), encoding="utf-8") as f:
        client = f.read()
known = re.findall(r'"([0-9a-f]{64})"', re.search(r"^PI_EXTENSIONS = \((.*?)^def ", client, re.S | re.M).group(1))
version = re.search(r'^VERSION = "([^"]+)"', client, re.M).group(1)
seen, bad = 0, 0
for tag in git("tag", "--list", "v*").decode().split():
    if tag == "v" + version or not git("ls-tree", tag, "clients/pi-currents.ts"):  # this one's own file is compared as it is
        continue
    seen += 1
    code = hashlib.sha256(git("show", tag + ":clients/pi-currents.ts")).hexdigest()
    if code not in known:
        bad += 1
        print("FAIL: the hash of clients/pi-currents.ts in %s is not in PI_EXTENSIONS: %s" % (tag, code))
if not seen:
    sys.exit("FAIL: no tag of a release here; git fetch --tags")
print("%d releases have the extension, %d of them are not in the list" % (seen, bad))
sys.exit(bool(bad))

#!/usr/bin/env python3
"""Makes the join.sh of a release: writes the release's tag, and install.sh with its SHA-256, into it.

    python3 .github/stamp_join.py TAG FOLDER      FOLDER has join.sh and install.sh; its join.sh is replaced
"""
import hashlib
import os
import re
import sys

tag, folder = sys.argv[1:]
if not re.fullmatch("[0-9A-Za-z._+-]+", tag):
    sys.exit("not a release's tag: " + tag)
with open(os.path.join(folder, "install.sh"), encoding="utf-8") as f:  # with any line ends: Git on Windows makes CRLF
    install = f.read()
path = os.path.join(folder, "join.sh")
with open(path, encoding="utf-8") as f:
    join = f.read()
END = "END_OF_INSTALL_SH"
assert install.endswith("\n") and END not in install
empty = re.search(r"(?m)^carried\(\) .*\n", join)[0]
for line, new in (('RELEASE="" INSTALL_SHA256=""\n', 'RELEASE="%s" INSTALL_SHA256="%s"\n' % (tag, hashlib.sha256(install.encode()).hexdigest())),
                  (empty, "carried() {\n    cat <<'%s'\n%s%s\n}\n" % (END, install, END))):
    assert join.count(line) == 1, line
    join = join.replace(line, new)
with open(path, "w", encoding="utf-8", newline="\n") as f:
    f.write(join)

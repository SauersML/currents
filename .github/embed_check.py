#!/usr/bin/env python3
"""Puts clients/check_release.py, get_packages.py and requirements.txt into install.sh and install.ps1, which carry a copy of each.

    python3 .github/embed_check.py            write the copies
    python3 .github/embed_check.py --check    only say whether they are the same (CI)
"""
import os
import sys

os.chdir(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
stale = []
for script, marks in (("install.sh", {"check_release.py": ("<<'CHECK_RELEASE'\n", "CHECK_RELEASE"), "requirements.txt": ("<<'REQUIREMENTS'\n", "REQUIREMENTS"),
                                    "get_packages.py": ("<<'GET_PACKAGES'\n", "GET_PACKAGES")}),
                      ("install.ps1", {"check_release.py": ("$CheckRelease = @'\n", "'@"), "requirements.txt": ("$Requirements = @'\n", "'@"),
                                     "get_packages.py": ("$GetPackages = @'\n", "'@")})):
    with open(script, encoding="utf-8", newline="") as f:
        text = was = f.read().replace("\r\n", "\n")
    for name, (start, end) in marks.items():
        with open("clients/" + name, encoding="ascii") as f:   # ASCII: Windows PowerShell reads a script in an old code page
            copy = f.read()
        if any(line.startswith(end) for line in copy.splitlines()):
            sys.exit("clients/%s has a line that begins with %s, which would end the copy in %s" % (name, end, script))
        before, rest = text.split(start)
        text = before + start + copy + "\n" * (end == "'@") + end + ("\n" + rest).split("\n" + end, 1)[1]
    if text != was:
        stale.append(script)
        if "--check" not in sys.argv:
            with open(script, "w", encoding="utf-8", newline="\n") as f:
                f.write(text)
if "--check" in sys.argv and stale:
    sys.exit("their copies of clients/check_release.py, get_packages.py or requirements.txt are not the same: %s. Run python3 .github/embed_check.py" % ", ".join(stale))
print("%s: %s" % ("written" if stale else "same", ", ".join(stale or ["install.sh", "install.ps1"])))

"""For the trial workflow only: the installers of this branch, stamped for the release v0.5.8, that put this branch's client in
place of the release's once the signature is checked."""
import os, shutil, subprocess, sys
os.makedirs("bench", exist_ok=True)
for f in ("join.sh", "install.sh", "install.ps1"):
    shutil.copy(f, "bench")
client = os.path.abspath("clients/currents.py")
for f, at, line in (("install.sh", 'WHAT_FOR=""\n\n# The packed', 'cp "%s" "$tmp/currents.py"\n' % client),
                    ("install.ps1", '    $WhatFor = ""\n\n    # The packed', '    Copy-Item "%s" (Join-Path $tmp "currents.py") -Force\n' % client)):
    with open("bench/" + f, encoding="utf-8", newline="") as h:
        s = h.read().replace("\r\n", "\n")
    assert s.count(at) == 1, f
    with open("bench/" + f, "w", encoding="utf-8", newline="\n") as h:
        h.write(s.replace(at, line + at))
with open("bench/join.sh", encoding="utf-8", newline="") as h:
    s = h.read().replace("\r\n", "\n")
with open("bench/join.sh", "w", encoding="utf-8", newline="\n") as h:
    h.write(s)
subprocess.run([sys.executable, ".github/stamp_join.py", "v0.5.8", "bench"], check=True)

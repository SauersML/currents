"""For the trial workflow only: the installers of this branch, stamped for the release v0.5.8, that put this branch's client in
place of the release's once the signature is checked."""
import os, shutil, subprocess, sys
os.makedirs("bench", exist_ok=True)
for f in ("join.sh", "install.sh", "install.ps1"):
    shutil.copy(f, "bench")
prep = os.path.abspath("bench/prep")   # the release has no packed program yet: as many bytes of it are fetched as that will have
def as_if_packed(s):
    i = s.index("get_program() {"); j = s.index("\n}\n", i)
    return s[:i] + 'get_program() {\n    curl -fsSL -r 0-9900000 -o "$tmp/part" "$base/currents-node-$plat" && cp "%s" "$tmp/currents-node-$plat"' % prep + s[j:]
client = os.path.abspath("clients/currents.py")
for f, at, line in (("install.sh", 'WHAT_FOR=""\n\n# The packed', 'cp "%s" "$tmp/currents.py"; "${checker[@]}" "%s/unxz.py" "%s.xz" "$tmp/x"\n' % (client, os.path.dirname(prep), prep)),
                    ("install.ps1", '    $WhatFor = ""\n\n    # The packed', '    Copy-Item "%s" (Join-Path $tmp "currents.py") -Force\n' % client)):
    with open("bench/" + f, encoding="utf-8", newline="") as h:
        s = h.read().replace("\r\n", "\n")
    assert s.count(at) == 1, f
    with open("bench/" + f, "w", encoding="utf-8", newline="\n") as h:
        s = s.replace(at, line + at)
        h.write(as_if_packed(s) if f == "install.sh" else s)
with open("bench/join.sh", encoding="utf-8", newline="") as h:
    s = h.read().replace("\r\n", "\n")
with open("bench/join.sh", "w", encoding="utf-8", newline="\n") as h:
    h.write(s)
subprocess.run([sys.executable, ".github/stamp_join.py", "v0.5.8", "bench"], check=True)
if os.name != "nt":
    plat = {"x86_64": "x86_64", "arm64": "aarch64", "aarch64": "aarch64"}[os.uname().machine] + ("-macos" if sys.platform == "darwin" else "-linux")
    subprocess.run(["curl", "-fsSL", "-o", prep, "https://github.com/SauersML/currents/releases/download/v0.5.8/currents-node-" + plat], check=True)
    import lzma
    with open(prep, "rb") as h, lzma.open(prep + ".xz", "wb", preset=6) as o:
        o.write(h.read())
    with open("bench/unxz.py", "w") as h:
        h.write("import lzma, shutil, sys\nshutil.copyfileobj(lzma.open(sys.argv[1]), open(sys.argv[2], 'wb'), 1 << 20)\n")

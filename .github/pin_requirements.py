#!/usr/bin/env python3
"""Writes clients/requirements.txt: the newest `cryptography` and what it needs, each file by its SHA-256. Then the list in
clients/get_packages.py: of the same versions, the files that the installers fetch without pip.

    python3 .github/pin_requirements.py && python3 .github/embed_check.py
    python3 .github/pin_requirements.py --list       only that list, for the versions in requirements.txt

Needs uv, which finds the versions for every system and Python from 3.9.2 on. The hashes are PyPI's, of the files for the
systems that Currents has programs for, and of the sources (for a Python that is newer than the files).
"""
import json
import os
import re
import subprocess
import sys
import urllib.request

os.chdir(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
WANTED = """# Intel Macs: 48.0.1 is the last version with a ready-made package for them; a newer one would have to be compiled there.
cryptography>=48.0.1,<49; sys_platform == "darwin" and platform_machine == "x86_64"
cryptography>=49; sys_platform != "darwin" or platform_machine != "x86_64"
"""
FOR = re.compile(r"\.tar\.gz$|-any\.whl$|-cp3\d+-(abi3|cp3\d+)-(macosx_.*|(manylinux.*_(x86_64|aarch64))|win_amd64|win_arm64)\.whl$")
# One file for each Python and system: that for the oldest glibc also runs on newer ones, and that of an older Python's stable
# interface (abi3) on newer ones.
FETCHED = re.compile(r"-(py3-none-any|cp3\d+-(abi3|cp3\d+)-(macosx_\w+|win_amd64|win_arm64|manylinux2014_\w+\.manylinux_2_17_(x86_64|aarch64)))\.whl$")


def files_of(name, version):
    with urllib.request.urlopen("https://pypi.org/pypi/%s/%s/json" % (name, version), timeout=30) as r:
        return [f for f in json.load(r)["urls"] if not f["yanked"]]


def pin():
    said = subprocess.run(["uv", "pip", "compile", "--universal", "--python-version", "3.9.2", "--no-header", "--no-annotate", "--no-python-downloads", "-"],
                          input=WANTED, stdout=subprocess.PIPE, text=True, check=True).stdout
    lines = ["# Written by .github/pin_requirements.py. " + WANTED.splitlines()[0][2:]]
    for line in said.splitlines():
        name, version = re.match(r"([\w.-]+)==([\w.]+)", line).groups()
        hashes = sorted({f["digests"]["sha256"] for f in files_of(name, version) if FOR.search(f["filename"])})
        lines.append(" \\\n".join([line] + ["    --hash=sha256:" + h for h in hashes]))
    with open("clients/requirements.txt", "w", encoding="ascii", newline="\n") as f:
        f.write("\n".join(lines) + "\n")


def fetched():
    with open("clients/requirements.txt", encoding="ascii") as f:
        text = f.read()
    lines = []
    for name, version, marker in re.findall(r"(?m)^([\w.-]+)==([\w.]+) ; (.*?) \\$", text):
        if name == "pycparser":
            continue
        for f in sorted(files_of(name, version), key=lambda f: f["filename"]):
            file, digest = f["filename"], f["digests"]["blake2b_256"]
            if not FETCHED.search(file) or f["digests"]["sha256"] not in text:
                continue
            # The older version of a package only where the newer one doesn't go.
            if "sys_platform == 'darwin'" in marker and "macosx" not in file or "python_full_version < '3.10'" in marker and "-cp39-" not in file:
                continue
            assert f["url"].split("/packages/")[1].replace("/", "").startswith(digest), f["url"]
            lines.append("%s %s" % (file, digest))
    with open("clients/get_packages.py", encoding="ascii") as f:
        text = f.read()
    before, rest = text.split('FILES = """\n')
    with open("clients/get_packages.py", "w", encoding="ascii", newline="\n") as f:
        f.write(before + 'FILES = """\n' + "".join(line + "\n" for line in lines) + '"""\n' + rest.split('"""\n', 1)[1])


if "--list" not in sys.argv:
    pin()
fetched()

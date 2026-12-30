#!/usr/bin/env python3
"""The agent programs that our workflows open, each at a fixed version whose sum is in .github/agent-programs.

  python3 .github/agent_programs.py claude codex ...   installs these and puts them on the PATH of the job's next steps
  python3 .github/agent_programs.py --newer            says which of them have a newer release; installs nothing
  python3 .github/agent_programs.py --newest           writes the newest versions and their sums there, to be looked at and committed

From npm: a package-lock.json for each program, with the SHA-512 of every package. `npm ci` takes only those. Of the packages' own install
scripts only those in SCRIPTS run, because they put the program in its place, and with npm offline: OpenCode's would otherwise fetch a
package without a sum if the one for this computer didn't start. Antigravity: version, address and SHA-512 from its maker's list.
"""
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request

HERE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "agent-programs")
NPM = {"claude": "@anthropic-ai/claude-code", "codex": "@openai/codex", "opencode": "@opencode/cli", "opencode1": "opencode-ai@1",
       "gemini": "@google/gemini-cli", "pi": "@earendil-works/pi-coding-agent"}
SCRIPTS = {"claude": "@anthropic-ai/claude-code", "opencode": "@opencode/cli", "opencode1": "opencode-ai"}
AGY = os.path.join(HERE, "agy.json")
LIST = "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/%s.json"
WINDOWS = os.name == "nt"


def npm(*args, cwd=None, out=None):
    return subprocess.run([shutil.which("npm"), *args], cwd=cwd, check=True, stdout=out, encoding="utf-8")


def fetch(url):
    with urllib.request.urlopen(url, timeout=300) as r:
        return r.read()


def checked(data, sha512, name):
    if hashlib.sha512(data).hexdigest() != sha512:
        sys.exit("%s: not the file whose SHA-512 is in %s" % (name, AGY))
    return data


def add_to_path(folder):
    print("on the PATH: %s" % folder, flush=True)
    if os.environ.get("GITHUB_PATH"):
        with open(os.environ["GITHUB_PATH"], "a", encoding="utf-8") as f:
            f.write(folder + "\n")


def install_npm(name, root):
    folder = os.path.join(root, name)
    shutil.copytree(os.path.join(HERE, name), folder)
    npm("ci", "--ignore-scripts", "--no-audit", "--no-fund", cwd=folder)
    if name in SCRIPTS:
        npm("rebuild", "--offline", "--foreground-scripts", SCRIPTS[name], cwd=folder)
    return os.path.join(folder, "node_modules", ".bin")


def install_agy():
    """What its own installer does, but with our sum and not with the one that its server names today."""
    system = "windows_amd64" if WINDOWS else "darwin_arm64" if sys.platform == "darwin" else "linux_amd64"
    with open(AGY, encoding="utf-8") as f:
        one = json.load(f)[system]
    folder = os.path.join(os.environ["LOCALAPPDATA"], "agy", "bin") if WINDOWS else os.path.expanduser("~/.local/bin")
    program = os.path.join(folder, "agy.exe" if WINDOWS else "agy")
    os.makedirs(folder, exist_ok=True)
    data = checked(fetch(one["url"]), one["sha512"], "Antigravity")
    if one["url"].endswith(".tar.gz"):
        with tempfile.TemporaryFile() as f:
            f.write(data)
            f.seek(0)
            with tarfile.open(fileobj=f) as t:
                data = t.extractfile("antigravity").read()
    with open(program, "wb") as f:
        f.write(data)
    os.chmod(program, 0o755)
    return folder, program


def fixed():
    """{program: its version}"""
    said = {}
    for name in NPM:
        with open(os.path.join(HERE, name, "package.json"), encoding="utf-8") as f:
            said[name] = next(iter(json.load(f)["dependencies"].values()))
    with open(AGY, encoding="utf-8") as f:
        said["agy"] = json.load(f)["linux_amd64"]["version"]
    return said


def newest():
    said = {}
    for name, package in NPM.items():
        got = json.loads(npm("view", package, "version", "--json", out=subprocess.PIPE).stdout)
        said[name] = max(got, key=lambda v: [int(n) for n in re.findall(r"\d+", v)]) if isinstance(got, list) else got
    said["agy"] = json.loads(fetch(LIST % "linux_amd64"))["version"]
    return said


def main():
    args = sys.argv[1:]
    if args == ["--newer"]:
        ours = fixed()
        for name, version in newest().items():
            if version != ours[name]:
                print("::warning::%s is at %s here, and there is %s: python3 .github/agent_programs.py --newest" % (name, ours[name], version))
        return
    if args == ["--newest"]:
        for name, package in NPM.items():
            folder = os.path.join(HERE, name)
            with open(os.path.join(folder, "package.json"), "w", encoding="utf-8") as f:
                f.write('{"private": true}\n')
            npm("install", "--package-lock-only", "--ignore-scripts", "--save-exact", "--no-audit", "--no-fund", package, cwd=folder)
        with open(AGY, "w", encoding="utf-8") as f:
            json.dump({s: json.loads(fetch(LIST % s)) for s in ("linux_amd64", "darwin_arm64", "windows_amd64")}, f, indent=2)
            f.write("\n")
        return
    unknown = [a for a in args if a not in NPM and a != "agy"]
    if unknown or not args:
        sys.exit("one or more of: " + " ".join([*NPM, "agy"]))
    root = tempfile.mkdtemp(prefix="agent-programs-", dir=os.environ.get("RUNNER_TEMP"))
    for name in args:
        if name == "agy":
            folder, program = install_agy()
            subprocess.run([program, "install"], stdin=subprocess.DEVNULL)   # as its installer does, which doesn't mind a failure either
        else:
            folder = install_npm(name, root)
        add_to_path(folder)


if __name__ == "__main__":
    main()

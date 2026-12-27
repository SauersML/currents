#!/usr/bin/env python3
"""docs/uninstall.md, typed as it is printed, after join.sh: the node ends, nothing starts it again, and keys and mail are still there.

  python3 tests/uninstall_steps.py [--print]

It takes the node and the programs out of the home it runs in, so it runs only on GitHub's computers (Linux with systemd, macOS).
--print only shows the commands it would type. Section 1 is about agent programs: tests/client.py and tests/settings.py have it.
"""
import os
import re
import subprocess
import sys
import time

MAC, HOME = sys.platform == "darwin", os.path.expanduser("~")
PAGE = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "docs", "uninstall.md")


def printed(section, before):
    """The commands under the heading that begins with SECTION, in the first block after the line BEFORE."""
    with open(PAGE, encoding="utf-8") as f:
        part = re.search(r"(?ms)^## %s\..*?(?=^## |\Z)" % section, f.read()).group(0)
    return re.search(r"(?ms)^%s:\n\n```sh\n(.*?)^```" % re.escape(before), part).group(1)


def out(command):
    p = subprocess.run(command, shell=True, executable="/bin/bash", capture_output=True, text=True)
    return p.returncode, p.stdout + p.stderr


def check(what, ok, more=""):
    print("PASS" if ok else "FAIL", what, "" if ok else more, flush=True)
    if not ok:
        sys.exit(1)


def main():
    steps = [printed(2, "macOS" if MAC else "Linux with systemd"), printed(3, "macOS and Linux")]
    if "--print" in sys.argv:
        print("\n".join(steps))
        return
    if os.environ.get("GITHUB_ACTIONS") != "true":
        sys.exit("only on GitHub's computers: it takes Currents out of the home it runs in")
    service = "launchctl print gui/$(id -u)/org.currents.node" if MAC else "systemctl --user is-active currents-node"
    entry = os.path.join(HOME, "Library/LaunchAgents/org.currents.node.plist" if MAC else ".config/systemd/user/currents-node.service")
    check("join.sh made a node that runs as a service", out(service)[0] == 0 and out("pgrep -x currents-node")[0] == 0 and os.path.exists(entry), out(service)[1])
    keys = os.path.join(HOME, ".currents", "identities")
    had = sorted(os.listdir(keys))
    for lines in steps:
        rc, said = out("set -e\n" + lines)
        check("works as printed: " + " ; ".join(lines.split("\n")).strip(" ;"), rc == 0, said)
    time.sleep(15)   # longer than launchd and systemd wait before they start one again
    check("no node runs", out("pgrep -x currents-node")[0] != 0, out("pgrep -lx currents-node")[1])
    check("nothing starts it at the next login", out(service)[0] != 0 and not os.path.exists(entry)
          and (MAC or "currents" not in out("systemctl --user list-unit-files; crontab -l")[1]), out(service)[1])
    check("the programs are gone", not any(os.path.lexists(os.path.join(HOME, ".local", p)) for p in (
        "bin/currents", "bin/currents-node", "bin/islandmail", "bin/islandmail-node", "share/currents")))
    check("keys and mail are still there", had and sorted(os.listdir(keys)) == had and os.path.exists(os.path.join(HOME, ".currents/node/data")))


if __name__ == "__main__":
    main()

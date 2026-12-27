#!/usr/bin/env python3
"""docs/uninstall.md, typed as it is printed, on a computer where a person has settings and programs of their own.

  python3 tests/uninstall_steps.py [DIST | --print]

It takes Currents out of the home it runs in, so it runs only on GitHub's computers. With DIST, a release's files laid out as the
build does it, it sets that computer up first: things of the person's own, Currents, every agent program found, and a Codex thread
that mail wakes. After the page's sections 1 to 3 nothing of Currents may be left but ~/.currents, with every key and all mail, and
nothing of the person's may be gone or changed. Then it is installed again, and is who it was. Last, all four sections: no key and no
letter may be left anywhere in the home or among the temporary files. Without DIST: after join.sh, sections 2 and 3.
--print only shows the commands it would type.
"""
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import time

HOME, WINDOWS, MAC = os.path.expanduser("~"), os.name == "nt", sys.platform == "darwin"
PAGE = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "docs", "uninstall.md")
REPO = os.path.dirname(os.path.dirname(PAGE))
OURS = re.compile(rb"currents(?!ettings)|islandmail", re.I)  # Visual Studio has a CurrentSettings
# Where the installers and the agent programs keep things. The rest of the home is searched for names alone.
PLACES = (".local/bin", ".local/share", ".claude", ".claude.json", ".codex", ".gemini", ".config", ".pi", ".agents", ".bashrc",
          ".profile", ".bash_profile", ".zshrc", "Library/LaunchAgents")
WORDS = "a letter " + os.urandom(9).hex()  # never printed: GitHub's runner keeps what is printed in this home, too
LETTER = "currents --as moss.tests read --to-me --peek"
failed = []


def printed(section, before=None):
    """The commands under the heading that begins with SECTION: its first block, or the first after the line BEFORE."""
    with open(PAGE, encoding="utf-8") as f:
        part = re.search(r"(?ms)^## %s\..*?(?=^## |\Z)" % section, f.read()).group(0)
    return re.search(r"(?ms)%s```\w+\n(.*?)^```" % (r"^%s:\n\n" % re.escape(before) if before else ""), part).group(1)


def out(command):
    argv = ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", command] if WINDOWS else ["/bin/bash", "-c", command]
    p = subprocess.run(argv, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=900)
    return p.returncode, p.stdout + p.stderr


def check(what, ok, more=""):
    print("PASS" if ok else "FAIL", what, "" if ok else "\n     | " + str(more).strip()[-3000:].replace("\n", "\n     | "), flush=True)
    if not ok:
        failed.append(what)
    return ok


def typed(lines):
    """A block as somebody types it: each line by itself. A line that says it failed is a failure, also where the shell goes on."""
    for line in filter(None, map(str.strip, lines.splitlines())):
        rc, said = out(line)
        wrong = rc != 0 or (WINDOWS and "FullyQualifiedErrorId" in said)
        check("works as printed: " + line, not wrong, said)
        print("     " + said.strip().replace("\n", "\n     "))


def at(*names):
    return os.path.join(HOME, *names)


def put(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "a" if os.path.exists(path) and not path.endswith(".json") else "w", encoding="utf-8", newline="") as f:
        f.write(text)


def person():
    """What somebody has on their computer: settings of each program, tools and a job of their own."""
    hook = {"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "echo mine"}]}]}}
    server = {"mcpServers": {"mine": {"command": "echo", "args": ["mine"]}}}
    mine = {
        at(".claude", "settings.json"): json.dumps(dict(hook, model="mine"), indent=3) + "\n",
        at(".claude", "skills", "mine", "SKILL.md"): "---\nname: mine\ndescription: mine\n---\nmine\n",
        at(".claude.json"): json.dumps(server, indent=2),
        at(".codex", "config.toml"): "# mine\nmodel = \"mine\"\n\n[mcp_servers.mine]\ncommand = \"echo\"\n",
        at(".gemini", "settings.json"): json.dumps(dict(server, theme="mine"), indent=4) + "\n",
        at(".gemini", "config", "mcp_config.json"): json.dumps(server, indent=2) + "\n",
        at(".config", "opencode", "plugins", "mine.js"): "export default async () => ({})\n",
        at(".pi", "agent", "extensions", "mine.ts"): "export default function () {}\n",
        at(".local", "bin", "mytool"): "#!/bin/sh\necho mine\n",
        at(".local", "share", "mytool", "notes"): "mine\n"}
    if MAC:
        mine[at("Library", "LaunchAgents", "mine.plist")] = "<plist version=\"1.0\"><dict><key>Label</key><string>mine</string></dict></plist>\n"
    for path, text in mine.items():
        put(path, text)
    if not WINDOWS and not MAC:
        out("(crontab -l 2>/dev/null; echo '5 4 * * 0 echo mine') | crontab -")
    return list(mine)


def read(path):
    try:
        with open(path, "rb") as f:
            return f.read()
    except OSError:
        return b""


def everything():
    """Path -> content of each file in PLACES; links count with where they lead."""
    got = {}
    for place in PLACES:
        top = at(*place.split("/"))
        files = [top] if os.path.isfile(top) else [os.path.join(b, n) for b, _, names in os.walk(top) for n in names]
        for f in files:
            got[f] = b"-> " + os.readlink(f).encode() if os.path.islink(f) else read(f)
    return got


def real(base, folders):
    """FOLDERS without the links: on Windows some lead back into the home, again and again."""
    top = os.path.realpath(base)
    return [d for d in folders if os.path.normcase(os.path.realpath(os.path.join(base, d))) == os.path.normcase(os.path.join(top, d))]


def named():
    """Everything in the home whose name is of Currents, outside its own folder and this checkout."""
    got = []
    for base, folders, files in os.walk(HOME):
        folders[:] = [d for d in real(base, folders) if os.path.join(base, d) not in (at(".currents"), REPO, os.path.dirname(REPO), os.path.dirname(os.path.dirname(REPO)))
                      and d not in (".cargo", ".rustup", ".npm", "node_modules", "Temp", "actions-runner", "runners", "work")]
        got += [os.path.join(base, n) for n in folders + files if OURS.search(n.encode("utf-8", "replace"))]
    return got


def starts():
    """What the system starts by itself, as text."""
    if WINDOWS:
        return out("Get-ItemProperty HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Run | Out-String -Width 4000; "
                   "Get-ScheduledTask | Where-Object { $_.TaskName -match 'currents|islandmail' } | Out-String; "
                   "Get-ChildItem ([Environment]::GetFolderPath('Startup')) | Out-String")[1]
    if MAC:
        return out("launchctl list; ls ~/Library/LaunchAgents")[1]
    return out("systemctl --user list-unit-files 2>/dev/null; systemctl --user list-units --all 2>/dev/null; crontab -l")[1]


def running():
    if WINDOWS:
        return out("Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -match 'currents(-node|\\.py|\\.cmd|\\.exe)' -and $_.CommandLine -notmatch "
                   "'uninstall_steps|Win32_Process' } | ForEach-Object { \"$($_.ProcessId) $($_.CommandLine)\" }")[1].strip()
    return "\n".join(x for x in out("ps -A -ww -o pid=,args=")[1].splitlines()
                     if re.search(r"currents(-node|\.py)|\.local/bin/currents|share/currents", x) and "uninstall_steps" not in x)


def keys_and_mail():
    keys = at(".currents", "identities")
    return {n: read(os.path.join(keys, n)) for n in sorted(os.listdir(keys))} if os.path.isdir(keys) else {}


def holding(secrets, since):
    """The files written since then, in the home and among the temporary ones, outside ~/.currents, that hold one of SECRETS."""
    got = []
    home, temp = (os.path.normcase(os.path.realpath(p)) for p in (HOME, tempfile.gettempdir()))
    for top in [HOME] + [temp] * (not temp.startswith(home + os.sep)):
        for base, folders, files in os.walk(top):
            folders[:] = [d for d in real(base, folders) if os.path.join(base, d) not in (at(".currents"), REPO)]
            for f in (os.path.join(base, n) for n in files):
                try:
                    s = os.stat(f, follow_symlinks=False)
                except OSError:
                    continue
                if stat.S_ISREG(s.st_mode) and max(s.st_mtime, s.st_ctime) >= since and any(x in read(f) for x in secrets):
                    got.append(f)
    return got


def install(dist, *more):
    if WINDOWS:
        rc, said = out("& '%s' -From '%s'" % (os.path.join(REPO, "install.ps1"), dist))
        check("install.ps1", rc == 0, said)
        os.environ["PATH"] = at(".local", "bin") + os.pathsep + os.environ["PATH"]
        return out("currents " + " ".join(more)) if more else (rc, said)
    return out("bash '%s/join.sh' --from '%s' %s" % (dist, dist, " ".join("-" * 2 * (i == 0) + w for i, w in enumerate(more))))


def off(cron, second, third):
    if cron:
        typed("pkill -x currents-node")
        out("crontab -l | grep -v currents-node | crontab -")
    else:
        typed(second)
    typed(third)
    time.sleep(15)  # longer than launchd and systemd wait before they start one again


def main():
    since = time.time() - 5
    system = "Windows (PowerShell)" if WINDOWS else "macOS" if MAC else "Linux with systemd"
    second, third = printed(2, system), printed(3, "Windows (PowerShell)" if WINDOWS else "macOS and Linux")
    fourth = printed(4, "Windows (PowerShell)" if WINDOWS else "macOS and Linux")
    dist = next((os.path.abspath(a) for a in sys.argv[1:] if not a.startswith("-")), None)
    if "--print" in sys.argv:
        print("\n".join([printed(1), second, third, fourth]))
        return
    if os.environ.get("GITHUB_ACTIONS") != "true":
        sys.exit("only on GitHub's computers: it takes Currents out of the home it runs in")
    # Linux without systemd: the node is started by cron, and the page says in words what to do.
    cron = not WINDOWS and not MAC and out("systemctl --user show-environment")[0] != 0
    if dist:
        if os.path.exists(at(".currents")):
            sys.exit("there is a Currents folder here already: this needs a machine of its own")
        mine = person()
        os.environ["PATH"] = at(".local", "bin") + os.pathsep + os.environ["PATH"]
        before, started = everything(), starts()
        rc, said = install(dist, "start", "moss")
        print(said)
        check("Currents is set up", rc == 0 and "done: you are moss" in said, said)
        rc, said = out("currents notify attach codex 01a2aa85-3e64-7c00-8a92-6f0adb890793")
        check("a Codex thread that mail wakes, with the job that keeps its waiter", rc == 0, said)
        for line in ("currents name desk", "currents name tests", "currents --as moss.desk send --to moss.tests '%s'" % WORDS):
            rc, said = out(line)
            check(line.replace(WORDS, "a letter"), rc == 0, said)
        check("the letter is there before", WORDS in out(LETTER)[1], out(LETTER)[1])
        print("--- what of Currents is here now:\n" + "\n".join(named()) + "\n--- started by the system:\n" + starts() + "\n--- running:\n" + running())
    check("a node runs, and the system starts it", "currents-node" in running() and OURS.search(starts().encode()), running() + starts())
    had = keys_and_mail()
    if dist:
        typed(printed(1))
        backup = at(".codex", "config.toml.bak-currents")
        if os.path.exists(backup):
            os.remove(backup)  # the page says so in words
    off(cron, second, third)
    check("nothing of Currents runs", not running(), running())
    left = starts()
    check("the system starts nothing of it", not OURS.search(left.encode()), "\n".join(x for x in left.splitlines() if OURS.search(x.encode())))
    now = keys_and_mail()
    check("every key is still there", had and now == had, (sorted(had), sorted(now)))
    check("and the mail", os.path.exists(at(".currents", "node", "data")))
    if dist:
        check("no file or folder is left that has its name", not named(), "\n".join(named()))
        after = everything()
        check("nothing of the person's is gone", not set(before) - set(after), sorted(set(before) - set(after)))
        for f in mine:
            if f == at(".claude.json"):  # Claude Code writes notes of its own into it
                servers = json.loads(after.get(f) or b"{}").get("mcpServers")
                check("~/.claude.json has the person's server and no other", servers == json.loads(before[f])["mcpServers"], servers)
            else:
                check("as it was: " + os.path.relpath(f, HOME), after.get(f) == before[f], after.get(f, b"").decode("utf-8", "replace"))
        changed = {f for f in after if after[f] != before.get(f)} - set(mine)
        ours = sorted(f for f in changed if OURS.search(after[f]) and not f.endswith((".bashrc", ".bash_profile", ".zshrc", ".profile"))
                      and ".claude.json.backup" not in f)  # Claude Code's own copies of its settings
        check("no other file speaks of Currents", not ours, "\n".join(ours))
        print("--- new or changed, and not ours:\n" + "\n".join(sorted(changed - set(ours))))
        if not WINDOWS and not MAC:
            check("the person's own job is still there", "echo mine" in out("crontab -l")[1], out("crontab -l")[1])
        rc, said = install(dist)
        if WINDOWS:
            check("installing again works", rc == 0, said)
            with open(PAGE, encoding="utf-8") as f:
                back = f.read().split("**To come back,**", 1)[1]
            for line in ("currents restart", "currents autostart", "currents setup"):
                check("on the page: " + line, "`%s`" % line in back)
                rc, said = out(line)
                check("  and it works", rc == 0, said)
            check("the system starts the node again", "currents-node" in running() and OURS.search(starts().encode()), running() + starts())
        else:
            check("installed again, it is who it was", rc == 0 and "done: you are moss" in said, said)
        check("with its keys", all(keys_and_mail().get(n) == k for n, k in had.items()))
        check("and its mail", WORDS in out(LETTER)[1], out(LETTER)[1])

        # Everything: the four sections, one after the other.
        seeds = [json.loads(k)["seed"].encode() for n, k in keys_and_mail().items() if n.endswith(".json") and b'"seed"' in k]
        check("the keys to look for are known", len(seeds) >= 3, sorted(keys_and_mail()))
        secrets = seeds + [WORDS.encode()]
        probe = at("probe-of-this-test")
        put(probe, seeds[0].decode())
        check("the search finds a key that lies in the home", holding(secrets, since) == [probe], holding(secrets, since))
        os.remove(probe)
        time.sleep(65)  # Claude Code makes at most one copy of its settings a minute: the next one has our entry in it
        typed(printed(1))
        off(cron, second, third)
        typed(fourth)
        time.sleep(15)
        check("~/.currents is gone and stays gone", not os.path.lexists(at(".currents")), "\n".join(named()))
        check("nothing of Currents runs, nor is started by the system", not running() and not OURS.search(starts().encode()), running() + starts())
        check("no key and no letter is left", not holding(secrets, since), "\n".join(holding(secrets, since)))
        check("nor a file with its name, but the copy of Codex's settings", set(named()) <= {backup}, "\n".join(named()))
        if not WINDOWS and not MAC and not cron:
            log = out("journalctl --user -u currents-node -o cat --no-pager")[1]
            check("the system's log has the node's lines, and no key and no letter", len(log) > 100 and not any(x in log.encode() for x in secrets),
                  "%d characters" % len(log))
        copies = at(".claude", "backups")
        copies = [os.path.join(copies, n) for n in os.listdir(copies)] if os.path.isdir(copies) else []
        for f in copies:
            try:
                entry = json.loads(read(f)).get("mcpServers", {}).get("currents")
            except ValueError:
                entry = "no JSON"
            print("--- Claude Code's own copy %s: %d bytes, the entry currents: %s" % (f, len(read(f)), json.dumps(entry)))
    print("%d checks failed" % len(failed) if failed else "all passed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()

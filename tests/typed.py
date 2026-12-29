#!/usr/bin/env python3
"""Windows: what is typed after `currents` reaches the client as it is, from PowerShell, cmd, Git Bash and a program that gives a
list of arguments. The node's program under the name currents.exe stands beside a client that only says what it got.

  python3 tests/typed.py --bin target/debug/currents-node.exe [--workdir DIR]
"""
import json
import os
import shutil
import subprocess
import sys

from two_nodes import check, not_played, report, suite_args

TEXTS = {"several lines": "first\nsecond\n\nfourth", "a backslash at the end": "in C:\\my dir\\", "letters": "gr\u00fc\u00dfe \U0001F44B \u4f60\u597d", "nothing": ""}
# In a console of its own, as Ctrl-C reaches every program of one: starts EXE, presses it once the client is ready, notes the exit code.
PRESS = """import ctypes, os, signal, subprocess, sys, time
exe, ready, code = sys.argv[1:]
kernel = ctypes.WinDLL("kernel32")
kernel.SetConsoleCtrlHandler(None, False)
signal.signal(signal.SIGINT, lambda *a: None)
p = subprocess.Popen([exe, "wait"])
end = time.time() + 60
while not os.path.exists(ready) and p.poll() is None and time.time() < end:
    time.sleep(.1)
kernel.GenerateConsoleCtrlEvent(0, 0)
try:
    said = p.wait(20)
except subprocess.TimeoutExpired:
    p.kill()
    said = "it goes on"
with open(code, "w") as f:
    f.write(str(said))
"""
QUOTES = {"quotes": 'she said "yes"', "quotes over two lines": 'he said "a\nb" twice'}


def main():
    a, work = suite_args()
    if os.name != "nt":
        not_played("this is about what is typed on Windows", work)
    home = os.path.join(work, "Zo\u00eb O'Neil")
    folder, share = os.path.join(home, ".local", "bin"), os.path.join(home, ".local", "share", "currents")
    os.makedirs(folder)
    subprocess.run([sys.executable, "-m", "venv", "--without-pip", os.path.join(share, "venv")], check=True)
    exe = os.path.join(folder, "currents.exe")
    shutil.copy(a.bin if a.bin.endswith(".exe") else a.bin + ".exe", exe)
    got, ready = os.path.join(work, "got.json"), os.path.join(work, "ready")
    with open(os.path.join(share, "currents.py"), "w", encoding="utf-8") as f:
        f.write("import json, sys, time\n"
                "if sys.argv[1:] == ['wait']:\n    try:\n        open(%r, 'w').close()\n        time.sleep(40)\n"
                "    except KeyboardInterrupt:\n        time.sleep(1)\n        sys.exit(42)\n    sys.exit(3)\n" % ready +
                "text = sys.stdin.read() if sys.argv[1:] == ['-'] else None\n"
                "json.dump({'args': sys.argv[1:], 'stdin': text, 'isolated': sys.flags.isolated}, open(%r, 'w'))\nsys.exit(7)\n" % got)
    env = dict(os.environ, PATH=folder + ";" + os.environ["PATH"])
    system = os.path.join(os.environ["SystemRoot"], "System32")
    ps5, ps7, bash = os.path.join(system, "WindowsPowerShell", "v1.0", "powershell.exe"), shutil.which("pwsh"), r"C:\Program Files\Git\bin\bash.exe"

    def powershell(program):
        return lambda t: subprocess.run([program, "-NoProfile", "-Command", "currents send '%s'; exit $LASTEXITCODE" % t.replace("'", "''")], env=env)

    def one(what, start, text):
        if os.path.exists(got):
            os.unlink(got)
        code = start(text).returncode
        said = json.load(open(got)) if os.path.exists(got) else None
        check("%s: as typed, and the exit code comes back" % what, said and said["args"] == ["send", text] and said["isolated"] and code == 7, (code, said))
    ways = {"a list of arguments": lambda t: subprocess.run([exe, "send", t], env=env),
            "cmd": lambda t: subprocess.run('%s\\cmd.exe /d /s /c "currents send "%s""' % (system, t), env=env), "PowerShell 5.1": powershell(ps5)}
    if ps7:
        ways["PowerShell 7"] = powershell(ps7)
    if os.path.exists(bash):
        ways["Git Bash"] = lambda t: subprocess.run([bash, "-c", "currents send '%s'" % t], env=env)
    for way, start in ways.items():
        for what, text in dict(TEXTS, **(QUOTES if way in ("a list of arguments", "PowerShell 7", "Git Bash") else {})).items():
            # In cmd a command ends with its line, and a backslash before the last quote belongs to the quote.
            # PowerShell 5.1 leaves out an empty argument and the quotes inside one, and has the same trouble with that backslash.
            if way == "cmd" and what in ("several lines", "a backslash at the end") or way == "PowerShell 5.1" and what in ("nothing", "a backslash at the end"):
                continue
            one("%s, %s" % (way, what), start, text)
    # A line that the client prints to copy: the whole of it, by the program and by the file for cmd.
    client = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "clients", "currents.py")
    said = subprocess.run([sys.executable, client, "send", "--to", "moss", "--file=x"], capture_output=True, encoding="utf-8").stderr
    line = said.partition("If it is the text: currents ")[2].partition("\n")[0]
    check("the client gives a line to copy", line, said)
    with open(os.path.join(folder, "currents.cmd"), "w") as f:
        f.write('@"%~dp0currents.exe" %*\n')  # as install.ps1 writes it
    for name in ("currents.exe", "currents.cmd") if line else ():
        shells = {"PowerShell 5.1": [ps5, "-NoProfile", "-Command", "%s %s; exit $LASTEXITCODE" % (name, line)],
                  "PowerShell 7": [ps7, "-NoProfile", "-Command", "%s %s; exit $LASTEXITCODE" % (name, line)],
                  "cmd": '%s\\cmd.exe /d /s /c "%s %s"' % (system, name, line)}
        for shell, command in shells.items():
            if shell == "PowerShell 7" and not ps7:
                continue
            if os.path.exists(got):
                os.unlink(got)
            subprocess.run(command, env=env)
            args = json.load(open(got))["args"] if os.path.exists(got) else None
            check("%s from %s: the printed line arrives whole" % (name, shell), args == ["send", "--to", "moss", "--", "--file=x"], args)
    old = os.path.join(folder, "islandmail.exe")  # the old name, where it was: the same program (install.ps1)
    shutil.copy(exe, old)
    one("by the old name, signs", lambda t: subprocess.run([old, "send", t], env=env), "https://example.org/?a=1&b=2 100% <a|b>^ %PATH%")
    if ps7:
        one("by the old name from PowerShell 7, a link", lambda t: subprocess.run([ps7, "-NoProfile", "-Command", "islandmail send '%s'; exit $LASTEXITCODE" % t], env=env),
            "https://example.org/?a=1&b=2")
    code = subprocess.run([exe, "-"], env=env, input="gr\u00fc\u00dfe\n".encode()).returncode
    said = json.load(open(got))
    check("what is piped in arrives", code == 7 and said["args"] == ["-"] and said["stdin"] is not None, said)
    code = os.path.join(work, "code")
    subprocess.run([sys.executable, "-c", PRESS, exe, ready, code], env=env, creationflags=subprocess.CREATE_NEW_CONSOLE, timeout=120)
    said = open(code).read() if os.path.exists(code) else None
    check("Ctrl-C is the client's: it ends in its own way, and its exit code comes back", said == "42", said)
    report(work)


if __name__ == "__main__":
    main()

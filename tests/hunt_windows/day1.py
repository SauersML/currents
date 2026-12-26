from common import *
import socket
LINE = "irm https://github.com/SauersML/currents/releases/latest/download/install.ps1 | iex"
head("who and where"); say(HOME, os.environ.get("USERNAME"), os.environ.get("TEMP"), sys.version)
ps("$PSVersionTable.PSVersion.ToString(); $HOME; [Console]::OutputEncoding.CodePage; $OutputEncoding.CodePage; Get-ExecutionPolicy; (Get-Command py,python,python3,uv,winget,claude,codex -ErrorAction SilentlyContinue).Source")
ps("$PSVersionTable.PSVersion.ToString(); $HOME; [Console]::OutputEncoding.CodePage; $OutputEncoding.CodePage", seven=True)
cmd("chcp & where python py uv winget")

head("no Python, no uv")
NO = ("python", "uv", "WindowsApps", "chocolatey", "pipx", "cargo", "C:\\Windows;")
rc, out = ps(LINE, env=new_env(drop=("python", "uv", "WindowsApps", "chocolatey", "pipx", "cargo")))
check("no Python: it says so, and what to do", "needs Python 3.9" in out, out)
check("  and nothing is left", not os.path.exists(BIN) and not glob.glob(os.path.join(os.environ["TEMP"], "currents-*")), "")

head("PATH with variables of the person's own, as Windows makes it")
with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Environment", 0, winreg.KEY_SET_VALUE) as k:
    winreg.SetValueEx(k, "MYTOOLS", 0, winreg.REG_SZ, r"C:\tools-1"); winreg.SetValueEx(k, "Path", 0, winreg.REG_EXPAND_SZ, r"%USERPROFILE%\AppData\Local\Microsoft\WindowsApps;%MYTOOLS%\bin;")
before = user_path()

head("the README's line, PowerShell 5.1, scripts not allowed (Restricted)")
rc, out = ps(LINE, policy="Restricted"); check("installs", rc == 0 and "Installed currents-node" in out, out)
after = user_path(); say(before, "->", after)
check("the person's PATH keeps its variables and its kind", after[0].startswith(before[0].rstrip(";")) and after[1] == before[1], (before, after))
say(open(os.path.join(BIN, "currents.cmd"), "rb").read())

head("check before anything is set up, and the advice typed as printed")
for sh in (ps, cmd, bash): sh("currents check")
bash("which currents; command -v currents.cmd")
cmd("currents join 'im1abc'"); ps("currents join 'im1abc'"); cmd("currents nonsense"); cmd("currents")

head("start"); rc, out = ps("currents start moss"); check("start", rc == 0, out)
say("Run:", reg(winreg.HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Run", "org.currents.node")); say(nodes())
ps("currents welcome"); ps("currents check"); cmd("currents check"); ps("currents")
rc, out = cur("--as", "moss.b", "whoami")

head("restart, stop, the start at login")
ps("currents restart"); say(nodes())
rc, out = ps("Stop-Process -Name currents-node"); time.sleep(2); ps("currents --as moss read --latest 1"); ps("currents check")
run_line = reg(winreg.HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Run", "org.currents.node")[0]
say("login runs:", run_line); subprocess.Popen(run_line, cwd=r"C:\Windows\System32", env=new_env()); time.sleep(12); say(nodes()); check("the entry for the login brings the node back", nodes(), "")

head("a second install over the first, the node on")
rc, out = ps(LINE); check("again", rc == 0, out); say("PATH", user_path()[0])
m = re.search(r"To restart it:\n\s+(.+)\n\s+(.+)\n", out)
if check("it prints how to restart", m, out): ps(m.group(1) + "; " + m.group(2)); time.sleep(5); say(nodes()); ps("currents --as moss read --latest 1")
rc, out = ps(LINE, seven=True); check("again, in PowerShell 7", rc == 0, out)
cmd('powershell -Command "%s"' % LINE)

head("8787 is another program's")
ps("Stop-Process -Name currents-node"); time.sleep(3)
s = socket.socket(); s.bind(("127.0.0.1", 8787)); s.listen(5)
ps("currents restart", timeout=120); ps("currents check"); s.close(); ps("currents restart")

head("uninstall as the page says")
for l in ("currents notify off --all", "currents mcp --remove codex", "currents autostart off", "Stop-Process -Name currents-node",
          'Remove-Item "$HOME\\.local\\bin\\currents.cmd", "$HOME\\.local\\bin\\currents-node.exe*"', 'Remove-Item "$HOME\\.local\\bin\\islandmail.cmd", "$HOME\\.local\\bin\\islandmail-node.exe*"', 'Remove-Item -Recurse "$HOME\\.local\\share\\currents"'):
    rc, out = ps(l); check("uninstall: " + l, rc == 0, out)
for f in glob.glob(HOME + r"\.local\**", recursive=True)[:20]: say("left:", f)
head("and back"); ps(LINE); ps('Start-Process -WindowStyle Hidden "$HOME\\.local\\bin\\currents-node.exe" "run `"$HOME\\.currents\\node\\config.json`""'); time.sleep(5); ps("currents --as moss read --latest 2"); ps("currents check")
end()

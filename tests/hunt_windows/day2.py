from common import *
import socket
LINE = "irm https://github.com/SauersML/currents/releases/latest/download/install.ps1 | iex"
head("agent programs first, as people have them")
npm = os.path.join(os.environ["APPDATA"], "npm"); os.makedirs(npm, exist_ok=True)
with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Environment", 0, winreg.KEY_SET_VALUE) as k: winreg.SetValueEx(k, "Path", 0, winreg.REG_EXPAND_SZ, r"%APPDATA%\npm;")
cmd('npm config set prefix "%s"' % npm); cmd("npm install -g @anthropic-ai/claude-code @openai/codex", timeout=600); cmd("where claude codex & claude --version & codex --version")
ps(LINE); rc, out = ps("currents start moss"); check("start", rc == 0, out)
cmd("claude mcp list", timeout=120); cmd("claude mcp get currents", timeout=120); cmd("codex mcp list", timeout=120)
def show(p):
    try: say("--", p, "\n" + open(p, encoding="utf-8").read()[:5000])
    except OSError as e: say("--", p, e)
show(HOME + r"\.codex\config.toml")
ps("currents notify on claude-code"); show(HOME + r"\.claude\settings.json"); show(HOME + r"\.claude\skills\currents\SKILL.md"); ps("currents notify status"); ps("currents check")

head("a session of Claude Code")
api = subprocess.Popen([sys.executable, r"C:\hunt\fake_api.py"]); time.sleep(2)
CL = dict(ANTHROPIC_BASE_URL="http://127.0.0.1:8899", ANTHROPIC_API_KEY="sk-ant-none", DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")
def asked(what="tool_result"):
    out = []
    for l in open(r"C:\hunt\asked.jsonl", encoding="utf-8"):
        d = json.loads(l)
        for m in d["messages"] or []:
            if isinstance(m.get("content"), list): out += [json.dumps(c, ensure_ascii=False)[:2500] for c in m["content"] if what in json.dumps(c)]
    return list(dict.fromkeys(out))
def claude(tool, input, *more):
    json.dump({"tool": tool, "input": input}, open(r"C:\hunt\do.txt", "w", encoding="utf-8")); open(r"C:\hunt\asked.jsonl", "w").close()
    say("claude does", tool, input)
    rc, out = run(["cmd.exe", "/d", "/c", os.path.join(npm, "claude.cmd"), "-p", "write to moss", "--dangerously-skip-permissions"] + list(more), env=new_env(**CL), timeout=180)
    for r in asked(): say("  result:", r)
    return "\n".join(asked())
cur("--as", "moss.z", "send", "--to", "moss", "gr\u00fc\u00dfe \U0001F44B one")
r = claude("Bash", {"command": "echo hi; currents whoami", "description": "x"}); check("Claude Code's shell finds currents", "moss" in r and "not found" not in r, r)
tools = [json.loads(l)["tools"] for l in open(r"C:\hunt\asked.jsonl", encoding="utf-8")]; say("tools:", tools[:1])
for c in asked("urrents"): say("  in the prompt:", c[:1500])
skill = open(HOME + r"\.claude\skills\currents\SKILL.md", encoding="utf-8").read() if os.path.exists(HOME + r"\.claude\skills\currents\SKILL.md") else ""
m = re.search(r"Every command below runs as:\s+(.+) COMMAND", skill)
if check("the skill says how a command runs", m, skill[:500]):
    r = claude("Bash", {"command": m.group(1) + " whoami", "description": "x"}); check("the skill's command in Claude Code's Bash", "moss" in r and "is_error\": true" not in r, r)
    r = claude("Bash", {"command": m.group(1) + " send --to moss 'two\nlines, gr\u00fc\u00dfe \U0001F44B'", "description": "x"}); cur("--as", "moss", "read", "--latest", "2")
r = claude("PowerShell", {"command": "currents whoami", "description": "x"})
r = claude("mcp__currents__whoami", {}); say(r[:300])
say(nodes()); ps("Get-CimInstance Win32_Process | ? { $_.CommandLine -match 'currents.py' } | % { \"$($_.ProcessId) $($_.Name) $($_.CommandLine)\" }"); ps("currents notify status")
show(HOME + r"\.currents\notify\notify.log")

head("the terminal closed: does the node go on?")
ps("Stop-Process -Name currents-node"); time.sleep(2)
p = subprocess.Popen(["cmd.exe", "/k", os.path.join(BIN, "currents.cmd"), "restart"], creationflags=subprocess.CREATE_NEW_CONSOLE, env=new_env(), cwd=HOME)
end_ = time.time() + 60
while time.time() < end_ and not nodes(): time.sleep(1)
time.sleep(6); was = nodes(); say(was)
ps("Get-CimInstance Win32_Process -Filter \"Name='conhost.exe'\" | ? { $_.ParentProcessId -eq %d } | %% { Stop-Process -Force -Id $_.ProcessId }" % p.pid); time.sleep(3)
check("the window's shell is gone", p.poll() is not None, ""); check("the node goes on without its terminal", was and nodes() == was, (was, nodes()))

head("an update while the client runs, with another version of its package")
run([VPY, "-m", "pip", "install", "-q", "--disable-pip-version-check", "cryptography==46.0.3"])
w = subprocess.Popen([VPY, "-I", CLIENT, "--as", "moss", "watch", "--mine"], env=new_env(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL); time.sleep(6)
rc, out = ps(LINE); check("the installer gets through", rc == 0, out); ps("currents --as moss read --latest 1"); ps("currents check")
w.kill(); time.sleep(1); rc, out = ps(LINE); check("  and with that program closed", rc == 0, out); ps("currents --as moss read --latest 1")

head("a scanner holds a file open while it is installed")
k32 = ctypes.WinDLL("kernel32", use_last_error=True); k32.CreateFileW.restype = ctypes.c_void_p; k32.CreateFileW.argtypes = [ctypes.c_wchar_p, ctypes.c_uint, ctypes.c_uint, ctypes.c_void_p, ctypes.c_uint, ctypes.c_uint, ctypes.c_void_p]; k32.CloseHandle.argtypes = [ctypes.c_void_p]
import threading
for f in (CLIENT, os.path.join(BIN, "currents-node.exe"), os.path.join(BIN, "currents.cmd")):
    h = k32.CreateFileW(f, 0x80000000, 1, None, 3, 0, None)   # reads, lets others read
    threading.Timer(12, lambda h=h: k32.CloseHandle(h)).start()
    rc, out = ps(LINE); check("with %s read by another program for 12 s" % os.path.basename(f), rc == 0, out); time.sleep(12); ps("currents --as moss whoami")
    if not os.path.exists(os.path.join(BIN, "currents-node.exe")): check("  the node's program is still there", False, os.listdir(BIN)); ps(LINE)
def held(what, path, secs, *c):
    h = k32.CreateFileW(path, 0x80000000, 1, None, 3, 0, None); threading.Timer(secs, lambda: k32.CloseHandle(h)).start()
    rc, out = cur(*c); check("%s held for %d s: %s" % (what, secs, " ".join(c)), rc == 0, out); time.sleep(secs)
for f in glob.glob(HOME + r"\.currents\*"): say(f)
held("names", HOME + r"\.currents\sessions.json", 3, "--as", "moss.q", "whoami"); held("nodes.json", HOME + r"\.currents\nodes.json", 3, "whoami")
held("config", HOME + r"\.currents\node\config.json", 3, "restart")

head("PowerShell's home on another drive than the user's folder (a company's H:)")
os.makedirs(r"C:\hunt\hdrive", exist_ok=True); cmd(r"subst H: C:\hunt\hdrive")
H = dict(HOMEDRIVE="H:", HOMEPATH="\\")
ps("$HOME; $env:USERPROFILE", env=new_env(**H)); rc, out = ps(LINE, env=new_env(**H)); check("installs with such a home", rc == 0, out)
for r_, d, fs in os.walk(r"C:\hunt\hdrive"):
    if d and r_.count("\\") < 6: say(r_, d, fs[:5])
e = new_env(**H); e["PATH"] = ";".join(p for p in e["PATH"].split(";") if p.lower() != BIN.lower()) + r";H:\.local\bin"
ps("(Get-Command currents).Source; currents check", env=e); ps(LINE, env=new_env(**H), seven=True)
cmd("subst H: /d")
api.kill(); end()

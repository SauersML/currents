from common import *
import socket
LINE = "irm https://github.com/SauersML/currents/releases/latest/download/install.ps1 | iex"
head("agent programs first, as people have them")
npm = os.path.join(os.environ["APPDATA"], "npm"); os.makedirs(npm, exist_ok=True)
with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Environment", 0, winreg.KEY_SET_VALUE) as k: winreg.SetValueEx(k, "Path", 0, winreg.REG_EXPAND_SZ, r"%APPDATA%\npm;")
for k in [k for k in os.environ if k.lower().startswith("npm_config")]: del os.environ[k]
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
    rc, out = cmd('""%s" -p "write to moss" --dangerously-skip-permissions"' % os.path.join(npm, "claude.cmd"), env=new_env(**CL), timeout=180)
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

head("the terminal closed: the command that is printed for starting the node")
ps("Stop-Process -Name currents-node"); time.sleep(2)
rc, out = cur("--as", "moss", "read", "--latest", "1"); line = out.split("start it with: ")[-1].strip().splitlines()[0]; say("printed:", line)
p = subprocess.Popen(["powershell.exe", "-NoProfile", "-NoExit", "-Command", line], creationflags=subprocess.CREATE_NEW_CONSOLE, env=new_env(), cwd=HOME)
end_ = time.time() + 60
while time.time() < end_ and not nodes(): time.sleep(1)
time.sleep(8); was = nodes(); say(was)
ps("Get-CimInstance Win32_Process -Filter \"Name='conhost.exe'\" | ? { $_.ParentProcessId -eq %d } | %% { Stop-Process -Force -Id $_.ProcessId }" % p.pid); time.sleep(4)
check("the window's shell is gone", p.poll() is not None, ""); check("the node goes on without its terminal", was and nodes() == was, (was, nodes()))
ps("currents restart")
head("a long path: files and folders beyond 260 letters")
deep = os.path.join(HOME, *["a folder with a long name %02d" % i for i in range(9)]); os.makedirs("\\\\?\\" + deep); big = os.path.join(deep, "gr\u00fc\u00dfe \U0001F44B.txt"); open("\\\\?\\" + big, "w").write("x" * 1000); say(len(big), reg(winreg.HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\FileSystem", "LongPathsEnabled"))
cur("--as", "moss.z", "send", "--to", "moss", "with a file", "--file", big)
near = os.path.join(HOME, "gr\u00fc\u00dfe \U0001F44B, it's 100%.txt"); open(near, "w").write("y" * 1000); rc, out = cur("--as", "moss.z", "send", "--to", "moss", "with a file", "--file", near); check("a file with such a name goes out", rc == 0, out)
rc, out = cur("--as", "moss", "read", "--latest", "1"); mid = out.split()[0]; ps("currents --as moss download --help"); rc, out = ps("currents --as moss download " + mid); check("and comes down", rc == 0, out)
cur("start", "fern", env=dict(new_env(), CURRENTS_DIR=os.path.join(deep, "c"), CURRENTS_URL="http://127.0.0.1:8899")) if False else None
rc, out = run([VPY, "-I", CLIENT, "start", "fern", "--api", "127.0.0.1:8841"], env=new_env(CURRENTS_DIR=os.path.join(deep, "c"))); say("keys in a folder beyond 260 letters")
head("the sound of nothing: hooks and waiters after the sessions ended"); show(HOME + r"\.currents\notify\notify.log")
api.kill(); end()

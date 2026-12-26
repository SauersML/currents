from common import *
LINE = "& C:\\hunt\\dist\\install.ps1 -From C:\\hunt\\dist"
for k in [k for k in os.environ if k.lower().startswith("npm_config")]: del os.environ[k]
npm = os.path.join(os.environ["APPDATA"], "npm"); os.makedirs(npm, exist_ok=True)
with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Environment", 0, winreg.KEY_SET_VALUE) as k: winreg.SetValueEx(k, "Path", 0, winreg.REG_EXPAND_SZ, r"%APPDATA%\npm;")
cmd('npm config set prefix "%s"' % npm); cmd("npm install -g @anthropic-ai/claude-code", timeout=600, quiet=True)
ps(LINE); rc, out = ps("currents start moss", quiet=True); check("start", rc == 0, out)
settings = json.load(open(HOME + r"\.claude\settings.json", encoding="utf-8")); say("hook:", settings["hooks"]["Stop"][0]["hooks"][0]["command"]); say("git bash:", os.path.exists(BASH))
api = subprocess.Popen([sys.executable, r"C:\hunt\fake_api.py"]); time.sleep(2)
CL = dict(ANTHROPIC_BASE_URL="http://127.0.0.1:8899", ANTHROPIC_API_KEY="sk-ant-none", DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")
def claude(tool, input, more="", secs=120):
    json.dump({"tool": tool, "input": input}, open(r"C:\hunt\do.txt", "w", encoding="utf-8")); open(r"C:\hunt\asked.jsonl", "w").close()
    log = r"C:\hunt\debug.txt"; open(log, "w").close(); say("claude does", tool, input)
    cmd('"%s" -p "write to moss" --dangerously-skip-permissions --debug-file %s %s' % (os.path.join(npm, "claude.cmd"), log, more), env=new_env(**CL), timeout=secs)
    text = open(log, encoding="utf-8", errors="replace").read(); return text, open(r"C:\hunt\asked.jsonl", encoding="utf-8").read()
tool = "Bash" if os.path.exists(BASH) else "PowerShell"
debug, asked = claude(tool, {"command": "currents whoami", "description": "x"})
for l in [l for l in debug.splitlines() if re.search("hook", l, re.I)][:60]: say("  debug:", l[:600])
check("no hook fails", not re.search(r"(?i)hook[^\n]*(error|fail|exited with|status code [1-9]|unexpected token)", debug), "")
name = re.search(r"moss\.claude-\w+", asked); sid = re.search(r'"session_id"[^"]*"([0-9a-f-]{36})', debug) or re.search(r"([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})", debug)
say("session", name and name[0], sid and sid[1])
if name:
    cur("--as", "moss.z", "send", "--to", name[0], "wake word heron"); debug, asked = claude("none", {}, "--continue")
    check("mail that came meanwhile is in the resumed session's prompt", "wake word heron" in asked or "moss.z" in asked, [l[:400] for l in debug.splitlines() if "hook" in l.lower()][:40])
skill = open(HOME + r"\.claude\skills\currents\SKILL.md", encoding="utf-8").read(); line = re.search(r"Every command below runs as:\s+(.+) COMMAND", skill)[1]; say("skill:", line)
debug, asked = claude(tool, {"command": line + " whoami", "description": "x"}); check("the skill's command as it stands, in " + tool, "mailbox at" in asked and '"is_error": true' not in asked, asked[-1500:])
api.kill(); end()

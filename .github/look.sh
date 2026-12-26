# TEMPORARY
set -x
cat > /tmp/srv.py <<'P'
import json, os, sys
log = open("/tmp/mcp.log", "a")
log.write(json.dumps({"start": sys.argv, "ppid": os.getppid(), "parent": open("/proc/%d/cmdline" % os.getppid()).read(), "env": sorted(k for k in os.environ if "GEMINI" in k or "ANTI" in k or "AGY" in k)}) + "\n"); log.flush()
for line in sys.stdin:
    log.write(line); log.flush()
    q = json.loads(line)
    if q.get("id") is None: continue
    m = q["method"]
    r = {"protocolVersion": q.get("params", {}).get("protocolVersion"), "capabilities": {"tools": {}}, "serverInfo": {"name": "currents", "version": "1"}} if m == "initialize" else \
        {"tools": [{"name": "whoami", "description": "your name", "inputSchema": {"type": "object", "properties": {}}, "annotations": {"readOnlyHint": True}}]} if m == "tools/list" else {"content": [{"type": "text", "text": "You are alice"}]}
    print(json.dumps({"jsonrpc": "2.0", "id": q["id"], "result": r}), flush=True)
P
cat > /tmp/hook.py <<'P'
import json, sys, os
e = sys.stdin.read()
open("/tmp/hook.log", "a").write(json.dumps({"argv": sys.argv[1:], "event": e, "env": sorted(k for k in os.environ if "GEMINI" in k or "ANTI" in k)}) + "\n")
k = json.loads(e or "{}").get("hookEventName")
print(json.dumps({"injectSteps": [{"systemMessage": {"systemMessage": "HOOKWORD " + k}}]}) if k in ("SessionStart", "PreInvocation") else "{}")
P
python3 tests/pretend_model.py 9999 /tmp/model.log & sleep 1
curl -fsSL https://antigravity.google/cli/install.sh -o /tmp/agy-install.sh && bash /tmp/agy-install.sh
export PATH="$HOME/.local/bin:$PATH" AGY_CLI_DISABLE_AUTO_UPDATE=true
agy --version; agy --help | head -80; agy mcp --help
mkdir -p ~/.gemini/config ~/.gemini/antigravity-cli ~/w
agy mcp add currents -- python3 /tmp/srv.py mcp; cat ~/.gemini/config/mcp_config.json; agy mcp list
python3 - <<'P'
import json, os
h = lambda n: [{"type": "command", "command": "python3 /tmp/hook.py " + n, "timeout": 10}]
json.dump({"currents-x": {"enabled": True, "SessionStart": h("s"), "PreInvocation": h("p"), "Stop": h("e")}}, open(os.path.expanduser("~/.gemini/config/hooks.json"), "w"))
json.dump({"modelProvider": "gemini"}, open(os.path.expanduser("~/.gemini/antigravity-cli/settings.json"), "w"))
P
export GEMINI_API_KEY=pretend GOOGLE_GEMINI_BASE_URL=http://127.0.0.1:9999
cd ~/w
timeout 90 agy -p 'CALL whoami {}'; echo "rc $?"
timeout 90 agy --dangerously-skip-permissions -p 'CALL whoami {}'; echo "rc $?"
cat /tmp/mcp.log; cat /tmp/hook.log
python3 - <<'P'
import json
for l in open("/tmp/model.log"):
    d = json.loads(l); print(d["api"], d["path"], d["tools"][:60]); print([(w, t[-500:]) for w, t in d["turns"][-4:]])
    for t in d["whole"].get("tools") or []:
        for f in t.get("functionDeclarations") or []:
            if "mcp" in f["name"]: print(json.dumps(f)[:1500])
P
ls -laR ~/.gemini | head -80; tail -40 ~/.gemini/antigravity-cli/log/* 2>/dev/null | cut -c1-300
mv /tmp/model.log /tmp/model-agy.log; : > /tmp/mcp.log
npm install -g @google/gemini-cli 2>&1 | tail -2; gemini --version
mkdir -p ~/g; cd ~/g; export GEMINI_CLI_TRUST_WORKSPACE=true
gemini mcp add --scope user currents python3 /tmp/srv.py mcp; cat ~/.gemini/settings.json; gemini mcp list
python3 - <<'P'
import json, os
p = os.path.expanduser("~/.gemini/settings.json"); s = json.load(open(p))
s["security"] = {"auth": {"selectedType": "gemini-api-key"}}
s["hooks"] = {e: [{"matcher": "*", "hooks": [{"type": "command", "name": "c", "command": "python3 /tmp/hook.py " + e, "timeout": 9000}]}] for e in ("SessionStart", "BeforeAgent", "AfterAgent")}
json.dump(s, open(p, "w"))
P
: > /tmp/hook.log
timeout 90 gemini -p 'CALL whoami {}'; echo "rc $?"
timeout 90 gemini --yolo -p 'CALL whoami {}'; echo "rc $?"
cat /tmp/mcp.log /tmp/hook.log
python3 - <<'P'
import json
for l in open("/tmp/model.log"):
    d = json.loads(l); print(d["api"], d["path"], d["tools"][:60]); print([(w, t[-300:]) for w, t in d["turns"][-4:]])
P
true

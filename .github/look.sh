python3 tests/pretend_model.py 9099 "$PWD/model.jsonl" & sleep 1
mkdir -p ~/.config/opencode ~/w1
cat > ~/.config/opencode/opencode.json <<'X'
{"$schema":"https://opencode.ai/config.json","model":"pretend/test","small_model":"pretend/test","autoupdate":false,"provider":{"pretend":{"npm":"@ai-sdk/openai-compatible","options":{"baseURL":"http://127.0.0.1:9099/v1","apiKey":"pretend"},"models":{"test":{"name":"Test"}}}}}
X
cat > look.py <<'X'
import sys, time, os, urllib.request, json
sys.path.insert(0, "tests")
import agent_programs as a
from pretend_model import Model
def ask(port, what, body=None):
    t = time.time()
    try:
        q = urllib.request.Request("http://127.0.0.1:%d%s" % (port, what), json.dumps(body).encode() if body is not None else None, {"content-type": "application/json"})
        r = urllib.request.urlopen(q, timeout=20).read()[:150]
    except Exception as e:
        r = repr(e)
    print("  %s: %.1f s %s" % (what, time.time() - t, r), flush=True)
port = int(sys.argv[1])
w = a.Window(os.path.expanduser("~/w1"), "opencode", "--port", str(port), "--print-logs")
time.sleep(15)
print(w.screen(), flush=True)
ask(port, "/config"); ask(port, "/tui/append-prompt", {"text": "hello"}); ask(port, "/tui/submit-prompt", {})
time.sleep(10)
print(w.screen(), flush=True)
w.write(b"typed"); time.sleep(2); w.write(b"\r"); time.sleep(8)
print(w.screen(), flush=True)
w.end()
X
echo "=== without the plugin"; (cd ~/w1; timeout 60 opencode run "hello" --print-logs 2>&1 | tail -15); python3 look.py 4101
ls ~/.local/share/opencode/log && tail -25 "$(ls -t ~/.local/share/opencode/log/* | head -1)" | cut -c1-300
echo "=== with the plugin"
curl -fsSL https://github.com/SauersML/currents/releases/latest/download/join.sh | bash -s -- --start alice >/dev/null 2>&1
export PATH="$HOME/.local/bin:$PATH"; python3 clients/currents.py --as alice setup || ~/.local/share/currents/venv/bin/python clients/currents.py --as alice setup
ls -la ~/.config/opencode ~/.config/opencode/plugins
(cd ~/w1; timeout 60 opencode run "hello" --print-logs 2>&1 | tail -15); python3 look.py 4102
tail -40 "$(ls -t ~/.local/share/opencode/log/* | head -1)" | cut -c1-300
wc -l model.jsonl

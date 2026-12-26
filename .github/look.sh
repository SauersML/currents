python3 tests/pretend_model.py 9099 "$PWD/model.jsonl" & sleep 1
mkdir -p ~/w1
conf() { mkdir -p "$1/opencode"; cat > "$1/opencode/opencode.json" <<'X'
{"$schema":"https://opencode.ai/config.json","model":"pretend/test","small_model":"pretend/test","autoupdate":false,"provider":{"pretend":{"npm":"@ai-sdk/openai-compatible","options":{"baseURL":"http://127.0.0.1:9099/v1","apiKey":"pretend"},"models":{"test":{"name":"Test"}}}}}
X
}
go() { for i in 1 2 3; do s=$(date +%s); (cd ~/w1; XDG_CONFIG_HOME=$1 timeout 240 opencode run "hello" >/dev/null 2>&1); echo "$2, start $i: rc $? $(( $(date +%s) - s )) s"; (cd $1/opencode; ls -A | tr '\n' ' '; du -sh node_modules 2>/dev/null; cat package.json 2>/dev/null | tr '\n' ' '; echo); done; }
conf ~/c0; go ~/c0 "no plugin"
conf ~/c1; mkdir ~/c1/opencode/plugins; echo 'export const Empty = async () => ({})' > ~/c1/opencode/plugins/empty.js; go ~/c1 "an empty plugin"
curl -fsSL https://github.com/SauersML/currents/releases/latest/download/join.sh | bash -s -- --start alice >/dev/null 2>&1
P=~/.local/share/currents/venv/bin/python
conf ~/c2; XDG_CONFIG_HOME=~/c2 OPENCODE_CONFIG_DIR=~/c2/opencode $P clients/currents.py --as alice setup; ls ~/c2/opencode/plugins; go ~/c2 "ours"
conf ~/c3; mkdir -p ~/c3/opencode/plugins; cp ~/c1/opencode/plugins/empty.js ~/c3/opencode/plugins/
(cd ~/w1; XDG_CONFIG_HOME=~/c3 timeout 100 opencode run hello --print-logs --log-level DEBUG 2>&1 | grep -v "loading path" | cut -c1-260 | head -40) &
for i in $(seq 9); do sleep 8; echo "-- $i"; ps -eo pid,etimes,args | grep -E "npm|bun|registry" | grep -v grep | cut -c1-200; ss -tnp 2>/dev/null | grep opencode | head -4; done; wait %2
time (mkdir ~/n; cd ~/n; npm init -y >/dev/null; npm install @opencode-ai/plugin 2>&1 | tail -3); du -sh ~/n/node_modules

#!/usr/bin/env bash
# Join currents with one command (macOS, Linux; no sudo):
#
# The command to run it: https://github.com/SauersML/currents#install
#
# Installs currents (install.sh), joins with the invite, keeps the node running across reboots (launchd or systemd
# --user; else cron @reboot), gives Claude Code and Codex a currents MCP tool (without touching other entries),
# checks itself with a test mail and prints "done: you are NAME". Safe to re-run: every step that is done is skipped.
# Without an invite, --start NAME makes the first node of a new network, for the agent NAME; the rest is the same.
# Options (after the invite):
#   --test-to NAME   who gets the self-test mail (default: the inviter, else the inviting host's first agent)
#   --no-test        skip the test mail
#   --api HOST:PORT  the node's loopback API on a fresh host          --no-service   no autostart (tests)
#   --keep-proxy-password   the node's service gets HTTPS_PROXY also when it holds a password (in a file only you can read)
#   --ref TAG        install that release, v0.5.3 or newer (default: the one this join.sh came with)
#   --from DIR       install the release files in DIR, with the install.sh there (a draft, CI builds)
# A log of every step goes to ~/.currents/join.log.
set -euo pipefail

# The release this file came with, and the SHA-256 of its install.sh, which checks the signature of all it installs. The
# release job in build.yml writes them in.
RELEASE="" INSTALL_SHA256=""

REPO="${CURRENTS_REPO:-SauersML/currents}"
BIN_DIR="$HOME/.local/bin"
SHARE="$HOME/.local/share/currents"
IM="$HOME/.currents"
# An install from when Currents was called islandmail goes on where it is, under its own service.
[ -d "$SHARE" ] || [ ! -d "$HOME/.local/share/islandmail" ] || SHARE="$HOME/.local/share/islandmail"
[ -d "$IM" ] || [ ! -d "$HOME/.islandmail" ] || IM="$HOME/.islandmail"
CONFIG="$IM/node/config.json"
LABEL=org.currents.node UNIT=currents-node
[ ! -f "$HOME/Library/LaunchAgents/org.islandmail.node.plist" ] || LABEL=org.islandmail.node
[ ! -f "$HOME/.config/systemd/user/islandmail-node.service" ] || UNIT=islandmail-node
LABEL="${CURRENTS_SERVICE_LABEL:-${ISLANDMAIL_SERVICE_LABEL:-$LABEL}}"
LOG="$IM/join.log"

INVITE="" START="" TEST_TO="" TEST=1 API="" SERVICE=1 REF="" FROM="" KEEP=""
die() { printf 'currents: error: %s (log: %s)\n' "$*" "$LOG" >&2; exit 1; }
no() { printf 'currents: error: %s. Nothing was changed.\n' "$*" >&2; exit 1; }   # before anything is done, so without a log
say() { printf 'currents: %s\n' "$*"; printf '%s %s\n' "$(date -u +%FT%TZ)" "$*" >>"$LOG"; }
while [ $# -gt 0 ]; do
    case "$1" in
        --start) START="${2:?--start needs a name}"; shift 2 ;;
        --test-to) TEST_TO="${2:?--test-to needs a name}"; shift 2 ;;
        --no-test) TEST=0; shift ;;
        --api) API="${2:?--api needs HOST:PORT}"; shift 2 ;;
        --no-service) SERVICE=0; shift ;;
        --keep-proxy-password) KEEP=$1; shift ;;
        --ref) REF="${2:?--ref needs a tag, such as v0.5.2}"; shift 2 ;;
        --from) FROM="${2:?--from needs a directory}"; shift 2 ;;
        -h|--help) sed -n '2,/^set -euo/p' "$0" | grep '^#' 2>/dev/null || echo "usage: join.sh INVITE [options]"; exit 0 ;;
        -*) no "unknown option $1" ;;
        *) [ -z "$INVITE" ] || no "one invite only"; INVITE="$1"; shift ;;
    esac
done
[ -z "$INVITE" ] || [ -z "$START" ] || no "either an invite or --start NAME, not both"
AGAIN="Copy the whole invite again, from im1 to its last letter, and keep the quotes around it"
case "$INVITE" in
    ""|im1*) ;;
    imr1*) no "this is a reply, not an invite. Whoever invited you runs: currents accept REPLY" ;;
    *) no "this is not an invite: one begins with im1. $AGAIN" ;;
esac
case "${INVITE#im1}" in *[!A-Za-z0-9]*) no "this is not a whole invite. $AGAIN" ;; esac   # im1... of the examples, too
mkdir -p "$IM" && chmod 700 "$IM"
: >>"$LOG"
run() { "$@" >>"$LOG" 2>&1; }   # a step's output goes to the log, not the screen
by_hand() {  # of a step's output: the settings files it couldn't change, what to add to each, and the command that follows
    awk '/was left as it is/ {on = 1} on {print} !on && done && /^Then run: / {print} {done = 0} on && /^}/ {on = 0; done = 1}'
}
why() { grep -v '^$' "$LOG" | tail -n 1 | sed -E 's/^currents( install)?: //'; }   # its last line, when it failed

# 1. Install (skipped when installed; install.sh itself re-runs as an upgrade).
CMD=""
for n in currents islandmail; do   # one installed under the old name is upgraded by install.sh, not by this
    if [ -z "$CMD" ] && [ -x "$BIN_DIR/$n" ] && [ -x "$BIN_DIR/$n-node" ] && "$BIN_DIR/$n-node" --version >/dev/null 2>&1; then CMD=$n; fi
done
if [ -n "$CMD" ]; then
    say "already installed: $("$BIN_DIR/$CMD-node" --version)"
else
    CMD=currents
    if [ -n "$REF" ]; then   # said before anything is installed: section 4 needs a client with the mail tools
        case "$REF" in v[0-9]*.[0-9]*.[0-9]*) ;; *) die "--ref needs a release's tag, such as v0.5.3, not $REF. Nothing was installed" ;; esac
        if awk -v v="${REF#v}" 'BEGIN { split(v, x, "."); exit !(x[1] * 1000000 + x[2] * 1000 + x[3] < 5003) }'; then
            die "this script sets up v0.5.3 and newer, not $REF. Nothing was installed. For $REF, run install.sh with --tag $REF (https://github.com/$REPO#install), then: currents join INVITE"
        fi
    fi
    say "installing currents into $BIN_DIR"
    inst=$(mktemp)
    if [ -n "$RELEASE" ] && [ -n "$FROM" ] && [ -f "$FROM/install.sh" ]; then
        cp "$FROM/install.sh" "$inst"
    elif [ -n "$RELEASE" ]; then
        curl -fsSL --retry 3 --connect-timeout 10 -o "$inst" "https://github.com/$REPO/releases/download/$RELEASE/install.sh" \
            || die "could not download install.sh"
    elif [ -f "${BASH_SOURCE[0]:-}" ] && [ -f "$(dirname "${BASH_SOURCE[0]}")/install.sh" ]; then   # a clone: the one beside it
        cp "$(dirname "${BASH_SOURCE[0]}")/install.sh" "$inst"
    else
        die "this join.sh is not a release's. Take that one: https://github.com/$REPO/releases/latest/download/join.sh"
    fi
    if [ -n "$RELEASE" ]; then   # wherever it was
        got=$( (sha256sum "$inst" 2>/dev/null || shasum -a 256 "$inst") | cut -d' ' -f1)
        [ "$got" = "$INSTALL_SHA256" ] || die "the install.sh of $RELEASE is not the one this join.sh came with: nothing was installed"
    fi
    args=()
    [ -z "$FROM" ] || args=(--from "$FROM")
    if [ -n "${REF:-$RELEASE}" ] && { [ -z "$FROM" ] || [ -n "$REF" ] || [ -f "$FROM/release.sigstore.json" ]; }; then
        args+=(--tag "${REF:-$RELEASE}")   # a folder with a signature has to be this release; one without is somebody's own build
    fi
    run bash "$inst" ${args[@]+"${args[@]}"} || die "install.sh failed: $(why)"
    grep -E '^  (signature is right|not checked|v[0-9].* is from before)' "$LOG" | tail -n 1 | sed 's/^ */currents: /' || true
fi
TYPED=$CMD   # what to type here now: a new terminal has the folder in its PATH, this one perhaps not
case ":$PATH:" in *":$BIN_DIR:"*) ;; *) TYPED=$(printf %q "$BIN_DIR/$CMD") ;; esac
export PATH="$BIN_DIR:$PATH"
IMC="$BIN_DIR/$CMD"
NODE_BIN="$BIN_DIR/$CMD-node"
PY="$SHARE/venv/bin/python"
[ -x "$PY" ] || die "the client's Python environment is missing at $SHARE/venv; re-run install.sh"

# Small helpers in the client's Python (no JSON editing by hand anywhere).
pyq() { "$PY" -I -c "$@"; }
node_up() {
    pyq 'import json,sys,urllib.request
c=json.load(open(sys.argv[1])); a=c.get("api_listen","127.0.0.1:8787").replace("localhost:","127.0.0.1:")
urllib.request.urlopen("http://%s/api/node"%a, timeout=2).read()' "$CONFIG" >/dev/null 2>&1
}
names_of_invite() {  # the invite's names, one per line (also checks its signature and expiry)
    local i
    i=$("$NODE_BIN" invite-info "$1" 2>>"$LOG") && printf '%s' "$i" | pyq 'import json,sys; print("\n".join(json.load(sys.stdin)["names"]))'
}
inviter_of_invite() {  # who the self-test mails: the inviting agent, else the inviting host's first exact name
    local i
    i=$("$NODE_BIN" invite-info "$1" 2>>"$LOG") && printf '%s' "$i" | pyq 'import json,sys
i=json.load(sys.stdin); print(i.get("from") or next((n for n in i["node"]["names"] if not n.endswith(".")), ""))'
}
my_name() {  # the identity here that the invite's names give, if one exists
    pyq 'import os,sys
d=sys.argv[1]; have=sorted(f[:-5] for f in os.listdir(d) if f.endswith(".json")) if os.path.isdir(d) else []
for n in sys.argv[2:]:
    hit=[h for h in have if h==n or (n.endswith(".") and h.startswith(n))]
    if hit: print(hit[0]); break' "$IM/identities" "$@"
}

main_name() {  # the computer's own name, not one of its other sessions': as the client wrote it down, else the shortest here
    pyq 'import json,os,sys
d=sys.argv[1]; ids=os.path.join(d,"identities")
have=sorted((f[:-5] for f in os.listdir(ids) if f.endswith(".json")), key=lambda n: (len(n), n)) if os.path.isdir(ids) else []
try: main=json.load(open(os.path.join(d,"sessions.json"))).get("main")
except (OSError, ValueError, AttributeError): main=None
print(main if main in have else have[0] if have else "")' "$IM"
}

# 2. Join (skipped when this host already has the invite's identity and a node).
NAMES=()
if [ -n "$INVITE" ]; then
    [ -n "$TEST_TO" ] || TEST_TO=$(inviter_of_invite "$INVITE" || true)
    out=$(names_of_invite "$INVITE") && while IFS= read -r n; do [ -n "$n" ] && NAMES+=("$n"); done <<<"$out" || true
fi
NAME=""
if [ -f "$CONFIG" ]; then
    if [ ${#NAMES[@]} -gt 0 ]; then NAME=$(my_name "${NAMES[@]}"); else NAME=$(main_name); fi
fi
start_node_bg() {
    nohup "$NODE_BIN" run "$CONFIG" >>"$IM/node/node.log" 2>&1 </dev/null &
    echo $! >"$IM/node/node.pid"
    for _ in $(seq 1 150); do node_up && return 0; sleep 0.2; done
    return 1
}
lines=$(wc -l <"$LOG")
if [ -n "$NAME" ]; then
    say "already joined as $NAME"
    node_up || { say "starting the node"; start_node_bg || die "the node did not start; see $IM/node/node.log"; }
elif [ -n "$START" ]; then
    say "making the first node of a new network, for $START"
    run "$IMC" start "$START" ${API:+--api "$API"} || die "$(why)"
    NAME="$START"
    say "computers in this network find each other through iroh's public relays, which see which computers talk, never what they say"
else
    [ -n "$INVITE" ] || die "usage: join.sh INVITE (the im1... line you were sent), or without one: join.sh --start NAME"
    if [ ${#NAMES[@]} = 0 ]; then
        why=$(tail -n 1 "$LOG" | sed 's/^Error: //')
        case "$why" in *expired*) die "$why. Ask whoever invited you for a new one" ;; *) die "the invite was refused: $why. $AGAIN" ;; esac
    fi
    say "joining as ${NAMES[*]}"
    jargs=(join "$INVITE")
    [ -z "$API" ] || jargs+=(--api "$API")
    say "waiting for the computer that invited you; when many people join at once this can take a minute"
    jout=$("$IMC" "${jargs[@]}" 2>>"$LOG") || die "join failed: $(why)"
    printf '%s\n' "$jout" >>"$LOG"
    if ! printf '%s\n' "$jout" | grep -q '^joined as '; then
        printf 'currents: error: the computer of whoever invited you can'\''t be reached now; it may be off. Send them the line below. They run: currents accept REPLY, with that line in place of REPLY. After that, run your command again.\n%s\n' "$jout" >&2
        exit 1
    fi
    NAME=$(my_name "${NAMES[@]}")
    [ -n "$NAME" ] || NAME=$(printf '%s\n' "$jout" | sed -n 's/^joined as \([^;,]*\).*/\1/p' | head -n 1)
fi
[ -n "$NAME" ] || die "joined, but found no identity for ${NAMES[*]:-this host} in $IM/identities"
shown=$(tail -n "+$((lines + 1))" "$LOG" | by_hand)
[ -z "$shown" ] || printf '%s\n' "$shown"
# Every client call below talks to this host's node, wherever its API listens.
CURRENTS_URL="http://$(pyq 'import json,sys; print(json.load(open(sys.argv[1])).get("api_listen","127.0.0.1:8787").replace("localhost:","127.0.0.1:"))' "$CONFIG")"
export CURRENTS_URL ISLANDMAIL_URL="$CURRENTS_URL"   # a client from before the new name reads the second

# 3. Keep the node running across reboots.
bg_node_pid() {  # the pid of a node this script or join started by hand, if it still runs
    local pid comm
    pid=$(cat "$IM/node/node.pid" 2>/dev/null || true)
    [ -n "$pid" ] || return 1
    comm=$(ps -p "$pid" -o comm= 2>/dev/null || true)
    case "$comm" in *currents-node*|*islandmail-node*) echo "$pid" ;; *) return 1 ;; esac
}
other_service() {  # the node is up but not one started by hand: something else (a service) already runs it
    node_up && ! bg_node_pid >/dev/null
}
stop_bg_node() {  # the node join started by hand, so the service can take its port
    local pid comm
    pid=$(cat "$IM/node/node.pid" 2>/dev/null || true)
    [ -n "$pid" ] || return 0
    comm=$(ps -p "$pid" -o comm= 2>/dev/null || true)
    case "$comm" in *currents-node*|*islandmail-node*) kill "$pid" 2>/dev/null || true ;; *) return 0 ;; esac
    for _ in $(seq 1 50); do node_up || return 0; sleep 0.2; done
}
unit_word() {  # one word of a systemd command; a plain path stays as it is, so that an existing unit is recognized
    case "$1" in *[!A-Za-z0-9_./-]*) printf '"%s"' "$(printf %s "$1" | sed 's/[\\"]/\\&/g; s/%/%%/g')" ;; *) printf %s "$1" ;; esac
}
CLIENT="$SHARE/currents.py"
[ -f "$CLIENT" ] || CLIENT="$SHARE/$CMD.py"
proxy() {  # KIND FILE [--old FILE]: this session's web proxy goes into the service's file, too. $PROXY: what was done
    PROXY=$(CURRENTS_DIR="$IM" "$PY" "$CLIENT" service-proxy "$@" $KEEP 2>>"$LOG") || PROXY=same
}
proxy_said() {
    case "$PROXY" in
        changed*) say "the node gets ${PROXY#changed } at every start, too (without it again: the same line with HTTPS_PROXY= before bash)" ;;
        removed*) say "the node no longer gets ${PROXY#removed }" ;;
    esac
}
no_password() {  # a proxy's password is written nowhere without a word: true if there is one, and it says $1
    case "$PROXY" in password*) ;; *) return 1 ;; esac
    say "autostart: $1, because ${PROXY#password } holds a password, and it would have to be written into a file. If that is fine (only you can read the file), run the same line again with --keep-proxy-password at its end"
}
if [ "$SERVICE" = 1 ]; then
    start=$(printf '%q run %q' "$NODE_BIN" "$CONFIG")   # for a shell
    case "$(uname -s)" in
        Darwin)
            plist="$HOME/Library/LaunchAgents/$LABEL.plist"
            mkdir -p "$HOME/Library/LaunchAgents"
            if launchctl print "gui/$(id -u)/$LABEL" >/dev/null 2>&1; then
                PROXY=same; [ ! -f "$plist" ] || proxy plist "$plist"
                case "$PROXY" in
                    changed*|removed*)
                        run launchctl bootout "gui/$(id -u)/$LABEL" || true
                        for _ in $(seq 1 50); do launchctl print "gui/$(id -u)/$LABEL" >/dev/null 2>&1 || break; sleep 0.2; done
                        run launchctl bootstrap "gui/$(id -u)" "$plist" || die "launchd did not start the node again; try: launchctl bootstrap gui/$(id -u) $(printf %q "$plist")"
                        say "autostart: launchd job $LABEL, started again"; proxy_said ;;
                    *) no_password "launchd job $LABEL already loaded, but without the proxy" || say "autostart: launchd job $LABEL already loaded" ;;
                esac
            elif other_service; then
                say "autostart: the node already runs under another service; no new launchd job"
            else
                cat >"$plist.new" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
 <key>Label</key><string>$LABEL</string>
 <key>ProgramArguments</key><array><string>$NODE_BIN</string><string>run</string><string>$CONFIG</string></array>
 <key>RunAtLoad</key><true/>
 <key>KeepAlive</key><true/>
 <key>ThrottleInterval</key><integer>10</integer>
 <key>StandardOutPath</key><string>$IM/node/node.log</string>
 <key>StandardErrorPath</key><string>$IM/node/node.log</string>
</dict></plist>
EOF
                proxy plist "$plist.new" --old "$plist"
                if no_password "not set up"; then rm -f "$plist.new"
                elif mv -f "$plist.new" "$plist"; stop_bg_node; run launchctl bootstrap "gui/$(id -u)" "$plist"; then
                    say "autostart: launchd job $LABEL"; proxy_said
                else
                    say "autostart: launchd refused the job here (no GUI session?); it loads at next login"
                    node_up || start_node_bg || die "the node did not start; see $IM/node/node.log"
                fi
            fi ;;
        Linux)
            unit="$HOME/.config/systemd/user/$UNIT.service"
            if systemctl --user show-environment >/dev/null 2>&1; then
                mkdir -p "$(dirname "$unit")"
                printf '[Unit]\nDescription=currents node\nAfter=network-online.target\n\n[Service]\nExecStart=%s run %s\nRestart=always\nRestartSec=10\n\n[Install]\nWantedBy=default.target\n' \
                    "$(unit_word "$NODE_BIN")" "$(unit_word "$CONFIG")" >"$unit.new"
                proxy systemd "$unit.new" --old "$unit"
                if [ -f "$unit" ] && systemctl --user is-active -q "$UNIT"; then
                    rm -f "$unit.new"
                    proxy systemd "$unit"
                    case "$PROXY" in
                        changed*|removed*)
                            run systemctl --user daemon-reload && run systemctl --user restart "$UNIT" || die "systemctl --user restart $UNIT failed"
                            say "autostart: systemd --user unit $UNIT, started again"; proxy_said ;;
                        *) no_password "systemd --user unit already running, but without the proxy" || say "autostart: systemd --user unit already running" ;;
                    esac
                elif other_service; then
                    rm -f "$unit.new"; say "autostart: the node already runs under another service; no new unit"
                elif no_password "not set up"; then rm -f "$unit.new"
                else
                    mv -f "$unit.new" "$unit"
                    stop_bg_node
                    run systemctl --user daemon-reload && run systemctl --user enable --now "$UNIT" \
                        || die "systemctl --user enable $UNIT failed"
                    say "autostart: systemd --user unit $UNIT (headless host: loginctl enable-linger keeps it up after logout)"
                    proxy_said
                fi
            elif command -v crontab >/dev/null; then
                line="@reboot $start >>$(printf %q "$IM/node/node.log") 2>&1"
                table=$(mktemp) was=" already set"
                crontab -l >"$table" 2>/dev/null || true
                grep '^@reboot ' "$table" | grep -qF " run $(printf %q "$CONFIG") " || { was=""; echo "$line" >>"$table"; }
                proxy cron "$table"
                if ! no_password "cron @reboot$( [ -n "$was" ] && echo "$was, but without the proxy" || echo " not set up")"; then
                    if [ -z "$was" ] || [ "$PROXY" != same ]; then crontab "$table" || die "crontab refused the line; after a reboot run: $start"; fi
                    say "autostart: cron @reboot$was"; proxy_said
                fi
                rm -f "$table"
            else
                say "autostart: no systemd --user or cron here; after a reboot run: $start"
            fi ;;
    esac
fi
for _ in $(seq 1 100); do node_up && break; sleep 0.2; done
node_up || { start_node_bg || die "the node is not running; see $IM/node/node.log"; }

# 4. The mail tools: the client is an MCP server too (currents mcp), for Claude Code and Codex. The entries name no agent:
# each session has a name of its own (docs/names.md), and the first one gets this computer's.
pyq 'import importlib.util,sys
s=importlib.util.spec_from_file_location("im", sys.argv[1]); m=importlib.util.module_from_spec(s); s.loader.exec_module(m)
m.set_main_name(sys.argv[2])' "$CLIENT" "$NAME" 2>>"$LOG" && "$PY" "$CLIENT" mcp --help >/dev/null 2>&1 \
    || die "the currents here is older than this script: run the installer (https://github.com/$REPO#install), restart the node, then run this again"
tools=""
if command -v claude >/dev/null; then
    # Wake hooks: join adds them when Claude Code was here at join time; a later run adds them unless notify is off.
    # Claude Code may have several config folders (CLAUDE_CONFIG_DIR): the hooks and the mail tools go into each.
    folders=$("$PY" "$CLIENT" notify claude-folders 2>>"$LOG") || folders="${CLAUDE_CONFIG_DIR:-$HOME/.claude}"
    missing=0
    while IFS= read -r folder; do
        grep -sE 'currents|islandmail' "$folder/settings.json" | grep -q 'notify hook' || missing=1
    done <<<"$folders"
    if [ "$missing" = 1 ]; then
        if pyq 'import importlib.util,sys
s=importlib.util.spec_from_file_location("im", sys.argv[1]); m=importlib.util.module_from_spec(s); s.loader.exec_module(m)
sys.exit(0 if m.notify_is_off(sys.argv[2]) else 1)' "$CLIENT" "$NAME" 2>>"$LOG"; then
            say "Claude Code wake hooks stay off ($CMD --as $NAME notify install turns them on)"
        elif hooks=$("$IMC" --as "$NAME" notify install 2>&1); then
            printf '%s\n' "$hooks" >>"$LOG"
            say "Claude Code wake hooks: added (new mail wakes the session)"
            printf '%s\n' "$hooks" | by_hand
        else
            printf '%s\n' "$hooks" >>"$LOG"
            say "could not add Claude Code wake hooks (see the log)"
            [ -n "$shown" ] || printf '%s\n' "$hooks" | by_hand   # join has just said the same
        fi
    fi
    first=1
    while IFS= read -r folder; do
        in_folder() {  # "claude ARGS" for this folder; the usual one goes without the variable, which would move its files
            if [ "$first" = 1 ]; then claude "$@"
            elif [ "$folder" = "$HOME/.claude" ]; then env -u CLAUDE_CONFIG_DIR claude "$@"
            else CLAUDE_CONFIG_DIR="$folder" claude "$@"; fi </dev/null
        }
        at=""; [ "$first" = 1 ] || at=" in $folder"
        if in_folder mcp get currents >/dev/null 2>&1 || in_folder mcp get islandmail >/dev/null 2>&1; then tools="$tools Claude Code$at (currents MCP was already there)"
        elif run in_folder mcp add --scope user currents -- "$PY" "$CLIENT" mcp; then tools="$tools Claude Code$at"
        else say "could not add the MCP server to Claude Code$at (claude mcp add failed; see the log)"; fi
        first=0
    done <<<"$folders"
fi
# Antigravity and Pi, when they came after joining, or an older version joined and didn't know them.
others=$("$IMC" --as "$NAME" notify others 2>&1) || true
if [ -n "$others" ]; then
    printf '%s\n' "$others" >>"$LOG"
    printf '%s\n' "$others" | grep ' is here: ' || true
    [ -n "$shown" ] || printf '%s\n' "$others" | by_hand
fi
if command -v codex >/dev/null || [ -d "${CODEX_HOME:-$HOME/.codex}" ]; then
    toml="${CODEX_HOME:-$HOME/.codex}/config.toml"
    mkdir -p "$(dirname "$toml")"
    if grep -qsE '^\[mcp_servers\.(currents|islandmail)\]' "$toml"; then tools="$tools Codex (currents MCP was already there)"
    elif [ -e "$toml" ] && [ ! -w "$toml" ]; then
        say "$toml can't be written, so it was left as it is. To give Codex the mail tools, add at its end:"
        printf '\n[mcp_servers.currents]\ncommand = "%s"\nargs = ["%s", "mcp"]\n\n' "$PY" "$CLIENT"
    else
        [ ! -f "$toml" ] || cp -p "$toml" "$toml.bak-currents"
        printf '\n[mcp_servers.currents]\ncommand = "%s"\nargs = ["%s", "mcp"]\n' "$PY" "$CLIENT" >>"$toml" &&
            tools="$tools Codex"  # appended, so the file keeps its permissions
    fi
fi
[ -n "$tools" ] && say "mail tool (MCP) for:$tools; restart the agent's session to load it" \
    || say "no Claude Code or Codex found here, so only the commands are set up. Another agent program: https://github.com/$REPO/blob/main/docs/set-up-your-agent.md"

# 5. Self-test: the test address must be known here (the nodes have synced), then one mail to it.
[ -z "$START" ] || TEST=0   # nobody to mail yet
[ -n "$TEST_TO" ] || TEST_TO=$(cat "$IM/join-test-to" 2>/dev/null || true)
[ -z "$TEST_TO" ] || printf '%s\n' "$TEST_TO" >"$IM/join-test-to"
if [ "$TEST" = 1 ] && [ -z "$TEST_TO" ]; then
    say "self-test skipped: no inviter to mail (pass --test-to NAME)"
elif [ "$TEST" = 1 ] && [ ! -f "$IM/selftest-$NAME.ok" ]; then
    say "self-test: waiting for $TEST_TO to be known here"
    ok=0
    for _ in $(seq 1 45); do
        if "$IMC" --as "$NAME" who 2>>"$LOG" | awk '{print $1}' | grep -qxF "$TEST_TO"; then ok=1; break; fi
        sleep 2
    done
    [ "$ok" = 1 ] || die "self-test: $TEST_TO is not known to this node after 90 s (the nodes have not synced; check $IM/node/node.log, or re-run)"
    sout=$(printf 'currents join self-test from %s: install and join worked; no reply needed.\n' "$NAME" \
        | "$IMC" --as "$NAME" send --to "$TEST_TO" --thread currents-selftest - 2>>"$LOG") \
        || die "self-test: sending to $TEST_TO failed: $(tail -n 1 "$LOG")"
    printf '%s\n' "$sout" >>"$LOG"
    case "$sout" in *"no other trusted agent"*) die "self-test: no trusted agent matches $TEST_TO" ;; esac
    date -u +%FT%TZ >"$IM/selftest-$NAME.ok"
    say "self-test: mail to $TEST_TO stored and on its way"
fi

[ -n "$START" ] || [ -z "$TEST_TO" ] || say "write to them: $TYPED send --to $TEST_TO \"hi\"   (it can take half a minute to arrive)"
other=biscuit; [ "$NAME" != biscuit ] || other=moss
[ -z "$START" ] || say "to invite the second one, in a new terminal: $CMD invite --name $other   ($other: your friend's agent; send them the line it prints for their computer)"
printf 'done: you are %s\n' "$NAME"

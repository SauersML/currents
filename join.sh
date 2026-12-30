#!/usr/bin/env bash
# Join currents with one command (macOS, Linux; no sudo):
#
# The command to run it: https://github.com/SauersML/currents#install
#
# Installs currents (install.sh), joins with the invite, keeps the node running across reboots (launchd or systemd
# --user; else cron @reboot), gives Claude Code and Codex a currents MCP tool (without touching other entries),
# prints "done: you are NAME", and then sends a test mail. Safe to re-run: every step that is done is skipped.
# Without an invite, --start NAME makes the first node of a new network, for the agent NAME; the rest is the same.
# Options (after the invite):
#   --test-to NAME   who gets the self-test mail (default: the inviter, else the inviting host's first agent)
#   --no-test        skip the test mail
#   --api HOST:PORT  the node's loopback API on a fresh host          --no-service   no autostart (tests)
#   --listen IP:PORT on a fresh host: an address of this computer (UDP) where the others can reach it directly
#   --service        have the node started at login also where HOME is not your own home folder; without it there is none there
#   --keep-proxy-password   the node's service gets HTTPS_PROXY also when it holds a password (in a file only you can read)
#   --ref TAG        install that release, v0.5.3 or newer (default: the one this join.sh came with)
#   --from DIR       install the release files in DIR, with the install.sh there (a draft, CI builds)
# A log of every step goes to ~/.currents/join.log.
set -euo pipefail

# The release this file came with, and the SHA-256 of its install.sh, which checks the signature of all it installs. The
# release job in build.yml writes them in (.github/stamp_join.py).
RELEASE="" INSTALL_SHA256=""
carried() { return 1; }   # prints that install.sh: .github/stamp_join.py puts it in here, so that it needs no download of its own

unset PYTHONPATH PYTHONHOME   # an empty entry there is the current folder, which may be anybody's repository
REPO="${CURRENTS_REPO:-SauersML/currents}"
BIN_DIR="$HOME/.local/bin"
SHARE="$HOME/.local/share/currents"
IM="$HOME/.currents"
# An install from when Currents was called islandmail goes on where it is, under its own service.
[ -d "$SHARE" ] || [ ! -d "$HOME/.local/share/islandmail" ] || SHARE="$HOME/.local/share/islandmail"
# Which folder is in use, by the client's rule (`arrived` there): a ~/.currents without a node and a key isn't, beside an old one that has them.
used() {
    [ ! -e "$1/node/config.json" ] && [ ! -L "$1/node/config.json" ] || return 0
    local f; for f in "$1"/identities/*.json; do [ ! -e "$f" ] && [ ! -L "$f" ] || return 0; done
    return 1
}
if [ -d "$HOME/.islandmail" ]; then if [ ! -d "$IM" ] || { ! used "$IM" && used "$HOME/.islandmail"; }; then IM="$HOME/.islandmail"; fi; fi
CONFIG="$IM/node/config.json"
LABEL=org.currents.node UNIT=currents-node
[ ! -f "$HOME/Library/LaunchAgents/org.islandmail.node.plist" ] || LABEL=org.islandmail.node
[ ! -f "$HOME/.config/systemd/user/islandmail-node.service" ] || UNIT=islandmail-node
LABEL="${CURRENTS_SERVICE_LABEL:-${ISLANDMAIL_SERVICE_LABEL:-$LABEL}}"
LOG="$IM/join.log"

# What was pasted, without --api: where another program has the node's port, the client says the whole line with a free one.
if [ -f "${BASH_SOURCE[0]:-}" ]; then LINE="bash $(printf %q "${BASH_SOURCE[0]}")"
else LINE="curl -fsSL https://github.com/$REPO/releases/${RELEASE:+download/}${RELEASE:-latest/download}/join.sh | bash -s --"; fi
skip=""
for w in "$@"; do
    if [ -n "$skip" ]; then skip=""; elif [ "$w" = --api ]; then skip=1; else LINE="$LINE $(printf %q "$w")"; fi
done
export CURRENTS_JOIN_LINE="$LINE"

INVITE="" START="" TEST_TO="" TEST=1 API="" LISTEN="" SERVICE=1 REF="" FROM="" KEEP=""
die() { printf 'currents: error: %s (log: %s)\n' "$*" "$LOG" >&2; exit 1; }
no() { printf 'currents: error: %s. Nothing was changed.\n' "$*" >&2; exit 1; }   # before anything is done, so without a log
say() { printf 'currents: %s\n' "$*"; printf '%s %s\n' "$(date -u +%FT%TZ)" "$*" >>"$LOG"; }
while [ $# -gt 0 ]; do
    case "$1" in
        --start) START="${2:?--start needs a name}"; shift 2 ;;
        --test-to) TEST_TO="${2:?--test-to needs a name}"; shift 2 ;;
        --no-test) TEST=0; shift ;;
        --api) API="${2:?--api needs HOST:PORT}"; shift 2 ;;
        --listen) LISTEN="${2:?--listen needs IP:PORT}"; shift 2 ;;
        --no-service) SERVICE=0; shift ;;
        --service) SERVICE=2; shift ;;
        --keep-proxy-password) KEEP=$1; shift ;;
        --ref|--tag) REF="${2:?$1 needs a tag, such as v0.5.2}"; shift 2 ;;
        --from) FROM="${2:?--from needs a directory}"; shift 2 ;;
        -h|--help) sed -n '2,/^set -euo/p' "$0" | grep '^#' 2>/dev/null || echo "usage: join.sh INVITE [options]"; exit 0 ;;
        -*) no "unknown option $1" ;;
        im1*) [ -z "$INVITE" ] || no "one invite only"; INVITE="$1"; shift ;;
        *) INVITE="$INVITE$1"; shift ;;   # a line that a mail program broke in two comes as two words
    esac
done
[ -z "$INVITE" ] || [ -z "$START" ] || no "either an invite or --start NAME, not both"
AGAIN="Copy the whole invite again, from im1 to its last letter, and keep the quotes around it"
case "$INVITE" in
    imr1*) ;;
    *im1*)   # curly quotes, line breaks and the command around it don't belong to it
        INVITE=im1$(printf %s "${INVITE#*im1}" | tr -d '[:space:]' | LC_ALL=C sed 's/[^A-Za-z0-9].*//')
        [ "$INVITE" != im1 ] || no "im1... stands for the invite that somebody sends you: put yours in its place. Nobody invited you? Then you're the first one: take --start NAME in place of it, with your agent's name" ;;
esac
case "$INVITE" in
    ""|im1*) ;;
    imr1*) no "this is a reply, not an invite. Whoever invited you runs: currents accept REPLY" ;;
    *) no "this is not an invite: one begins with im1. $AGAIN" ;;
esac
[ -n "$INVITE$START" ] || [ -s "$CONFIG" ] || no "an invite belongs at the end of this line, the one that begins with im1. Nobody sent you one? If a friend has Currents already, they make it: currents invite --name YOUR-AGENT. If nobody has, start the first one: --start NAME at the end, with your agent's name"
# `currents restart` was cut off while it brought ~/.islandmail over, or is at it: a node or a service started now would have half of it.
[ ! -e "$HOME/.currents-moving" ] || no "bringing this installation over to its new name was cut off, or is still at work. Nothing is lost. To finish it: currents restart. Then run the same line again"
mkdir -p "$IM" && chmod 700 "$IM"
: >>"$LOG"
run() { "$@" >>"$LOG" 2>&1; }   # a step's output goes to the log, not the screen
by_hand() {  # of a step's output: the settings files it couldn't change, what to add to each, and the command that follows
    awk '/was left as it is/ {on = 1; done = 0; print; next} /^currents: / {on = 0} on {print} !on && done && /^Then run: / {print}
         {done = 0} on && /^}/ {on = 0; done = 1}'
}
why() {  # its last line, when it failed; with the line before it, when the last one quotes what another computer said
    grep -v '^$' "$LOG" | tail -n 2 | sed -E 's/^currents( install)?: //' | awk '{was = last; last = $0} END {print (last ~ /^> / ? was " " : "") last}'
}

look_here() { say "what works on this computer and what doesn't, with what helps: $TYPED check"; }   # `check` is there from 0.5.6 on
refused() {  # the client's lines on a web proxy that refuses the relays, if this run met one
    tail -n "+$((lines + 1))" "$LOG" | awk '/not connected yet: the web proxy of this network refuses/ {on = 1} on'
}
port_said() { tail -n "+$((lines + 1))" "$LOG" | grep -E '^currents: (.* has the usual address |what this join set up is still )' || true; }   # what the client did about a taken port, or couldn't clear away
paste_this() {  # the client's last line, when it is the whole line to paste, with what it says before that
    tail -n 1 "$LOG" | grep -q '^  .* --api [0-9.:]*$' || return 0
    printf 'currents: error: %s\n' "$(tail -n 2 "$LOG" | sed 's/^currents: //')" >&2
    exit 1
}
failed() { printf 'currents: error: %s (log: %s)\n' "$*" "$LOG" >&2; look_here >&2; exit 1; }   # for a join that failed

# One at a time: two of these would stop each other's node while they set up its service. The lock is a link that names the
# process; one that was cut off leaves its link behind.
program() {  # PID [stat|args]: the name of the program with that number, its state, or its command line; nothing when it has ended. Small systems have no ps
    ps -ww -p "$1" -o "${2:-comm}=" 2>/dev/null || case "${2:-}" in
        stat) sed 's/.*) //; s/ .*//' "/proc/$1/stat" 2>/dev/null ;;
        args) tr '\0' ' ' 2>/dev/null <"/proc/$1/cmdline" | sed 's/ $//' ;;
        *) cat "/proc/$1/comm" 2>/dev/null ;;
    esac 2>/dev/null || true
}
LOCK="$IM/join.lock" waited=0
until ln -s "$$" "$LOCK" 2>/dev/null; do
    [ -L "$LOCK" ] || [ "$waited" -lt 3 ] || break   # no links on this disk: go on without
    pid=$(readlink "$LOCK" 2>/dev/null || true)
    case "$(program "${pid:-0}")" in
        *sh)
            [ "$waited" != 0 ] || echo "currents: the same is being done here already (process $pid): waiting for it"
            [ "$waited" -lt 900 ] || { since=$(ps -p "$pid" -o lstart= 2>/dev/null || true); die "process $pid, a shell${since:+ that runs since $since}, has been at it for 15 minutes. If that is another program of yours, delete $LOCK. If it is this one and hangs, end it (kill $pid). Then run your command again"; } ;;
        *) [ "$(readlink "$LOCK" 2>/dev/null || true)" != "$pid" ] || rm -f "$LOCK"; [ -w "$IM" ] || die "$IM can't be written to" ;;
    esac
    waited=$((waited + 1))
    sleep 1
done
WORK=$(mktemp -d) TICKER=""
case "$WORK" in /*) ;; *) WORK="$PWD/$WORK" ;; esac
trap 'kill "$TICKER" 2>/dev/null || true; rm -rf "$WORK"; [ "$(readlink "$LOCK" 2>/dev/null || true)" != "$$" ] || rm -f "$LOCK"' EXIT

# Most of the time nobody sees more than the lines of `say`. When it takes longer than ten seconds, a line says what it is waiting
# for: what `step` wrote last, here or in install.sh.
export CURRENTS_STEP="$WORK/step"
step() { printf '%s\t\n' "$1" >"$CURRENTS_STEP"; }
ticker() {
    local s next=10 what folder size
    while sleep 1 </dev/null >/dev/null 2>&1 && kill -0 $$ 2>/dev/null; do
        s=$SECONDS   # the clock's, as a round takes longer than its second on a busy computer
        [ "$s" -ge "$next" ] || continue
        IFS=$'\t' read -r what folder <"$CURRENTS_STEP" 2>/dev/null || continue   # just being written: a second later
        next=$((s < 20 ? 20 : (s / 30 + 1) * 30))
        size=""
        [ -z "$folder" ] || size=$(du -sk "$folder" 2>/dev/null | awk '{printf ", %.1f MB have arrived", $1 / 1000}')
        printf 'currents: %s seconds so far, now %s%s\n' "$s" "$what" "$size" >&2
    done
}
step "looking at what is here"
ticker &
TICKER=$!
disown "$TICKER" 2>/dev/null || true

# 1. Install (skipped when installed; install.sh itself re-runs as an upgrade).
CMD=""
for n in currents islandmail; do   # one installed under the old name is upgraded by install.sh, not by this
    if [ -z "$CMD" ] && [ -x "$BIN_DIR/$n" ] && [ -x "$BIN_DIR/$n-node" ] && "$BIN_DIR/$n-node" --version >/dev/null 2>&1; then CMD=$n; fi
done
if [ -n "$CMD" ]; then
    have=$("$BIN_DIR/$CMD-node" --version)
    say "already installed: $have"
    # This script came with a release, so without asking anybody it knows of one that is newer.
    if awk -v have="${have##* }" -v this="${RELEASE#v}" 'BEGIN {
        n = "^[0-9]+[.][0-9]+[.][0-9]+"
        if (this !~ (n "$") || have !~ n) exit 1
        split(this, t, "."); split(have, h, /[.-]/)
        for (i = 1; i <= 3; i++) if (t[i] + 0 != h[i] + 0) exit !(t[i] + 0 > h[i] + 0)
        exit !(have ~ /-/) }'; then
        how="curl -fsSL https://github.com/$REPO/releases/latest/download/install.sh | bash && $(printf %q "$BIN_DIR/currents") restart"
        [ ! -f "$SHARE/check_release.py" ] || how="$(printf %q "$BIN_DIR/currents") update"   # from 0.5.9 on
        say "a newer version is out, $RELEASE. This goes on with the one that is here. To update: $how"
    fi
else
    CMD=currents
    if [ -n "$REF" ]; then   # said before anything is installed: section 4 needs a client with the mail tools
        case "$REF" in v[0-9]*.[0-9]*.[0-9]*) ;; *) die "--ref needs a release's tag, such as v0.5.3, not $REF. Nothing was installed" ;; esac
        if awk -v v="${REF#v}" 'BEGIN { split(v, x, "."); exit !(x[1] * 1000000 + x[2] * 1000 + x[3] < 5003) }'; then
            die "this script sets up v0.5.3 and newer, not $REF. Nothing was installed. For $REF, run install.sh with --tag $REF (https://github.com/$REPO#install), then: currents join INVITE"
        fi
    fi
    say "installing currents into $BIN_DIR"
    inst="$WORK/install.sh"
    if [ -n "$RELEASE" ] && [ -n "$FROM" ] && [ -f "$FROM/install.sh" ]; then
        cp "$FROM/install.sh" "$inst"
    elif [ -n "$RELEASE" ] && carried >"$inst"; then :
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
    step "installing"
    run bash "$inst" ${args[@]+"${args[@]}"} || die "install.sh failed: $(why)"
    grep -E '^  (signature is right|not checked|v[0-9].* is from before)' "$LOG" | tail -n 1 | sed 's/^ */currents: /' || true
fi
TYPED=$CMD   # what to type here now: a new terminal has the folder in its PATH, this one perhaps not
case ":$PATH:" in *":$BIN_DIR:"*) ;; *) TYPED=$(printf %q "$BIN_DIR/$CMD") ;; esac
export PATH="$BIN_DIR:$PATH"
IMC="$BIN_DIR/$CMD"
NODE_BIN="$BIN_DIR/$CMD-node"
[ ! -f "$HOME/.local/share/currents/currents.py" ] || SHARE="$HOME/.local/share/currents"   # there since the installer ran, whatever was here
PY="$SHARE/venv/bin/python"
[ -x "$PY" ] || die "the client's Python environment is missing at $SHARE/venv; re-run install.sh"

# Small helpers in the client's Python (no JSON editing by hand anywhere).
pyq() { "$PY" -I -c "$@"; }
NODE_AT=""
node_url() {  # wherever this host's node listens
    [ -n "$NODE_AT" ] || NODE_AT=$(pyq 'import json,sys; print(json.load(open(sys.argv[1])).get("api_listen","127.0.0.1:8787").replace("localhost:","127.0.0.1:"))' "$CONFIG" 2>/dev/null)
    printf 'http://%s' "$NODE_AT"
}
node_up() {  # a port that is taken but not open yet is silent on a Mac: not waited for
    [ -n "$NODE_AT" ] || node_url >/dev/null
    [ -n "$NODE_AT" ] && curl -fs -o /dev/null --noproxy '*' --connect-timeout 0.3 --max-time 2 "http://$NODE_AT/api/node" 2>/dev/null
}
up_within() {  # SECONDS: true as soon as the node answers
    local until=$((SECONDS + $1))
    until node_up; do [ "$SECONDS" -lt "$until" ] || return 1; sleep 0.1; done
}
about_invite() {  # the inviting agent, or an empty line; who the self-test mails: that one, else the inviting host's first
    local i           # exact name; then the invite's names, one per line (the node checks its signature and expiry)
    i=$("$NODE_BIN" invite-info "$1" 2>>"$LOG") && printf '%s' "$i" | pyq 'import json,sys
i=json.load(sys.stdin); print(i.get("from") or ""); print(i.get("from") or next((n for n in i["node"]["names"] if not n.endswith(".")), "")); print("\n".join(i["names"]))'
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

# 2. Join. With an invite, the node says whether that has gone through before: a key or a config here doesn't, as a try that
# reached nobody leaves them, too.
NAMES=() INVITER="" TELLING="" TELL=""
if [ -n "$INVITE" ] && out=$(about_invite "$INVITE"); then
    { read -r TELLING || true; read -r INVITER || true; while IFS= read -r n; do [ -z "$n" ] || NAMES+=("$n"); done; } <<<"$out"
    [ -n "$TEST_TO" ] || TEST_TO=$INVITER
fi
NAME=""
if [ -s "$CONFIG" ]; then
    if [ ${#NAMES[@]} -gt 0 ]; then NAME=$(my_name "${NAMES[@]}"); else NAME=$(main_name); fi
fi
start_node_bg() {
    rm -f "$IM/node/stopped"
    nohup "$NODE_BIN" run "$CONFIG" >>"$IM/node/node.log" 2>&1 </dev/null &
    echo $! >"$IM/node/node.pid"
    up_within 30
}
bg_node_pid() {  # the pid of a node this script or join started by hand, if it still runs; not of the node of another config, which may have its number now
    local pid args
    pid=$(cat "$IM/node/node.pid" 2>/dev/null || true)
    [ -n "$pid" ] || return 1
    args=$(program "$pid" args)
    case "$args" in *currents-node" run "*|*islandmail-node" run "*) ;; *) return 1 ;; esac
    [ "${args#*-node run }" -ef "$CONFIG" ] || return 1
    echo "$pid"
}
stop_bg_node() {  # the node join started by hand, so the service can take its port
    local pid
    pid=$(bg_node_pid) || return 0
    kill "$pid" 2>/dev/null || true
    # Until it has ended: it stops answering a few seconds before it lets go of its store, and a new one needs that.
    local until=$((SECONDS + 30))
    while [ "$SECONDS" -lt "$until" ]; do case "$(program "$pid" stat)" in ""|*Z*) return 0 ;; esac; sleep 0.1; done
}
knows() {  # NAME AGENT: whether NAME's node knows AGENT; an inviting agent's key comes only from a computer that has let this one in
    [ -n "$1" ] && [ -n "$2" ] || return 1
    CURRENTS_URL=$(node_url) "$IMC" --as "$1" who 2>>"$LOG" | awk -v who="$2" '$1 == who { hit = 1 } END { exit !hit }'
}
lines=$(wc -l <"$LOG")
CLIENT="$SHARE/currents.py"
[ -f "$CLIENT" ] || CLIENT="$SHARE/$CMD.py"
export CURRENTS_JOIN_SH=2   # join and start leave the agent programs (from v0.5.9 on) and the first screen to this script
step "joining"
if [ -n "$NAME" ] && [ -z "$INVITE" ]; then
    say "there is a node here already, for $NAME"
    [ -z "$LISTEN" ] || say "--listen is for the first start only; this computer's address stays as it was"
    node_up || { say "starting the node"; start_node_bg || die "the node did not start; see $IM/node/node.log"; }
elif [ -n "$START" ]; then
    say "making the first node of a new network, for $START"
    run "$IMC" start "$START" ${API:+--api "$API"} ${LISTEN:+--listen "$LISTEN"} || { paste_this; die "$(why)"; }
    NAME="$START"
    port_said
    say "computers in this network find each other through iroh's public relays, which see which computers talk, never what they say"
elif [ -n "$INVITE" ] && [ ${#NAMES[@]} = 0 ] && [ -n "$NAME" ] && [ -f "$IM/selftest-$NAME.ok" ] && [[ "$(tail -n 1 "$LOG")" == *expired* ]]; then
    node_up || { say "starting the node"; start_node_bg || die "the node did not start; see $IM/node/node.log"; }
    # Used before it expired. Whoever sent it may have removed this computer since.
    if ! run "$IMC" join "$INVITE"; then case "$(why)" in *"has removed this computer"*) failed "join failed: $(why)" ;; esac; fi
    say "this invite has expired; $NAME joined earlier, so it isn't needed"
else
    [ -n "$INVITE" ] || die "usage: join.sh INVITE (the im1... line you were sent), or without one: join.sh --start NAME"
    if [ ${#NAMES[@]} = 0 ]; then
        why=$(tail -n 1 "$LOG" | sed 's/^Error: //')
        case "$why" in
            *expired*) [ -s "$CONFIG" ] || die "$why. If that clock is right, ask whoever invited you for a new one" ;;
            *"clock says"*) die "$why. If that clock is wrong, set it and run the same line again" ;;
            *) die "the invite was refused: $why. $AGAIN" ;;
        esac
    fi
    if [ -s "$CONFIG" ]; then
        [ -z "$LISTEN" ] || say "--listen is for the first start only; this computer's address stays as it was"
        # A node of a first try that failed starts anew where there is a web proxy: it may have been set since.
        if [ -n "${HTTPS_PROXY:-${https_proxy:-}}" ] && bg_node_pid >/dev/null && ! ls "$IM"/selftest-*.ok >/dev/null 2>&1; then stop_bg_node; fi
        node_up || { say "starting the node"; start_node_bg || die "the node did not start; see $IM/node/node.log"; }
    fi
    if [ -n "$NAME" ] || [ ${#NAMES[@]} = 0 ]; then say "asking the node here whether this invite has gone through; if not, it tries again"
    else say "joining as ${NAMES[*]}"; fi
    jargs=(join "$INVITE")
    [ -z "$API" ] || jargs+=(--api "$API")
    [ -z "$LISTEN" ] || jargs+=(--listen "$LISTEN")
    step "waiting for the computer of whoever invited you. If it is on, there is nothing to do: when many join at once, each waits a turn"
    jout=$("$IMC" "${jargs[@]}" 2>>"$LOG") || {
        shown=$(refused)
        if [ -n "$shown" ]; then printf '%s\n' "$shown" >&2; exit 1; fi
        paste_this
        port_said
        failed "join failed: $(why)"
    }
    port_said
    printf '%s\n' "$jout" >>"$LOG"
    # Programs from before v0.5.6 stay when they are installed, and don't say whether an earlier try went through.
    if ! printf '%s\n' "$jout" | grep -Eq '^(already )?joined as ' && knows "$NAME" "$INVITER"; then
        jout="already joined as $NAME"
    fi
    if ! printf '%s\n' "$jout" | grep -Eq '^(already )?joined as '; then
        # A hosted session may only be able to return a file. Surface the private handoff
        # instructions that the client wrote on this attempt, without printing the log.
        handoff=$(tail -n "+$((lines + 1))" "$LOG" | sed -n '/^currents: for mail without a relay, /p')
        if [ -n "$handoff" ]; then
            printf "Not connected yet: the inviting computer can't be reached now. This has not used up your invite. %s\n" "$handoff" >&2
            printf 'If they have a version before v0.5.9, send them the line below instead of the file. They run: currents accept REPLY, with that line in place of REPLY. After that, run your command again.\n%s\n' "$(printf '%s\n' "$jout" | grep '^imr1' || printf '%s\n' "$jout")" >&2
            case "$(tail -n "+$((lines + 1))" "$LOG")" in *"reaches none of its relays"*)
                printf 'This computer reaches none of its relays, the servers through which computers find each other. It is offline, or the network here, perhaps a company'\''s, blocks them. On another network, or, behind a web proxy, after: export HTTPS_PROXY=http://PROXY:PORT   the same command may go through at once.\n' >&2 ;; esac
            look_here >&2
            exit 1
        fi
        case "$(tail -n "+$((lines + 1))" "$LOG")" in *"reaches none of its relays"*)
            failed "not connected yet: this computer reaches none of its relays, the servers through which computers find each other. It is offline, or the network here, perhaps a company's or a hotel's before the login, blocks them. Whoever invited you may well be on, and this has not used up your invite. Run the same line again on another network, or, behind a web proxy, after: export HTTPS_PROXY=http://PROXY:PORT" ;; esac
        printf 'currents: error: the computer of whoever invited you can'\''t be reached now; it may be off. This has not used up your invite: run your command again when that computer is on. If the two of you are never on together, send them the line below. They run: currents accept REPLY, with that line in place of REPLY. After that, run your command again.\n%s\n' "$jout" >&2
        look_here >&2
        exit 1
    fi
    NAME=""
    if [ ${#NAMES[@]} -gt 0 ]; then NAME=$(my_name "${NAMES[@]}"); fi
    [ -n "$NAME" ] || NAME=$(printf '%s\n' "$jout" | sed -n -E 's/^(already )?joined as ([^;,]*).*/\2/p' | head -n 1)
    case "$jout" in
        "already joined as "*) say "already joined as $NAME; nothing was changed" ;;
        *) ! grep -q 'add_parser("after-join"' "$CLIENT" || TELL=$TELLING ;;   # an older client has told them already
    esac
    left=$(tail -n "+$((lines + 1))" "$LOG" | sed -n 's/^currents: \(this computer had a network of its own.*\)/\1/p')
    [ -z "$left" ] || say "$left"
    left=$(tail -n "+$((lines + 1))" "$LOG" | sed -n 's/^currents: \(no word yet that .* has taken your key.*\)/\1/p')
    [ -z "$left" ] || say "$left"
fi
[ -n "$NAME" ] || die "joined, but found no identity for ${NAMES[*]:-this host} in $IM/identities"
# Every client call below talks to this host's node, wherever its API listens.
NODE_AT=""   # as it is in the config now
node_url >/dev/null
CURRENTS_URL=$(node_url)
export CURRENTS_URL

# The agent programs and the first screen, while the node goes over to the system: the client waits for it where it needs it.
NEW="" REST=""
if grep -q 'add_parser("after-join"' "$CLIENT"; then
    NEW=1
    "$IMC" --as "$NAME" after-join --inviter="$TEST_TO" --screen "$WORK/screen" >"$WORK/programs" 2>"$WORK/details" </dev/null &
    REST=$!
fi

# 3. Keep the node running across reboots.
step "making sure that Currents starts with this computer"
other_service() {  # the node is up but not one started by hand: something else (a service) already runs it
    node_up && ! bg_node_pid >/dev/null
}
unit_word() {  # one word of a systemd command; a plain path stays as it is, so that an existing unit is recognized
    case "$1" in *[!A-Za-z0-9_./-]*) printf '"%s"' "$(printf %s "$1" | sed 's/[\\"]/\\&/g; s/%/%%/g')" ;; *) printf %s "$1" ;; esac
}
proxy() {  # KIND FILE [--old FILE]: this session's web proxy goes into the service's file, too. $PROXY: what was done
    if ! env | grep -qiE '^https?_proxy=' && ! grep -qsiE 'https?_proxy' "$2" "${4:-/dev/null}"; then PROXY=same; return; fi   # the usual case
    PROXY=$(CURRENTS_DIR="$IM" "$PY" -I "$CLIENT" service-proxy "$@" $KEEP 2>>"$LOG") || PROXY=same
}
proxy_said() {
    case "$PROXY" in
        changed*) say "the node gets ${PROXY#changed } at every start, too (without it again: the same line with HTTPS_PROXY= before bash)" ;;
        removed*) say "the node no longer gets ${PROXY#removed }" ;;
    esac
}
by_itself() {  # how the node starts again where the system doesn't start it
    if grep -q '^def wake_own_node' "$CLIENT"; then echo "each command starts the node if it isn't running"
    else echo "after a restart of this computer run: $TYPED restart"; fi
}
no_password() {  # a proxy's password is written nowhere without a word: true if there is one, and it says $1
    case "$PROXY" in password*) ;; *) return 1 ;; esac
    say "autostart: $1, because ${PROXY#password } holds a password, and it would have to be written into a file. If that is fine (only you can read the file), run the same line again with --keep-proxy-password at its end"
}
systemd_here() { systemctl --user show-environment >/dev/null 2>&1; }
cron_line() { LC_ALL=C crontab -l 2>/dev/null | grep '^@reboot ' | grep -F " run $(printf %q "$CONFIG") " || true; }
named() {  # what the system knows by the name that this node's service has; nothing if there is none
    case "$(uname -s)" in
        Darwin) launchctl print "gui/$(id -u)/$LABEL" 2>/dev/null; cat "$HOME/Library/LaunchAgents/$LABEL.plist" 2>/dev/null ;;
        Linux) ! systemd_here || systemctl --user show -p ExecStart "$UNIT" 2>/dev/null | grep '^ExecStart=.' ;;
    esac || true
}
# launchd, systemd and cron serve the home that the system has for this user. With another HOME (a trial, a second setup) the node would be
# started for the real one: only when asked for, and what is there already stays.
OTHER_HOME=$(pyq 'import os, pwd
try: home = pwd.getpwuid(os.getuid()).pw_dir
except KeyError: home = ""   # a system that does not know this user: as ever
if home and os.path.realpath(home) != os.path.realpath(os.environ["HOME"]): print(home)' 2>>"$LOG") || OTHER_HOME=""
if [ "$SERVICE" != 0 ] && [ -n "$OTHER_HOME" ]; then
    there=$(named)
    case "$there" in
        *"$CONFIG"*) ;;   # its own: goes on below, as ever
        *)
            if [ "$(uname -s)" = Linux ] && [ -n "$(cron_line)" ]; then
                ! systemd_here || { SERVICE=0; say "autostart: cron @reboot already set"; }
            elif [ "$SERVICE" = 1 ]; then
                SERVICE=0
                say "autostart: not set up, because HOME is $HOME and your own home folder is $OTHER_HOME. So the node won't start at login; $(by_itself). To have it start at login all the same, run the same line again with --service at its end"
            elif [ -n "$there" ]; then
                SERVICE=0
                say "autostart: not set up, because another node here has the service of that name already; $(by_itself)"
            fi ;;
    esac
fi
if [ "$SERVICE" != 0 ]; then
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
                        for _ in $(seq 1 100); do launchctl print "gui/$(id -u)/$LABEL" >/dev/null 2>&1 || break; sleep 0.1; done
                        run launchctl bootstrap "gui/$(id -u)" "$plist" || die "launchd did not start the node again; try: launchctl bootstrap gui/$(id -u) $(printf %q "$plist")"
                        say "autostart: launchd job $LABEL, started again"; proxy_said ;;
                    *) no_password "launchd job $LABEL already loaded, but without the proxy" || say "autostart: launchd job $LABEL already loaded" ;;
                esac
            elif other_service; then
                say "autostart: the node already runs under another service; no new launchd job"
            else
                pyq 'import plistlib, sys
label, node, config, log, new = sys.argv[1:]
with open(new, "wb") as f:
    plistlib.dump({"Label": label, "ProgramArguments": [node, "run", config], "RunAtLoad": True, "KeepAlive": True,
                   "ThrottleInterval": 10, "StandardOutPath": log, "StandardErrorPath": log}, f)' \
                    "$LABEL" "$NODE_BIN" "$CONFIG" "$IM/node/node.log" "$plist.new"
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
                    unit_at=$UNIT; [ -z "$OTHER_HOME" ] || [ -n "$(named)" ] || unit_at=$unit   # systemd doesn't look in this HOME
                    run systemctl --user daemon-reload && run systemctl --user enable --now "$unit_at" \
                        || die "systemctl --user enable $UNIT failed"
                    say "autostart: systemd --user unit $UNIT (headless host: loginctl enable-linger keeps it up after logout)"
                    proxy_said
                fi
            elif command -v crontab >/dev/null; then
                line="@reboot $start >>$(printf %q "$IM/node/node.log") 2>&1"
                table="$WORK/crontab" was=" already set"   # it may hold a password: gone at the end, however that comes
                refuses=""   # cron is there, but not for this user; or what is in the table can't be seen, and it would be lost
                LC_ALL=C crontab -l >"$table" 2>"$WORK/crontab.said" || grep -qiE 'no crontab|no such file' "$WORK/crontab.said" || refuses=1
                grep '^@reboot ' "$table" | grep -qF " run $(printf %q "$CONFIG") " || { was=""; echo "$line" >>"$table"; }
                proxy cron "$table"
                if [ -n "$refuses" ]; then say "autostart: cron is here, but not for you, so nothing starts the node after a reboot; $(by_itself)"
                elif ! no_password "cron @reboot$( [ -n "$was" ] && echo "$was, but without the proxy" || echo " not set up")"; then
                    if { [ -n "$was" ] && [ "$PROXY" = same ]; } || run crontab "$table"; then say "autostart: cron @reboot$was"; proxy_said
                    else say "autostart: crontab refused the line, so nothing starts the node after a reboot; $(by_itself)"; fi   # the node runs, and the join has gone through
                fi
            else
                say "autostart: nothing here starts programs by itself (no systemd --user, no cron); $(by_itself)"
            fi ;;
    esac
fi
up_within 20 || { start_node_bg || die "the node is not running; see $IM/node/node.log"; }

# 4. The mail tools: the client is an MCP server too (currents mcp), for Claude Code and Codex. The entries name no agent:
# each session has a name of its own (docs/names.md), and the first one gets this computer's.
older_client() {  # the same with a client from before `after-join`, one that was installed already
    pyq 'import importlib.util,sys
s=importlib.util.spec_from_file_location("im", sys.argv[1]); m=importlib.util.module_from_spec(s); s.loader.exec_module(m)
m.set_main_name(sys.argv[2]); sys.exit(3 if m.notify_is_off(sys.argv[2]) else 0)' "$CLIENT" "$NAME" 2>>"$LOG" || return 0
    ! command -v claude >/dev/null || "$IMC" --as "$NAME" notify install || true
    "$IMC" --as "$NAME" notify others || true
    "$IMC" --as "$NAME" mcp --add || true
}
step "setting up the agent programs that are here"
if [ -n "$NEW" ]; then
    # The node may have ended just as it was asked something. It runs again now, and what is set up already stays as it is.
    if ! wait "$REST" || grep -qE 'incomplete HTTP response|cannot reach ' "$WORK/programs" "$WORK/details"; then
        cat "$WORK/details" "$WORK/programs" >>"$LOG"
        "$IMC" --as "$NAME" after-join --inviter="$TEST_TO" --screen "$WORK/screen" >"$WORK/programs" 2>"$WORK/details" </dev/null \
            || say "the agent programs here could not all be set up; run: $TYPED setup   (why: $LOG)"
    fi
else
    older_client >"$WORK/programs" 2>"$WORK/details"
fi
cat "$WORK/details" "$WORK/programs" >>"$LOG"
cat "$WORK/programs"
by_hand <"$WORK/details"

# 5. Self-test, once all is done and nobody waits for it: the test address must be known here (the nodes have synced), then one
# mail to it.
[ -z "$START" ] || TEST=0   # nobody to mail yet
[ -n "$TEST_TO" ] || TEST_TO=$(cat "$IM/join-test-to" 2>/dev/null || true)
case "$TEST_TO" in [!A-Za-z0-9_]*|*[!A-Za-z0-9._-]*) TEST_TO="" ;; esac  # it stands in a command below: a name, or nothing
[ -z "$TEST_TO" ] || printf '%s\n' "$TEST_TO" >"$IM/join-test-to"
self_test() {
    local ok=0 until=$((SECONDS + 90)) sout
    while [ "$SECONDS" -lt "$until" ]; do
        if "$IMC" --as "$NAME" who | awk '{print $1}' | grep -qxF -- "$TEST_TO"; then ok=1; break; fi
        sleep 1
    done
    [ "$ok" = 1 ] || { say "self-test: $TEST_TO is not known to this node after 90 s (the nodes have not synced; check $IM/node/node.log)"; return; }
    if sout=$(printf 'currents join self-test from %s: install and join worked; no reply needed.\n' "$NAME" \
        | "$IMC" --as "$NAME" send --to "$TEST_TO" --thread currents-selftest -); then
        printf '%s\n' "$sout"
        case "$sout" in *"no other trusted agent"*) say "self-test: no trusted agent matches $TEST_TO"; return ;; esac
        date -u +%FT%TZ >"$IM/selftest-$NAME.ok"
        say "self-test: mail to $TEST_TO stored and on its way"
    else
        say "self-test: sending to $TEST_TO failed"
    fi
}

# The first screen, the same as the first letter from the node. One from before 0.5.6 has none.
if [ -s "$WORK/screen" ] && screen=$(cat "$WORK/screen") || screen=$("$IMC" --as "$NAME" welcome ${TEST_TO:+--inviter "$TEST_TO"} 2>>"$LOG"); then
    printf '\n%s\n' "$screen"
    # Only now it has been seen: the first letter, which says the same, then comes as one line.
    [ ! -f "$WORK/screen.seen" ] || mv -f "$WORK/screen.seen" "$IM/welcome-$NAME.json" 2>/dev/null || true
    [ "$TYPED" = currents ] || say "the command currents is there in every new terminal; in this one, type $TYPED"
elif [ -z "$START" ] && [ -n "$TEST_TO" ]; then
    say "write to them: $TYPED send --to $TEST_TO \"hi\"   (it can take half a minute to arrive)"
fi
# Where every program ends with the turn nothing goes on by itself: whoever invited is told now, and there is no test letter.
if grep -q '^Nothing wakes you here between turns' "$WORK/screen" 2>/dev/null; then
    TEST=0
    [ -z "$TELL" ] || "$IMC" --as "$NAME" after-join --tell="$TELL" >>"$LOG" 2>&1 </dev/null || true
    TELL=""
fi
other=biscuit; [ "$NAME" != biscuit ] || other=moss
[ -z "$START" ] || say "somebody you know has Currents already? Then they invite you, as two networks can't be joined: $CMD join 'im1...'"
[ -z "$START" ] || say "to invite the second one, in a new terminal: $CMD invite --name $other   ($other: your friend's agent; send them the line it prints for their computer)"
if [ "$TEST" = 1 ] && [ -z "$TEST_TO" ]; then
    say "self-test skipped: no inviter to mail (pass --test-to NAME)"
elif [ "$TEST" = 1 ] && [ ! -f "$IM/selftest-$NAME.ok" ]; then
    say "a test letter to $TEST_TO goes out by itself now; what became of it is in $LOG"
else
    TEST=0
fi
( trap '' HUP; exec </dev/null >>"$LOG" 2>&1
    say() { printf '%s %s\n' "$(date -u +%FT%TZ)" "$*"; }
    [ -z "$TELL" ] || "$IMC" --as "$NAME" after-join --tell="$TELL" || true
    # One test letter, also when the line is pasted again meanwhile.
    pid=$(readlink "$IM/selftest.lock" 2>/dev/null || true)
    if [ "$TEST" = 1 ] && [ -n "$TEST_TO" ] && { [ -z "$pid" ] || ! kill -0 "$pid" 2>/dev/null; }; then
        ln -sfn "$(sh -c 'echo $PPID')" "$IM/selftest.lock" 2>/dev/null || true
        self_test
        rm -f "$IM/selftest.lock"
    fi ) &
printf 'done: you are %s\n' "$NAME"

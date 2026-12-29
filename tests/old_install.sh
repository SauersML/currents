#!/usr/bin/env bash
# An install from the last release under the old name, then this installer over it, as somebody who upgrades: the old
# commands, paths and hooks go on, now with the new programs. A new computer never sees the old name.
#
#   bash tests/old_install.sh DIST      DIST: a release's files, as the build lays them out
set -euo pipefail
dist=$(cd "$1" && pwd)
repo=$(cd "$(dirname "$0")/.." && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
curl -fsSL --retry 3 -o "$W/old-install.sh" "https://github.com/${CURRENTS_REPO:-SauersML/currents}/releases/download/v0.4.4/install.sh"
fail() { echo "FAIL $*" >&2; exit 1; }

export HOME="$W/upgraded"
mkdir "$HOME"
bin="$HOME/.local/bin" share="$HOME/.local/share"
# It takes the newest cryptography, and from 49 on there is no ready-made package for Intel Macs: compiling it there takes minutes and downloads Rust.
PIP_ONLY_BINARY=cryptography bash "$W/old-install.sh" --tag v0.4.4
# Its first node, with letters: started by hand, as a real service would be the real user's, whatever HOME says.
read -r api udp < <(python3 -c 'import random; print(*random.sample(range(20000, 32768), 2))')
"$bin/islandmail" start moss --no-relay --listen "127.0.0.1:$udp" --api "127.0.0.1:$api" >/dev/null || fail "the old release does not start"
stop() { [ ! -e "$W/upgraded/.islandmail/node/node.pid" ] || kill "$(cat "$W/upgraded/.islandmail/node/node.pid")" 2>/dev/null || true; }
trap 'stop; sleep 1; rm -rf "$W"' EXIT
export ISLANDMAIL_URL="http://127.0.0.1:$api"
"$bin/islandmail" --as moss send --to moss "the kettle sings" >/dev/null
unset ISLANDMAIL_URL
# Something is in the way of the old program's path, for good: the installer says which file, in a line that `currents update` shows.
cp "$share/islandmail/islandmail.py" "$W/old-client.py"
block() { rm -f "$share/islandmail/islandmail.py"; mkdir "$share/islandmail/islandmail.py"; }
free() { rmdir "$share/islandmail/islandmail.py"; cp "$W/old-client.py" "$share/islandmail/islandmail.py"; }
leads() { grep -q "^import runpy" "$share/islandmail/islandmail.py" || fail "$1: the old program does not lead to the new one"; }
stays="^currents: the programs under the old name could not be led to the new ones (.*islandmail\.py.*). Once more: currents restart\$"
block
said=$(bash "$repo/install.sh" --from "$dist" 2>&1) || fail "the installer stops at a path that is in the way: $said"
grep -q "$stays" <<<"$said" || fail "the installer does not say what is in the way: $said"
free
said=$(bash "$repo/install.sh" --from "$dist")
leads "the next installer"
case "$said" in *"currents restart"*) ;; *) fail "the installer does not name currents restart: $said" ;; esac
bash "$repo/install.sh" --from "$dist"
old_paths() {
    case "$("$bin/islandmail-node" --version)" in "currents-node "*) ;; *) fail "islandmail-node is not the new program" ;; esac
    "$bin/islandmail" --help >/dev/null || fail "islandmail does not run"
    "$bin/currents" --help >/dev/null || fail "currents does not run"
    for python in "$share/islandmail/venv/bin/python" "$share/currents/venv/bin/python"; do
        case "$("$python" "$share/islandmail/islandmail.py" --as moss read --latest 9)" in *"the kettle sings"*) ;; *) fail "the path in old hooks does not read the mail" ;; esac
    done
    "$share/islandmail/venv/bin/python" -c 'import importlib.util, sys
s = importlib.util.spec_from_file_location("im", sys.argv[1]); m = importlib.util.module_from_spec(s); s.loader.exec_module(m)
assert m.__file__ == sys.argv[2] and callable(m.main), m.__file__' "$share/islandmail/islandmail.py" "$share/currents/currents.py" || fail "a script that loads the old client does not get the new one"
}
old_paths
# The folder comes over with the restart; the old names lead to it.
bash -c '"$0" restart' "$bin/currents" || fail "currents restart"
[ "$(readlink "$HOME/.islandmail")" = .currents ] && [ -d "$HOME/.currents/node" ] && [ ! -L "$HOME/.currents" ] || fail "the folder did not come over"
[ "$(pgrep -f -- "-node run .*$(basename "$W")/" | wc -l | tr -d ' ')" = 1 ] || fail "not one node"
old_paths
bash "$repo/install.sh" --from "$dist"
"$bin/currents" restart && old_paths
# `currents restart` does that step, too, says what is in the way, and tries again for a moment.
block
said=$("$bin/currents" restart 2>&1) || fail "restart stops at a path that is in the way: $said"
grep -q "$stays" <<<"$said" || fail "restart does not say what is in the way: $said"
case "$("$bin/currents" check 2>&1 || true)" in *"still has the name from before 0.5"*) ;; *) fail "check says nothing of the old program" ;; esac
( sleep 1; free ) &
said=$("$bin/currents" restart 2>&1) || fail "restart, in the way for a moment: $said"
wait $!
case "$said" in *"could not be led"*) fail "restart gives up too early: $said" ;; esac
leads "restart"
old_paths
# And back.
bash "$repo/install.sh" --tag v0.4.4
case "$("$bin/currents-node" --version)" in "islandmail-node 0.4.4") ;; *) fail "--tag does not go back" ;; esac
case "$(ISLANDMAIL_URL="http://127.0.0.1:$api" "$bin/islandmail" --as moss read --latest 9)" in *"the kettle sings"*) ;; *) fail "v0.4.4 does not read the mail" ;; esac
stop

# Where the client's Python environment can't be made, the old programs go on as they are; where that takes long, the old paths wait for it.
export HOME="$W/slow"
mkdir "$HOME" "$W/slow-tools"
share="$HOME/.local/share"
PIP_ONLY_BINARY=cryptography bash "$W/old-install.sh" --tag v0.4.4 >/dev/null
tools() {  # mv, uv and python3 that do $1 before they touch the environment
    local tool real
    for tool in mv uv python3; do
        real=$(PATH="${PATH#"$W/slow-tools:"}" command -v "$tool") || continue
        printf '#!/bin/sh\ncase "$*" in *share/currents/venv*) %s ;; esac\nexec "%s" "$@"\n' "$1" "$real" >"$W/slow-tools/$tool"
        chmod 755 "$W/slow-tools/$tool"
    done
}
programs() { (cd "$HOME/.local" && find bin share/islandmail share/currents \( -name venv -o -name __pycache__ \) -prune -o -type f -exec cksum {} + 2>/dev/null | sort; find bin -type l -exec ls -l {} +); }
tools 'echo "no room" >&2; exit 1'
was=$(programs)
! said=$(PATH="$W/slow-tools:$PATH" bash "$repo/install.sh" --from "$dist" 2>&1) || fail "the installer ends well without an environment: $said"
case "$said" in *"the installed programs were not changed"*) ;; *) fail "the installer without an environment does not say what is left: $said" ;; esac
[ "$(programs)" = "$was" ] || fail "the installer without an environment changed a program: $(programs)"
"$HOME/.local/bin/islandmail" --help >/dev/null || fail "the old command does not run after an installer without an environment"
tools 'sleep 4'
said=$(PATH="$W/slow-tools:$PATH" bash "$repo/install.sh" --from "$dist" 2>&1) || fail "the installer with a slow environment: $said"
leads "the installer with a slow environment"

# A computer that never had the old name doesn't get it.
export HOME="$W/new"
mkdir "$HOME"
bash "$repo/install.sh" --from "$dist" >/dev/null
"$HOME/.local/bin/currents" --help >/dev/null || fail "currents does not run on a new computer"
[ -z "$(find "$HOME" -iname '*islandmail*' -not -path '*/venv/*')" ] || fail "a new computer has the old name: $(find "$HOME" -iname '*islandmail*' -not -path '*/venv/*')"

# A disk that fills up while the programs are written: the ones that are there go on, and say so. (`ulimit -f` cuts a file off as a full disk does, after 250 KB
# on Linux and 500 KB on a Mac: the client has 900.)
mkdir "$W/small-tools"
printf '#!/bin/sh\ncase "$*" in *share/currents*) ulimit -f 500 ;; esac\nexec "%s" "$@"\n' "$(command -v cp)" >"$W/small-tools/cp"
chmod 755 "$W/small-tools/cp"
was=$(programs)
! said=$(PATH="$W/small-tools:$PATH" bash "$repo/install.sh" --from "$dist" 2>&1) || fail "the installer ends well without room for the client: $said"
case "$said" in *"The installed programs were not changed"*) ;; *) fail "the installer without room does not say what is left: $said" ;; esac
[ "$(programs)" = "$was" ] || fail "the installer without room changed a program: $(programs)"
"$HOME/.local/bin/currents" --help >/dev/null || fail "currents does not run after an installer without room"
bash "$repo/install.sh" --from "$dist" >/dev/null
"$HOME/.local/bin/currents" --help >/dev/null || fail "currents does not run after the next installer"

echo "ok: an install under the old name upgrades in place"

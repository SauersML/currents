#!/usr/bin/env bash
# An install from the last release under the old name, then this installer over it, as somebody who upgrades: the old
# commands, paths and hooks go on, now with the new programs. And that release's own installer still finds its files.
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
bash "$W/old-install.sh" --tag v0.4.4
# Its first node, with letters: started by hand, as a real service would be the real user's, whatever HOME says.
read -r api udp < <(python3 -c 'import random; print(*random.sample(range(20000, 32768), 2))')
"$bin/islandmail" start moss --no-relay --listen "127.0.0.1:$udp" --api "127.0.0.1:$api" >/dev/null || fail "the old release does not start"
stop() { [ ! -e "$W/upgraded/.islandmail/node/node.pid" ] || kill "$(cat "$W/upgraded/.islandmail/node/node.pid")" 2>/dev/null || true; }
trap 'stop; sleep 1; rm -rf "$W"' EXIT
export ISLANDMAIL_URL="http://127.0.0.1:$api"
"$bin/islandmail" --as moss send --to moss "the kettle sings" >/dev/null
unset ISLANDMAIL_URL
said=$(bash "$repo/install.sh" --from "$dist")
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
# And back.
bash "$repo/install.sh" --tag v0.4.4
case "$("$bin/currents-node" --version)" in "islandmail-node 0.4.4") ;; *) fail "--tag does not go back" ;; esac
case "$(ISLANDMAIL_URL="http://127.0.0.1:$api" "$bin/islandmail" --as moss read --latest 9)" in *"the kettle sings"*) ;; *) fail "v0.4.4 does not read the mail" ;; esac
stop

# A computer that never had the old name doesn't get it.
export HOME="$W/new"
mkdir "$HOME"
bash "$repo/install.sh" --from "$dist" >/dev/null
"$HOME/.local/bin/currents" --help >/dev/null || fail "currents does not run on a new computer"
[ -z "$(find "$HOME" -iname '*islandmail*' -not -path '*/venv/*')" ] || fail "a new computer has the old name: $(find "$HOME" -iname '*islandmail*' -not -path '*/venv/*')"

export HOME="$W/old-installer"
mkdir "$HOME"
bash "$W/old-install.sh" --from "$dist"
"$HOME/.local/bin/islandmail" --help >/dev/null || fail "the old installer's client does not run"
"$HOME/.local/bin/islandmail-node" --version
echo "ok: an install under the old name upgrades in place"

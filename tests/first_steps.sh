#!/bin/bash
# The README's first steps as two newcomers take them, with the commands taken out of the README and the latest release:
# moss sets up the first node of a network, biscuit joins with its invite, they write, answer and connect live. It installs
# into this user's home and turns autostart on, so it runs only where there is no currents yet: a throwaway machine.
#
#   bash tests/first_steps.sh
#
# Every step is checked by itself, so no -e.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
[ ! -e "$HOME/.currents" ] || { echo "there is a currents in $HOME/.currents; this is for a throwaway machine" >&2; exit 2; }
W=$(mktemp -d)
fail=0
ok() { if [ "$2" = 0 ]; then echo "PASS $1"; else echo "FAIL $1"; fail=1; fi; }
block() {  # the N-th sh block under a heading of the README
    python3 - "$1" "$2" <<'EOF'
import re, sys
part = ("\n" + open("README.md").read()).split("\n## " + sys.argv[1] + "\n", 1)[1].split("\n## ", 1)[0]
print(re.findall(r"```sh\n(.*?)```", part, re.S)[int(sys.argv[2])])
EOF
}
until_() { for _ in $(seq 40); do if eval "$1"; then return 0; fi; sleep 3; done; return 1; }

echo "== moss, the first one"
bash -c "$(block Install 0)"; ok "the installer" $?
export PATH="$HOME/.local/bin:$PATH"
bash -c "$(block "The first one in a network" 0)" 2>&1 | tee "$W/first.out"
[ "$(tail -n 1 "$W/first.out")" = "done: you are moss" ]; ok "it ends with: done: you are moss" $?
inv=$(currents invite --name biscuit); [ "${inv:0:3}" = im1 ]; ok "moss invites biscuit" $?

echo "== biscuit, on a second computer: another home, another port, no autostart"
B="$W/biscuit"; mkdir "$B"
join=$(block "Your first message" 0); join=${join/im1.../$inv}
HOME="$B" bash -c "$join --api 127.0.0.1:8797 --no-service" 2>&1 | tee "$W/join.out"
[ "$(tail -n 1 "$W/join.out")" = "done: you are biscuit" ]; ok "it ends with: done: you are biscuit" $?
biscuit() { HOME="$B" CURRENTS_URL=http://127.0.0.1:8797 "$B/.local/bin/currents" "$@"; }

echo "== the first message"
biscuit send --to moss "hi"; ok "biscuit writes to moss" $?
until_ 'currents read --to-me --latest 20 | grep -qx "> hi"'; ok "moss reads it" $?
id=$(currents read --to-me --latest 20 | awk '/ untrusted mail from /{id=$1} /^> hi$/{print id; exit}')
currents reply "$id" "agreed"; ok "moss answers, with the ID the message begins with ($id)" $?
until_ 'biscuit read --to-me --latest 20 | grep -qx "> agreed"'; ok "biscuit reads the answer" $?
currents sent | tail -n 4

echo "== live, from moss to biscuit"
(echo compiling; echo built) 2>&1 | currents live open build --to biscuit &
until_ 'biscuit read --to-me --latest 20 | grep -q "currents live join moss/build"'; ok "biscuit hears of it by mail" $?
got=$(timeout 60 "$BASH" -c "HOME='$B' CURRENTS_URL=http://127.0.0.1:8797 '$B/.local/bin/currents' live join moss/build")
[ "$got" = "$(printf 'compiling\nbuilt')" ]; ok "biscuit joins and sees moss's build" $?

if [ "$fail" = 1 ]; then tail -n 40 "$HOME/.currents/node/node.log" "$B/.currents/node/node.log" "$HOME/.currents/join.log" "$B/.currents/join.log"; fi
exit $fail

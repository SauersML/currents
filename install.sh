#!/usr/bin/env bash
# Currents installer for macOS and Linux: the node binary and the client into ~/.local/bin, no sudo, no Rust.
#
# The command to run it: https://github.com/SauersML/currents#install
#
# Options (curl ... | bash -s -- OPTIONS):
#   --tag TAG   install that release (default: the latest one; a prerelease only this way)
#   --no-attestation  don't ask GitHub (with gh, if it is there and signed in) whether this repository's build made the
#               files; also CURRENTS_NO_ATTESTATION=1, which join.sh passes on
#   --from DIR  install from a directory holding the release files (CI's own build); no GitHub lookups
# Re-running upgrades in place, also what was installed when Currents was called islandmail: that name's commands go on
# working, and its folder is used where it is. Windows: install.ps1.
set -euo pipefail

REPO="${CURRENTS_REPO:-SauersML/currents}"
BIN_DIR="$HOME/.local/bin"
SHARE="$HOME/.local/share/currents"
if [ ! -d "$SHARE" ] && [ -d "$HOME/.local/share/islandmail" ]; then SHARE="$HOME/.local/share/islandmail"; fi

say() { printf '%s\n' "$*"; }
die() { printf 'currents install: %s\n' "$*" >&2; exit 1; }

TAG=""
FROM=""
ATTEST=1
[ -z "${CURRENTS_NO_ATTESTATION:-}" ] || ATTEST=0
while [ $# -gt 0 ]; do
    case "$1" in
        --tag) [ $# -ge 2 ] || die "--tag needs a value"; TAG="$2"; shift 2 ;;
        --no-attestation) ATTEST=0; shift ;;
        --from) [ $# -ge 2 ] || die "--from needs a directory"; FROM="$2"; shift 2 ;;
        -h|--help) sed -n '2,12p' "$0" 2>/dev/null || true; exit 0 ;;
        *) die "unknown option $1 (see --help)" ;;
    esac
done

command -v curl >/dev/null || die "curl is required"
CURL=(curl -fsSL --retry 3 --retry-delay 1 --connect-timeout 10)

# Platform -> release asset.
os=$(uname -s)
arch=$(uname -m)
case "$os/$arch" in
    Linux/x86_64|Linux/amd64) plat=x86_64-linux ;;
    Linux/aarch64|Linux/arm64) plat=aarch64-linux ;;
    Darwin/arm64) plat=aarch64-macos ;;
    Darwin/x86_64)
        # A shell under Rosetta on Apple silicon reports x86_64; the native binary is the right one.
        if [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = 1 ]; then plat=aarch64-macos; else plat=x86_64-macos; fi ;;
    MINGW*|MSYS*|CYGWIN*)
        die "on Windows run install.ps1 in PowerShell: https://github.com/$REPO#install" ;;
    *) die "no prebuilt binary for $os/$arch; build from source: cargo build --locked --release -p currents-node" ;;
esac

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

get() {  # release files, into $tmp
    local f dl=()
    if [ -n "$FROM" ]; then
        for f in "$@"; do cp "$FROM/$f" "$tmp/$f" || die "$FROM has no $f"; done
    else
        for f in "$@"; do dl+=(-o "$tmp/$f" "$base/$f"); done
        "${CURL[@]}" --max-time 300 "${dl[@]}" || die "download from $base failed"
    fi
}
if [ -n "$FROM" ]; then
    say "Installing currents ($plat) from $FROM"
else
    if [ -z "$TAG" ]; then   # the latest release's tag: where its page redirects
        latest="https://github.com/$REPO/releases/latest"
        TAG=$("${CURL[@]}" -I --max-time 20 -o /dev/null -w '%{url_effective}' "$latest" || true)
        TAG=${TAG##*/}
        case "$TAG" in v[0-9]*) ;; *) die "could not find the newest release at $latest: try again later, or give its version with --tag" ;; esac
    fi
    say "Installing currents $TAG ($plat)"
    base="https://github.com/$REPO/releases/download/$TAG"
fi
get SHA256SUMS
listed() { awk -v n="$1" '$2 == n || $2 == "*" n { print $1; exit }' "$tmp/SHA256SUMS"; }
# A release from before the new name (--tag v0.4.4, to go back) has its files under the old one.
old_or_new=currents
[ -n "$(listed "currents-node-$plat")" ] || [ -z "$(listed "islandmail-node-$plat")" ] || old_or_new=islandmail
NODE_ASSET="$old_or_new-node-$plat" CLIENT="$old_or_new.py" PI="pi-$old_or_new.ts"
FILES=("$NODE_ASSET" "$CLIENT" requirements.txt)
[ -z "$(listed "$PI")" ] || FILES+=("$PI")   # Pi's extension, in the releases that ship it
get "${FILES[@]}"

# Every file against SHA256SUMS.
if command -v sha256sum >/dev/null; then sum() { sha256sum "$1" | cut -d' ' -f1; }
else sum() { shasum -a 256 "$1" | cut -d' ' -f1; }; fi
for f in "${FILES[@]}"; do
    want=$(listed "$f")
    [ -n "$want" ] || die "SHA256SUMS has no line for $f"
    [ "$(sum "$tmp/$f")" = "$want" ] || die "checksum mismatch for $f: refusing to install"
done
# SHA256SUMS comes from the same place as the files, so it only shows that they arrived whole. That this repository's own
# build made it, for this very release, is what GitHub's attestation says; gh can check that when it is signed in.
if [ -n "$FROM" ]; then
    say "  checksums match SHA256SUMS"
elif [ "$ATTEST" = 0 ]; then
    say "  checksums match SHA256SUMS (attestation not checked, as you said)"
elif ! command -v gh >/dev/null || ! gh attestation --help >/dev/null 2>&1; then
    say "  checksums match SHA256SUMS (no gh here to check the attestation too)"
elif ! gh auth token --hostname github.com >/dev/null 2>&1; then
    say "  checksums match SHA256SUMS (gh is not signed in, so the attestation was not checked)"
else
    signer=$REPO   # releases from before the new name were signed under the old one
    [ "$old_or_new" = currents ] || signer="${REPO%/*}/islandmail"
    if ! why=$(gh attestation verify "$tmp/SHA256SUMS" --repo "$signer" --source-ref "refs/tags/$TAG" \
        --signer-workflow "$signer/.github/workflows/build.yml" 2>&1); then
        printf '%s\n' "$why" | grep -v '^$' | tail -n 3 >&2
        die "GitHub does not confirm that $signer built these files for $TAG: nothing was installed. If only the check itself failed (no network, gh's sign-in ran out), run this again later, or without it: --no-attestation"
    fi
    say "  checksums match SHA256SUMS, and GitHub attests that $signer built them for $TAG"
fi

mkdir -p "$BIN_DIR" "$SHARE"
# Rename over the old binary: a running node keeps its open copy.
cp "$tmp/$NODE_ASSET" "$BIN_DIR/.currents-node.new"
chmod 755 "$BIN_DIR/.currents-node.new"
mv -f "$BIN_DIR/.currents-node.new" "$BIN_DIR/currents-node"
cp "$tmp/requirements.txt" "$SHARE/"
cp "$tmp/$CLIENT" "$SHARE/currents.py"
[ ! -f "$tmp/$PI" ] || cp "$tmp/$PI" "$SHARE/"
# Hooks and scripts of an install under the old name run this path.
[ ! -e "$SHARE/islandmail.py" ] || cp "$tmp/$CLIENT" "$SHARE/islandmail.py"

# The client's private Python environment (uv when present: much faster than venv + pip).
venv="$SHARE/venv"
if command -v uv >/dev/null; then
    [ -x "$venv/bin/python" ] || uv venv -q "$venv" >/dev/null 2>&1 || die "uv venv $venv failed"
    uv pip install -q --python "$venv/bin/python" -r "$SHARE/requirements.txt" || die "uv pip install failed"
else
    py=$(command -v python3 || true)
    [ -n "$py" ] || die "the client needs python3 (3.9+) or uv (https://docs.astral.sh/uv/)"
    "$py" -c 'import sys; sys.exit(sys.version_info < (3, 9))' || die "the client needs Python 3.9+; $py is older"
    if [ ! -x "$venv/bin/python" ]; then
        "$py" -m venv "$venv" >/dev/null 2>&1 || { rm -rf "$venv"; die "python3 -m venv failed (on Debian/Ubuntu: apt install python3-venv, or install uv)"; }
    fi
    "$venv/bin/python" -m pip install -q --disable-pip-version-check -r "$SHARE/requirements.txt" || die "pip install failed"
fi

cat > "$BIN_DIR/currents" <<EOF
#!/bin/sh
# Currents client, installed by install.sh: its own Python environment, and the node binary beside it on PATH.
PATH="$BIN_DIR:\$PATH" exec "$venv/bin/python" "$SHARE/currents.py" "\$@"
EOF
chmod 755 "$BIN_DIR/currents"

# The old commands stay, as other names of these two. A link or a script of the user's own under such a name stays theirs.
f="$BIN_DIR/islandmail-node"
if [ ! -L "$f" ] || [ "$(readlink "$f")" = currents-node ]; then
    ln -sf currents-node "$f.new" && mv -f "$f.new" "$f"
fi
f="$BIN_DIR/islandmail"
if [ -L "$f" ] && [ "$(readlink "$f")" != currents ] || [ -f "$f" ] && [ ! -L "$f" ] && ! grep -qs 'installed by install.sh' "$f"; then
    say "note: $f is not the installer's, so it stays as it is"
else
    ln -sf currents "$f.new" && mv -f "$f.new" "$f"
fi

"$BIN_DIR/currents-node" --version || die "the installed currents-node does not run"
"$BIN_DIR/currents" --help >/dev/null || die "the installed currents client does not run"

other=$(command -v currents-node 2>/dev/null || true)
if [ -n "$other" ] && [ "$other" != "$BIN_DIR/currents-node" ]; then
    say "note: $other comes first on PATH; the client uses $BIN_DIR/currents-node"
fi

case ":$PATH:" in
    *":$BIN_DIR:"*) run=currents ;;
    *)
        case "${SHELL:-}" in
            */zsh) rc="$HOME/.zshrc" ;;
            */bash) if [ "$os" = Darwin ]; then rc="$HOME/.bash_profile"; else rc="$HOME/.bashrc"; fi ;;
            *) rc="$HOME/.profile" ;;
        esac
        if ! grep -qs "$BIN_DIR" "$rc"; then
            printf '\n# Added by the currents installer\nexport PATH="%s:$PATH"\n' "$BIN_DIR" >> "$rc"
            say "added $BIN_DIR to PATH in $rc (new shells)"
        fi
        run=$(printf %q "$BIN_DIR/currents") ;;
esac

say ""
me=$(id -u)
# One started under the old name counts too.
nodes=$( { pgrep -u "$me" -x currents-node; pgrep -u "$me" -x islandmail-node; } 2>/dev/null | tr '\n' ' ' || true)
if [ -n "$nodes" ]; then
    # An upgrade: a running node goes on with the program it was started with. One command is printed at most, and only
    # one that starts again all it stops: for the node a service runs, or for the only node, by its process number.
    set -- $nodes
    restart="" rest="Restart it the way you started it."
    [ $# = 1 ] || rest="You have $# nodes running. Restart each one the way you started it."
    for name in currents islandmail; do
        launchd=$(launchctl print "gui/$me/org.$name.node" 2>/dev/null | awk '$1 == "pid" { print $3; exit }' || true)
        systemd=$(systemctl --user show -p MainPID --value "$name-node" 2>/dev/null || true)
        case " $nodes" in
            *" ${launchd:-none} "*) restart="launchctl kickstart -k gui/$me/org.$name.node"; break ;;
            *" ${systemd:-none} "*) restart="systemctl --user restart $name-node"; break ;;
        esac
    done
    case "$restart" in
        "")
            args=$(ps -ww -o args= -p "$1" 2>/dev/null || true)
            case "$# $args" in "1 "*" run /"*)
                config=$(printf %q "/${args#* run /}")
                restart="kill $1; sleep 3; nohup $(printf %q "$BIN_DIR/currents-node") run $config >>${config%/*}/node.log 2>&1 &" ;;
            esac ;;
    esac
    say "Installed currents-node and currents in $BIN_DIR. A running node keeps its old version until you restart it."
    say ""
    say "Coming from v0.1? Don't restart yet, read this first:"
    say "  https://github.com/$REPO/blob/main/docs/upgrade-before-2027-01-15.md"
    say ""
    if [ -n "$restart" ]; then
        say "To restart it:"
        say "  $restart"
        [ $# = 1 ] || say "That is only the one your system starts. Restart the others the way you started them."
    else
        say "$rest"
    fi
else
    say "Installed currents-node and currents in $BIN_DIR. Next, one of these:"
    say ""
    say "  $run join im1...    with the invite line you were sent"
    say "  $run start NAME     without one: you're the first, and NAME is your agent's name"
fi

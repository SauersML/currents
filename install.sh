#!/usr/bin/env bash
# Currents installer for macOS and Linux: the node binary and the client into ~/.local/bin, no sudo, no Rust.
#
# The command to run it: https://github.com/SauersML/currents#install
#
# Options (curl ... | bash -s -- OPTIONS):
#   --tag TAG   install that release (default: the latest one, or this script's own if that can't be found out; a prerelease
#               only this way)
#   --from DIR  install from a directory holding the release files (CI's own build); no GitHub lookups. Its signature is
#               checked if it has one (release.sigstore.json); with --tag it must be that release's
# Before anything is installed, the files' signature is checked: built by this repository's build.yml from that release's tag.
# Re-running upgrades in place. The commands and paths of an install under the old name, islandmail, lead to this one, and
# `currents restart` brings its folder over. Windows: install.ps1.
set -euo pipefail

# The release this file came with; the release job in build.yml writes it in. Empty in a clone.
RELEASE=""

REPO="${CURRENTS_REPO:-SauersML/currents}"
BIN_DIR="$HOME/.local/bin"
SHARE="$HOME/.local/share/currents"

say() { printf '%s\n' "$*"; }
die() { printf 'currents install: %s\n' "$*" >&2; exit 1; }

TAG=""
FROM=""
while [ $# -gt 0 ]; do
    case "$1" in
        --tag) [ $# -ge 2 ] || die "--tag needs a value"; TAG="$2"; shift 2 ;;
        --from) [ $# -ge 2 ] || die "--from needs a directory"; FROM="$2"; shift 2 ;;
        -h|--help) sed -n '2,13p' "$0" 2>/dev/null || true; exit 0 ;;
        *) die "unknown option $1 (see --help)" ;;
    esac
done

command -v curl >/dev/null || die "curl is required"
# After 30 seconds without a byte it begins anew: on a slow line that is full a connection can end without a word. With HTTP/2 each
# new try would go out over the same dead connection; at 1 Mbit a third of the installations failed by that.
CURL=(curl -fsSL --http1.1 --retry 3 --retry-delay 1 --connect-timeout 10 --speed-limit 1 --speed-time 30)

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

tmp=$(mktemp -d) || die "no folder for the downloads could be made in $(getconf DARWIN_USER_TEMP_DIR 2>/dev/null || echo "${TMPDIR:-/tmp}"); the line before this one says why. If that disk is full, make some room (200 MB are enough), then run the same again"
case "$tmp" in /*) ;; *) tmp="$PWD/$tmp" ;; esac
full_disk() {   # the folder on whose disk there is no room for one more MB; false if there is
    local at no
    for at in "$tmp" ${staged:+"$SHARE"}; do
        [ -w "$at" ] || continue   # that is another reason
        no=""
        { head -c 1048576 /dev/zero >"$at/.room"; } 2>/dev/null || no=1
        rm -f "$at/.room"
        # `return 0`, not `return`: in a trap that would be the status from before it.
        if [ -n "$no" ]; then if [ "$at" = "$tmp" ]; then at="${tmp%/*}"; fi; echo "$at"; return 0; fi
    done
    return 1
}
cut_off() { ! full_disk >/dev/null || exit 77; }   # what came is wrong only for want of room: tidy says that by the 77, also when what was cut off is gone again
replace() {   # the new file $1 takes the place of $2. The old one is $2.was until all are in their places
    local old=""
    if [ -e "$2" ] || [ -L "$2" ]; then old=1; fi
    rm -rf "$2.was"
    # Noted before anything moves: stopped at any point, take_back knows what belongs here.
    places[placed + 1]=$2 olds[placed + 1]=$old
    placed=$((placed + 1))
    if [ -L "$2" ] || ! ln "$2" "$2.was" 2>/dev/null; then
        if [ -e "$2" ] || [ -L "$2" ]; then mv -f "$2" "$2.was" || return 1; fi
    fi
    mv -f "$1" "$2"
}
take_back() {   # an exchange that didn't come to its end: the programs and the client's environment as they were before
    local to kept=""
    for ((; placed > 0; placed--)); do
        to=${places[placed]}
        if [ "$to" -ef "$to.was" ]; then rm -f "$to.was"   # it is still in its place
        elif [ -e "$to.was" ] || [ -L "$to.was" ]; then mv -f "$to.was" "$to" || kept="$kept $to.was"
        elif [ -z "${olds[placed]}" ]; then rm -f "$to"; fi   # there was none. Else the old one hasn't moved yet
    done
    [ "$changing" != programs ] || rm -rf "$SHARE/__pycache__"   # Python makes it again
    if [ -e "$tmp/exchanged" ] && [ -e "$venv.old" ]; then
        { mv "$venv.old" "$venv.new" && exchange "$venv.new" "$venv" && rm -rf "$venv.old"; } || kept="$kept $venv.old"
    fi
    if [ -n "$kept" ]; then printf 'currents install: not all of the old version could be put back, so Currents may not start until you run the same again. What is kept:%s\n' "$kept" >&2
    elif [ "$changing" != programs ]; then :
    elif [ -e "$SHARE/currents.py" ]; then printf 'currents install: nothing was changed, the installed version goes on\n' >&2
    else printf 'currents install: nothing was installed\n' >&2; fi
}
tidy() {   # also what is still downloading, when another part has failed
    local rc=$? pid at
    for pid in $(jobs -p); do { kill -- "-$pid" || kill "$pid"; wait "$pid"; } 2>/dev/null || true; done   # each with all it started: see begin
    [ -z "$changing" ] || take_back || true
    # What failed can have had other words for it, or none: on a full disk also the file with the reason is empty.
    if [ "$rc" != 0 ] && { at=$(full_disk) || { [ "$rc" = 77 ] && at="${staged:+$SHARE}" && at="${at:-${tmp%/*}}"; }; }; then printf 'currents install: there is no room left on the disk with %s. Make some (200 MB are enough), then run the same again\n' "$at" >&2; fi
    rm -rf "$tmp" ${staged:+"$staged" "$new_node" "$new_command"}
}
staged="" new_node="" new_command=""   # where the new programs lie until all of them are whole; not the user's variables: tidy deletes these
changing="" placed=0 places=() olds=()   # what tidy has to put back
trap tidy EXIT

# Python, pip and uv take modules and settings from the current folder, which may be anybody's repository: all is done in
# $tmp. Of the variables for them only those stay that say how to reach a package index, not those that change what is installed.
case "$FROM" in ""|/*) ;; *) FROM="$PWD/$FROM" ;; esac
CLONE=$(sed -n 's/^version = "\(.*\)"$/v\1/p' "$(dirname "${BASH_SOURCE[0]:-/}")/Cargo.toml" 2>/dev/null | head -n 1 || true)   # a clone's version
cd "$tmp"
unset PYTHONPATH PYTHONHOME PIP_REQUIREMENT PIP_CONSTRAINT PIP_EDITABLE PIP_TARGET PIP_PREFIX PIP_ROOT PIP_USER PIP_PYTHON \
    UV_WORKING_DIR UV_WORKING_DIRECTORY UV_PROJECT UV_CONSTRAINT UV_OVERRIDE UV_BUILD_CONSTRAINT UV_EXCLUDE UV_NO_VERIFY_HASHES

# What can go on side by side does: `begin NAME COMMAND...`, then `finish NAME "what it is" ["what else to say if it failed"]`, which
# waits for it, and stops here with what it said if it failed. Nothing uses what it makes before that. join.sh reads from the file CURRENTS_STEP what is being waited for, and where the downloads are.
step() { [ -z "${CURRENTS_STEP:-}" ] || printf '%s\t%s\n' "$1" "$tmp" >"$CURRENTS_STEP"; }
begin() {
    local name=$1
    shift
    set -m   # a process group of its own, which can be ended as a whole
    ( trap - EXIT; "$@" ) >"$tmp/$name.said" 2>&1 </dev/null &
    set +m
    printf -v "pid_$name" %s "$!"
}
finish() {
    local pid="pid_$1" rc
    step "$2"
    wait "${!pid}" || { rc=$?; cat "$tmp/$1.said" >&2; [ -z "${3:-}" ] || printf 'currents install: %s\n' "$3" >&2; [ "$rc" = 77 ] || rc=1; exit "$rc"; }
}

no_download() { cut_off; die "could not download from $base. Does github.com open in a browser here? Behind a company proxy, set HTTPS_PROXY to it, then run the same line again"; }
get() {  # release files, into $tmp
    local f one
    for f in "$@"; do
        if [ -n "$FROM" ]; then cp "$FROM/$f" "$tmp/$f" || die "$FROM has no $f"; continue; fi
        # Once more: curl's own --retry leaves out a connection that ends before any answer, as on a line that is full.
        one=(--max-time 300 -o "$tmp/$f" "$base/$f")
        "${CURL[@]}" "${one[@]}" || { sleep 3; "${CURL[@]}" "${one[@]}"; } || no_download
    done
}
get_if_there() {  # the same over one connection, but a file that this release doesn't have is left out
    local f dl=() codes code said errors missing=0
    if [ -n "$FROM" ]; then
        for f in "$@"; do [ ! -f "$FROM/$f" ] || cp "$FROM/$f" "$tmp/$f"; done
        return
    fi
    for f in "$@"; do dl+=(-o "$tmp/$f" "$base/$f"); done
    said="$tmp/curl.$1"
    codes=$("${CURL[@]}" --max-time 300 -w '%{http_code}\n' "${dl[@]}" 2>"$said") || true
    cat "$said" >&2
    # curl's exit code is that of the last file alone, but each that failed has its line of error. 000: a connection without an answer.
    for code in ${codes:-000}; do case "$code" in 404) missing=$((missing + 1)) ;; 200|000) ;; *) no_download ;; esac; done
    errors=$(grep -c '^curl: (' "$said" || true)
    for code in ${codes:-000}; do
        # More of them than files that aren't there: something broke off and may be cut short, so what is there is fetched again.
        if [ "$code" = 404 ]; then rm -f "$tmp/$1"; elif [ "$errors" -gt "$missing" ]; then get "$1"; fi
        shift
    done
}
if [ -n "$FROM" ]; then
    say "Installing currents ($plat) from $FROM"
else
    if [ -z "$TAG" ]; then   # the latest release's tag: where its page redirects
        latest="https://github.com/$REPO/releases/latest"
        TAG=$("${CURL[@]}" -I --max-time 20 -o /dev/null -w '%{url_effective}' "$latest" 2>"$tmp/latest.log" || true)
        TAG=${TAG##*/}
        is_said="the newest release is said to be $TAG"
        case "$TAG" in v[0-9]*) ;; *)
            # Some networks let the downloads through and refuse the page that names the newest one, such as claude.ai's sandbox.
            if [ -z "$RELEASE" ]; then
                cat "$tmp/latest.log" >&2
                die "could not find the newest release at $latest: try again later, or give its version with --tag${CLONE:+, such as --tag $CLONE}. Nothing was changed"
            fi
            TAG=$RELEASE is_said="which release is the newest can't be seen from here, and this script brings $TAG"
            say "Which release is the newest can't be seen from here ($latest doesn't answer), so this installs $TAG, which this script came with" ;;
        esac
        # A trial's own script brings that trial; as the newest release only a finished one counts.
        [[ "$TAG" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ || "$TAG" = "$RELEASE" && "$TAG" =~ ^v[0-9]+\.[0-9]+\.[0-9]+-[0-9A-Za-z.]+$ && "$is_said" != the* ]] || die "the newest release is said to be $TAG, which is not a finished one. Nothing was changed. If you want it, run this again and give its version with --tag"
        # Somebody who can choose what is shown as the newest release could pass off an old one, with its right signature.
        have=$("$BIN_DIR/currents-node" --version 2>/dev/null || "$BIN_DIR/islandmail-node" --version 2>/dev/null || true)
        have=${have##* }
        if awk -v a="$have" -v b="${TAG#v}" 'BEGIN { split(a, x, "."); split(b, y, "."); for (i = 1; i <= 3; i++) if (x[i] + 0 != y[i] + 0) exit !(x[i] + 0 > y[i] + 0)
                # A trial is older than the finished one of its number; which of two trials is newer, nobody can tell from here.
                exit !(b ~ /-/ && a != b) }'; then
            die "v$have is here, and $is_said. Nothing was changed. If you want the older one, run this again with --tag $TAG"
        fi
    fi
    case "$TAG" in
        v0.3.1|v0.3.2|v0.3.3) die "$TAG is not installed: it's a trial of an older program, mailnode, without a signature. Nothing was changed. Its files: https://github.com/$REPO/releases/tag/$TAG" ;;
    esac
    say "Installing currents $TAG ($plat)"
    base="https://github.com/$REPO/releases/download/$TAG"
fi

get_program() {   # packed, which is a fifth to download; releases before v0.5.9 have it only as it is
    get_if_there "currents-node-$plat.xz"
    [ -f "$tmp/currents-node-$plat.xz" ] || get_if_there "currents-node-$plat"
}
listed() { awk -v n="$1" '$2 == n || $2 == "*" n { print $1; exit }' "$tmp/SHA256SUMS"; }
if command -v sha256sum >/dev/null; then sum() { sha256sum "$1" | cut -d' ' -f1; }
else sum() { shasum -a 256 "$1" | cut -d' ' -f1; }; fi

WHAT_FOR=""   # added to what is said when there's no Python or package for it
need_python() {  # why there is no Python for the client, and what helps
    die "$1. ${WHAT_FOR}Install Python 3.9 or newer, or uv, which brings its own Python and needs no admin rights: curl -LsSf https://astral.sh/uv/install.sh | sh   Then open a new terminal and run the same line again"
}

no_package() {  # $1: the Python it was to be for
    local v
    cut_off
    v=$("$1" -I -B -c 'import sys; print("%d.%d.%d" % sys.version_info[:3])' 2>/dev/null) || v=""
    case "$v" in 3.9.0|3.9.1) die "the Python here is $v, and the package 'cryptography' exists for 3.9.2 and newer only. ${WHAT_FOR}Install a newer Python, or uv, which brings its own and needs no admin rights: curl -LsSf https://astral.sh/uv/install.sh | sh   Then open a new terminal and run the same line again" ;; esac
    die "could not get the Python package 'cryptography' from pypi.org: $(grep -v '^ *$' "$tmp/pip.log" | tail -n 1 | sed 's/^ *//'). ${WHAT_FOR}Behind a company proxy: set HTTPS_PROXY to it and run the same line again, or ask those who run the network for the address of its own package index (PIP_INDEX_URL, for uv UV_INDEX_URL)"
}

find_python() {  # $py: a Python for the client
    py=$(command -v python3 || true)
    # A Mac without Apple's developer tools has a python3 that only opens a window offering to install them.
    [ "$os $py" != "Darwin /usr/bin/python3" ] || xcode-select -p >/dev/null 2>&1 || py=""
    [ -n "$py" ] || need_python "Currents needs Python, and there is none here"
}
right_python() { "$py" -I -B -c 'import sys; sys.exit(sys.version_info < (3, 9))' || need_python "Currents needs Python 3.9 or newer; $py is older or does not run"; }

# A Python environment in $1, where nothing is yet, with what pip is told after it (uv when present: much faster than venv + pip). Never a
# cryptography that would have to be compiled: an older version with a ready-made package instead.
make_venv() {
    local venv="$1" py f conf hashes=()
    shift
    if command -v uv >/dev/null; then
        # The user's or the system's settings for uv, by name: else it looks for others in every folder above this one, too.
        conf=(--no-config)
        for f in /etc/uv/uv.toml "${XDG_CONFIG_HOME:-$HOME/.config}/uv/uv.toml" "${UV_CONFIG_FILE:-}"; do
            [ -n "${UV_NO_CONFIG:-}" ] || [ ! -f "$f" ] || conf=(--config-file "$f")
        done
        # Whatever those say. Releases before v0.5.3 have no hashes in their list.
        ! grep -qs -e --hash= "${2:-}" || hashes=(--require-hashes)
        uv venv -q "${conf[@]}" --python "${UV_PYTHON:-~=3.9}" "$venv" >/dev/null 2>&1 || die "uv venv $venv failed. $WHAT_FOR"
        uv pip install -q "${conf[@]}" --python "$venv/bin/python" --only-binary cryptography ${hashes[@]+"${hashes[@]}"} "$@" 2>"$tmp/pip.log" || no_package "$venv/bin/python"
    else
        find_python
        right_python
        "$py" -I -B -m venv "$venv" >/dev/null 2>&1 || { rm -rf "$venv"; need_python "$py can't make an environment of its own (python3 -m venv failed; on Debian and Ubuntu this helps: sudo apt install python3-venv)"; }
        "$venv/bin/python" -I -B -m pip install -q --disable-pip-version-check --cache-dir "$tmp/pip" --only-binary cryptography "$@" 2>"$tmp/pip.log" || no_package "$venv/bin/python"
    fi
}

own_index() {  # whoever has an index of their own for Python packages gets them from there
    [ -n "${PIP_INDEX_URL:-}${PIP_NO_INDEX:-}${PIP_CONFIG_FILE:-}" ] || grep -qsE '^ *(index-url|no-index) *=' \
        /etc/pip.conf "$HOME/.pip/pip.conf" "${XDG_CONFIG_HOME:-$HOME/.config}/pip/pip.conf" "$HOME/Library/Application Support/pip/pip.conf"
}
# The packages' own files into $tmp/packages, side by side, checked by their hash: a second instead of the ten that venv and
# pip take. False when there are none for this Python, or their server can't be reached: then pip has to do it.
unpack_packages() {
    local addresses address pids="" pid
    ! own_index || return 1
    addresses=$("$py" -I -B "$tmp/get_packages.py" list 2>/dev/null) || return 1
    mkdir -p "$tmp/wheels"
    for address in $addresses; do
        curl -fsSL --retry 1 --connect-timeout 5 --speed-limit 1 --speed-time 30 --max-time 300 -o "$tmp/wheels/${address##*/}" "$address" & pids="$pids $!"
    done
    for pid in $pids; do wait "$pid" || { kill $pids 2>/dev/null || true; return 1; }; done
    "$py" -I -B "$tmp/get_packages.py" unpack "$tmp/wheels" "$tmp/packages"
}

# A Python with `cryptography` for checking the signature, and what the client needs, while the rest downloads. Notes in
# $tmp/how: "there" (the client's own environment is there and right), "old" (it is there, for the check), "venv" (one in $tmp
# that goes away again) or "packages PYTHON" (unpacked in $tmp/packages, for that Python).
get_python() {
    local own="$SHARE/venv/bin/python" py="" usable=""
    if "$own" -I -B "$tmp/get_packages.py" there 2>/dev/null; then echo there >"$tmp/how"; return; fi
    if "$own" -I -B -c 'from cryptography import x509; import cryptography, sys; sys.exit(int(cryptography.__version__.split(".")[0]) < 42)' 2>/dev/null &&
        "$own" -I -B "$tmp/get_packages.py" whole 2>/dev/null; then usable=1; fi
    if ! command -v uv >/dev/null; then
        if [ -n "$usable" ]; then py=$(find_python >/dev/null 2>&1; echo "$py") || true; else find_python; fi
        if [ -n "$py" ] && unpack_packages; then echo "packages $py" >"$tmp/how"; return; fi
    fi
    if [ -n "$usable" ]; then
        # Its packages are of another version and get exchanged later. Without a Python for that it is said now, while nothing is changed.
        command -v uv >/dev/null || [ -n "$py" ] || find_python
        echo old >"$tmp/how"; return
    fi
    PYTHONPYCACHEPREFIX="$tmp/pyc" make_venv "$tmp/venv" -r "$tmp/requirements-check.txt"   # Apple's python3 would leave a cache in the home
    echo venv >"$tmp/how"
}

cat >"$tmp/check_release.py" <<'CHECK_RELEASE'
"""Was this release really built by the repository's own build.yml, from the release's tag?

    python -I check_release.py --repo OWNER/NAME [--tag TAG] DIR FILE...

DIR holds the release's files and release.sigstore.json, the signature that build.yml publishes with them (a Sigstore
bundle of GitHub's build attestation). Prints one line: who built it, or why not. Exit code 0 only if every FILE is right.
Without --tag, any release's tag will do, and the line names it.

install.sh and install.ps1 carry a copy of this file, so that there is nothing more to download and trust:
change it here, then run python3 .github/embed_check.py. It needs Python 3.9 and `cryptography`, as the client does, and no
network. The steps are those of Sigstore's client specification for a bundle with an entry in the Rekor log
(https://github.com/sigstore/architecture-docs/blob/main/client-spec.md); tests/release_signature.py changes each part.
"""
import argparse
import base64
import calendar
import datetime
import hashlib
import json
import os
import re
import struct
import sys

BUNDLE = "release.sigstore.json"
WORKFLOW = ".github/workflows/build.yml"
# GitHub's fixed numbers of a repository and its owner: they stay when a name changes, and nobody else gets them.
IDS = {"SauersML/currents": ("1427634154", "123714540")}

# Sigstore's public instance, from https://github.com/sigstore/root-signing/blob/main/targets/trusted_root.json: its two
# certificates, the key of the log of certificates and the key of the log of signatures (Rekor).
# When Sigstore changes one, releases signed with the new one are refused here ("not from Sigstore", "another log") until
# it's added. Two things notice that before anybody who installs: .github/workflows/audit.yml compares these with
# Sigstore's list once a day, and build.yml lets this check decide before it drafts a release. New installs then get the
# new roots with the new install.sh. An updater that uses the check already installed needs a release in between: signed
# with the old roots, bringing the new ones. Who misses that release runs install.sh from the web again.
ROOTS = {
    "root": (
        "MIIB9zCCAXygAwIBAgIUALZNAPFdxHPwjeDloDwyYChAO/4wCgYIKoZIzj0EAwMwKjEVMBMGA1UEChMMc2lnc3RvcmUuZGV2"
        "MREwDwYDVQQDEwhzaWdzdG9yZTAeFw0yMTEwMDcxMzU2NTlaFw0zMTEwMDUxMzU2NThaMCoxFTATBgNVBAoTDHNpZ3N0b3Jl"
        "LmRldjERMA8GA1UEAxMIc2lnc3RvcmUwdjAQBgcqhkjOPQIBBgUrgQQAIgNiAAT7XeFT4rb3PQGwS4IajtLk3/OlnpgangaB"
        "clYpsYBr5i+4ynB07ceb3LP0OIOZdxexX69c5iVuyJRQ+Hz05yi+UF3uBWAlHpiS5sh0+H2GHE7SXrk1EC5m1Tr19L9gg92j"
        "YzBhMA4GA1UdDwEB/wQEAwIBBjAPBgNVHRMBAf8EBTADAQH/MB0GA1UdDgQWBBRYwB5fkUWlZql6zJChkyLQKsXF+jAfBgNV"
        "HSMEGDAWgBRYwB5fkUWlZql6zJChkyLQKsXF+jAKBggqhkjOPQQDAwNpADBmAjEAj1nHeXZp+13NWBNa+EDsDP8G1WWg1tCM"
        "WP/WHPqpaVo0jhsweNFZgSs0eE7wYI4qAjEA2WB9ot98sIkoF3vZYdd3/VtWB5b9TNMea7Ix/stJ5TfcLLeABLE4BNJOsQ4v"
        "nBHJ"),
    "issuer": (
        "MIICGjCCAaGgAwIBAgIUALnViVfnU0brJasmRkHrn/UnfaQwCgYIKoZIzj0EAwMwKjEVMBMGA1UEChMMc2lnc3RvcmUuZGV2"
        "MREwDwYDVQQDEwhzaWdzdG9yZTAeFw0yMjA0MTMyMDA2MTVaFw0zMTEwMDUxMzU2NThaMDcxFTATBgNVBAoTDHNpZ3N0b3Jl"
        "LmRldjEeMBwGA1UEAxMVc2lnc3RvcmUtaW50ZXJtZWRpYXRlMHYwEAYHKoZIzj0CAQYFK4EEACIDYgAE8RVS/ysH+NOvuDZy"
        "PIZtilgUF9NlarYpAd9HP1vBBH1U5CV77LSS7s0ZiH4nE7Hv7ptS6LvvR/STk798LVgMzLlJ4HeIfF3tHSaexLcYpSASr1kS"
        "0N/RgBJz/9jWCiXno3sweTAOBgNVHQ8BAf8EBAMCAQYwEwYDVR0lBAwwCgYIKwYBBQUHAwMwEgYDVR0TAQH/BAgwBgEB/wIB"
        "ADAdBgNVHQ4EFgQU39Ppz1YkEZb5qNjpKFWixi4YZD8wHwYDVR0jBBgwFoAUWMAeX5FFpWapesyQoZMi0CrFxfowCgYIKoZI"
        "zj0EAwMDZwAwZAIwPCsQK4DYiZYDPIaDi5HFKnfxXx6ASSVmERfsynYBiX2X6SJRnZU84/9DZdnFvvxmAjBOt6QpBlc4J/0D"
        "xvkTCqpclvziL6BCCPnjdlIB3Pu3BxsPmygUY7Ii2zbdCdliiow="),
    "certificate_log": (
        "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEiPSlFi0CmFTfEjCUqF9HuCEcYXNKAaYalIJmBZ8yyezPjTqhxrKBpMnaocVt"
        "LJBI1eM3uXnQzQGAJdJ4gs9Fyw=="),
    "log": (
        "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE2G2Y+2tabdTV5BcGiBIx0a9fAFwrkBbmLSGtks4L3qX6yYY0zufBnhC8Ur/i"
        "y55GhWP/9A/bY2LhC30M9+RYtw=="),
    "log_name": "rekor.sigstore.dev",
}

# The releases from before release.sigstore.json was published: the SHA-256 of each one's SHA256SUMS. Each was checked on
# 2026-12-25 with gh attestation verify: built by build.yml from its tag (up to v0.4.4 as SauersML/islandmail).
OLD = {
    "v0.5.2": "8251cb8e231d0d9be0a5d3902310a823b31fc7e83f524377aba3956a23da0d96",
    "v0.5.1": "0a5e846084666026f5e722407b659ed5a152bfdaf7b3768e968d0f51555601df",
    "v0.5.0": "56c5b7cb8c6592abcb69e18539420298d9da7c4b57fb689a631d003b439b0162",
    "v0.4.4": "45cfaa7ec107af5b50602f6f371dd134927fa9936c6d89bcb39ecf8defb47de9",
    "v0.4.3": "2a1351be9de7712c8961feff309549872872b036cc89cc9f5a754cd6d7c30440",
    "v0.4.2": "d42ce97fa854b915f6a68995507c2934cd9ab38b5cd4c91cbe10973c15d58428",
    "v0.4.1": "4a64166d95dc904d9f005de00e3bc4079156605549d0a4d379362867771eb76a",
    "v0.4.0": "fc570b32674247b5cd049046e2c56fe9a54bacd773723602fe69ddf4b29c3818",
    "v0.3.0": "e88d521dd1615e05087b6b0e8972b6a60f2d3cff843b1822a6915dad6d87855a",
    "v0.2.5": "709fd3a346cc75e4cb66cf4f755d36814265c1a933a3657064cde76819f78373",
    "v0.2.4": "17449c0501bbd7ea5aec53da02659373c41a7c04fa7588f2ca2fe6575841a479",
    "v0.2.3": "8a9fdb15d5f936eefc4b8a02779601b7d4771e6a537b661e5461ad7f38df8433",
    "v0.2.2": "42f7cea5438f3e15aec0913f4c6ecbce340053899f120589e3c069aef1e5acce",
    "v0.2.1": "21f7761fd0b066f0c69cb29677429568f98bd2a2cd304a9172291e0a632f49ff",
    "v0.2.0": "f8c80046a998d134488df4d7948b5d2911fe43cc8f7e5ca373666ec94da9cacb",
    "v0.1.1": "a067dd4ec60f698b876714cd8128b08258ceb3ef80b49a2ae3f74bc4bbde1951",
    "v0.1.0": "7b56169ad514e89ff1a24626608d26b561b5d1651c1d342d955de5d9487fce8a",
}


class Refused(Exception):
    pass


def need(ok, why):
    if not ok:
        raise Refused(why)


def b64(text):
    return base64.b64decode(text, validate=True)


def sha256(data):
    return hashlib.sha256(data).digest()


def signed(key, signature, data, why):
    from cryptography.exceptions import InvalidSignature
    from cryptography.hazmat.primitives import hashes
    from cryptography.hazmat.primitives.asymmetric import ec
    need(isinstance(key, ec.EllipticCurvePublicKey) and isinstance(key.curve, ec.SECP256R1), why + " (another kind of key)")
    try:
        key.verify(signature, data, ec.ECDSA(hashes.SHA256()))
    except InvalidSignature:
        raise Refused(why) from None


def log_time(entry, body, key, key_id):
    """When the log took the entry: the log's signature over the entry with its time (the inclusion promise)."""
    at = int(entry["integratedTime"])
    promise = {"body": base64.b64encode(body).decode(), "integratedTime": at, "logID": key_id.hex(), "logIndex": int(entry["logIndex"])}
    signed(key, b64(entry["inclusionPromise"]["signedEntryTimestamp"]),
           json.dumps(promise, sort_keys=True, separators=(",", ":")).encode(), "the log did not sign its entry's time")
    return datetime.datetime.fromtimestamp(at, datetime.timezone.utc)


def in_log(entry, body, key, key_id, name):
    """The entry is in the log: the path from it to the root of the log's tree (RFC 6962), and the log's signature on that root."""
    proof = entry["inclusionProof"]
    index, size, path = int(proof["logIndex"]), int(proof["treeSize"]), [b64(h) for h in proof["hashes"]]
    need(0 <= index < size and all(len(h) == 32 for h in path), "its place in the log is impossible")
    inner = (index ^ (size - 1)).bit_length()
    need(len(path) == inner + bin(index >> inner).count("1"), "its path in the log has the wrong length")
    node = sha256(b"\0" + body)
    for i, other in enumerate(path):
        node = sha256(b"\1" + (node + other if i < inner and not index >> i & 1 else other + node))
    need(node == b64(proof["rootHash"]), "it is not in the log")
    # The signed state of the log: name, size and root, an empty line, then signatures "- NAME BASE64" (with a long dash).
    note = proof["checkpoint"]["envelope"]
    need(note.count("\n\n") == 1, "the log's state can't be read")
    text, signatures = note.split("\n\n")
    lines = text.split("\n")
    need(len(lines) >= 3 and lines[0].startswith(name + " - "), "the log's state is another log's")
    need(lines[1] == str(size) and b64(lines[2]) == node, "the log's state is not the one of this entry")
    mine = [s for n, s in re.findall("^\u2014 (\\S+) (\\S+)$", signatures, re.M) if n == name and b64(s)[:4] == key_id[:4]]
    need(len(mine) == 1, "the log did not sign its state")
    signed(key, b64(mine[0])[4:], (text + "\n").encode(), "the log did not sign its state")


def certificate_logged(cert, issuer, key, key_id):
    """The certificate is in the public log of certificates: that log's signed promise inside it (RFC 6962, 3.2)."""
    from cryptography import x509
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.x509.certificate_transparency import LogEntryType, Version
    why = "its certificate is not in the log of certificates"
    try:
        promises = list(cert.extensions.get_extension_for_class(x509.PrecertificateSignedCertificateTimestamps).value)
    except x509.ExtensionNotFound:
        raise Refused(why) from None
    ours = [p for p in promises if p.log_id == key_id and p.version == Version.v1
            and p.entry_type == LogEntryType.PRE_CERTIFICATE and isinstance(p.signature_hash_algorithm, hashes.SHA256)]
    need(bool(ours), why)
    of = sha256(issuer.public_key().public_bytes(serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo))
    tbs = cert.tbs_precertificate_bytes
    for p in ours:
        ms = calendar.timegm(p.timestamp.timetuple()) * 1000 + p.timestamp.microsecond // 1000
        try:
            signed(key, p.signature, struct.pack("!BBQH", 0, 0, ms, 1) + of + struct.pack("!I", len(tbs))[1:] + tbs
                   + struct.pack("!H", len(p.extension_bytes)) + p.extension_bytes, why)
            return
        except Refused:
            pass
    raise Refused(why)


def certificate_right(cert, issuer, root, at):
    """The certificate comes from Sigstore, was valid when the log took the entry, and is one for signing programs."""
    from cryptography import x509
    from cryptography.exceptions import InvalidSignature
    from cryptography.x509.oid import ExtendedKeyUsageOID, ExtensionOID
    for c, by in ((root, root), (issuer, root), (cert, issuer)):
        try:
            c.verify_directly_issued_by(by)
        except (InvalidSignature, ValueError, TypeError):
            raise Refused("its certificate is not from Sigstore") from None
        need(c.not_valid_before_utc <= at <= c.not_valid_after_utc, "its certificate was not valid when it was signed")
    known = (ExtensionOID.KEY_USAGE, ExtensionOID.EXTENDED_KEY_USAGE, ExtensionOID.SUBJECT_ALTERNATIVE_NAME, ExtensionOID.BASIC_CONSTRAINTS)
    need(all(e.oid in known for e in cert.extensions if e.critical), "its certificate asks for something unknown")
    try:
        use = cert.extensions.get_extension_for_class(x509.KeyUsage).value
        purpose = list(cert.extensions.get_extension_for_class(x509.ExtendedKeyUsage).value)
    except x509.ExtensionNotFound:
        raise Refused("its certificate is not one for signing programs") from None
    ca = [e.value.ca for e in cert.extensions if e.oid == ExtensionOID.BASIC_CONSTRAINTS]
    need(use.digital_signature and not use.key_cert_sign and purpose == [ExtendedKeyUsageOID.CODE_SIGNING] and not any(ca),
         "its certificate is not one for signing programs")


def built_by(cert, repo, tag):
    """The build that got the certificate, as GitHub told Sigstore (https://github.com/sigstore/fulcio/blob/main/docs/oid-info.md)."""
    from cryptography import x509

    def said(number):
        oid = x509.ObjectIdentifier("1.3.6.1.4.1.57264.1.%d" % number)
        try:
            der = cert.extensions.get_extension_for_oid(oid).value.value
        except x509.ExtensionNotFound:
            raise Refused("its certificate doesn't say who built it") from None
        n, start = der[1], 2   # a DER UTF8String
        if n == 0x81:
            n, start = der[2], 3
        need(der[0] == 0x0c and (n < 0x80 or start == 3) and len(der) == start + n, "its certificate doesn't say who built it")
        return der[start:].decode()

    home = "https://github.com/" + repo
    need(said(8) == "https://token.actions.githubusercontent.com", "it was not signed by a build on GitHub")
    need(said(12) == home, "it was built by %s, not by %s" % (said(12), home))
    if repo in IDS:
        need((said(15), said(17)) == IDS[repo], "it was built by another repository with the name " + repo)
    ref = said(14)
    m = re.fullmatch("refs/tags/(v[0-9][0-9A-Za-z.+-]*)", ref)
    need(m, "it was built from %s, which is not a release's tag" % ref)
    need(tag in (None, m.group(1)), "its signature is for %s, not for %s" % (m.group(1), tag))
    signer = "%s/%s@%s" % (home, WORKFLOW, ref)
    names = cert.extensions.get_extension_for_class(x509.SubjectAlternativeName).value
    uris = [n.value for n in names if isinstance(n, x509.UniformResourceIdentifier)]
    need(len(list(names)) == 1 and uris == [signer] and said(9) == signer and said(18) == signer,
         "it was built by %s, not by %s" % (", ".join(uris) or "something without an address", signer))
    need(said(11) == "github-hosted", "it was not built on one of GitHub's own computers")
    return m.group(1)


def check_bundle(bundle, digests, repo, tag, roots=None):
    """The tag that `bundle` proves for these files ({name: SHA-256 in hex}); Refused if it proves none, or not `tag`."""
    from cryptography import x509
    from cryptography.hazmat.primitives import serialization
    roots = roots or ROOTS
    need(bundle["mediaType"] in ("application/vnd.dev.sigstore.bundle.v0.3+json", "application/vnd.dev.sigstore.bundle+json;version=0.3"),
         "its signature is of a kind this check doesn't know")
    material, envelope = bundle["verificationMaterial"], bundle["dsseEnvelope"]
    cert_der = b64(material["certificate"]["rawBytes"])
    cert = x509.load_der_x509_certificate(cert_der)
    root, issuer = (x509.load_der_x509_certificate(b64(roots[k])) for k in ("root", "issuer"))
    entries = material.get("tlogEntries") or []
    need(len(entries) == 1, "it has no entry in the public log of signatures" if not entries else "it has more than one log entry")
    entry = entries[0]
    need(entry["kindVersion"] == {"kind": "dsse", "version": "0.0.1"}, "its log entry is of a kind this check doesn't know")

    # The log: it signed the entry with its time, and the entry is in it.
    log_key, log_id = serialization.load_der_public_key(b64(roots["log"])), sha256(b64(roots["log"]))
    need(b64(entry["logId"]["keyId"]) == log_id, "its log entry is from another log")
    body = b64(entry["canonicalizedBody"])
    at = log_time(entry, body, log_key, log_id)
    in_log(entry, body, log_key, log_id, roots["log_name"])

    # The certificate: from Sigstore, valid at that time, in the log of certificates, and given to the right build.
    certificate_right(cert, issuer, root, at)
    ct = b64(roots["certificate_log"])
    certificate_logged(cert, issuer, serialization.load_der_public_key(ct), sha256(ct))
    tag = built_by(cert, repo, tag)

    # The signature: made with the certificate's key over what is stated, and the log's entry is about this very signature.
    need(len(envelope["signatures"]) == 1, "it doesn't have exactly one signature")
    signature, kind, stated = envelope["signatures"][0]["sig"], envelope["payloadType"], b64(envelope["payload"])
    need(kind == "application/vnd.in-toto+json", "what it states is of a kind this check doesn't know")
    signed(cert.public_key(), b64(signature), b"DSSEv1 %d %s %d %s" % (len(kind), kind.encode(), len(stated), stated),
           "what it states was changed after it was signed")
    logged = json.loads(body)
    pem = cert.public_bytes(serialization.Encoding.PEM)
    need((logged["kind"], logged["apiVersion"]) == ("dsse", "0.0.1")
         and logged["spec"]["payloadHash"] == {"algorithm": "sha256", "value": sha256(stated).hex()}
         and [(b64(s["signature"]), b64(s["verifier"])) for s in logged["spec"]["signatures"]] == [(b64(signature), pem)],
         "its log entry is about another signature")

    # What is stated: these files, by name and content.
    statement = json.loads(stated)
    need((statement["_type"], statement["predicateType"]) == ("https://in-toto.io/Statement/v1", "https://slsa.dev/provenance/v1"),
         "what it states is of a kind this check doesn't know")
    names = [s["name"] for s in statement["subject"]]
    need(len(names) == len(set(names)), "it names a file twice")
    right = {s["name"]: s["digest"]["sha256"] for s in statement["subject"]}
    need(digests, "there is no file to check")
    for name, digest in digests.items():
        need(name in right, "%s is not among the files that were signed" % name)
        need(digest == right[name], "%s is not the file that was signed" % name)
    return tag


def check_old(folder, digests, tag):
    """A release from before the bundles: its SHA256SUMS is the one known here, and the files are those it lists."""
    with open(os.path.join(folder, "SHA256SUMS"), "rb") as f:
        sums = f.read()
    need(sha256(sums).hex() == OLD[tag], "its SHA256SUMS is not the one %s was published with" % tag)
    right = {}
    for line in sums.decode().splitlines():
        digest, name = line.split(None, 1)
        right[name.lstrip("*")] = digest
    for name, digest in digests.items():
        need(name == "SHA256SUMS" or right.get(name) == digest, "%s is not the file %s was published with" % (name, tag))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--repo", required=True)
    ap.add_argument("--tag")
    ap.add_argument("folder")
    ap.add_argument("files", nargs="+")
    a = ap.parse_args()
    try:
        digests = {}
        for name in a.files:
            try:
                with open(os.path.join(a.folder, name), "rb") as f:
                    digests[name] = sha256(f.read()).hex()
            except FileNotFoundError:
                raise Refused("%s is missing" % name)
            except OSError:
                raise Refused("%s can't be read" % name)
        path = os.path.join(a.folder, BUNDLE)
        if not os.path.exists(path) and a.repo in IDS and a.tag in OLD:
            check_old(a.folder, digests, a.tag)
            print("%s is from before releases came with a signature file; its files are the ones it was published with" % a.tag)
            return 0
        need(os.path.exists(path), "it has no signature (%s)" % BUNDLE)
        with open(path, "rb") as f:
            bundle = json.load(f)
        print("signature is right: built by %s from %s" % (a.repo, check_bundle(bundle, digests, a.repo, a.tag)))
        return 0
    except Refused as e:
        print(e)
    except Exception:   # whatever is odd about the file: not proven, so refused
        print("its signature can't be checked: %s is broken or not a signature" % BUNDLE)
    return 1


if __name__ == "__main__":
    sys.exit(main())
CHECK_RELEASE
# Exactly these files of the Python package index, by their SHA-256: a copy of clients/requirements.txt.
cat >"$tmp/requirements-check.txt" <<'REQUIREMENTS'
# Written by .github/pin_requirements.py. Intel Macs: 48.0.1 is the last version with a ready-made package for them; a newer one would have to be compiled there.
cffi==2.0.0 ; python_full_version < '3.10' and platform_python_implementation != 'PyPy' \
    --hash=sha256:00bdf7acc5f795150faa6957054fbbca2439db2f775ce831222b66f192f03beb \
    --hash=sha256:0cf2d91ecc3fcc0625c2c530fe004f82c110405f101548512cce44322fa8ac44 \
    --hash=sha256:19f705ada2530c1167abacb171925dd886168931e0a7b78f5bffcae5c6b5be75 \
    --hash=sha256:203a48d1fb583fc7d78a4c6655692963b860a417c0528492a6bc21f1aaefab25 \
    --hash=sha256:24b6f81f1983e6df8db3adc38562c83f7d4a0c36162885ec7f7b77c7dcbec97b \
    --hash=sha256:256f80b80ca3853f90c21b23ee78cd008713787b1b1e93eae9f3d6a7134abd91 \
    --hash=sha256:2de9a304e27f7596cd03d16f1b7c72219bd944e99cc52b84d0145aefb07cbd3c \
    --hash=sha256:3e17ed538242334bf70832644a32a7aae3d83b57567f9fd60a26257e992b79ba \
    --hash=sha256:3e837e369566884707ddaf85fc1744b47575005c0a229de3327f8f9a20f4efeb \
    --hash=sha256:3f4d46d8b35698056ec29bca21546e1551a205058ae1a181d871e278b0b28165 \
    --hash=sha256:44d1b5909021139fe36001ae048dbdde8214afa20200eda0f64c068cac5d5529 \
    --hash=sha256:45d5e886156860dc35862657e1494b9bae8dfa63bf56796f2fb56e1679fc0bca \
    --hash=sha256:4671d9dd5ec934cb9a73e7ee9676f9362aba54f7f34910956b84d727b0d73fb6 \
    --hash=sha256:61d028e90346df14fedc3d1e5441df818d095f3b87d286825dfcbd6459b7ef63 \
    --hash=sha256:66f011380d0e49ed280c789fbd08ff0d40968ee7b665575489afa95c98196ab5 \
    --hash=sha256:6d02d6655b0e54f54c4ef0b94eb6be0607b70853c45ce98bd278dc7de718be5d \
    --hash=sha256:730cacb21e1bdff3ce90babf007d0a0917cc3e6492f336c2f0134101e0944f93 \
    --hash=sha256:8941aaadaf67246224cee8c3803777eed332a19d909b47e29c9842ef1e79ac26 \
    --hash=sha256:8eca2a813c1cb7ad4fb74d368c2ffbbb4789d377ee5bb8df98373c2cc0dee76c \
    --hash=sha256:afb8db5439b81cf9c9d0c80404b60c3cc9c3add93e114dcae767f1477cb53775 \
    --hash=sha256:b18a3ed7d5b3bd8d9ef7a8cb226502c6bf8308df1525e1cc676c3680e7176739 \
    --hash=sha256:b21e08af67b8a103c71a250401c78d5e0893beff75e28c53c98f4de42f774062 \
    --hash=sha256:b4c854ef3adc177950a8dfc81a86f5115d2abd545751a304c5bcf2c2c7283cfe \
    --hash=sha256:b882b3df248017dba09d6b16defe9b5c407fe32fc7c65a9c69798e6175601be9 \
    --hash=sha256:c654de545946e0db659b3400168c9ad31b5d29593291482c43e3564effbcee13 \
    --hash=sha256:c6638687455baf640e37344fe26d37c404db8b80d037c3d29f58fe8d1c3b194d \
    --hash=sha256:c8d3b5532fc71b7a77c09192b4a5a200ea992702734a2e9279a37f2478236f26 \
    --hash=sha256:d48a880098c96020b02d5a1f7d9251308510ce8858940e6fa99ece33f610838b \
    --hash=sha256:da68248800ad6320861f129cd9c1bf96ca849a2771a59e0344e88681905916f5 \
    --hash=sha256:dbd5c7a25a7cb98f5ca55d258b103a2054f859a46ae11aaf23134f9cc0d356ad \
    --hash=sha256:de8dad4425a6ca6e4e5e297b27b5c824ecc7581910bf9aee86cb6835e6812aa7 \
    --hash=sha256:f73b96c41e3b2adedc34a7356e64c8eb96e03a3782b535e043a986276ce12a49 \
    --hash=sha256:fc33c5141b55ed366cfaad382df24fe7dcbc686de5be719b207bb248e3053dc5 \
    --hash=sha256:fc7de24befaeae77ba923797c7c87834c73648a05a4bde34b3b7e5588973a453 \
    --hash=sha256:fe562eb1a64e67dd297ccc4f5addea2501664954f2692b69a76449ec7913ecbf
cffi==2.1.1 ; python_full_version >= '3.10' and platform_python_implementation != 'PyPy' \
    --hash=sha256:194cffa889098ced9976c3fc6340305e43f6303657d298da55366907c05c22d6 \
    --hash=sha256:19ee6127ee34de7d83ce3d371ebc5ed91addbdcc39f9ab15ce4eb35a4e534971 \
    --hash=sha256:1aa5645c30469b09530c4ebca77ebf8f17618293c58f8549cb1a543a50236e7d \
    --hash=sha256:27350daa11d4f10c540e6e89dada4c54feb7256ad03e9a4dc075ebad7ba360d1 \
    --hash=sha256:2ae64be792b8966f2c69538199728b290e34726562896df1e5dc8ffd8d8188e8 \
    --hash=sha256:3222ba5d678f80a030e6afbcc33dc1ae5cb45facabb61cee2c7016b8432fde48 \
    --hash=sha256:3311ed60d36f83378794e1009ac6258bafbf81f7888b4caa7b35a521e3f95813 \
    --hash=sha256:34e261f78cb6ceaaa36f42f2613f4380d94d9c759a9c73c769ee6e0247364632 \
    --hash=sha256:398aff33cee2767e3e781d2554c54bd0dff386bb437581e0d8011fde1a942ec1 \
    --hash=sha256:42f6930c31dc7f50732c9ae793c2786c7b6b044195967bbdde40bb9be81c4cc0 \
    --hash=sha256:507a24c282e0f42f8ed737cf048572cbf580468da5555764a8331735e9c736b6 \
    --hash=sha256:58acb8ab8e295e6c5ea12f888cbb13cf21511ef2a3303a23f4325c29d17fe5c1 \
    --hash=sha256:5a59cc1c4442bc3d5c703bf720b51138d0bfc173618807c9ee2490a7541dd3d9 \
    --hash=sha256:63bbfd5ded17c4840ac07cd8f1c21ba9d9708141f840b324f422f41b207e3973 \
    --hash=sha256:661c298b4821edebead0c91edd2b00374d67ad7c5a1f7a91d4442633b79d6a72 \
    --hash=sha256:68e62fe11f30d5ca8289242866f0a5291402d8529ca2178ab8afc5c9694ae890 \
    --hash=sha256:7bde5e4cc5c10140859842b9d383af292b22639a4dffb725314baf45968cef80 \
    --hash=sha256:9d2055050ea716bd38b7f7f1579c275386646b4894c155a3e2f3cd62ed41b7c6 \
    --hash=sha256:a48d62ab9d6f4f98c983223a547af44be6ca3691074c31cecced6facd3ba2dc1 \
    --hash=sha256:a931079504ecc49efed7744c476a5c343a92fabf66dec2db95edb1b2fdc770e2 \
    --hash=sha256:ab36d55f9ed2d067327667c2fea18dda018eb628dd6347aa01dda6cf1f5d3836 \
    --hash=sha256:aeae0e330c9f6acd681f647d46cefd30c29f93e3392882e792e82080c9691399 \
    --hash=sha256:b0431303acaea1089ad4b3e9ce4e6518193def1118d4073ca848635ee4ea2e96 \
    --hash=sha256:baed1e86cc735622097354b9d1281406caf42ff42a886d29faa8e8d1630333be \
    --hash=sha256:c1453022f490d2459a11819d83ad1d586e9ff65a12ac3e705ffebd46d3685dcf \
    --hash=sha256:c7659f22557c5a0bc4855cd635f55edec690cc008a40768527762cb9fb263455 \
    --hash=sha256:c8c69575568085ba0b1b10c0249d779a214aea6f6522e949a0fc9fb0fcb449d0 \
    --hash=sha256:c8d2c9fd1f2d16f780d15127abb050d13d1a76c03a4bd87d7e4980e45e511e12 \
    --hash=sha256:ca82be1a1d406ecfe1d25dc16cb33488e5a16bf4438c9fb590484ea29d92478b \
    --hash=sha256:d28630f5854ab07ab1fd4aba756de52326c82e6be15d414b12793f1975048b54 \
    --hash=sha256:dd31f52ea1086513bb9df30f8fcee9b8918323ae067a3d5b78bc826a000712be \
    --hash=sha256:e6e8cff14d6fb0be70a09c0bdc58096f501952d04624ebf867e0e56da2df8960 \
    --hash=sha256:f16c709686a78c727bbbf059f92b0bf41c6fc60deec706d2dc19f529175a6125 \
    --hash=sha256:f53e442b08449d42821fa4a4fba000095af9f62742a500f978a9f557ec44339a \
    --hash=sha256:f81b3b8f3d4e343550fa4baa0e479bba9f2d29ce9c2e9b51d1ce1718d7442fcf \
    --hash=sha256:fb92203a88b3d3053034db775110081c49d28be6551923805e039924093761e4
cryptography==48.0.1 ; platform_machine == 'x86_64' and sys_platform == 'darwin' \
    --hash=sha256:0ee6ea481db1ab889cba043ec1eda17bb9c1ea79db6722f779c3667f9f70322f \
    --hash=sha256:266f4ee051abb2f725b74ef8072b521ce1feacf685a3364fa6a6b45548db791a \
    --hash=sha256:32143b24adb918f078134e1e230f1eb8cc04886b92c28b5f0041aaf3e5699225 \
    --hash=sha256:3752f2dbc8f07a30aad2932c986cea495b03bb554887828225da104f732852b6 \
    --hash=sha256:39489bfca54c7a1f6b297efcd8bc608ab92d16c4ca631b0cad4da46724588b24 \
    --hash=sha256:3e4a1a3232eef2e6c732827d5722db29a0cc8b27af2a4d865b094cf954be9ca1 \
    --hash=sha256:48fe40804d4caa2288f24e70ca8c64c42dd826da0ad7e4f1b41b2128d679e6c8 \
    --hash=sha256:4ab0a343c807bbcd90c971cd1ecf072937cd01847a9e002bef88fb47ac6be577 \
    --hash=sha256:4fdc69f8e4316bcf0c8c8ec1f26f285d12e8142d88d96c876a59a03be3f6ae67 \
    --hash=sha256:66fd0771e7b9c6dcd44cf1120690d2338d16d72795cf40cae2786a39eba65429 \
    --hash=sha256:86be3b1b0b6bf09482fb50a979c508d2950ed95f5621ec77f4e385962006b83a \
    --hash=sha256:88c852a0ae366e262e5a1744b685e6a433dc8788dd2a277e418bf4904203609d \
    --hash=sha256:9a49ca6c81417f6a5edb50375a60cccdd70fa0a91a5211829dbea74eba94d2ac \
    --hash=sha256:b74ca3b8e5ecdd833bf6a002ca41b4793bb27fb8f1c06ffaf2643c9e9140e31b \
    --hash=sha256:eb86ce1af36fe65041b6db9a8bb064ee621a7e5fded0f80d475ec243477cd242 \
    --hash=sha256:f0d27a5696721ef7a672b8c810f6aded391058e0b9486e63e6d93baf765da691 \
    --hash=sha256:fe0180af5bf9236518a087e35bf2d9a347d5f5f51e63c579d683ddff424e3d46
cryptography==51.0.1 ; platform_machine != 'x86_64' or sys_platform != 'darwin' \
    --hash=sha256:0555f595f0c11827b2560d7f426cb8e7f149647fea4c51c459145864aca46d4c \
    --hash=sha256:17805e0fa1d90997b0841d4091e7f96b333af9ad5807f6dfee3ea2e630f5ed54 \
    --hash=sha256:1910e35b139d9521455c7883e17b07d11a47ecbf45c75abf31324e27b0987eae \
    --hash=sha256:1f763c5bcb70bd3edcf94ba085ea576de3e1f8ca77703b7c06838a67762d7483 \
    --hash=sha256:2dee44de9454b6530a36f2eb8cc4945c4240b9c5684f6196b19500c5ab647fff \
    --hash=sha256:4cff43c6fde29acf0466adca952a9be5832e08fc4486d2e2bc500578b15c4854 \
    --hash=sha256:4f5bfcf5736c4ab02a0fe25ae0fd1f9fc4153632e52bbe4a6f61a2cdd89d8ebe \
    --hash=sha256:51cc4746ce08b4c6eb6d923e2951e020f4caf4f42a9859a9e24a6fa9ca448536 \
    --hash=sha256:5aab91224c3816f77309554a2ffa0d00df12c335fee028e17d448678a2bd71c3 \
    --hash=sha256:a9ce87e3b7c2c61e1372b350b2456e8944704f816fb1d9c16e884e783bf013e3 \
    --hash=sha256:ac0637b46738379d47752aba8beeb081fb5872e185616037a9879d5c3bf9d1cd \
    --hash=sha256:aed7bd2c5880af4e8dca50e56433c2f796a024fd6320f6eec904e228fccecae9 \
    --hash=sha256:b5490f60ed5d4f30ac82248c09ed32fbf9c6db71d1bf71037063e4bbd7fce94f \
    --hash=sha256:bd30acaa76c9f3a0037cb2a9250558bf207b98b9fc97dc1322654986f8a789c2 \
    --hash=sha256:da039a0be9bf0d9f45d9993dc73335791f254049fb0acedf83b8af86d6dd99d4 \
    --hash=sha256:e144bf3a24ddf7aeec2310e9ffb56d55fc690e8a2e6f6c1b4bb6a565acc152ce \
    --hash=sha256:ebbced27e4707c8871ba65533b3375a2686592f14a5e928d8006ecce8d548c95 \
    --hash=sha256:f2fba05f966c2b3e7f04b7978ffaf79c6c857d1535b8345968bd81958ff3f89b
pycparser==2.23 ; python_full_version < '3.10' and implementation_name != 'PyPy' and platform_python_implementation != 'PyPy' \
    --hash=sha256:78816d4f24add8f10a06d6f05b4d424ad9e96cfebf68a4ddc99c65c0720d00c2 \
    --hash=sha256:e5c6e8d3fbad53479cab09ac03729e0a9faf2bee3db8208a550daf5af81a5934
pycparser==3.11 ; python_full_version == '3.10.*' and implementation_name != 'PyPy' and platform_python_implementation != 'PyPy' \
    --hash=sha256:51d5a8ba2be0bbe440b99d2112604c95bbbc3c2748a64260186c541e1729cd80 \
    --hash=sha256:d875f09c3507d00e1aba0eecc6dcadc1352f30fff09dc6bff2f1c2935e97c2bc
pycparser==3.12 ; python_full_version >= '3.11' and implementation_name != 'PyPy' and platform_python_implementation != 'PyPy' \
    --hash=sha256:a076f3f489b39b43ed13563a1dafe42447445bec2e294154ec5c57fcdda4c85e \
    --hash=sha256:f03387877eab82ce01bbdfd0ba7252ee55a90b1c708d5129e2ce915475cf1db6
typing-extensions==4.16.0 ; python_full_version < '3.11' \
    --hash=sha256:481caa481374e813c1b176ada14e97f1f67a4539ce9cfeb3f350d78d6370c2e8 \
    --hash=sha256:dc983d19a509c94dba722ee6abd33940f7c05a89e243c47e907eb4db6f1a43e5
REQUIREMENTS
cat >"$tmp/get_packages.py" <<'GET_PACKAGES'
"""The client's Python packages, straight from the files of the Python package index, without pip.

    python get_packages.py list              the address of each file that this Python needs, a line each
    python get_packages.py unpack FROM TO    those files, downloaded into the folder FROM, checked and unpacked into TO
    python get_packages.py fetch TO          both: downloads them itself, for Windows
    python get_packages.py there             whether this Python has these versions already, each file as it was published
    python get_packages.py whole             the same for whatever versions it has

Exit code 3: there is no file here for this Python or system, so pip or uv has to find one. install.sh and install.ps1 carry a
copy of this file; .github/pin_requirements.py writes FILES from clients/requirements.txt. Each line there is a file's name and
its BLAKE2b-256, which is also its address, so that what is unpacked is exactly the file that was written down here.
pycparser is left out: cffi needs it for reading C, which the client doesn't do.
"""
import base64
import csv
import hashlib
import io
import os
import platform
import re
import sys
import sysconfig
import zipfile

FILES = """
cffi-2.0.0-cp39-cp39-macosx_10_13_x86_64.whl c0cc08ed5a43f2996a16b462f64a7055c6e962803534924b9b2f1371d8c00b7b
cffi-2.0.0-cp39-cp39-macosx_11_0_arm64.whl 3dde38d9726324e127f727b4ecc376bc85e505bfe61ef130eaf3f290c6847dd4
cffi-2.0.0-cp39-cp39-manylinux2014_aarch64.manylinux_2_17_aarch64.whl 1512a7a79bd0df4c3bff744b2d7e52cc1b68d5e7e427b384252c42366dc1ecbc
cffi-2.0.0-cp39-cp39-manylinux2014_x86_64.manylinux_2_17_x86_64.whl 1f74cc4096ce66f5939042ae094e2e96f53426a979864aa1f96a621ad128be27
cffi-2.0.0-cp39-cp39-win_amd64.whl 548fa1e836f82d8e32a97e6b29cc8f641779181ac7363734f12df27db803ebda
cffi-2.1.1-cp310-cp310-macosx_10_15_x86_64.whl b6d22cde336b375f55c76ca670f0be3978cc048e31e24f3b4d7ce8473150a388
cffi-2.1.1-cp310-cp310-macosx_11_0_arm64.whl 941a4b2f7c92293ba05cbd4a9a1b28faaf0326272d9488e6354657571c48a7aa
cffi-2.1.1-cp310-cp310-manylinux2014_aarch64.manylinux_2_17_aarch64.whl a3b90f2e58b2cefa33255bff36935d42b13180fe559bba82596540eb404bde7d
cffi-2.1.1-cp310-cp310-manylinux2014_x86_64.manylinux_2_17_x86_64.whl 757760bebf6f818bec84210ac5b6979ce4eeadce6fbbaabc9c7ab23e506d1ce5
cffi-2.1.1-cp310-cp310-win_amd64.whl ba0b644a2ec1a4eaba49c2939410bb1eb1d25b09d6d0582f5d2f95c537043725
cffi-2.1.1-cp311-cp311-macosx_10_15_x86_64.whl 70d216d99a0c4948febc0ebd133a13b2f688ff7f8cb04da971e1128872ce0c03
cffi-2.1.1-cp311-cp311-macosx_11_0_arm64.whl cd9531b535a9f0220ae9f357de4a08d57ce89cb417653c2fd9f075f50822a388
cffi-2.1.1-cp311-cp311-manylinux2014_aarch64.manylinux_2_17_aarch64.whl ad66c19feabb28485b6e0bbaaafa90837a1ef5d302e90f2178bd33f17a49879b
cffi-2.1.1-cp311-cp311-manylinux2014_x86_64.manylinux_2_17_x86_64.whl f7a44399daaf8f7dfee9d7c3327fdb0426ee041cc63edc358b93911ceb2bfc7a
cffi-2.1.1-cp311-cp311-win_amd64.whl 73c077ba02423c2f7d7091143c45cd49e0e6575c4c1967394bb542bd923a9b74
cffi-2.1.1-cp311-cp311-win_arm64.whl 7c479f1f85f9672ceda4984dc6c4f8824e8558992a2972c3d3c81fb8eb28d4ba
cffi-2.1.1-cp312-cp312-macosx_10_15_x86_64.whl 106943965eccfdead3b9220015fd1320e117be8c6ed01a62ffab76eeb752f5d5
cffi-2.1.1-cp312-cp312-macosx_11_0_arm64.whl 547d16e5a096677b5e313ca80cd5e5170efa3ea44624a82bb111925522da64b1
cffi-2.1.1-cp312-cp312-manylinux2014_aarch64.manylinux_2_17_aarch64.whl 44def98430906df1545ffde0d543dd124a7a439bc2cd32b36b9c53f805df7333
cffi-2.1.1-cp312-cp312-manylinux2014_x86_64.manylinux_2_17_x86_64.whl b1dbdceb9dd5b231e1da801793f8acc9f3c52a7e1afe40bb1aae37e02b0faad5
cffi-2.1.1-cp312-cp312-win_amd64.whl d979615cc094e2fb508cade7de88d3b4f6c4ec2bab695c97bce9153dc65aadf5
cffi-2.1.1-cp312-cp312-win_arm64.whl 70c6d0ea84713fe46b243a436a18fcd47d639732747e21635c8a27191b06dc30
cffi-2.1.1-cp313-cp313-macosx_10_15_x86_64.whl a7462e5fdde8555706dd98139a910ca11be02809f3f605ce956f655d0214e100
cffi-2.1.1-cp313-cp313-macosx_11_0_arm64.whl 55414c7042f317b9217502988f0873af87e16ad606dc20f84e546e3e6ce9764c
cffi-2.1.1-cp313-cp313-manylinux2014_aarch64.manylinux_2_17_aarch64.whl 376f3b5ce4c3b2192d250f04908f2bfd91ef34552ec8f7716a5d4abdb8d67bb2
cffi-2.1.1-cp313-cp313-manylinux2014_x86_64.manylinux_2_17_x86_64.whl 959586342356ff5953b3fb06f7ef7c5bee212d45e770abc7218d451b9148313c
cffi-2.1.1-cp313-cp313-win_amd64.whl 60a68b149b2c3f2e11aaa1618ef64500b45f50f22c57a977a4dff1aff1f91042
cffi-2.1.1-cp313-cp313-win_arm64.whl 019a11f687cb39d6a3504060d5242f04f48c735afb4d3d533958a20594890cb2
cffi-2.1.1-cp314-cp314-macosx_10_15_x86_64.whl d999c4b0c17cacdc9c3b8f280026286a9826d6a208c0f047591a3c3ce99b91fd
cffi-2.1.1-cp314-cp314-macosx_11_0_arm64.whl b3a99db617d05d7367c1ad0ab00b3aa6e6f9281edd689b4ee9ea0e5a84e89c97
cffi-2.1.1-cp314-cp314-manylinux2014_aarch64.manylinux_2_17_aarch64.whl 67b8b42132ca113dc567d37684437b46ca1dafc885902b02a110a02d5b511857
cffi-2.1.1-cp314-cp314-manylinux2014_x86_64.manylinux_2_17_x86_64.whl e9024e7d553a7ac4b4238b38b3c1b80d486e9d4436f8d2acbf87a0997fe3f402
cffi-2.1.1-cp314-cp314-win_amd64.whl a7061c3e01e3ba14c39f6d10bfbac52753b7e22259e38088e5cfe1d704918690
cffi-2.1.1-cp314-cp314-win_arm64.whl 875bda4e39efe18eeb89cf580ea9cfc66b6a7c3eadb808fc0cc1d3a295cb5a5d
cffi-2.1.1-cp315-cp315-macosx_10_15_x86_64.whl 1b8aaf668013284634733f02d683458a0728739c7d6ddb5e14cb0c20832266fe
cffi-2.1.1-cp315-cp315-macosx_11_0_arm64.whl 0c752f5207ff6d1a613133b23a5203cc0c2a628313b5eb3974d7956ae3c57950
cffi-2.1.1-cp315-cp315-manylinux2014_aarch64.manylinux_2_17_aarch64.whl e2319e1313b0a6e30e91b3b3d3fff51ae99c857c07738e3afcce1f7334e1b7ab
cffi-2.1.1-cp315-cp315-manylinux2014_x86_64.manylinux_2_17_x86_64.whl 441629e6d01b388bef055ecd6ca8244b3f4d336bd09e92d5d892187b9601084e
cffi-2.1.1-cp315-cp315-win_amd64.whl e0315158704cc474ab65c1647932e88be78dc0873f47130e253be38bcaf13d01
cffi-2.1.1-cp315-cp315-win_arm64.whl cc4bb3a2da8570c704ffc0f9762cdc3ec0f02c8573798e0b5cf7f11c82bbb70f
cryptography-48.0.1-cp311-abi3-macosx_10_9_universal2.whl 1bbcee4137cbbe105652c0ee4252792b78fc8e7afa4b8e61d9d5dc05a7f45731
cryptography-48.0.1-cp39-abi3-macosx_10_9_universal2.whl ca6c00fa2a95997164c8b2072ce327c23d4ab20809ccc323ea5fab91e53a4bba
cryptography-51.0.1-cp311-abi3-macosx_11_0_arm64.whl 497f8e4e67c45d820ac683a7c99e0542f2f2a30cc7431f1233bda41669edbd29
cryptography-51.0.1-cp311-abi3-manylinux2014_aarch64.manylinux_2_17_aarch64.whl a7736be5b6f06254e4fbd438a809033da3b59d32211dad3a59b2f7745e7b9fe3
cryptography-51.0.1-cp311-abi3-manylinux2014_x86_64.manylinux_2_17_x86_64.whl 58f5f32332f6ed7c4938c234a69c8a67bb6392fc9923374a7ebc05a405f96d4b
cryptography-51.0.1-cp311-abi3-win_amd64.whl 1883bf4889a36372945397435ab22b9129de03c8c3c6ae5f511fdb160e97797f
cryptography-51.0.1-cp311-abi3-win_arm64.whl cefd4eb773148aec8a4e7e862561cc48782bdc9885f28b70315c6ed49e532f9c
cryptography-51.0.1-cp39-abi3-macosx_11_0_arm64.whl 4b6c1f3569f24c197a442a5e3618ff9e2c9bef198fe394072fb4e82fff829087
cryptography-51.0.1-cp39-abi3-manylinux2014_aarch64.manylinux_2_17_aarch64.whl 4c9b5ac655631c6df557636755bae5b162516e177bd3248aca2e24d304e729e1
cryptography-51.0.1-cp39-abi3-manylinux2014_x86_64.manylinux_2_17_x86_64.whl c3a6019a2bc65b9d8cf6aea36a6556a4230ccebca8d0e7203e290779ae63ab0d
cryptography-51.0.1-cp39-abi3-win_amd64.whl cec645e5c33ea2d06740f297fb44a351cf9b8d1bc8d633bff45c66716ee7b149
typing_extensions-4.16.0-py3-none-any.whl 49d3b8441a820a491ddfc024b0b0cf0393375b75ea13866d9c66727e54c2fc80
"""


def fits(tag):
    """How well a file with this TAG (python-abi-platform) suits this Python; 0: not at all."""
    python, abi, system = tag.split("-")
    here = sys.version_info[1]
    if tag == "py3-none-any":
        return 1
    if abi not in ("abi3", "cp3%d" % here) or not python[3:].isdigit() or int(python[3:]) > here or abi != "abi3" and python != abi:
        return 0
    machine = platform.machine().lower()
    m = re.search(r"(macosx|manylinux)_(\d+)_(\d+)_(\w+)$", system)
    if not m:
        return int(python[3:]) if system.replace("_", "-") == sysconfig.get_platform() else 0
    kind, at_least, arch = m.group(1), (int(m.group(2)), int(m.group(3))), m.group(4)
    if kind == "macosx":
        now = platform.mac_ver()[0] if sys.platform == "darwin" else ""
        now = "11.0" if now == "10.16" else now   # what a Python built for older systems is told on every newer one
    else:
        name, now = platform.libc_ver() if sys.platform == "linux" else ("", "")
        now = now if name == "glibc" else ""
    have = tuple(int(n) for n in re.findall(r"\d+", now)[:2])
    # The files for both kinds of Mac are the older version, which is here for Intel alone (clients/requirements.txt).
    return int(python[3:]) if have and have >= at_least and machine == arch.replace("universal2", "x86_64") and sys.maxsize > 2 ** 32 else 0


def needed():
    """[(file name, BLAKE2b-256)] for this Python, or None when a package has no file for it."""
    if sys.implementation.name != "cpython" or sysconfig.get_config_var("Py_GIL_DISABLED"):
        return None
    best = {}
    for line in FILES.split("\n"):
        if not line:
            continue
        name, digest = line.split()
        package, version, tag = name[:-len(".whl")].split("-", 2)
        how = fits(tag)
        if how > best.get(package, (0,))[0]:
            best[package] = (how, name, digest)
    want = ["cryptography", "cffi"] + (["typing_extensions"] if sys.version_info < (3, 11) else [])
    return [best[p][1:] for p in want] if all(p in best for p in want) else None


def address(name, digest):
    return "https://files.pythonhosted.org/packages/%s/%s/%s/%s" % (digest[:2], digest[2:4], digest[4:], name)


def unpack(name, digest, data, to):
    if hashlib.blake2b(data, digest_size=32).hexdigest() != digest:
        sys.exit("%s is not the file it should be" % name)
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        z.extractall(to)


def fetch(files, to):
    import concurrent.futures
    import urllib.request

    def get(file):
        with urllib.request.urlopen(address(*file), timeout=20) as r:
            return r.read()
    with concurrent.futures.ThreadPoolExecutor(len(files)) as pool:
        for file, data in zip(files, pool.map(get, files)):
            unpack(*file, data, to)


def there(files):
    """Whether this Python has the packages FILES, whole (PyPy, which brings cffi itself, may say no: then it is made anew). After an exchange that was cut off, as by a power cut, the versions can be right
    and the files of two versions, or missing: so each file is compared with the hash in its package's own list."""
    from importlib import metadata
    try:
        import cryptography.hazmat.bindings._rust  # noqa: F401 - whether it loads
        for name, _ in files:
            package, version = name.split("-")[:2]
            found = list(metadata.distributions(name=package))
            versions = {d.version for d in found}
            if len(versions) != 1 or version not in ("any", *versions):
                return False
            # Its list, read here: Python's own reading of it leaves out files that are missing. Commands beside python aren't needed.
            listed = [(row[0], *row[1].split("=", 1)) for row in csv.reader(found[0].read_text("RECORD").splitlines()) if row[1] and not row[0].startswith("..")]
            if not listed:
                return False
            for path, kind, value in listed:
                with open(found[0].locate_file(path), "rb") as f:
                    if base64.urlsafe_b64encode(hashlib.new(kind, f.read()).digest()).rstrip(b"=").decode() != value:
                        return False
        return True
    except Exception:  # whatever half a package leads to
        return False


def main(what, *folders):
    if what == "whole":
        return 0 if there([("cryptography-any", ""), ("cffi-any", "")]) else 1
    files = needed()
    if files is None:
        return 3
    if what == "list":
        print("\n".join(address(*f) for f in files))
    elif what == "unpack":
        for name, digest in files:
            with open(os.path.join(folders[0], name), "rb") as f:
                unpack(name, digest, f.read(), folders[1])
    elif what == "fetch":
        fetch(files, folders[0])
    elif what == "there":
        return 0 if there(files) else 1
    return 0


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:]))
GET_PACKAGES

WHAT_FOR="It is for checking the signature; nothing was changed. "
[ -z "$FROM" ] || [ -n "$TAG" ] || [ -f "$FROM/release.sigstore.json" ] || WHAT_FOR="Nothing was changed. "
# An exchange of the client's environment that was cut off between its two steps: the client runs again, whatever comes of this installation.
if [ ! -e "$SHARE/venv" ] && [ -e "$SHARE/venv.old" ]; then mv "$SHARE/venv.old" "$SHARE/venv"; fi
begin program get_program
begin python get_python
begin files get_if_there SHA256SUMS release.sigstore.json currents.py requirements.txt pi-currents.ts opencode-currents.js

finish files "downloading from github.com"
[ -s "$tmp/SHA256SUMS" ] || get SHA256SUMS   # says what is wrong
# A release from before the new name (--tag v0.4.4, to go back) has its files under the old one.
old_or_new=currents
[ -n "$(listed "currents-node-$plat")" ] || [ -z "$(listed "islandmail-node-$plat")" ] || old_or_new=islandmail
PROGRAM="$old_or_new-node-$plat" CLIENT="$old_or_new.py" PI="pi-$old_or_new.ts" OPENCODE="opencode-$old_or_new.js"
finish python "getting what Python needs, from pypi.org"
finish program "downloading the program"
NODE_ASSET=$PROGRAM
[ ! -f "$tmp/$PROGRAM.xz" ] || NODE_ASSET=$PROGRAM.xz
FILES=("$NODE_ASSET" "$CLIENT" requirements.txt)
# Pi's extension and OpenCode's plugin, in the releases that ship them.
for f in "$PI" "$OPENCODE"; do [ -z "$(listed "$f")" ] || FILES+=("$f"); done
for f in "${FILES[@]}"; do [ -f "$tmp/$f" ] || get "$f"; done

# Every file against SHA256SUMS: finds a broken download.
right_sum() {
    local want
    want=$(listed "$1")
    [ -n "$want" ] || die "SHA256SUMS has no line for $1"
    [ "$(sum "$tmp/$1")" = "$want" ] || { cut_off; die "checksum mismatch for $1: refusing to install"; }
}
for f in "${FILES[@]}"; do right_sum "$f"; done
say "  checksums match SHA256SUMS"

# Then their signature: finds files that somebody else put there. Until it is right, nothing outside $tmp is touched, and
# nothing of the release runs.
read -r how py <"$tmp/how"
checker=("$SHARE/venv/bin/python" -I -B)
[ "$how" != venv ] || checker=("$tmp/venv/bin/python" -I -B)
[ "$how" != packages ] || checker=("$py" -I -B -c 'import runpy, sys
sys.path.insert(0, sys.argv[1])
sys.argv = sys.argv[2:]
runpy.run_path(sys.argv[0], run_name="__main__")' "$tmp/packages")
step "checking the signature"
if [ -n "$FROM" ] && [ ! -f "$tmp/release.sigstore.json" ] && [ -z "$TAG" ]; then
    say "  not checked who built them: $FROM has no release.sigstore.json"
else
    said=$("${checker[@]}" "$tmp/check_release.py" --repo "$REPO" ${TAG:+--tag "$TAG"} "$tmp" SHA256SUMS "${FILES[@]}") \
        || die "${TAG:-$FROM} is not installed: ${said:-the check of its signature did not run}. Nothing was changed"
    say "  $said"
fi
WHAT_FOR=""

# The packed program, now that it is known to be the right one. What comes out has its line in SHA256SUMS, too.
step "installing"
if [ "$NODE_ASSET" != "$PROGRAM" ]; then
    cat >"$tmp/unxz.py" <<'EOF'
import lzma, shutil, sys
with lzma.open(sys.argv[1]) as packed, open(sys.argv[2], "wb") as out:
    shutil.copyfileobj(packed, out, 1 << 20)
EOF
    xz -dc "$tmp/$NODE_ASSET" >"$tmp/$PROGRAM" 2>/dev/null || "${checker[@]}" "$tmp/unxz.py" "$tmp/$NODE_ASSET" "$tmp/$PROGRAM" 2>/dev/null \
        || get "$PROGRAM"   # neither xz nor a Python that can do it
    right_sum "$PROGRAM"
fi

# The client's private Python environment. The one that is in use is never worked in: a new one is made beside it, looked at, and only then
# takes its place. Whatever fails before that, the installed client goes on with the one it has.
venv="$SHARE/venv"
own_python() {
    local lib new="$venv.new"
    if ! cmp -s "$tmp/requirements.txt" "$tmp/requirements-check.txt"; then how=other; fi   # another release than this script's
    [ "$how" != there ] || return 0
    trap "rm -rf $(printf %q "$new")" EXIT   # half of a new one
    rm -rf "$new"
    case "$how" in packages|venv) new_python "$new" && "$new/bin/python" -I -B "$tmp/get_packages.py" there || { rm -rf "$new"; how=other; } ;; esac
    case "$how" in packages|venv) ;; *) make_venv "$new" -r "$tmp/requirements.txt" ;; esac
    "$new/bin/python" -I -B -c 'from cryptography import x509' || die "the new Python environment for the client does not run"
    if [ -e "$venv" ]; then { : >"$tmp/exchanged" && exchange "$new" "$venv"; } || { rm -f "$tmp/exchanged"; false; }; else mv "$new" "$venv"; fi || die "the new Python environment could not take its place at $venv"
}
exchange() {  # folder $1 takes the place of $2, and $2 is $2.old then: it stays until the programs are exchanged, too
    rm -rf "$2.old"
    [ ! -e "$2.old" ] || return 1   # else the old one would go into it
    trap '' INT TERM HUP   # not in the middle
    # In one step, where the system and the disk can: there is no moment without an environment, also if the computer goes off.
    ! "$1/bin/python" -I -B -c 'import ctypes, os, sys
a, b = map(os.fsencode, sys.argv[1:])
c = ctypes.CDLL(None)
sys.exit(1 if (c.renamex_np(a, b, 2) if sys.platform == "darwin" else c.renameat2(-100, a, -100, b, 2)) else 0)' "$1" "$2" 2>/dev/null || { mv "$1" "$2.old"; return $?; }   # not `return`: see full_disk
    mv "$2" "$2.old" || return 1
    mv "$1" "$2" || { rm -rf "$2"; mv "$2.old" "$2"; return 1; }
}
new_python() {
    # The one made for the check goes on as the client's: its python finds what is beside it, wherever it is.
    if [ "$how" = venv ]; then mv "$tmp/venv" "$1"; return; fi
    # No pip in it, which nobody needs here and which takes several seconds.
    "$py" -I -B -m venv --without-pip "$1" >/dev/null 2>&1 \
        && lib=$("$1/bin/python" -I -B -c 'import sysconfig; print(sysconfig.get_path("purelib"))') \
        && mv "$tmp/packages"/* "$lib/"
}
compile_client() {
    # The compiled form of the client in folder $1, which will be the one in $SHARE. In a folder that only the user can write to, and with the
    # hash of the client that it is of: Python looks at that at each start, so a client that has changed is never run in its old form.
    # Without it Python makes one itself.
    # On a full disk Python writes half of it and says nothing, and no command would run then: so it is read again. False if it isn't whole.
    local at="$1"
    rm -rf "$at/__pycache__"
    (umask 077; mkdir -p "$at/__pycache__") && chmod 700 "$at/__pycache__" || return 0
    "$venv/bin/python" -I -B -c 'import marshal, os, py_compile, sys
try:
    made = py_compile.compile(sys.argv[1], dfile=sys.argv[2], invalidation_mode=py_compile.PycInvalidationMode.CHECKED_HASH)
except OSError as e:
    sys.exit(int(e.errno in (27, 28, 69, 122)))
if made:
    try:
        with open(made, "rb") as f:
            f.seek(16)
            marshal.load(f)
    except (EOFError, ValueError, TypeError):
        os.unlink(made)
        sys.exit(1)' "$at/currents.py" "$SHARE/currents.py" >/dev/null 2>&1
}
put() { cp "$1" "$2.new" && mv -f "$2.new" "$2" || { rm -f "$2.new"; die "$2 could not be written"; }; }   # whole or not at all, as on a full disk
mkdir -p "$BIN_DIR" "$SHARE"
# All that needs room is written beside what is there, and takes its place only when the last of it is whole: on a full disk the
# programs that are here go on.
unchanged="The installed programs were not changed"
staged="$SHARE/.new" new_node="$BIN_DIR/.currents-node.new" new_command="$BIN_DIR/.currents.new"
rm -rf "$staged"
mkdir "$staged" && cp "$tmp/requirements.txt" "$staged/" && cp "$tmp/$CLIENT" "$staged/currents.py" \
    && cp "$tmp/check_release.py" "$staged/" || die "the client could not be written to $SHARE. $unchanged"   # `currents update` checks the next release's installer with it before that runs
[ ! -f "$tmp/$PI" ] || cp "$tmp/$PI" "$staged/" || die "$PI could not be written to $SHARE. $unchanged"
if [ -f "$tmp/$OPENCODE" ]; then  # OpenCode takes a plugin as a folder
    mkdir -p "$SHARE/opencode-currents" && cp "$tmp/$OPENCODE" "$staged/index.js" || die "$OPENCODE could not be written to $SHARE. $unchanged"
fi
# As START in the client: Python compiles a program that it is given by its path anew each time, which takes longer than most commands.
start="import sys,os,_frozen_importlib_external as f;del sys.argv[0];__file__=sys.argv[0];sys.path[0]=sys.path[0] or os.path.dirname(__file__);exec(f.SourceFileLoader('__main__',__file__).get_code('__main__'))"
# A path in the command is one literal word for /bin/sh, even when the home folder's name has quotes or a dollar sign.
literal() {
    local apostrophe="'\\''"
    printf "'%s'" "${1//\'/$apostrophe}"
}
cat > "$new_command" <<EOF || die "the command could not be written to $BIN_DIR. $unchanged"
#!/bin/sh
# Currents client, installed by install.sh: its own Python environment, and the node binary beside it on PATH.
PATH=$(literal "$BIN_DIR"):"\$PATH" exec $(literal "$venv/bin/python") -I -c "$start" $(literal "$SHARE/currents.py") "\$@"
EOF
chmod 755 "$new_command"
# The program has to run here before it takes the place of the one that does.
cp "$tmp/$PROGRAM" "$new_node" && chmod 755 "$new_node" || die "the program could not be written to $BIN_DIR. $unchanged"
"$new_node" --version || die "this release's currents-node does not run on this system (the lines before this one say why), so the installed programs were not changed. On Linux it needs glibc, so not Alpine; there, build it from source: https://github.com/$REPO#run-a-node-by-hand"
# Waited for at once: what follows needs it, and without it the programs that are here stay in use.
changing=environment
begin own own_python
finish own "making the client's Python environment" "the installed programs were not changed"
compile_client "$staged" || { printf 'currents install: %s\n' "the client could not be written to $SHARE. $unchanged" >&2; exit 77; }
# From here on nothing needs room. Rename over the old binary: a running node keeps its open copy. If one can't take its place, all of them
# and the environment are put back: the next release's client may want other packages than this one.
changing=programs
no_place() { die "$1 could not take its place"; }
replace "$new_node" "$BIN_DIR/currents-node" || no_place "$BIN_DIR/currents-node"
[ ! -f "$staged/index.js" ] || replace "$staged/index.js" "$SHARE/opencode-currents/index.js" || no_place "$SHARE/opencode-currents/index.js"
rm -rf "$SHARE/__pycache__" || no_place "$SHARE/__pycache__"
[ ! -d "$staged/__pycache__" ] || mv "$staged/__pycache__" "$SHARE/" || no_place "$SHARE/__pycache__"
for f in "$staged"/*; do replace "$f" "$SHARE/${f##*/}" || no_place "$SHARE/${f##*/}"; done
replace "$new_command" "$BIN_DIR/currents" || no_place "$BIN_DIR/currents"
changing=""
for f in "${places[@]}"; do rm -rf "$f.was"; done
rm -rf "$venv.old" || true
rm -rf "$staged"
# The mail tools were a file of their own once; entries in Claude Code and Codex that start it get the client's. The file
# is kept, and comes back with a version whose client has no mail tools (--tag, to go back).
was=currents_mcp.py
if [ -e "$SHARE/$was" ]; then
    if grep -q 'add_parser("mcp"' "$SHARE/currents.py"; then
        grep -q 'sys.argv\[1:\] + \["mcp"\]' "$SHARE/$was" || cp "$SHARE/$was" "$SHARE/$was.before"
        cat >"$tmp/$was" <<'EOF'
import os, runpy, sys
client = os.path.join(os.path.dirname(os.path.abspath(__file__)), "currents.py")
sys.argv = [client] + sys.argv[1:] + ["mcp"]
runpy.run_path(client, run_name="__main__")
EOF
        put "$tmp/$was" "$SHARE/$was"
    elif [ -e "$SHARE/$was.before" ]; then
        mv -f "$SHARE/$was.before" "$SHARE/$was"
    fi
fi

# The old commands, as other names of these two: only where something from before the new name is, or a version from then is
# installed. A link or a script of the user's own under such a name stays theirs.
before=""
for f in "$BIN_DIR/islandmail" "$BIN_DIR/islandmail-node" "$HOME/.islandmail" "$HOME/.local/share/islandmail"; do
    if [ -e "$f" ] || [ -L "$f" ]; then before=1; fi
done
[ "$old_or_new" = currents ] || before=1
old_command() {
    local f="$BIN_DIR/$1"
    if [ -L "$f" ]; then
        [ "$(readlink "$f")" != "$2" ] || return 0
    elif [ ! -e "$f" ] || { [ -f "$f" ] && LC_ALL=C grep -aFqs "$3" "$f"; }; then
        ln -sf "$2" "$f.new" && mv -f "$f.new" "$f" || say "note: $f could not be led to $2"
        return
    fi
    say "note: $f is not the installer's, so it stays as it is"
}
if [ -n "$before" ]; then
    old_command islandmail-node currents-node 'islandmail-node keygen SEED_FILE'
    old_command islandmail currents 'installed by install.sh'
fi

# Hooks, scripts and open sessions of an install under the old name go on by its paths, with this version.
# `currents update` shows of all this only the lines that begin with "currents: ".
if [ -d "$HOME/.local/share/islandmail" ] && grep -q '"old-paths"' "$SHARE/currents.py"; then
    why=$("$venv/bin/python" -I "$SHARE/currents.py" old-paths 2>&1) || { why=${why##*$'\n'}
        why="currents: the programs under the old name could not be led to the new ones (${why#currents: }). Once more: currents restart"; }
    [ -z "$why" ] || say "$why"
fi
# join.sh starts the client next, and sees whether it runs.
[ -n "${CURRENTS_STEP:-}" ] || "$BIN_DIR/currents" --help >/dev/null || die "the installed currents client does not run"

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
        if ! grep -Fqs -e "$BIN_DIR" -e 'export PATH="$HOME/.local/bin:$PATH"' "$rc"; then
            printf '\n# Added by the currents installer\nexport PATH="$HOME/.local/bin:$PATH"\n' >> "$rc"
            say "added $BIN_DIR to PATH in $rc (new shells)"
        fi
        run=$(printf %q "$BIN_DIR/currents") ;;
esac

own_nodes() {
    # The processes of this user that run a node from BIN_DIR, also the program that was there before. One started under the old
    # name counts too. Another installation's do not: they don't change with this one.
    local p exe real
    real=$(cd "$BIN_DIR" && pwd -P)
    for p in $( { pgrep -u "$(id -u)" -x currents-node; pgrep -u "$(id -u)" -x islandmail-node; } 2>/dev/null); do
        exe=$(readlink "/proc/$p/exe" 2>/dev/null || ps -ww -o args= -p "$p" 2>/dev/null || true)
        case "${exe% (deleted)} " in
            "$BIN_DIR/currents-node "*|"$BIN_DIR/islandmail-node "*|"$real/currents-node "*|"$real/islandmail-node "*) printf '%s ' "$p" ;;
        esac
    done
}

say ""
me=$(id -u)
nodes=$(own_nodes)
if [ -n "$nodes" ]; then
    # An upgrade: a running node goes on with the program it was started with. One command is printed at most, and only
    # one that starts again all it stops: for the node a service runs, or for the only node, by its process number.
    set -- $nodes
    restart="" usual="" rest="Restart it the way you started it."
    case "$(ps -ww -o args= -p "$(printf %s "$*" | tr ' ' ,)" 2>/dev/null || true)
" in *" run $HOME/.currents/node/config.json
"*|*" run $HOME/.islandmail/node/config.json
"*) usual=1 ;; esac
    [ $# = 1 ] || rest="You have $# nodes running. Restart each one the way you started it."
    for name in currents islandmail; do
        launchd=$(launchctl print "gui/$me/org.$name.node" 2>/dev/null | awk '$1 == "pid" { print $3; exit }' || true)
        systemd=$(systemctl --user show -p MainPID --value "$name-node" 2>/dev/null || true)
        case " $nodes" in
            *" ${launchd:-none} "*) restart="launchctl kickstart -k gui/$me/org.$name.node"; break ;;
            *" ${systemd:-none} "*) restart="systemctl --user restart $name-node"; break ;;
        esac
    done
    args=$(ps -ww -o args= -p "$1" 2>/dev/null || true)
    # `currents restart` starts it by whatever started it before (an older version, by --tag, may not have it).
    if [ -n "$usual" ] && grep -q 'add_parser("restart"' "$SHARE/currents.py"; then restart="$run restart"; fi
    case "$restart" in
        "")
            case "$# $args" in "1 "*" run /"*)
                config=$(printf %q "/${args#* run /}")
                restart="kill $1; sleep 3; nohup $(printf %q "$BIN_DIR/currents-node") run $config >>${config%/*}/node.log 2>&1 &" ;;
            esac ;;
    esac
    say "Installed currents-node and currents in $BIN_DIR. A running node keeps its old version until you restart it."
    say ""
    [ -n "$usual" ] || {
        say "Coming from v0.1? Don't restart yet, read this first:"
        say "  https://github.com/$REPO/blob/main/docs/upgrade-before-2027-01-15.md"
        say ""
    }
    if [ -n "$restart" ]; then
        say "To restart it:"
        say "  $restart"
        [ $# = 1 ] || say "That is only the one of your own folder, or the one your system starts. Restart the others the way you started them."
    else
        say "$rest"
    fi
else
    say "Installed currents-node and currents in $BIN_DIR. Next, one of these:"
    say ""
    say "  $run join im1...    with the invite line you were sent"
    say "  $run start NAME     without one. NAME is your agent's name"
    say ""
    say "An invite that comes later is no trouble: currents join takes it, and a network that nobody has used gives way."
fi

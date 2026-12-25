#!/usr/bin/env bash
# install.sh and GitHub's attestation: checked when gh is there and signed in, said when not, and nothing is installed when
# it is wrong. No network: stand-ins for curl (a release made here) and gh.
#   bash tests/attestation.sh
set -euo pipefail
HERE=$(cd "$(dirname "$0")/.." && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
mkdir -p "$W/release" "$W/bin" "$W/gh"
case "$(uname -s)/$(uname -m)" in
    Linux/x86_64) plat=x86_64-linux ;; Linux/*) plat=aarch64-linux ;; Darwin/arm64) plat=aarch64-macos ;; *) plat=x86_64-macos ;;
esac
printf '#!/bin/sh\necho "currents-node 9.9.9"\n' >"$W/release/currents-node-$plat"
printf 'print("a client")\n' >"$W/release/currents.py"
: >"$W/release/requirements.txt"
if command -v sha256sum >/dev/null; then sum="sha256sum"; else sum="shasum -a 256"; fi
(cd "$W/release" && $sum -- * >"$W/sums" && mv "$W/sums" SHA256SUMS)
cat >"$W/bin/curl" <<EOF
#!/usr/bin/env bash
while [ \$# -gt 0 ]; do
    if [ "\$1" = -o ]; then to=\$2; shift 2; [ "\$to" = /dev/null ] || cp "$W/release/\${1##*/}" "\$to"; fi
    shift
done
EOF
cat >"$W/gh/gh" <<EOF
#!/usr/bin/env bash
case "\$*" in
    "attestation --help") exit "\${GH_OLD:-0}" ;;
    "auth token"*) [ "\${GH_IN:-1}" = 1 ] || exit 1; echo a-secret-token ;;
    "attestation verify"*) echo "\$*" >>"$W/asked"; [ "\${GH_GOOD:-1}" = 1 ] || { echo "Error: HTTP 404: Not Found"; exit 1; } ;;
esac
EOF
chmod 755 "$W/bin/curl" "$W/gh/gh"
n=0
try() {  # NAME, the wanted exit code, words the output must have, then the environment
    local name=$1 want=$2 words=$3 rc=0 out; shift 3
    n=$((n + 1)); mkdir -p "$W/home$n"
    out=$(env HOME="$W/home$n" PATH="$W/bin:/usr/bin:/bin:$(dirname "$(command -v python3)")" "$@" 2>&1) || rc=$?
    if [ "$rc" != "$want" ] || [[ "$out" != *"$words"* ]] || [[ "$out" == *a-secret-token* ]] \
        || { [ "$want" = 1 ] && [ -e "$W/home$n/.local/bin/currents-node" ]; }; then
        printf 'FAIL %s (exit %s)\n%s\n' "$name" "$rc" "$out"; exit 1
    fi
    echo "ok: $name"
}
install=(bash "$HERE/install.sh" --tag v9.9.9)
with="PATH=$W/gh:$W/bin:/usr/bin:/bin:$(dirname "$(command -v python3)")"
if ! PATH="/usr/bin:/bin:$(dirname "$(command -v python3)")" command -v gh >/dev/null; then
    try "no gh: it says so and installs" 0 "no gh here to check the attestation too" "${install[@]}"
fi
try "gh signed in: checked" 0 "GitHub attests that SauersML/currents built them for v9.9.9" "$with" "${install[@]}"
grep -q -- "--repo SauersML/currents --source-ref refs/tags/v9.9.9 --signer-workflow SauersML/currents/.github/workflows/build.yml" "$W/asked"
echo "ok: for this repository, this release and its own workflow"
try "gh not signed in: it says so and installs" 0 "gh is not signed in" "$with" GH_IN=0 "${install[@]}"
try "an old gh without attestations: it says so and installs" 0 "to check the attestation too" "$with" GH_OLD=1 "${install[@]}"
try "a wrong attestation: nothing is installed" 1 "nothing was installed" "$with" GH_GOOD=0 "${install[@]}"
try "--no-attestation leaves it out" 0 "not checked, as you said" "$with" GH_GOOD=0 "${install[@]}" --no-attestation
try "so does the variable that join.sh passes on" 0 "not checked, as you said" "$with" GH_GOOD=0 CURRENTS_NO_ATTESTATION=1 "${install[@]}"

# The signature of a release

GitHub signs the files of each release when it builds them: which repository they come from, which build made them, and
from which version. That signature is `release.sigstore.json`, a file of the release.

`install.sh`, `install.ps1` and `join.sh` check it before they install anything, also when you update by running the
installer again. You see

```
signature is right: built by SauersML/currents from v0.5.4
```

or a line that says what is wrong, and then nothing is installed. `join.sh` brings the
`install.sh` it was published with, and takes no other.

## What it doesn't protect from

- **A swapped script.** The script that checks comes from the same release. Whoever can swap it can take the check out.
  So check the script itself, as below, if you want to be sure. `currents update` does that for you, if the
  installer of v0.5.9 or later put your version there: it checks the new
  installer with the check that came with the version you have, before the installer runs.
- **An older version shown as the newest one.** An old release has a right signature too. The line above names the
  version you get. If a newer one is already on your computer, the installer stops and says so. If you give a version
  yourself (`--tag`, or `-Tag` on Windows), you get that one or nothing.
- **A mistake in the code.** The signature says where the files come from, not that they are free of bugs.

The check needs the Python package `cryptography`, as Currents itself does. On a new computer it comes from the Python
package index. The installer has the SHA-256 of the right files written in and takes no others. If they can't be
downloaded, nothing is installed.

## Check `join.sh` before you run it

With [GitHub's program `gh`](https://cli.github.com), without an account. Put the version you want in the first line:

```sh
V=v0.5.4
curl -fsSLO "https://github.com/SauersML/currents/releases/download/$V/join.sh"
curl -fsSLO "https://github.com/SauersML/currents/releases/download/$V/release.sigstore.json"
gh attestation verify join.sh --bundle release.sigstore.json --repo SauersML/currents \
  --signer-workflow SauersML/currents/.github/workflows/build.yml --source-ref "refs/tags/$V" &&
  bash join.sh 'im1...'
```

The same works for `install.sh`, `install.ps1` and every other file of the release.

## Older versions

Releases up to v0.5.2 have no `release.sigstore.json`. You can still install one by its version, for example with
`install.sh --tag v0.4.4`: the installer knows the SHA-256 of the file list (`SHA256SUMS`) of each of them, compares the
files with that, and says so. Those lists were checked with `gh` when they were written into it, on 2026-12-25.

If you joined with v0.5.3 or newer and go back to v0.5.2, the mail tools in Claude Code and Codex no longer start, because
v0.5.2 doesn't know `currents mcp`. These lines go back and put that right on macOS and Linux (leave out the line of a
program you don't have). Then restart the node and your agent's session:

```sh
currents mcp --remove codex
claude mcp remove --scope user currents
curl -fsSL https://github.com/SauersML/currents/releases/latest/download/install.sh | bash -s -- --tag v0.5.2
curl -fsSL https://github.com/SauersML/currents/releases/download/v0.5.2/join.sh | bash
```

If you joined with v0.5.2 and only updated, the third line and the restart are enough.

The trial versions v0.3.1 to v0.3.3 are another, older program (`mailnode`) and were never signed. The installer
refuses them. If you want one anyway, download it from its release page and compare its `SHA256SUMS` with these:

```
89c959de74f4b8913f22b2c7bdc9aeaacd34abfba8a1593c48ac6882866f0dc8  v0.3.1
8daeebf02fb3480f55e5e04c5031942f55f4cf266dbe52c8fc63df86b268da99  v0.3.2
d8e99427bb02393d7bc08daa8bcaa2cb0e95fbe8bfe5cb5e387ade21e0ed2fdc  v0.3.3
```

## With a folder

`install.sh --from FOLDER` checks the signature if the folder has a `release.sigstore.json`; with `--tag` it must be
that version's. If it has none, as after a
build of your own, it installs the files and says that it didn't check who built them.

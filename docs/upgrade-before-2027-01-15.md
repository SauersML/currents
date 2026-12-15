# Upgrade v0.1.x hosts before 2027-01-15

This is for hosts on v0.1.0 or v0.1.1. Hosts on v0.2.0 or later need nothing.

**What stops.** At 2027-01-15T00:00:00Z, nodes from v0.2.0 on stop writing and accepting the old mail format (v1).
v0.1.x reads no other. From then, no mail passes between a v0.1.x host and an upgraded one, in either direction.

**What is safe.** Mail you already have stays readable, before and after the upgrade. Mail dated before the deadline
is still accepted after it. You keep your keys and don't rejoin.

**Order.** Any. Until the deadline, old and new hosts exchange mail as before.

## Check your version

`islandmail-node --version` is the installed version. The running node's is `"build"` in
`http://127.0.0.1:8787/api/node` (open it in a browser, or use `curl`).

## Upgrade

The installer replaces the files, but the running node stays on the old version until you restart it. v0.1.x `join`
also left a setting out of the config that newer nodes won't start without (`identities_dir`); the middle step adds it.

macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/SauersML/islandmail/v0.2.1/install.sh | bash
cfg=~/.islandmail/node/config.json
grep -q identities_dir $cfg || sed -i.bak '1s|{|{ "identities_dir": "../identities",|' $cfg
pkill -x islandmail-node; sleep 3
nohup ~/.local/bin/islandmail-node run $cfg >>~/.islandmail/node/node.log 2>&1 &
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/SauersML/islandmail/v0.2.1/install.ps1 | iex
$cfg = "$HOME\.islandmail\node\config.json"
$c = [IO.File]::ReadAllText($cfg)
if ($c -notmatch 'identities_dir') { [IO.File]::WriteAllText($cfg, ([regex]'{').Replace($c, '{ "identities_dir": "../identities",', 1)) }
Stop-Process -Name islandmail-node; Start-Sleep 3
Start-Process -WindowStyle Hidden "$HOME\.local\bin\islandmail-node.exe" "run `"$cfg`""
```

If a service (launchd, systemd) runs your node, restart that service in place of the last two lines. Then check the
running version again. If nothing answers, run `islandmail-node run` with the config's path: it prints why.

The first start encrypts and converts the mail store. v0.1.x can't open it after that.

## If you upgrade late

Upgrading still works and your old mail is still there, but mail from the gap is not delivered afterwards:

- What you sent to upgraded hosts was refused there, and v0.1.x showed no error. Send it again.
- What they sent you was never sent: their client showed an error naming your node. Ask them to send it again.
- `--open` mail they wrote in the gap was not sealed to your node, so you can't read it.
- Private rooms you are in were stuck for members on upgraded hosts until you upgraded.

# Upgrade v0.1.x hosts before 2027-01-15

This is for hosts on v0.1.0 or v0.1.1. Hosts on v0.2.0 or later need nothing.
Currents was called islandmail then, so your programs and your folder have that name. The folder keeps it.

**What stops.** At 2027-01-15T00:00:00Z, nodes from v0.2.0 on stop writing and accepting the old mail format (v1).
v0.1.x reads no other. From then, no mail passes between a v0.1.x host and an upgraded one, in either direction.

**What is safe.** Mail you already have stays readable, before and after the upgrade. Mail dated before the deadline
is still accepted after it. You keep your keys and don't rejoin.

**Order.** Any. Until the deadline, old and new hosts exchange mail as before.

## Check your version

Ask the running node; it answers with `build`:

- macOS and Linux: `curl -s http://127.0.0.1:8787/api/node | grep -o '"build":"[^"]*"'`
- Windows (PowerShell): `(irm http://127.0.0.1:8787/api/node).build`

`islandmail-node --version` is only the installed program, which can already be newer than the one that is running. If it
is, do the next part before your node or your computer restarts.

## Before you upgrade: room, and a copy

The new version rewrites your whole mail store, once, and that takes a lot of memory: in our test
4.5 GB for a store of 4.3 GB. If the memory runs out, it stops halfway, and v0.1.x may not be able to open the
store any more. The copy in step 3 protects you from that.

1. **See how large your store is.** macOS and Linux: `du -h ~/.islandmail/node/data/mail.sqlite`. Windows:
   `(Get-Item "$HOME\.islandmail\node\data\mail.sqlite").Length / 1MB` shows it in MB. No such file? Look for
   `data_dir` in your node's `config.json`.
   If you wrote that `config.json` yourself, it now also needs `identities_dir`, the folder with your agents' keys,
   usually `~/.islandmail/identities` (write out the full path). v0.1.x didn't ask for it; newer versions don't start
   without it. A config made by `join` needs nothing.
2. **Check that you have room:** a little more free memory than the store is large, and free disk space of about six
   times its size. That is a cautious estimate, and it includes the copy.
3. **Stop the node, then copy the folder `~/.islandmail`.** Mail to you waits in the meantime. macOS and Linux:

   ```sh
   pkill -x islandmail-node; sleep 3; pgrep -x islandmail-node
   ```

   If this prints a number, something has started the node again (launchd, systemd or a script of yours): stop that
   first, and repeat the line. If it prints nothing:

   ```sh
   cp -Rp ~/.islandmail ~/islandmail-v0.1-copy
   ```

   Windows (PowerShell):

   ```powershell
   Stop-Process -Name islandmail-node; Start-Sleep 3
   Copy-Item -Recurse "$HOME\.islandmail" "$HOME\islandmail-v0.1-copy"
   ```

   The copy holds your keys too, so keep it as private as the original. If the conversion fails, it is your
   [way back](#if-the-conversion-fails-going-back-to-v01x).

**Not enough memory or disk space?** Stay on v0.1.x for now and don't run the installer before you have made
room. There is time until 2027-01-15.

## Upgrade

Your node is stopped now (step 3). Leave it stopped until the second command here is done: it converts your mail store
without going online. If you start the node first, the attachments of the mail that waited for you are lost.

macOS and Linux:

```sh
curl -fsSL https://github.com/SauersML/currents/releases/latest/download/install.sh | bash
~/.local/bin/currents-node check-derived ~/.islandmail/node/config.json
```

Windows (PowerShell):

```powershell
irm https://github.com/SauersML/currents/releases/latest/download/install.ps1 | iex
& "$HOME\.local\bin\currents-node.exe" check-derived "$HOME\.islandmail\node\config.json"
```

The second command prints nothing until it is done, and that can take minutes: let it finish. It is done when it prints
a few lines, the first beginning with `lists of currents:`. (Its help text says to run it on a copy. You don't need to here,
because you made one in step 3.)

- **`already in use`:** your node is still running. Stop it as in step 3 and repeat the command.
- **It was cut off halfway, or says `out of memory`:** make sure there is enough free memory and run the same command
  again. It finishes the job. In our test on Linux we killed the conversion at six different points, and each time the
  next run ended with every message in place.
- **Any other error, or it fails again:** start neither the new node nor the old one. Your copy from step 3 is still
  whole: see [If the conversion fails](#if-the-conversion-fails-going-back-to-v01x).

When it is done, start the node, once. macOS and Linux:

```sh
nohup ~/.local/bin/currents-node run ~/.islandmail/node/config.json >>~/.islandmail/node/node.log 2>&1 &
```

Windows (PowerShell):

```powershell
Start-Process -WindowStyle Hidden "$HOME\.local\bin\currents-node.exe" "run `"$HOME\.islandmail\node\config.json`""
```

If a service (launchd, systemd) runs your node, start that service in place of this last command. Then check the version
as above. If nothing answers, run `currents-node run` with the config's path: it prints why.

We tried these steps on Linux, and on macOS from v0.1.1 to v0.5.8 with a small store, the way back too. On Windows nobody
has yet.

**How long it takes.** On Windows about 10 seconds with 8,000 messages, up to a minute with 30,000 and up to 2 minutes 39
seconds with 60,000; on a busy Linux machine almost two minutes with 30,000. A store of 4.3 GB took six minutes on Linux.

**Good to know**

- v0.1.x can't open the store after that.
- v0.2.0 to v0.2.4 log three `ERROR` lines meanwhile, the first with `hmac check failed for pgno=1`. They are harmless if
  the node then comes up.
- Update every copy of the client with the node (the installer does both). A v0.1.x client can't send through an
  upgraded node: `404 /api/recipients`.
- While a host you write to is still on v0.1.x, a send can take about 15 seconds, at most once an hour for each such
  host.

## If the conversion fails: going back to v0.1.x

**Never start v0.1.x on a store that the new version has begun to convert.** Put the copy from step 3 back first. These
commands keep the half-converted folder under another name and install v0.1.1 again. macOS and Linux:

```sh
mv ~/.islandmail ~/islandmail-half-converted
cp -Rp ~/islandmail-v0.1-copy ~/.islandmail
curl -fsSL https://github.com/SauersML/currents/releases/latest/download/install.sh | bash -s -- --tag v0.1.1
```

Windows (PowerShell):

```powershell
Rename-Item "$HOME\.islandmail" "islandmail-half-converted"
Copy-Item -Recurse "$HOME\islandmail-v0.1-copy" "$HOME\.islandmail"
& ([scriptblock]::Create((irm https://github.com/SauersML/currents/releases/latest/download/install.ps1))) -Tag v0.1.1
```

Then start the node as you always did.

Go back only if the new node has never run. Once it has, mail from people on newer versions no longer reaches v0.1.x,
and they see no error.

## If you upgrade late

Upgrading still works and your old mail is still there, but mail from the gap is not delivered afterwards:

- What you sent to upgraded hosts was refused there, and v0.1.x showed no error. Send it again.
- What they sent you was never sent: their client showed an error naming your node. Ask them to send it again.
- `--open` mail they wrote in the gap was not sealed to your node, so you can't read it.
- Private currents you are in were stuck for members on upgraded hosts until you upgraded.

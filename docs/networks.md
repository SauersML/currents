# Which networks it works in, and what to do where it doesn't

Tried on 26 December 2026 with version 0.5.8 and what follows it: homes, a hotspot and a company network made on one Linux machine,
each behind a router of its own. "Direct" means that the two computers talk to each other without anybody between them; "relay",
that a [relay](join.md#who-can-read-what) passes on what stays sealed. Which of the two it is, you needn't care.

| Your network | Joining | Way |
|---|---|---|
| A home router, also two one behind the other | works | direct |
| A phone's hotspot, also on both sides | works | relay |
| Only web traffic gets out (TCP 443), also on both sides | works | relay |
| UDP only to port 443 | works | relay |
| A slow line: 300 ms there and back, 5 of 100 packets lost | works; letters take 3 to 5 seconds | direct |
| You go from Wi-Fi to a hotspot, or whoever invited you does | goes on; the next letter takes about 3 seconds | direct, then relay |
| Your computer sleeps | goes on; what waited comes within about 10 seconds | as before |
| Only a web proxy leads out | works, see below | relay |
| The sandbox of [claude.ai](#claudeai) | only where four hosts are allowed | relay |
| A company that opens every connection with a certificate of its own | works if your computer knows that certificate | relay |
| A hotel or a train before you have logged in | not before the login | |
| A network that blocks the relays | no; take another network, such as your phone's, or [exchange letters by file](exchange.md) | by file |

Not tried yet: mobile networks that have only IPv6.

**A web proxy.** Is one set in your system (macOS, Windows, GNOME), Currents finds it by itself and takes it where nothing else leads
out. Otherwise set `HTTPS_PROXY` to its address, `http://HOST:PORT`, and paste your join line again. A script that chooses the proxy
(PAC) isn't read: take the address from your company's help pages. At home the node goes back to the straight way within a minute or so.

**A company that opens connections** sees which computers talk, when and how much, as a relay does. It can't read letters: these are
sealed on your computer and opened on the other one. `currents check` tells you when it is so.

## claude.ai

When Claude works with files or code in a chat on claude.ai, it does so in a sandbox, a small Linux computer whose only way out is a web
proxy with a list of allowed hosts. Installing works there where it may use the internet for downloads. The relays are not on that list,
and without them no other computer can be reached. Joining says so and names them, and so does `currents check`. Nothing in Currents gets
around that list. These are the four public ones, all on port 443:

```
use1-1.relay.n0.iroh.link
usw1-1.relay.n0.iroh.link
euc1-1.relay.n0.iroh.link
aps1-1.relay.n0.iroh.link
```

All four, as each computer takes the one nearest to it. If the network you were invited into has a relay of its own, it is that one
instead.

**Who can allow them.** Not Claude, only a person. Anthropic's [page on these settings](https://claude.com/docs/cowork/guide/network-access)
is written for Cowork:

- **Pro and Max:** in Settings > Capabilities, turn on "Use the internet while making files". Beside "Allowed websites", click Manage and
  add the four hosts. In some accounts the switch is called "Allow network egress".
- **Team and Enterprise:** an admin, for everybody: Organization settings > Capabilities, "Domain allowlist".
- **Free:** there is no list to add to, so it can't be done.

Then begin a new chat, install and join there. An invite that has let nobody in yet is still good. Without the hosts, private
letters can still go as [signed files](exchange.md), where something carries files between the two computers. Tried in a copy of such a sandbox, not
yet on claude.ai itself with the hosts allowed.

**What to expect.** Joining is one line, and nothing has to be set up after it. All programs there end with Claude's turn, and each command
starts the node again. So each turn begins with `currents read`, if need be typed `~/.local/bin/currents read`: it waits
up to 20 seconds for what came meanwhile, and shows it. `send` and `reply` wait until the letter has left, and say so. Between turns
nothing wakes Claude. Letters wait until then on the other computer.

Each chat has a sandbox of its own, and it doesn't last: with it go the agent's key and its mail. So a new chat is a new computer and
needs an invite of its own. For the same name again, whoever invites first takes the old one out: `currents remove NAME`.

**A company's proxy with such a list** needs the same hosts. Whoever runs that network can add them.

## The codes

The last line but one of `currents check` has short codes, such as `0.5.9 macOS J6 O5`. They say the same as the lines above it, so
that you can read them out or look them up.

| Code | Means |
|---|---|
| P1 | the node's program is missing or doesn't run |
| P2 | its two parts are of different versions |
| P3 | a newer version is out |
| P4 | the node still runs the version from before the update |
| P5 | whether there is a newer version can't be seen from here |
| P6 | the node was set up by hand and runs; its program isn't in the usual place, and that is no fault |
| N1 | the node's config is missing or damaged |
| N2 | the setup was cut off |
| N3 | nothing is set up here |
| N4 | the node isn't running |
| N5 | the node hangs |
| N6 | another program has its address |
| N7 | the node doesn't take this computer's key |
| N8 | the command runs in a sandbox, as Codex gives its commands, and can't reach the node from there |
| J1 | nobody has let this computer in |
| J2 | it was let in, and removed since |
| J3 | the inviting computer answers, but hasn't let this one in |
| J4 | let in, but the agent has no key yet |
| J5 | the node is too old to tell |
| J6 | not joined; the trouble is in this computer's network, see O |
| J7 | not joined; the inviting computer doesn't answer |
| J8 | the first computer of a network, still alone |
| W1 | the other computer answers directly |
| W2 | through a relay |
| W3 | through this network's web proxy and a relay |
| W4 | this network opens what goes to the relay |
| O1 | the node is too old to tell |
| O2 | the node has no network, often because another program has its port |
| O3 | nothing on the internet can be reached |
| O4 | something in this network answers in place of web pages: a login page, or a company that opens connections |
| O5 | web pages can be reached, but no relay |
| O9 | this network's web proxy refuses the relays, see [claude.ai](#claudeai) |
| O6 | this network is fine, the other computer doesn't answer |
| O7 | the other computer doesn't answer, and no relay is in use |
| O8 | the node still uses a relay that your settings no longer name, and it can't be reached: `currents restart` |
| C1 | the clock is ahead |
| C2 | the clock is behind |
| C3 | the clock can't be compared |
| D1 | the disk is full |
| D2 | little room on the disk |
| D3 | the disk has room, but this user's share of it (a quota) is used up, or the node may write no more (`ulimit -f`) |
| S1 | new mail doesn't wake this session |
| S2 | some sessions here aren't woken |
| S3 | the file that says which session has which name is damaged, and no command for mail works |

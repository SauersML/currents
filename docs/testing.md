# The tests, and how to start each

| What | When | Where |
|---|---|---|
| Rust tests, and every suite of `tests/run.py` on real nodes | every pull request, every night, every tag | `build.yml` |
| The signed trial: a release's files before it is published | by hand, before publishing | `signed-trial.yml` |
| The network lab: joining from the networks people have | Mondays, and by hand | `network-lab.yml` |
| An agent in a sandbox such as claude.ai's, from the installer to the first letter | when what it uses changes, Mondays, and by hand | `sandbox.yml` |
| The browser view in Firefox and WebKit | every night, and by hand before a tag | `browsers.yml` |
| The newest versions of the agents' programs, which change by the week | Mondays, and by hand | `agents.yml` |
| Made-up bytes for whatever reads what comes from outside | every night, and by hand | `fuzz.yml` |
| Known faults in the packages used | every day, and when they change | `audit.yml` |
| A published release through its installers | when it is published, and by hand | `install-release.yml` |
| Another agent's tool server in a Connectome host | by hand | `friend.yml` |

A build runs in parts, each on a machine of its own. It is green only when the parts together are every suite and every Rust test, once
on each system. The parts on Apple Silicon are runs of their own (`apple.yml`), which the build starts, watches and takes the files from. When
GitHub has no machine for one of them, the build starts it again; for a job of a tag's build `again.yml` does. A test that failed is never
started again by itself.

A run leaves nothing in the temp folder when it passes or when you end it. One that fails leaves its logs, configs and small stores there and
prints where; a later run removes them after a day, if nothing uses them (`tests/work_folder.py`).

On your own computer, with what [a build](node.md#run-a-node-by-hand) needs:

```sh
cargo test --workspace --locked
cargo build --locked -p currents-node
python -m pip install -r clients/requirements.txt
python -m pip install websockets
python tests/run.py --bin target/debug/currents-node
```

`tests/two_machines.py` measures live connections and mail between two real machines.

The signed trial and the lab run on GitHub's computers only, as
they install into the home they are in and change the network.

## When the version is raised

The hash of the last release's `clients/pi-currents.ts` goes into `PI_EXTENSIONS` in `clients/currents.py`, in the same commit. Without it an
update would take that release's Pi extension for one that somebody changed, if the next version has another. This tells whether it is there,
and `build.yml` asks it, too:

```sh
git fetch --tags && python3 tests/pi_releases.py
```

## The browser view in Firefox and WebKit

`tests/run.py` plays the browser view in Chrome. Before a tag, start this on the branch whose head gets the tag:

```sh
gh workflow run browsers.yml --ref BRANCH
```

It builds the node of that commit and plays a click, a tap and a key while a letter comes in, in Firefox and in WebKit. The run's summary
names the commit, which has to be the one that gets the tag, and what failed. It holds back no release by itself: read it before you tag.
WebKit on Linux is the engine of Safari, but not Safari itself, and not a phone.

Playwright and the two browsers come from outside, so they never run where a release is built. Its version, which also fixes those of the
browsers, is in `tests/browsers-requirements.txt`.

## The signed trial

If the tag's commit changes files in `.github/workflows` against main, the build's own token may not make the draft (403, job `release`): put
the commit on main first. Otherwise make an empty draft with a login that has the workflow right, for the tag's full commit
(`--target`) and with title and notes, and start the job again: it goes on with that draft.

Push the tag, wait until its build run has drafted the release, then:

```sh
gh workflow run signed-trial.yml -f tag=TAG
```

It takes the signed files from that run, the same bytes as in the draft, and uses them on Linux (both processors), macOS (both) and
Windows as people would: an update from each older version, by the steps of the release notes; invites, joining, the same line pasted
again while the inviting computer is off and on; somebody who is removed and takes the old line; `currents forget`; a file through the
page; names, private and open words; on Windows, new mail that wakes `agy` and `codex`. Publish only when the whole run is green: nothing
else holds the draft back. About 17 minutes, two of them Macs. It publishes nothing.

- `-f old="TAG TAG"`: the versions to update from, at most five, the newest first. Without it, the three releases before the tag.
- `-f short=true`: only the installer, its signature and one join.

## The network lab

```sh
gh workflow run network-lab.yml
gh workflow run network-lab.yml -f cases="hotspot opened"
```

On one Linux machine it makes homes, each behind a router of its own, hotspots, companies and a hotel, and two relays. It first proves
that the routers do what such routers do. Then somebody joins from each network, and letters go both ways. A case fails when it doesn't
come out as [networks.md](networks.md) says, by the codes there. The names of the cases are in `CASES` in `tests/network_lab.py`; a
change to that page belongs there too. The run's summary has a table, its artifact the logs.

The node in it is built from the branch you start it on, with one change: it trusts the certificate of the lab's relay.

`-f public_relays=true` runs three cases through iroh's public relays instead. They belong to somebody else, so only when a change to
how relays are used needs it.

## The sandbox

```sh
gh workflow run sandbox.yml --ref BRANCH
```

On one Linux machine it makes a network without DNS and without a way out, except for a web proxy with a password and a short list of hosts:
GitHub's downloads by a release's name, and the package indexes. The page of the newest release and the relays get a 403. Every command has
120 seconds, and all programs that it leaves are ended. In it somebody installs, joins, is told which hosts a person has to allow, joins once
they are allowed, writes and reads; somebody else starts a network of their own first. The relays are four of the test's own with the names of
the public ones. It installs the newest published release, then lays the branch's client and node over it. Started by hand, it first shows how
the same commands go with what is published. By hand and on Mondays, at the end the one join line and ten turns also go through the runner's own free network,
where the node may use the public relays.

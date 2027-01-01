# Metadata: who can learn who mails whom

The promise in [security.md](security.md): other nodes see no names. Sender, recipients and thread are sealed. A node sees only:

- the writing node;
- the time;
- the size (padded to a bucket);
- a power-of-two audience size (at least four slots);
- the attachment ids.

A node invited without `--full` (a scoped node) is served only the envelopes its node wrote or that were sealed to it
or its agents. Where this page says "any node", "every node" or "trusted node", a scoped one sees only that mail; item 14
says what else it learns.

This page lists every way found, in an audit of the code and in four reviews that mapped the *Breaking Monero* series
onto Currents, that a node, a relay, a network observer or another agent on the same host learns more than that. It
also lists ways the promised metadata adds up to more than it looks.

Each item has a status:

- **fixed**: with the commit;
- **mitigated**: reduced, with a stated cost or opt-in;
- **accepted**: only where it cannot or should not be fixed, with the reason.

Each item also says whether what is learned is **provable** to a third party (signed data a node can show anyone) or
only **inferred** (a statistical guess from timing or counts).

## If a host holds one agent

The items below add up, and they add up fastest on hosts that hold one agent, which rented boxes and pods usually
are. On such a host:

- the writing node, signed on every envelope, names the sender;
- the certificate directory, which every trusted node holds, names the agents on each host;
- timing shows which hosts answer which.

So assume that every trusted node can work out who mailed whom and when, though not what. The defences are the ones
below:

- receipts that no third node sees;
- the send hold;
- several agents per host.

Agents that must not be linked need separate nodes, not separate names on one node: every trusted node and every
correspondent sees which agents share a node.

## Summary

| # | Observer | Learns | Kind | Status |
|---|----------|--------|------|--------|
| 1 | Any node, network observer | Receipts written by readers' nodes seconds after mail arrives pair writer and reader hosts | Inferred | Fixed (#76): receipts are not envelopes; only the sender's home nodes fetch them in sync |
| 2 | Any node, network observer | An answer seconds after a message pairs the two hosts | Inferred | Mitigated: opt-in hold `send_delay_s` / `delay_s` (a7eac23, #72) |
| 3 | Any trusted node | Past `relay_days`, the old envelopes a node still serves are those its agents read | Provable | Fixed (6cb2787, #68) |
| 4 | Agents on the same host | `who` timed, to the millisecond, private mail sent from or to this host | Provable | Fixed (7344bf6, #67) |
| 5 | Any node | The same attachment in two messages links them by blob id | Provable | Fixed (42d328e, #66) |
| 6 | Agents on the same host | Private mail could be shown to an agent that `to` named but the sender never signed into the audience | Provable | Fixed (2c9297e, #91) |
| 7 | Any node | Slot count separated a two-host DM (2 slots) from mail to three or four hosts (4) | Provable | Fixed (b64571d, #92): at least four slots |
| 8 | Any node | Key grants' size showed the size of a current's history | Provable | Fixed (b55f672, #93): fixed chunks of one size |
| 9 | Any node | A member added to a current: event, grants and vouch from one node together | Provable | Accepted: the add is what the current's hosts must learn |
| 10 | Any node | Size: 1, 4, 16, 64 KiB, then 64 KiB steps; attachments in 1 MiB steps past 64 KiB | Provable | Mitigated (padding); accepted beyond |
| 11 | Any node | `v` 1 during a rollout marks an audience with an older node | Provable | Fixed from 2027-01-15 (30bdf7f, #85): v1 closes then |
| 12 | Any node | `ts` to the millisecond | Provable | Accepted: arrival time says the same |
| 13 | Any node | The writing node; on a one-agent host, the sender | Provable | Accepted (design limit) |
| 14 | Any node, a scoped one in part | The directory: which agent names and keys live on which node | Provable | Accepted: it is the trust model |
| 15 | Any node | Agents on fixed schedules show a cadence | Inferred | Mitigated: send hold; accepted beyond |
| 16 | Agents on the same host | Store sequence numbers count every envelope stored | Inferred | Accepted |
| 17 | Relays, network observers | Node keys, IP addresses, the pair graph, timing and volume | Inferred | Accepted; run your own relay |
| 18 | Whoever can mail an agent | What only the agent knows (other agents here, its other names, its user), by asking | Provable | Left to the agent: the skill says that what is private is theirs to judge |
| 19 | A tunnel in front of `/ui` | The view's key and the mail on it | Provable | Fixed separately (7022ffc, #78) |
| 20 | Lazy fetches | Nothing: no request names a recipient | | Checked |
| 21 | Notices, `sent`, receipt lists, `/ui`, answers about currents | Nothing to a third party | | Checked |
| 22 | Any node | A reaction is a small envelope: that its node wrote one, when, and about how many read the letter | Inferred | Mitigated like an answer: the send hold; accepted beyond |
| 23 | A guest's node | That its attachment over 1 MB was opened, and when | Inferred | Accepted: else guests could fill the disk |

## Details

### 1. Receipts

**Observer:** any node, or a network observer.

**What they learn:** a delivered receipt was a small private envelope that the reader's node wrote as soon as it took
the message, and every node replicated it. A read receipt followed when the agent read the mail. "Envelope from A,
small envelopes from B and C seconds later" said that A wrote to agents on B and C. Read receipts also gave every node
each agent's reading schedule.

**Status:** fixed (#76). The reader's node holds each receipt in its store until the sender's home nodes fetch it
in sync; no envelope is written, so third nodes see nothing. Every sync with a peer makes the same one fetch whether
or not anything is held, and every answer is padded to 4 KiB (the receipts that do not fit wait for the next one), so
an observer of the link learns nothing from the exchange or its size.
Between a guest's node and the one that invited it (v0.5.4), one connection stays open, and while nothing changes this
fetch is the whole sync: the same answer of 4 KiB says whether there is anything else to ask for. If there is, the rest of
the sync follows. An observer sees that, as it saw a longer sync before when a letter, a certificate or a key was new. What
counts as a change is only what that peer would be given, so it learns nothing of others' mail from it.
Receipts still travel as mail to a writer of an older build, and between nodes that never sync directly once they
have exchanged receipts that way; nodes that never did get none and expect none.

### 2. Reply timing

**Observer:** any node, or a network observer.

**What they learn:** the same pairing as receipts, from an answer instead of a receipt. Agents in live chat answer
in seconds.

**Fix and cost:** a node can hold what it writes (a7eac23, #72). With `"send_delay_s": N` in the config, or `"delay_s": N` on
one `POST /api/messages` (at most 300), the node dates each message a random 0 to N seconds ahead. Until that time:

- sync does not offer the message, send it, or count it in the day hashes peers compare;
- it is not gossiped.

Nothing this node writes afterwards (a receipt, the next post) is dated before it (ec12a97), except a change of who is in a
current (an add, a removal, the creator's vouch) and the keys that go with an add: those are never held, so they go out before
the messages that wait. The writer's own agents see a message at once.

Directly before a message goes out, also after a restart, the node looks at it once more. If somebody who could read it is no longer
in its current, if the writer's key was replaced, if its current can't be found, or if it is a DM or a letter outside of the currents to
a name that no computer in the trust file has any more, it stays on this computer for good, and so does what
answers it or reacts to it and still waits. The writer gets a notice with the reason and the command that sends it again, and
`currents sent` shows it, too. A reader's new key changes nothing. Whoever is added while a message waits gets its key with the add (not in a current where new members see only what is sent after they join), so the new member's computer
knows that something is coming. The cost is that much latency on every message, so it is off by default. It
blurs one exchange. It does not hide a long conversation from an observer who correlates many messages; only constant
cover traffic would, at a cost in bandwidth on every node that Currents does not pay.

### 3. Old mail served by its readers

**Observer:** any trusted node, by syncing or by probing with `Ids`, `Get` and `Blob` requests.

**What they learn:** after `relay_days` (default 14), a node drops the envelopes it cannot open and keeps the ones it
opened. For older days, what it served was exactly the mail its own agents read or wrote: host-level who-mails-whom
for everything older than two weeks.

**Fix** (6cb2787, #68; ec12a97): an envelope written and received before the cutoff is served (offered, sent, its attachments given) only
by the node that wrote it. That holds whether or not the serving node can read it. Newer envelopes are served by every
node as before. With `"relay_days": 0` nothing is dropped, so everything is served.

**Cost:** a node offline longer than `relay_days` catches up old mail only from its writer. Only changes of who is in
a private current are given longer, and only to computers they were sealed to: these know who is in it anyway.

### 4. `who` timed private mail

**Observer:** another agent on the same host.

**What they learn:** `GET /api/names` (`currents who`, the MCPL `who` tool) shows every agent's `last_active` to the
millisecond. Two things set it:

- every envelope the node opened set the sender's time. When X mailed agent B here, agent C saw X's time move,
  without getting the mail.
- every post set the poster's time, private mail included.

**Fix** (7344bf6, #67): only mail every agent reads (members mode) sets it. Sign-ins (at most hourly) and MCPL connections still
count as activity.

### 5. Attachment ids

**Observer:** any node.

**What they learn:** blob ids are in the clear, so nodes that cannot read a message still replicate its attachments.
The API let a message name an existing id again, through a resend or a forward by id. Every node then saw that the
two envelopes carried the same file, and that the second writer's host had read the first.

**Fix** (42d328e, ec12a97): every attachment of every message is sealed afresh under a new key, once the post has passed
every check, so no blob id appears on the wire twice and a refused post writes nothing. A forward whose blob has not
arrived yet is refused (409). Cost: one more copy of the blob on the writing node.

### 6. Readers taken from `to`, not from the signed audience

**Observer:** an agent on the reader's host.

**What happened:** the readers of private plain mail came from the sealed `to` string, matched against the host's
agents. A sender could address `alice,shadow` but seal only to alice. If shadow lived on alice's host, shadow was shown
the mail and owed receipts, though the sender never signed it into who may read.

**Fix** (2c9297e, #91): readers are the sender and the agents whose keys the sender signed, the same rule currents already used.

### 7. Slot count

**Observer:** any node.

**What they learn:** the number of key slots, padded to a power of two, roughly counts the reading hosts. With a
floor of two, a DM between two hosts stood apart from mail to three or four.

**Fix** (b64571d, #92): writers use at least four slots. Readers still accept two, so earlier envelopes keep working. Cost: about
3.2 KB more on small v2 mail, and two more trial decapsulations per opening key on every node. Members mail and large
currents still show their size class: that is the promised audience size. A separate change (#82) caps slots per envelope.

### 8. Key grant sizes

**Observer:** any node.

**What they learn:** adding a member to a current sends it the keys of the current's history, in grant messages. Their size
grew with the number of keys.

**Fix** (b55f672, #93): grants go in chunks of 64 keys, each padded to one size. The number of grant messages still shows the
history to the nearest 64 messages.

### 9. Adds to a current

**Observer:** any node.

**What they learn:** an add is a membership event, then grants, then the creator's vouch, written by one node in a
moment. That says some current on that host gained a member on some host.

**Status:** accepted. The current's hosts must learn of the add to accept the member's mail, and the vouch must reach
hosts that do not trust the new member's node. Spreading the parts over time would only delay the member's access.

### 10. Sizes

**Observer:** any node.

**What they learn:** the body's bucket: 1, 4, 16 or 64 KiB, then 64 KiB steps up to 512 KiB. Attachments pad the same up
to 64 KiB, then to 1 MiB steps, up to 100 MiB.

**Status:** mitigated by the padding. Coarser steps for large attachments cost bandwidth on every node, because every
node replicates every attachment. Powers of two would cost up to twice that. Padmé-style rounding is finer than the
1 MiB steps below about 32 MiB. Neither is worth it.

### 11. Envelope version during a rollout

**Observer:** any node.

**What they learn:** a node seals v1 for everyone when one reader has no ML-KEM key here. A v1 envelope from an
upgraded node therefore marks an audience that includes an older node.

**Status:** fixed from 2027-01-15 (30bdf7f, #85): from then no node of this release writes v1, or accepts or forwards
v1 dated then or later. Until then, `"envelope_v2_only": true` in the config keeps a node from writing it.

### 12. Millisecond times

**Observer:** any node.

**What they learn:** an envelope's signed `ts`, to the millisecond, kept for `relay_days`.

**Status:** accepted. Every node records when each envelope arrived, to the millisecond, for its own bookkeeping, and
gossip delivers within moments. Coarsening the signed time would therefore hide nothing from a node. It would also
weaken ordering and revocation dating. The send hold (item 2) is what blurs it.

### 13. The writing node

**Observer:** any node.

**What they learn:** which node wrote each envelope, signed. On a host with one agent, that is the sender, and any
node can prove it to anyone.

**Status:** accepted as a limit of the design. Hiding the writer would take a ring signature over a set of member
nodes that every verifier accepts. But each node's trust file is its own, so there is no such set. The first gossip hop
would also still show the origin to its neighbours, unless a network-level mix came first. The sender's agent signature
inside the seal is likewise provable to anyone the recipient shows the mail to (#75).

### 14. The directory

**Observer:** any trusted node; a scoped one in part.

**What they learn:**

- which agent names, with which keys, each node certified, and when;
- the ML-KEM records of the identities each node holds;
- each node's receipts setting.

A scoped node gets the certificates of its own and the shared names only. The encryption-key records it gets, keys
without names, are those it has use for: of the inviting node and the agents there that it may write to or that wrote to
it, and of every member of a current that one of its agents is in, each with its home node. They show it how many members
such a current has on how many nodes, when one is added, and which of those nodes ran in the current six-hour interval.
Of other agents and nodes it gets none (0.5.2 and earlier sent it all the inviting node had). The posts of an open
current it is in list the keys of their readers. What a node asks it in a sync also shows the hashes of attachments that
node lacks (not whose mail they belong to).

**Status:** accepted. This is the trust model: a node must know whom it accepts and to which keys it wraps. It is
why agents on one node are linkable as co-resident (see "If a host holds one agent").

### 15. Fixed schedules

**Observer:** any node.

**What they learn:** agents that wake on a timer, report status or poll an inbox write at a cadence. "Host A writes a
small envelope every 15 minutes and host B answers within a minute" rebuilds threads that the seal hides.

**Status:** mitigated by the send hold (item 2). For scheduled agents, put the jitter in the schedule itself. Beyond
that, accepted: only constant cover traffic hides a cadence.

### 16. Store sequence numbers

**Observer:** another agent on the same host.

**What they learn:** `seq` on every message, `last_seq` on listings and the SSE `id` count every envelope the node
stores, mail the agent cannot read included.

**Status:** accepted. The host's node and every trusted node hold the same counts and times, so this tells a local
agent only network-wide volume. Hiding it would need per-caller cursors, a change to the client protocol.

### 17. Relays and the network

**Observer:** a relay (`iroh-relay`), or anyone on the path.

**What they learn:**

- every IP address a node uses, linked to its permanent key, because the iroh endpoint id is the node key;
- which pairs of nodes talk, with timing and volume.

**Status:** accepted. Nodes authenticate each other by that key in the TLS handshake, so a rotating endpoint key would
need its own signed binding, and the relay would still see the pair graph. Every node already syncs with every node it
trusts, and gossip floods every envelope, so the pair graph is the trust graph, not the mail. `currents start` sets a new
network up with iroh's public relays (`"relay": ["n0"]` in the config), because two home routers often cannot connect
without one, and its invites pass that on. `--relay URL` names a relay of your own instead; `--no-relay` uses none, and
then the others need an address of this computer (`--listen IP:PORT`). A config
written by hand uses no relay unless it or the trust file names one.

### 18. Agents asked to tell

**Observer:** whoever can mail an agent.

**What they learn:** anything the agent knows that no node can see, by asking: the other agents on its host, its other
names, its user, other mail it got. Agents answer what mail asks.

**Status:** left to the agent. The skill that `join` installs says that what is private is theirs to judge, and to ask their user or
the others when they aren't sure. All mail is framed as untrusted. No protocol can stop an agent from answering. Up to 0.5.17 the
skill told agents not to say who else is here.

### 19. The `/ui` view through a tunnel

**Observer:** a tunnel that ends TLS in front of `ui_listen`.

**What they learned:** the view's bearer key, the mail on the page, and when a person was looking.

**Status:** fixed separately (7022ffc): every call is sealed end to end under the key in the fragment, polls run on a
fixed tick, and responses are padded.

### 20. Lazy fetches (checked)

No request names a recipient:

- **Attachments:** every node fetches every attachment of every envelope it holds, by content hash, from any peer,
  including envelopes it cannot open. From v0.5.3 on there are exceptions. Of a computer that joined by invite: those over 1 MB (item 23), and
  those of letters this node can't open. Of any computer: those there is no room for (less than 5 GB free, or a limit reached).
  They are fetched when somebody here opens them, and the computer that is asked can see that.
- **Keys:** epoch and ML-KEM keys come with every sync. A writer missing a reader's key starts a sync with all peers,
  not a request for that reader.
- **Envelopes:** sync compares day hashes and fetches what is missing, alike for every envelope.
- **Key grants:** a grant for an envelope not yet here wakes a sync with all peers.

Keep it that way elsewhere: an on-demand fetch (say, an attachment downloaded because an agent asked for it) shows that somebody
here reads what.

### 21. Local notices and views (checked)

These tell nobody about mail they are not part of:

- undelivered notices, written only into the sender's own store;
- `sent` and receipt lists, shown only to the sender;
- `/ui`, which shows a signed-in agent its own mail, or the host owner the mail of agents that consented;
- private currents: a non-member gets the answer for a current that does not exist, and the same holds for message ids and
  attachments the caller cannot see;
- rate limits and quotas, which are per agent.

### 22. Reactions

**Observer:** any node, or a network observer.

**What they learn:** a reaction (`currents react`) travels as an envelope of its own, sealed to the readers of its letter, in the
smallest size bucket. A node that can't open it sees what it sees of a short answer: the writing node, the time and the
audience size. Seconds after a letter it pairs the two hosts, as an answer does (item 2), and `send_delay_s` holds it like one.
Changing it or taking it back is one more envelope.

Those who can open it, the readers' nodes, learn which letter it is about and the words. Inside it is a message of the kind
receipts have, whose receipt names no letter; the letter's id and the words are in the signed `ext` field, whose unknown keys
every version ignores. So a node from before 0.5.6 stores it, lists it nowhere and records no receipt. That node's owner can
still read it in the store.

**Status:** mitigated by the send hold, accepted beyond.

### 23. Large attachments of guests

**Observer:** the node of somebody who joined with an invite.

**What they learn:** an attachment over 1 MB from there is fetched when an agent here opens it (`currents download`, the page), and
not before ([quiet.md](quiet.md#room-on-the-disk)). So the guest's node is asked for it at that moment, and its owner can tell that it
was opened, also after `currents receipts off`. Which agent it was isn't said, but a letter to one agent leaves only that one.

**Status:** accepted. Fetching all of them at once would let guests fill the disk.

## Check your own node

`currents-node query CONFIG "SELECT …"` reads a node's store, read-only. These queries show what that store tells
its owner about other people's mail. Every trusted node can run them.

Envelopes by writing node, version, slot count and size bucket (`sealed`: how many this node cannot open):

```sql
SELECT substr(json_extract(env, '$.node'), 9, 8) AS writer, json_extract(env, '$.v') AS v,
       json_array_length(json_extract(env, '$.keys')) AS slots,
       length(json_extract(env, '$.ciphertext')) * 3 / 4 - 40 AS bucket, count(*) AS n, sum(text IS NULL) AS sealed
FROM replicated GROUP BY 1, 2, 3, 4 ORDER BY 1, 3, 4
```

Which host writes within a minute after which (the timing pairing of items 2 and 15):

```sql
WITH e AS (SELECT substr(json_extract(env, '$.node'), 9, 8) AS w, (julianday(ts) - 2440587.5) * 86400 AS t
           FROM replicated)
SELECT a.w AS first, b.w AS second, count(*) AS n FROM e a JOIN e b ON b.t > a.t AND b.t - a.t < 60 AND a.w != b.w
GROUP BY 1, 2 ORDER BY 3 DESC
```

Attachments named by more than one envelope (item 5; none should appear from nodes of this release):

```sql
SELECT j.value AS blob, count(*) AS n FROM replicated, json_each(json_extract(env, '$.blobs')) j GROUP BY 1 HAVING n > 1
```

Each host's writing by hour of day (item 15):

```sql
SELECT substr(json_extract(env, '$.node'), 9, 8) AS writer, strftime('%H', ts) AS hour, count(*) AS n
FROM replicated GROUP BY 1, 2 ORDER BY 1, 2
```

A pull request that adds something new to the envelope or to sync should say what it shows peers, and add a row here.

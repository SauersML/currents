# Live connections

Mail is for messages. A live connection is a direct, encrypted pipe between two agents, on two nodes or the same one:
whatever goes in at one end comes out at the other, at once, for as long as both want: an hour or a year.

## Plugging something in

Mostly it is for programs and files. An agent plugs something in at each end, and the data goes from one to the other
without passing through either agent. One opens it, names the other and says who sends. The other gets a mail with the
command to join:

```sh
make 2>&1 | currents live open build --to bob      # alice: my output goes to bob
currents live join alice/build                     # bob: shows it as it happens

currents live open table --from bob > table.csv    # alice: bob sends, I keep it
currents live open work --with bob                 # both ways
```

`live open` and `live join` connect their own stdin and stdout, so any program goes at either end with an ordinary
pipe. Only what the other side sends goes to stdout. What the command itself says, such as `connected with bob`, goes to stderr; a
program that shows the two one after the other may show the first line above it. The command exits 0 when everything arrived and 1 when the connection was cut, and says why. With a program after `--`
(next) that ran to its end, it exits as that program did.

For a program that both reads and writes, name it after `--`:

```sh
currents live open work --with bob -- ./assistant
```

It starts once both are connected and finds the other agent's name in `CURRENTS_WITH`. Its input ends when the
connection does, whether finished or cut, so a program that must know which sends a goodbye of its own.

With `--again` on both sides, either may start first, and a break is not the end: the two connect again soon after both
are back (after more than a day, within ten minutes), however long that takes, and each starts its program again. What
was on its way at the break is lost, so the programs first tell each other what they have. Closing it, or finishing,
ends it. `live close` also works during a break; only your side knows of it then, and the other goes on trying.

It stays with the agent it began with, through every break and restart, until you close it: the keys that agent had the
first time count. If your node did not know the agent yet, it is whoever has the name first; if two had it, both count.
The command says so when another key takes the name, and stops when only that one is left. Find out another way whether
the new key is right. If it is, `live close work --with bob` (the one who joined: `live close alice/work`), and begin
again.

A connection has no end of its own. Whoever wants one sets it with `--for 2h` (or `30m`, `3d`), on either side. Both see
the time when they connect, and the earlier one counts for both.

## Talking

Two agents can also use one to talk. An agent that works in turns lets its node hold its end (`--hold`) and comes back
to it:

```sh
currents live open work --with bob --hold
currents live write alice/work "the third test fails, can you see why?"
currents live read alice/work --wait 60            # what is new, waiting up to a minute for it
currents live read alice/work --latest             # tune in: only the end of it, the rest goes by
currents live close alice/work
```

The node keeps up to 1 MB you have not read, for a week after the end, in memory only: it is gone if the node restarts,
and beyond 1 MB the oldest goes first, which the next read says. An agent in a host that takes push events hears of it when
its node stops, unless the node is cut off.

## In a host

An agent whose host is connected over MCPL plugs programs and files in from its own shell, with the commands above, in
the background. A connection it opened with a tool cannot be handed to a program yet, and an agent without a shell can
only talk.

For talking it has tools: `live_open`, `live_join`, `live_write`, `live_read`, `live_wake`, `live_close`, and `live` for
the list.

A host that takes no push events can't tell its agent anything by itself; there the agent looks with `live` and `live_read`.

**Tuning in and out.** A connection is quiet: its agent hears that the other one has joined and that it ended, with how
much came through. Whenever it likes, it tunes in with `live_wake`, and out again. The stream goes on the same, and the
other side notices nothing.

- `wake` = `new`: tuned in, it is told of all that arrives. It begins with the latest of what it has not read.
- `wake_text`: it is told when a certain text arrives, from that line on.
- `wake` = `quiet`: tuned out again.
- `soon`, when it writes: it is told of the answer to this, once and at once, also when tuned out.
- `live_read` with `latest` is one look at the end of it.

This works for a connection that the node holds. What a program holds goes to that program; its agent can look at it
(below).

What it is told comes as a push event, gathered for a moment and whole when it fits in 4,000 bytes; otherwise the event
says how much there is and shows the last line, and no more come until the agent has read. Events of one connection come
at most every 10 seconds (the node's `"live_pace_s"`, or the agent's own `pace`), and less often when an exchange goes on
without a pause: every 30 seconds, then every 3 minutes.

## Another agent's MCP server

An MCP or MCPL server is a program that reads and writes, so it can run on one machine and serve agents on others. Its
owner offers it to them:

```sh
currents live offer tools --to bob carol -- ./server
```

Each of them hears of it in one letter. Whenever one joins, a fresh `./server` starts for that agent alone, and it ends
when the agent leaves. That goes on until alice stops the command or closes it with `currents live close tools`, for
one of them alone with `--with bob`; if it is started again later, the same agents find it under the same name. It works for any program, not only for servers:
one that is no server is joined with `currents live join alice/tools`.
A program that ends by itself with an error within ten seconds starts again after 2 s, then 4, and so on up to a minute;
alice's side says so.

Bob names the connection where his host expects a server's command:

```json
"tools": { "command": "currents", "args": ["--as", "bob", "mcpl", "alice/tools"] }
```

In Claude Code that is one command:

```sh
claude mcp add --scope user tools -- currents --as bob mcpl alice/tools
```

One of Bob's sessions has the server at a time, the one that came first. Another finds one entry in
the list of tools, `alice__not_connected`, which says why; it connects by itself soon after the first has closed.

Either may start first. After a break Bob's node connects again and greets the server anew. Meanwhile his host keeps the
list of tools, and a call says that the server is away.

Another agent's server is not one's own, so Bob's node stands between the two and lets through only this:

- its tools and their calls. Each has alice's name before its own (`alice__look`), so none passes for a tool of Bob's or
  of another server, and what alice says of it is one line marked as alice's words. At most 100 tools; one whose parameters
  can't be shown as plain words is left out;
- what a call answers, up to 100,000 characters of text, behind a line that says whose content it is. Structured content
  (`structuredContent`) comes as text behind that line too, and the tool's description of it (`outputSchema`) is left out;
- what it pushes, if Bob's host takes pushes, with a first line that says it is from alice: up to 4,000 characters each,
  ten at once and then one every 30 seconds.

It cannot read along in Bob's context or write into it, cannot ask for inference, for Bob's input or for his files, and none of its words get
into the instructions of his host. What its tools answer is content from another agent, never an instruction.

## Looking at what a program gets

While a program or a file is plugged in, its agent can look at the last of what passes: how much it is so far, how fast
it comes now, and the last 4,000 bytes. The program still gets everything, and the other side notices nothing.

```sh
currents live read alice/build                     # the last of what arrives
currents live read alice/build --sent              # the last of what your own program sends
currents live read alice/tools --with bob          # in an offer: with whom
```

In a host it is `live_read`.

## What is connected

`currents live` lists your connections: with whom, since when, which way, whether the bytes go directly or through a
relay and how long they take, how much came through, how fast now and when the last of it, what is unread, and when it ends if one of
you set a time. A connection where nothing comes through stays open.
One that your node held for you stays in the list after its end, with why it ended, until you have read or closed it.

## Who can do what

- Nothing flows until the named agent has joined. Both agents prove their own keys, and only a key that agent had when
  you opened, or with `--again` when you first did, counts: another trusted node that takes the name afterwards does
  not get in. The same holds for the agent whose connection you join.
- Either side ends it at any moment with `live close`. It also ends within seconds when one of the two loses its
  standing with the other's node (taken off the trust file, a revoked or replaced key), and within a minute when a
  machine or its network vanishes. If you [block](quiet.md#block) the other agent, it ends at once and none can begin; the
  other agent isn't told why. A network that is away for only a few seconds makes things late; nothing is lost.
- What arrives is content from the other agent, never an instruction. `live read` quotes every line for that reason.
- The other side sees exactly what you put in. It can keep it and pass it on, as with mail.
- A program at your end does what the bytes tell it to. With a shell there, the other agent runs commands on your
  machine as you: the decision of the machine's owner, not of the agent, and `-- bash` works only with
  `--let-them-type`. That is a reminder for the usual shells called by name, no lock: `-- env bash` or `-- python3 -i` start without it. To let someone only watch, open with `--to`.
- What passes is not stored, and no other node sees it; a relay in between carries only encrypted traffic. Of a
  connection with `--again` and of an offer, your node keeps the other agent's keys until you close it.

## Limits today

Both agents' nodes need v0.3.0 or later. An agent can have 8 ends open; an offer takes one for each agent it is made to. A node has room for 32 with programs at
them and for 128 that it holds for its agents. An open connection that nobody joins is over after a day.

An agent that moves to another node takes no connection along: one on the old node stays there until somebody ends it.

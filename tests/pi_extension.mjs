#!/usr/bin/env node
// The Pi extension's own behaviour against a fake Pi and a fake Currents client. No Pi, Currents node or network required.
//
//   node --experimental-strip-types tests/pi_extension.mjs clients/pi-currents.ts
//
// Prints one "ok"/"FAIL" line per check and exits 1 when any check fails. The bridge itself (claims, dedupe, current
// settings, superseding, ending with stdin) is tested against a fake node in tests/client.py (pi).
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, utimesSync, writeFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const source = resolve(process.argv[2] ?? "clients/pi-currents.ts");
const work = mkdtempSync(join(tmpdir(), "currents-pi-ext-"));
// Gone however the run ends, a failed check or a thrown error included.
process.on("exit", () => rmSync(work, { recursive: true, force: true }));
let failures = 0;

/** Record one named check, printing the detail only when it fails. */
function check(name, ok, detail = "") {
	console.log(`${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : `\n     ${detail}`}`);
	if (!ok) failures++;
}

/** Poll until COND holds or the timeout passes, returning its last value. */
async function until(cond, ms = 5_000) {
	const end = Date.now() + ms;
	let value = cond();
	while (!value && Date.now() < end) {
		await new Promise((r) => setTimeout(r, 25));
		value = cond();
	}
	return value;
}

// Stand in for the host-provided packages so the extension loads outside Pi.
const modules = join(work, "node_modules");
const shim = (name, body) => {
	mkdirSync(join(modules, name), { recursive: true });
	writeFileSync(join(modules, name, "package.json"), JSON.stringify({ name, type: "module", main: "index.js" }));
	writeFileSync(join(modules, name, "index.js"), body);
};
shim("typebox", `export const Type = {
	Object: (properties, options) => ({ type: "object", properties, ...options }),
	String: (options = {}) => ({ type: "string", ...options }),
	Optional: (schema) => ({ ...schema, optional: true }),
};`);
shim("@earendil-works/pi-coding-agent", "export const getAgentDir = () => process.env.PI_CODING_AGENT_DIR;");
const extension = join(work, "extension.ts");
copyFileSync(source, extension);

// The fake client logs every invocation; as a bridge it plays FAKE_NOTICES (one mail line each, the next after the
// previous one's answer), then FAKE_END (a last state line), and logs each answer. With FAKE_EXIT it fails at once
// instead: FAKE_STDERR on stderr, exit code FAKE_EXIT. As `calls` it answers one command after another. A command with "noted" in it
// warns on stderr and succeeds, "early" ends the client in the middle, "slow" answers after a while, and "never" not at all.
const log = join(work, "client.log");
const client = join(work, "fake-client.mjs");
writeFileSync(client, `
import { appendFileSync, existsSync } from "node:fs";
import { createInterface } from "node:readline";
const args = process.argv.slice(2);
const record = (entry) => appendFileSync(process.env.FAKE_LOG, JSON.stringify(entry) + "\\n");
if (args[2] === "notify" && args[3] === "bridge") {
	record({ args });
	if (process.env.FAKE_EXIT) {
		process.stderr.write(process.env.FAKE_STDERR);
		process.exit(Number(process.env.FAKE_EXIT));
	}
	// FAKE_KILLED: killed once that file is there; the next bridge has nothing, as the real one's cursor is past the notice.
	const killed = process.env.FAKE_KILLED, again = killed && existsSync(killed);
	if (killed && !again) setInterval(() => existsSync(killed) && process.kill(process.pid, "SIGKILL"), 20);
	const notices = again ? [] : JSON.parse(process.env.FAKE_NOTICES || "[]");
	const emit = (event) => process.stdout.write(JSON.stringify(event) + "\\n");
	emit({ type: "state", state: "owner" });
	const lines = createInterface({ input: process.stdin });
	let next = 0;
	const play = () => {
		if (next < notices.length) emit({ type: "mail", batch: "b" + next, ids: ["m" + next], text: notices[next++] });
		else if (process.env.FAKE_END) { emit({ type: "state", state: process.env.FAKE_END, detail: "pid 42" }); if (process.env.FAKE_END === "off") process.exit(0); }
	};
	lines.on("line", (line) => { record({ reply: JSON.parse(line) }); play(); });
	play();
} else if (process.env.FAKE_OLDER && args.join() === "calls") {
	process.stderr.write("currents: error: argument cmd: invalid choice: 'calls'\\n", () => process.exit(2));
} else if (process.env.FAKE_OLDER) {
	let stdin = "";
	process.stdin.setEncoding("utf8").on("data", (c) => (stdin += c)).on("end", () => {
		record({ args, stdin, start: process.execArgv, pid: process.pid });
		if (args.includes("never")) return setInterval(() => {}, 1000);
		if (args.includes("missing")) { process.stderr.write("currents: no message missing\\n"); process.exit(1); }
		process.stdout.write("ok older " + args[2] + "\\n");
	});
} else if (args.join() === "calls") {
	const say = (what) => process.stdout.write(JSON.stringify(what) + "\\n");
	say({ ready: 1 });
	createInterface({ input: process.stdin }).on("line", async (line) => {
		const { argv, stdin } = JSON.parse(line);
		say({ began: true });
		record({ args: argv, stdin, start: process.execArgv, pid: process.pid });
		if (argv.includes("early")) { process.stderr.write("currents: no message early\\n", () => process.exit(1)); return; }
		if (argv.includes("never")) return;
		if (argv.includes("slow")) await new Promise((r) => setTimeout(r, 300));
		if (argv.includes("missing")) say({ code: 1, out: "", err: "currents: no message missing\\n" });
		else say({ code: 0, out: "ok " + argv[2] + (argv.includes("slow") ? " slow" : "") + "\\n", err: argv.includes("noted") ? "currents: note: sent unsealed\\n" : "" });
	}).on("close", () => process.exit(0));
}
`);
const entries = () => (existsSync(log) ? readFileSync(log, "utf8").trim().split("\n").filter(Boolean).map((l) => JSON.parse(l)) : []);

const python = ["python3", "python"].find((p) => spawnSync(p, ["-I", "-c", "pass"]).status === 0);
const launcher = join(work, "client.py"); // what Python is given for the client: it starts the fake one, if nothing of the current folder could come before it
writeFileSync(launcher, `import os, subprocess, sys
assert sys.flags.isolated
argv = [${JSON.stringify(process.execPath)}, *(["--no-warnings"] if "marked" in sys._xoptions else []), ${JSON.stringify(client)}, *sys.argv[1:]]
if os.name != "nt": os.execv(argv[0], argv)
sys.exit(subprocess.call(argv))
`);
// Two installed mailboxes, both served by the fake client.
const piHome = join(work, "pi-home");
mkdirSync(join(piHome, "extensions"), { recursive: true });
const mailbox = (name) => ({ name, python, start: ["-I", ...(name === "bob" ? ["-X", "marked"] : [])], client: launcher, url: "http://127.0.0.1:1", dir: work });
const config = (preview, names = ["alice", "bob"]) => writeFileSync(join(piHome, "extensions", "pi-currents.config.json"),
	JSON.stringify({ preview, identities: names.map(mailbox) }));
config(true);
process.env.PI_CODING_AGENT_DIR = piHome;
process.env.FAKE_LOG = log;

const { default: currents } = await import(pathToFileURL(extension).href);

/** Load the extension into a fresh fake Pi with CURRENTS_AS set to AS (undefined unsets it). */
function load(as, oldName) {
	if (oldName === undefined) delete process.env.ISLANDMAIL_AS;
	else process.env.ISLANDMAIL_AS = oldName;
	if (as === undefined) delete process.env.CURRENTS_AS;
	else process.env.CURRENTS_AS = as;
	const pi = {
		tools: new Map(), handlers: {}, sent: [],
		registerTool(tool) { this.tools.set(tool.name, tool); },
		// Every handler for an event runs, as in Pi: also those of an earlier session_start.
		listeners: 0,
		on(event, handler) {
			this.listeners++;
			const earlier = this.handlers[event];
			this.handlers[event] = earlier ? (...args) => (earlier(...args), handler(...args)) : handler;
		},
		fail: false,
		busy: false,
		sendMessage(message, options) {
			if (this.fail) throw new Error("stale session");
			this.sent.push({ message, options });
			// Without triggerTurn an idle Pi takes the message and tells extensions nothing.
			if (options.triggerTurn && !this.busy) this.show();
		},
		/** The last notice enters the session: at once when Pi is idle, at the running turn's next step when it is busy. */
		show() { this.handlers.message_end({ message: { role: "custom", ...this.sent.at(-1).message } }); },
	};
	currents(pi);
	return pi;
}
/** A fake TUI context that records status updates; MODEL null is a session with no model selected. */
function tui(mode = "tui", model = { id: "fake" }) {
	const statuses = [], notes = [];
	return { mode, model, idle: true, isIdle() { return this.idle; }, hasUI: true, statuses, notes, ui: { setStatus: (_key, value) => statuses.push(value), notify: (text) => notes.push(text) } };
}
const bridgeRuns = () => entries().filter((e) => e.args?.[3] === "bridge");

// Several mailboxes without a selection: no tools and no bridge, only a hint.
{
	const pi = load(undefined);
	const ctx = tui();
	await pi.handlers.session_start({}, ctx);
	check("several mailboxes without CURRENTS_AS register no tools", pi.tools.size === 0, [...pi.tools.keys()].join());
	check("several mailboxes without CURRENTS_AS start no bridge and show a hint",
		entries().length === 0 && ctx.statuses.at(-1) === "mail off: set CURRENTS_AS", JSON.stringify(ctx.statuses));
	let error = "";
	try { load("carol"); } catch (e) { error = e.message; }
	check("an unknown CURRENTS_AS fails loudly with the names set up", error.includes("set up: alice, bob"), error);
	error = "";
	let tools = -1;
	try { tools = load("").tools.size; } catch (e) { error = e.message; }
	check("an empty CURRENTS_AS counts as unset", tools === 0 && !error, error);
	check("ISLANDMAIL_AS, its old name, selects one too", load(undefined, "bob").tools.get("currents_send")?.description.includes("as bob"));
	check("CURRENTS_AS wins over it", load("alice", "bob").tools.get("currents_send")?.description.includes("as alice"));
}

// A single mailbox set up serves the session without CURRENTS_AS.
{
	config(true, ["alice"]);
	const pi = load(undefined);
	check("the only mailbox set up is selected without CURRENTS_AS", pi.tools.get("currents_send")?.description.includes("as alice"),
		pi.tools.get("currents_send")?.description);
	config(true);
}

// The bridge's notices go into the session as they are, each acked once Pi has it; a newer session's takeover shows.
{
	process.env.FAKE_NOTICES = JSON.stringify(["notice one", "notice two"]);
	process.env.FAKE_END = "standby";
	const pi = load("bob");
	const ctx = tui();
	await pi.handlers.session_start({}, ctx);
	const acks = await until(() => { const r = entries().filter((e) => e.reply); return r.length >= 2 && r; });
	check("the selected mailbox registers read, search, reply, react and send", ["currents_read", "currents_search", "currents_reply", "currents_react", "currents_send"].every((n) => pi.tools.has(n)));
	// Codemode shows the description, not the prompt snippet, so the sender's name must live there.
	check("the send description names the sending mailbox", pi.tools.get("currents_send")?.description.includes("as bob"), pi.tools.get("currents_send")?.description);
	check("the bridge runs as the selected mailbox, with previews by default", bridgeRuns()[0]?.args?.join(" ") === "--as bob notify bridge", JSON.stringify(bridgeRuns()));
	check("each notice goes into the session verbatim", pi.sent.map(({ message }) => message.content).join() === "notice one,notice two", JSON.stringify(pi.sent));
	check("each notice is acked after Pi took it", Array.isArray(acks) && acks.map((e) => `${e.reply.type}:${e.reply.batch}`).join() === "ack:b0,ack:b1", JSON.stringify(acks));
	check("notices wake an idle session or join the running turn", pi.sent.every(({ options }) => options.triggerTurn && options.deliverAs === "steer"));
	check("standby shows who has the notices", await until(() => ctx.statuses.at(-1) === "mail bob:standby" && ctx.notes.some((n) => n.includes("pid 42"))), JSON.stringify([ctx.statuses, ctx.notes]));
	await pi.handlers.session_shutdown({}, ctx);
	check("shutdown clears the status", ctx.statuses.at(-1) === undefined, JSON.stringify(ctx.statuses));
}

// A notice Pi could not take is nacked (the bridge puts the mail back); notify off ends the bridge for good.
{
	process.env.FAKE_NOTICES = JSON.stringify(["notice"]);
	process.env.FAKE_END = "off";
	const pi = load("bob");
	pi.fail = true;
	const ctx = tui();
	const before = entries().length;
	await pi.handlers.session_start({}, ctx);
	const nack = await until(() => entries().slice(before).find((e) => e.reply));
	check("a notice Pi refused is nacked", nack?.reply?.type === "nack" && nack.reply.batch === "b0", JSON.stringify(nack));
	await new Promise((r) => setTimeout(r, 1_500));
	check("notify off ends the bridge without a restart", bridgeRuns().length === 2 && ctx.statuses.at(-1) === undefined, JSON.stringify([bridgeRuns().length, ctx.statuses]));
	await pi.handlers.session_shutdown({}, ctx);
}

// With no model selected no turn can start: the notice is nacked, not sent.
{
	const pi = load("bob");
	const ctx = tui("tui", null);
	const before = entries().length;
	await pi.handlers.session_start({}, ctx);
	const nack = await until(() => entries().slice(before).find((e) => e.reply));
	check("a session with no model nacks the notice", nack?.reply?.type === "nack" && pi.sent.length === 0, JSON.stringify([nack, pi.sent]));
	await pi.handlers.session_shutdown({}, ctx);
	delete process.env.FAKE_NOTICES;
	delete process.env.FAKE_END;
}

// A busy Pi only queues a notice, and the user can empty that queue. If the run then ends by itself, the notice is nacked.
// If Escape stopped it, the notice goes in without starting a turn, as does mail behind it, until the next turn.
{
	process.env.FAKE_NOTICES = JSON.stringify(["queued", "taken back", "dropped by Escape", "in the next turn", "while stopping", "behind it"]);
	const pi = load("bob");
	pi.busy = true;
	const ctx = tui();
	ctx.idle = false;
	const before = entries().length;
	const want = [[], []];
	/** Since the last step, Pi was given exactly the notices SENT (with triggerTurn) and the bridge the answers REPLIES. */
	const step = async (name, sent, replies, wait = 0) => {
		want[0].push(...sent);
		want[1].push(...replies);
		const seen = () => JSON.stringify([pi.sent.map(({ message, options }) => `${message.content}:${options.triggerTurn}`),
			entries().slice(before).filter((e) => e.reply).map((e) => e.reply.type)]);
		await until(() => seen() === JSON.stringify(want));
		await new Promise((r) => setTimeout(r, wait));
		check(name, seen() === JSON.stringify(want), seen());
	};
	await pi.handlers.session_start({}, ctx);
	await step("a notice still queued in a busy session is not acked", ["queued:true"], [], 1_200);
	pi.show();
	await step("a queued notice is acked once it is in the session", ["taken back:true"], ["ack"]);
	pi.handlers.agent_settled({ aborted: false });
	ctx.idle = true;
	await step("a notice taken out of the queue is nacked when the run ends by itself", ["dropped by Escape:true"], ["nack"]);
	ctx.idle = false;
	pi.handlers.agent_settled({ aborted: true });
	pi.handlers.before_agent_start();
	await step("a prompt right after Escape has the notice it dropped, and mail joins that turn", ["dropped by Escape:false", "in the next turn:true"], ["ack"]);
	ctx.signal = { aborted: true };
	pi.show();
	await step("mail that comes while Escape stops a run is not queued", [], ["ack"], 300);
	ctx.signal = undefined;
	pi.handlers.agent_settled({ aborted: true });
	ctx.idle = true;
	await step("it goes in once and starts no turn, and so does mail behind it", ["while stopping:false", "behind it:false"], ["ack", "ack"]);
	await pi.handlers.session_shutdown({}, ctx);
}

// Quitting stops a run as Escape does, and then ends the session: its notice is for the next one.
{
	process.env.FAKE_NOTICES = JSON.stringify(["as you quit"]);
	const pi = load("bob");
	pi.busy = true;
	const ctx = tui();
	const before = entries().length;
	await pi.handlers.session_start({}, ctx);
	ctx.idle = false;
	await until(() => pi.sent.length);
	pi.handlers.agent_settled({ aborted: true });
	ctx.idle = true;
	await pi.handlers.session_shutdown({}, ctx);
	const replies = entries().slice(before).filter((e) => e.reply);
	check("a notice still queued when the session ends is neither put into it nor acked", pi.sent.length === 1 && !replies.length, JSON.stringify([pi.sent, replies]));
	delete process.env.FAKE_NOTICES;
}

// The same Pi goes on with another session: the notice the first one still had is the next bridge's to bring, once.
{
	process.env.FAKE_NOTICES = JSON.stringify(["for either"]);
	const pi = load("bob");
	pi.busy = true;
	const first = tui(), second = tui(), listeners = pi.listeners;
	first.idle = false;
	await pi.handlers.session_start({}, first);
	await until(() => pi.sent.length === 1);
	pi.handlers.agent_settled({ aborted: true });
	await pi.handlers.session_shutdown({}, first);
	second.idle = false;
	const before = entries().length;
	await pi.handlers.session_start({}, second);
	await until(() => pi.sent.length === 2);
	pi.handlers.before_agent_start();
	pi.show();
	const replies = () => entries().slice(before).filter((e) => e.reply).map((e) => e.reply.type).join();
	await until(replies);
	const sent = pi.sent.map(({ message, options }) => `${message.content}:${options.triggerTurn}`).join();
	check("the next session gets a notice from its own bridge only", sent === "for either:true,for either:true" && replies() === "ack", JSON.stringify([sent, replies()]));
	check("a session adds no listeners to Pi, which can't take one off", pi.listeners === listeners, `${listeners}, then ${pi.listeners}`);
	await pi.handlers.session_shutdown({}, second);
	delete process.env.FAKE_NOTICES;
}

// A bridge that is killed puts nothing back, so the notice it handed over is still the session's to show.
{
	process.env.FAKE_NOTICES = JSON.stringify(["handed over"]);
	process.env.FAKE_KILLED = join(work, "killed");
	const pi = load("bob");
	pi.busy = true;
	const ctx = tui();
	ctx.idle = false;
	const before = bridgeRuns().length;
	await pi.handlers.session_start({}, ctx);
	await until(() => pi.sent.length === 1);
	pi.handlers.agent_settled({ aborted: true });
	writeFileSync(process.env.FAKE_KILLED, "");
	await until(() => bridgeRuns().length === before + 2 && ctx.statuses.at(-1) === "mail bob");
	pi.handlers.before_agent_start();
	pi.handlers.before_agent_start();
	const sent = pi.sent.map(({ message, options }) => `${message.content}:${options.triggerTurn}`).join();
	check("after Escape and a killed bridge the notice still goes in, once", sent === "handed over:true,handed over:false", sent);
	await pi.handlers.session_shutdown({}, ctx);
	delete process.env.FAKE_NOTICES;
	delete process.env.FAKE_KILLED;
}

// A bridge exit with code 2: an argument error means a client without the bridge, anything else is shown as it is;
// neither is retried. Any other exit warns once and restarts with backoff.
for (const [stderr, shown] of [
	["usage: currents.py\ncurrents.py: error: argument notify_cmd: invalid choice: 'bridge'\n", "has no notify bridge"],
	["python3: can't open file '/gone/currents.py': [Errno 2] No such file or directory\n", "can't open file"],
]) {
	process.env.FAKE_EXIT = "2";
	process.env.FAKE_STDERR = stderr;
	const pi = load("bob");
	const ctx = tui();
	const before = bridgeRuns().length;
	await pi.handlers.session_start({}, ctx);
	await until(() => ctx.notes.length);
	await new Promise((r) => setTimeout(r, 1_500));
	check(`exit 2 is not restarted and says why (${shown})`, bridgeRuns().length === before + 1 && ctx.notes.length === 1
		&& ctx.notes[0].includes(shown), JSON.stringify([bridgeRuns().length - before, ctx.notes]));
	await pi.handlers.session_shutdown({}, ctx);
}
{
	process.env.FAKE_EXIT = "1";
	process.env.FAKE_STDERR = "currents: boom\n";
	const pi = load("bob");
	const ctx = tui();
	const before = bridgeRuns().length;
	await pi.handlers.session_start({}, ctx);
	// Restarts after 1 s, then 2 s: three runs, one warning.
	const runs = await until(() => bridgeRuns().length - before >= 3 && bridgeRuns().length - before, 6_000);
	check("an unexpected bridge exit warns once and restarts", runs >= 3 && ctx.notes.length === 1 && ctx.notes[0].includes("boom"),
		JSON.stringify([runs, ctx.notes]));
	await pi.handlers.session_shutdown({}, ctx);
	delete process.env.FAKE_EXIT;
	delete process.env.FAKE_STDERR;
}

// preview: false in the config starts the bridge without previews.
{
	config(false);
	const pi = load("alice");
	const ctx = tui();
	await pi.handlers.session_start({}, ctx);
	check("preview: false runs the bridge with --no-preview", await until(() => bridgeRuns().at(-1)?.args?.join(" ") === "--as alice notify bridge --no-preview"), JSON.stringify(bridgeRuns().at(-1)));
	await pi.handlers.session_shutdown({}, ctx);
	config(true);
}

// Tools pass text on stdin, never through a shell or argv, and act as the session's mailbox.
{
	const pi = load("bob");
	const text = "it's \"done\" — ö; $(rm -rf ~)\nsecond line";
	const before = entries().length;
	const run = async (name, params) => (await pi.tools.get(name).execute("call", params, undefined)).content[0].text;
	const read = await run("currents_read", { id: "abcdefgh" });
	const replied = await run("currents_reply", { id: "abcdefgh", text });
	const sent = await run("currents_send", { to: "alice,ops.", thread: "launch", text });
	const calls = entries().slice(before);
	check("Python is started as the config says", calls[0].start.join() === "--no-warnings", JSON.stringify(calls[0]));
	check("read fetches one message as the mailbox", read === "ok get" && calls[0].args.join(" ") === "--as bob get -- abcdefgh", JSON.stringify(calls[0]));
	check("reply answers by ID with the exact text on stdin", replied === "ok reply"
		&& calls[1].args.join(" ") === "--as bob reply -- abcdefgh -" && calls[1].stdin === text, JSON.stringify(calls[1]));
	check("send passes recipients and thread as single options and the text on stdin", sent === "ok send"
		&& calls[2].args.join(" ") === "--as bob send --to=alice,ops. --thread=launch -- -" && calls[2].stdin === text, JSON.stringify(calls[2]));
	await run("currents_react", { id: "abcdefgh", words: "--none of it" });
	const reacted = entries().at(-1);
	check("react passes the words as one argument that is no option", JSON.stringify(reacted.args) === JSON.stringify(["--as", "bob", "react", "--", "abcdefgh", "--none of it"]), JSON.stringify(reacted));
	await run("currents_send", { to: "alice", text });
	const dm = entries().at(-1);
	check("send without a thread passes no --thread", dm.args.join(" ") === "--as bob send --to=alice -- -", JSON.stringify(dm));
	await run("currents_search", { words: "--ferry harbour", from: "alice", since: "3d" });
	const looked = entries().at(-1);
	check("search passes the words as words", looked.args.join(" ") === "--as bob search --from=alice --since=3d -- --ferry harbour", JSON.stringify(looked));
	const noted = await run("currents_read", { id: "noted" });
	check("a command's warning on stderr reaches the agent", noted === "ok get\ncurrents: note: sent unsealed", noted);
	let error = "";
	try { await run("currents_read", { id: "missing" }); } catch (e) { error = e.message; }
	check("a failed command throws the client's message", error === "currents: no message missing", error);
	error = "";
	try { await run("currents_reply", { id: "early", text: "x".repeat(1 << 20) }); } catch (e) { error = e.message; }
	check("a client that exits before reading the text fails the call, not Pi", error === "currents: no message early", error);
}

// One client process answers many calls. Two at once have two; after an update of the client, or once a call is cancelled, there is a new one.
{
	const pi = load("bob");
	const ctx = tui("print");
	const before = entries().length;
	const run = async (id, signal) => (await pi.tools.get("currents_read").execute("call", { id }, signal)).content[0].text;
	const pids = () => entries().slice(before).map((e) => e.pid);
	const gone = (pid) => { try { process.kill(pid, 0); return false; } catch { return true; } };
	for (let i = 0; i < 5; i++) await run("abcdefgh");
	check("five calls, one process", pids().length === 5 && new Set(pids()).size === 1, pids().join());
	const both = await Promise.all([run("slow"), run("abcdefgh")]);
	check("two calls at once: each its own answer, from two processes", both.join() === "ok get slow,ok get" && new Set(pids().slice(-2)).size === 2, both.join() + " " + pids().join());
	const stop = new AbortController();
	let error = "";
	const never = run("never", stop.signal).catch((e) => (error = e.message));
	await until(() => entries().at(-1).args.includes("never"));
	const hung = pids().at(-1);
	check("another call works beside one that hangs", (await run("abcdefgh")) === "ok get");
	stop.abort();
	await never;
	check("a cancelled call ends with its process", error === "Currents command cancelled" && (await until(() => gone(hung))), error);
	check("and the next one works", (await run("abcdefgh")) === "ok get" && pids().at(-1) !== hung);
	const killed = pids().at(-1);
	process.kill(killed, "SIGKILL");
	check("a process that is killed while it waits is not noticed", (await run("abcdefgh")) === "ok get" && pids().at(-1) !== killed);
	const old = new Set(pids());
	utimesSync(launcher, new Date(), new Date(Date.now() - 60_000));
	check("after an update of the client the next call is the new one's", (await run("abcdefgh")) === "ok get" && !old.has(pids().at(-1)));
	check("and the old ones end", await until(() => [...old].every(gone)));
	// Back to a client from before the helpers, which has no `calls`.
	process.env.FAKE_OLDER = "1";
	utimesSync(launcher, new Date(), new Date(Date.now() - 120_000));
	const count = entries().length;
	check("after going back to a client without `calls` a call works, and is done once", (await run("abcdefgh")) === "ok older get" && entries().length === count + 1);
	const sent = await pi.tools.get("currents_send").execute("call", { to: "carol", text: "a letter" });
	check("also one with input", sent.content[0].text.startsWith("ok older send") && entries().at(-1).stdin === "a letter", JSON.stringify(entries().at(-1)));
	check("one that fails there says why", (await run("missing").catch((e) => e.message)) === "currents: no message missing");
	const stopOlder = new AbortController();
	const neverOlder = run("never", stopOlder.signal).catch((e) => e.message);
	await until(() => entries().at(-1).args.includes("never"));
	stopOlder.abort();
	check("one that is cancelled there ends with its process", (await neverOlder) === "Currents command cancelled" && (await until(() => gone(pids().at(-1)))));
	delete process.env.FAKE_OLDER;
	await pi.handlers.session_shutdown({}, ctx);
	check("with the session they all end", await until(() => pids().every(gone)));
}

// Without a config, for example after the last notify off with an editable install, Pi still starts.
{
	process.env.PI_CODING_AGENT_DIR = work;
	const pi = load(undefined);
	check("a missing config loads with no tools", pi.tools.size === 0);
	process.env.PI_CODING_AGENT_DIR = piHome;
}

// Automation and subagents keep the tools but never own notifications.
{
	const pi = load("bob");
	const ctx = tui("print");
	const before = bridgeRuns().length;
	await pi.handlers.session_start({}, ctx);
	await new Promise((r) => setTimeout(r, 200));
	check("a non-TUI session starts no bridge", bridgeRuns().length === before && pi.tools.size === 5);
}

process.exit(failures ? 1 : 0);

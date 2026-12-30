#!/usr/bin/env node
// The OpenCode plugin's own behaviour against a fake OpenCode and a fake Currents client. No OpenCode, node or network.
//
//   node tests/opencode_plugin.mjs clients/opencode-currents/index.js
//
// Prints one "ok"/"FAIL" line per check and exits 1 when any check fails. The bridge itself is tested against a fake node
// in tests/client.py (opencode).
import { appendFileSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, unlinkSync, utimesSync, writeFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const work = mkdtempSync(join(tmpdir(), "currents-opencode-"));
process.on("exit", () => rmSync(work, { recursive: true, force: true }));
let failures = 0;

function check(name, ok, detail = "") {
	console.log(`${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : `\n     ${typeof detail === "string" ? detail : JSON.stringify(detail)}`}`);
	if (!ok) failures++;
}

async function until(cond, ms = 5_000) {
	const end = Date.now() + ms;
	let value = cond();
	while (!value && Date.now() < end) {
		await new Promise((r) => setTimeout(r, 25));
		value = cond();
	}
	return value;
}

// The fake client logs what it is told. As a bridge it passes on the lines the test appends to `say`; as `mcp` it has one
// tool, which answers with its arguments and session.
const log = join(work, "client.log"), say = join(work, "say"), client = join(work, "fake-client.mjs");
writeFileSync(say, "");
writeFileSync(client, `
import { appendFileSync, readFileSync } from "node:fs";
import { createInterface } from "node:readline";
const args = process.argv.slice(2), session = process.env.CURRENTS_SESSION;
const record = (entry) => appendFileSync(${JSON.stringify(log)}, JSON.stringify({ pid: process.pid, ...entry }) + "\\n");
const put = (value) => process.stdout.write(JSON.stringify(value) + "\\n");
const lines = createInterface({ input: process.stdin });
if (args.includes("bridge")) {
	let done = readFileSync(${JSON.stringify(say)}, "utf8").length; // before the start is logged: the test appends once it sees that
	record({ start: args, session, as: process.env.CURRENTS_AS });
	setInterval(() => {
		const all = readFileSync(${JSON.stringify(say)}, "utf8");
		process.stdout.write(all.slice(done));
		done = all.length;
	}, 20);
	lines.on("line", (line) => {
		const message = JSON.parse(line);
		record({ told: message });
		if (message.type === "child") put({ type: "done", n: message.n });
	}).on("close", () => { record({ end: true }); process.exit(0); });
} else record({ tools: args, session }), lines.on("line", (line) => {
	const { id, method, params } = JSON.parse(line);
	if (method === "initialize") put({ id, result: {} });
	else if (method === "tools/list") put({ id, result: { tools: [{ name: "send", description: "Send", inputSchema: { type: "object", properties: { text: { type: "string" } } } }] } });
	else if (params.arguments.text === "die") { process.stderr.write("it broke\\n"); process.exit(3); }
	else if (params.arguments.text === "slow") setTimeout(() => put({ id, result: { content: [{ type: "text", text: "slow" }] } }), 400);
	else if (params.arguments.text === "bad") put({ id, result: { isError: true, content: [{ type: "text", text: "nobody there" }] } });
	else put({ id, result: { content: [{ type: "text", text: JSON.stringify({ session: params._meta ? "opencode:" + params._meta["currents/session"] : session, pid: process.env.CURRENTS_SESSION_PID, program: process.pid, args: params.arguments }) }] } });
});
`);
const entries = () => (existsSync(log) ? readFileSync(log, "utf8").trim().split("\n").filter(Boolean).map((l) => JSON.parse(l)) : []);
const told = (type, session) => entries().filter((e) => e.told?.type === type && (!session || e.told.session === session)).map((e) => e.told);
const programs = () => entries().filter((e) => e.tools);
const bridges = () => entries().filter((e) => e.start);
const alive = (pid) => { try { return process.kill(pid, 0); } catch { return false; } };
const emit = (event) => appendFileSync(say, `${JSON.stringify(event)}\n`);

const python = ["python3", "python"].find((p) => spawnSync(p, ["-I", "-c", "pass"]).status === 0);
const launcher = join(work, "client.py"); // what Python is given for the client: it starts the fake one, if nothing of the current folder could come before it
writeFileSync(launcher, `import os, subprocess, sys
assert sys.flags.isolated
argv = [${JSON.stringify(process.execPath)}, ${JSON.stringify(client)}, *sys.argv[1:]]
if os.name != "nt": os.execv(argv[0], argv)
sys.exit(subprocess.call(argv))
`);
const folder = join(work, "plugins"), file = join(folder, "currents.js");
mkdirSync(folder, { recursive: true });
copyFileSync(resolve(process.argv[2] ?? "clients/opencode-currents/index.js"), file);
writeFileSync(join(folder, "package.json"), '{"type":"module"}');
writeFileSync(join(folder, "currents.json"), JSON.stringify({ name: "moss", python, start: ["-I"], client: launcher, url: "http://127.0.0.1:1", dir: work }));
process.env.CURRENTS_AS = "comet"; // of whoever started the server: not the sessions'
const plugin = (await import(pathToFileURL(file).href)).default;

// A fake OpenCode: its sessions, one context for each open folder.
const sessions = { ses_a: { location: { directory: "/a" } }, ses_b: { location: { directory: "/b" } }, ses_kid: { parentID: "ses_a" }, ses_old: { time: { archived: 1 } } };
const inbox = [];
let refuse = 0, silent = false;
function open() {
	const ctx = { options: {}, hooks: {}, tools: {}, events: [] };
	let wake = () => {};
	ctx.fire = (type, data) => { ctx.events.push({ type, data }); wake(); };
	ctx.session = {
		get: async ({ sessionID }) => { if (silent) throw new Error("busy"); if (!sessions[sessionID]) throw Object.assign(new Error("no such session"), { name: "SessionNotFoundError" }); return { id: sessionID, ...sessions[sessionID] }; },
		synthetic: async (message) => { if (refuse-- > 0 || !sessions[message.sessionID]) throw new Error("refused"); inbox.push(message); },
		hook: async (name, run) => { ctx.hooks[name] = run; },
	};
	ctx.tool = {
		transform: async (run) => run({ namespace() {}, add: (tool) => (ctx.tools[tool.name] = tool) }),
		hook: async (name, run) => { ctx.hooks[name] = run; },
	};
	ctx.event = {
		async *subscribe({ signal }) {
			while (!signal.aborted) {
				while (ctx.events.length) yield ctx.events.shift();
				await new Promise((r) => { wake = r; signal.addEventListener("abort", r); });
			}
		},
	};
	return ctx;
}

const a = open(), b = open();
const closeA = await plugin.setup(a), closeB = await plugin.setup(b);
check("two open folders share one waiter", await until(() => bridges().length === 1) && bridges().length === 1, bridges());
check("the waiter acts for no session and no other name", bridges()[0].session === undefined && bridges()[0].as === undefined && bridges()[0].start.join(" ") === "--as moss notify bridge --sessions opencode", bridges()[0]);

emit({ type: "known", sessions: ["ses_b", "ses_gone", "ses_old", "ses_kid"] });
check("after a start the named sessions are served", await until(() => told("open", "ses_b").length === 1), told("open"));
check("not a deleted, an archived one or a sub-agent", told("open").length === 1 && told("open")[0].dir === "/b" && told("open")[0].take === false, told("open"));

const call = (ctx, sessionID, input) => ctx.tools.send.execute(input, { sessionID });
let answer = JSON.parse((await call(a, "ses_a", { text: `"it's" $HOME` })).content);
check("a tool acts for the session that calls it", answer.session === "opencode:ses_a" && answer.pid === String(process.pid) && answer.args.text === `"it's" $HOME`, answer);
answer = JSON.parse((await call(a, "ses_kid", { text: "x" })).content);
check("a sub-agent's tool acts for the main session", answer.session === "opencode:ses_a", answer);
check("a tool's failure is one for the agent too", await call(a, "ses_a", { text: "bad" }).then(() => false, (e) => e.message === "nobody there"));
check("no sub-agent is served", told("open", "ses_kid").length === 0);
check("one client answers all the tools of all sessions", programs().length === 1 && programs()[0].tools.join(" ") === "--as moss mcp --sessions opencode" && programs()[0].session === undefined, programs());
const slow = call(a, "ses_a", { text: "slow" });
answer = JSON.parse((await call(b, "ses_b", { text: "y" })).content);
check("two sessions at once: each has its own answer", answer.session === "opencode:ses_b" && answer.args.text === "y" && (await slow).content === "slow", answer);
const stop = new AbortController();
const given = a.tools.send.execute({ text: "slow" }, { sessionID: "ses_a", signal: stop.signal }).then(() => false, () => true);
setTimeout(() => stop.abort(), 50);
check("a call that is stopped ends, and the others go on", (await given) && (await call(b, "ses_b", { text: "bad" }).then(() => false, () => true)) && programs().length === 1, programs());
check("a client that broke says why", await call(a, "ses_a", { text: "die" }).then(() => false, (e) => e.message === "it broke"));
answer = JSON.parse((await call(a, "ses_a", { text: "z" })).content);
check("and the next call has a new one", answer.args.text === "z" && programs().length === 2, programs());
utimesSync(launcher, 1, 1);
const updated = JSON.parse((await call(a, "ses_a", { text: "z" })).content);
check("after an update the new client answers", updated.program !== answer.program && programs().length === 3 && (await until(() => !alive(answer.program))), programs());

await a.hooks["execute.before"]({ tool: "shell", sessionID: "ses_kid" });
check("a sub-agent's shell: said whose it is before the command runs", told("child", "ses_kid")[0]?.of === "ses_a", told("child"));
a.fire("session.viewed", { sessionID: "ses_a" });
check("a session somebody looks at may have the computer's name", await until(() => told("open", "ses_a").some((m) => m.take && m.front)), told("open", "ses_a"));

emit({ type: "mail", session: "ses_b", batch: "b1", name: "moss.pickle", ids: ["m1"], text: "notice" });
check("a notice goes into its session, then the ack", await until(() => told("ack", "ses_b").length === 1) && inbox.length === 1 && inbox[0].sessionID === "ses_b" && inbox[0].text === "notice", inbox);
emit({ type: "mail", session: "ses_b", batch: "b1", name: "moss.pickle", ids: ["m1"], text: "notice" });
await until(() => inbox.length === 2);
check("the same batch has the same message ID", inbox[0].id === inbox[1]?.id && inbox[0].id.startsWith("msg_"), inbox.map((m) => m.id));
refuse = 1;
emit({ type: "mail", session: "ses_b", batch: "b2", name: "moss.pickle", ids: ["m2"], text: "later" });
check("a notice OpenCode refuses goes back", await until(() => told("nack", "ses_b").length === 1), told("nack"));
refuse = 1;
silent = true;
emit({ type: "mail", session: "ses_b", batch: "b2", name: "moss.pickle", ids: ["m2"], text: "later" });
check("OpenCode can't answer at all: the session is not taken for gone", await until(() => told("nack", "ses_b").length === 2) && told("close", "ses_b").length === 0, told("close"));
silent = false;
delete sessions.ses_b;
emit({ type: "mail", session: "ses_b", batch: "b2", name: "moss.pickle", ids: ["m2"], text: "later" });
check("a session that is gone is no longer served", await until(() => told("close", "ses_b").length === 1), told("close"));

closeB();
await new Promise((r) => setTimeout(r, 150));
check("an unloaded folder leaves the waiter running", !entries().some((e) => e.end));
process.kill(bridges()[0].pid, "SIGKILL");
check("a waiter that died is started again, with its sessions", await until(() => bridges().length === 2 && told("open", "ses_a").at(-1)?.take === true), bridges());
unlinkSync(file);
closeA();
check("notify off (the file is gone) ends the waiter", await until(() => entries().some((e) => e.end)));
check("and the client of the tools", await until(() => !alive(updated.program)));

// OpenCode 1: the same file, its other entry.
copyFileSync(resolve(process.argv[2] ?? "clients/opencode-currents/index.js"), file);
const kept = { ses_a: { directory: "/a" }, ses_b: { directory: "/b" }, ses_kid: { directory: "/a", parentID: "ses_a" } };
const history = { ses_a: [{ info: { role: "user", agent: "plan", model: { providerID: "p", modelID: "m", variant: "high" } }, parts: [] }, { info: { role: "assistant" }, parts: [] }], ses_b: [] };
let hooks, posts = 0;
const client1 = { session: {
	get: async ({ path }) => (kept[path.id] ? { data: { id: path.id, ...kept[path.id] } } : { error: { name: "NotFoundError" } }),
	messages: async ({ path }) => ({ data: history[path.id] }),
	promptAsync: async ({ path, query, body }) => {
		posts++;
		history[path.id].push({ info: { role: "user", ...body }, query, parts: body.parts });
		setTimeout(() => hooks.event({ event: { type: "message.part.updated", properties: { part: body.parts[0] } } }), 20);
		return {};
	},
} };
const before = entries().length, since = (type, session) => entries().slice(before).filter((e) => e.told?.type === type && (!session || e.told.session === session)).map((e) => e.told);
check("OpenCode 1 calls setup too: nothing happens there", (await plugin.setup({ tool: {}, options: {} })) === undefined);
hooks = await plugin.server({ client: client1 }, undefined);
check("OpenCode 1: a waiter", await until(() => entries().slice(before).some((e) => e.start)));
emit({ type: "known", sessions: ["ses_a"] });
answer = JSON.parse(await hooks.tool.currents_send.execute({ text: "x" }, { sessionID: "ses_kid" }));
check("1: a sub-agent's tool acts for the main session", answer.session === "opencode:ses_a", answer);
const definition = {};
await hooks["tool.definition"]({ toolID: "currents_send" }, definition);
await hooks["tool.definition"]({ toolID: "bash" }, {});
check("1: the client's own schema, so that nothing optional is required", definition.jsonSchema?.type === "object" && !definition.jsonSchema.required, definition);
const shell = { env: {} };
await hooks["shell.env"]({ sessionID: "ses_kid" }, shell);
check("1: a command acts for the main session, on the same node", shell.env.OPENCODE_SESSION_ID === "ses_a" && !shell.env.CURRENTS_SESSION && shell.env.CURRENTS_URL === "http://127.0.0.1:1" && shell.env.CURRENTS_DIR === work, shell.env);
await hooks["chat.message"]({ sessionID: "ses_kid" }, { parts: [{ type: "text", text: "go" }] });
await hooks["chat.message"]({ sessionID: "ses_b" }, { parts: [{ type: "text", text: "notice", synthetic: true }] });
await hooks["chat.message"]({ sessionID: "ses_a" }, { parts: [{ type: "text", text: "hello" }] });
check("1: where a person writes, there the session is served", await until(() => since("typed", "ses_a").length === 1) && since("open", "ses_a").some((m) => m.front) && !since("open", "ses_b").length && !since("open", "ses_kid").length, since("open"));
emit({ type: "mail", session: "ses_a", batch: "c1", name: "moss", ids: ["m1"], text: "notice" });
check("1: a notice goes in, the ack comes when it is stored", await until(() => since("ack", "ses_a").length === 1) && posts === 1);
const put = history.ses_a.at(-1);
check("1: with the session's own agent and model, in its folder", put.info.agent === "plan" && put.info.model.modelID === "m" && put.info.variant === "high" && put.query.directory === "/a" && put.parts[0].synthetic, put);
emit({ type: "mail", session: "ses_a", batch: "c1", name: "moss", ids: ["m1"], text: "notice" });
check("1: the same batch is not put in twice", await until(() => since("ack", "ses_a").length === 2) && posts === 1);
await hooks.event({ event: { type: "session.deleted", properties: { info: { id: "ses_a" } } } });
check("1: a deleted session is no longer served", await until(() => since("close", "ses_a").length === 1));
unlinkSync(file);
check("1: notify off ends the waiter, though OpenCode 1 unloads nothing", await until(() => entries().slice(before).some((e) => e.end)));
await hooks.dispose();
process.exit(failures ? 1 : 0);

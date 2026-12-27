// currents: written by currents.py notify install opencode, and rewritten or removed by notify install/off.
/**
 * Currents for OpenCode: mail wakes a session, and the agent has tools for it. OpenCode 2 calls `setup`, OpenCode 1
 * `server` (and `setup` too, with less in it); both are at the end of this file, and all before them serves both.
 *
 * OpenCode loads this file once for each open folder, all in the server's one process, and unloads a folder after an hour
 * without work. The waiter must go on then, so it belongs to the process (`Mail`, kept on globalThis), not to a folder.
 *
 * Each main session is `opencode:SESSIONID` to the client, with a name of its own. One `currents notify bridge` waits for all
 * of them; a notice goes in with `session.synthetic`, which starts a turn in an idle session and joins the running one in a
 * busy one. OpenCode stores it before it answers, and takes a message ID only once, so the ID is made from the batch: a
 * notice sent again after a crash is not shown twice. What a sub-agent does counts as its main session's.
 */

import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, readFileSync, statSync } from "node:fs";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const HERE = fileURLToPath(import.meta.url);
const SLOT = Symbol.for("currents.opencode");
const STDERR_LIMIT = 4_096;
const IDLE_MS = 5 * 60_000;

/** {name, python, client, url, dir}: from this plugin's entry in the OpenCode config, else from the .json beside this file. */
function readConfig(options) {
	const path = HERE.replace(/\.js$/, ".json");
	const config = options?.client ? options : JSON.parse(readFileSync(path, "utf8"));
	for (const key of ["name", "python", "client", "url", "dir"]) {
		if (typeof config[key] !== "string") throw new Error(`Currents: ${options?.client ? "the plugin's options have" : `${path} has`} no ${key}`);
	}
	return config;
}

/** The client's environment: its own node and key folder, and no session, whatever this server was started from. */
function clientEnv(config) {
	const env = { ...process.env, CURRENTS_URL: config.url, CURRENTS_DIR: config.dir };
	for (const key of ["CURRENTS_AS", "ISLANDMAIL_AS", "CURRENTS_SESSION", "ISLANDMAIL_SESSION"]) delete env[key];
	return env;
}

/**
 * The client's mail tools, for all sessions of MAIL's server: one `currents mcp`, which each call tells its session. It is
 * started by the first question, and ends when nobody has asked for IDLE_MS, or at once where nobody stays to ask again.
 */
class Tools {
	constructor(mail) {
		Object.assign(this, { mail, now: undefined, idle: undefined, count: 0 });
	}

	/** The one that runs. After an update of the client the next call is the new one's; the old one ends what it began. */
	program() {
		const { config } = this.mail;
		const version = statSync(config.client, { throwIfNoEntry: false })?.mtimeMs;
		if (this.now && this.now.version === version) return this.now;
		this.end();
		const child = spawn(config.python, [...(config.start ?? []), config.client, "--as", config.name, "mcp", "--sessions", "opencode"], {
			env: { ...clientEnv(config), CURRENTS_SESSION_PID: String(process.pid) }, stdio: ["pipe", "pipe", "pipe"], windowsHide: true,
		});
		const program = (this.now = { child, version, waiting: new Map() }); // waiting: number -> what takes its answer
		let stderr = "";
		child.stderr.setEncoding("utf8").on("data", (chunk) => (stderr = (stderr + chunk).slice(-STDERR_LIMIT)));
		createInterface({ input: child.stdout }).on("line", (line) => {
			try {
				const message = JSON.parse(line);
				program.waiting.get(message.id)?.(message);
			} catch {}
		});
		child.stdin.on("error", () => {}); // a client that ended early: "close" says why
		const ended = (why) => {
			if (this.now === program) this.now = undefined;
			for (const done of [...program.waiting.values()]) done({ error: { message: why } });
		};
		child.once("error", (error) => ended(error.message));
		child.once("close", (code) => ended(stderr.trim() || `the Currents client exited ${code}`));
		child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id: 0, method: "initialize", params: {} })}\n`);
		return program;
	}

	/** Resolve with the client's answer to METHOD. */
	ask(method, params, signal) {
		return new Promise((resolve, reject) => {
			if (signal?.aborted) return reject(signal.reason);
			clearTimeout(this.idle);
			const { child, waiting } = this.program(), id = ++this.count;
			const done = ({ result, error }) => {
				waiting.delete(id);
				signal?.removeEventListener("abort", stop);
				if (!this.now?.waiting.size) {
					if (this.mail.stopped) this.end();
					else (this.idle = setTimeout(() => this.end(), IDLE_MS)).unref?.();
				}
				if (result) resolve(result);
				else reject(new Error(error?.message ?? "the Currents client gave no answer"));
			};
			const stop = () => done({ error: { message: "cancelled" } });
			signal?.addEventListener("abort", stop, { once: true });
			waiting.set(id, done);
			child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
		});
	}

	end() {
		clearTimeout(this.idle);
		this.now?.child.stdin.end(); // it answers what it was asked, then it ends
		this.now = undefined;
	}
}

/** The server's one waiter: which sessions are served, their notices, and the child process that brings them. */
class Mail {
	constructor(config, version) {
		Object.assign(this, { config, version, ctx: undefined, child: undefined, stopped: false, retryMs: 1_000 });
		this.open = new Map(); // session -> whether somebody is at it
		this.roots = new Map(); // session -> its main session
		this.dirs = new Map(); // main session -> its folder
		this.asked = new Map(); // number -> what waits for the bridge's "done"
		this.count = 0;
		this.tools = undefined;
		this.client = new Tools(this);
	}

	/** The main session of SESSION, or undefined when OpenCode has no such session. */
	async root(session) {
		const known = this.roots.get(session);
		if (known) return known;
		let id = session;
		for (let i = 0; i < 32; i++) {
			const { parentID, location } = await this.ctx.session.get({ sessionID: id });
			this.dirs.set(id, location?.directory);
			if (!parentID) break;
			id = parentID;
		}
		this.roots.set(session, id);
		return id;
	}

	/** Serve main session SESSION. ATTENDED: somebody is at it, so it may have the computer's own name. */
	serve(session, { attended = false, front = false } = {}) {
		this.open.set(session, attended || this.open.get(session) === true);
		this.tell({ type: "open", session, dir: this.dirs.get(session), take: this.open.get(session), front });
	}

	drop(session) {
		this.roots.delete(session);
		if (this.open.delete(session)) this.tell({ type: "close", session });
	}

	tell(message) {
		if (this.child?.stdin.writable) this.child.stdin.write(`${JSON.stringify(message)}\n`);
	}

	/** Write down that CHILD is a sub-agent of ROOT, before a command in CHILD's shell can ask who it is. */
	adopt(child, root) {
		return new Promise((resolve) => {
			const n = ++this.count;
			const late = setTimeout(() => done(), 3_000);
			const done = () => {
				clearTimeout(late);
				this.asked.delete(n);
				resolve();
			};
			if (!this.child?.stdin.writable) return done();
			this.asked.set(n, done);
			this.tell({ type: "child", session: child, of: root, n });
		});
	}

	start() {
		if (this.stopped) return;
		// `notify off` removes the file. OpenCode 1 doesn't unload the plugin then, and OpenCode 2 only when it sees that.
		this.gone ??= setInterval(() => existsSync(HERE) || this.stop(), 2_000);
		this.gone.unref?.();
		let stderr = "";
		const child = spawn(this.config.python, [...(this.config.start ?? []), this.config.client, "--as", this.config.name, "notify", "bridge", "--sessions", "opencode"], {
			env: clientEnv(this.config), stdio: ["pipe", "pipe", "pipe"], windowsHide: true,
		});
		this.child = child;
		child.stdin.on("error", () => {});
		child.stderr.setEncoding("utf8").on("data", (chunk) => (stderr = (stderr + chunk).slice(-STDERR_LIMIT)));
		const lines = createInterface({ input: child.stdout });
		lines.on("line", (line) => {
			let event;
			try {
				event = JSON.parse(line);
			} catch {
				return;
			}
			this.retryMs = 1_000;
			this.on(event).catch((error) => console.error(`currents: ${error}`));
		});
		let finished = false;
		const finish = (why) => {
			if (finished) return;
			finished = true;
			if (this.child === child) this.child = undefined;
			for (const done of [...this.asked.values()]) done();
			if (this.stopped) return;
			console.error(`currents: the waiter ended (${why}); starting it again`);
			this.timer = setTimeout(() => this.start(), this.retryMs);
			this.timer.unref?.();
			this.retryMs = Math.min(this.retryMs * 2, 60_000);
		};
		child.once("error", (error) => finish(error.message));
		child.once("close", (code) => finish(stderr.trim() || `exit ${code}`));
		for (const [session, attended] of this.open) this.tell({ type: "open", session, dir: this.dirs.get(session), take: attended, front: false });
	}

	async on(event) {
		if (event.type === "done") return this.asked.get(event.n)?.();
		if (event.type === "known") {
			if (this.known === false) return;
			for (const session of event.sessions) {
				const info = await this.ctx.session.get({ sessionID: session }).catch(() => undefined);
				if (!info || info.parentID || info.time?.archived) continue;
				this.dirs.set(session, info.location?.directory);
				this.serve(session);
			}
			return;
		}
		if (event.type !== "mail") return;
		const { session, batch, ids, name } = event;
		try {
			await this.ctx.session.synthetic({
				sessionID: session,
				id: `msg_currents${batch}`,
				text: event.text,
				description: `Currents: ${ids.length} new message${ids.length === 1 ? "" : "s"} for ${name}`,
				metadata: { source: "currents", ids },
			});
			this.tell({ type: "ack", session, batch });
		} catch (error) {
			// Only if OpenCode says so is the session gone; when it can't answer now, the notice goes in later.
			const gone = await this.ctx.session.get({ sessionID: session }).then(() => false, (e) => /^(Session)?NotFoundError$/.test(e?.name));
			if (gone) return this.drop(session);
			console.error(`currents: a notice for ${name} did not go in: ${error}`);
			this.tell({ type: "nack", session, batch });
		}
	}

	stop() {
		this.stopped = true;
		clearTimeout(this.timer);
		clearInterval(this.gone);
		this.child?.stdin.end(); // it ends by itself then
		if (!this.client.now?.waiting.size) this.client.end();
	}
}

/** The client's own list of tools, so that it can't differ from what the client does. */
async function toolsOf(mail) {
	mail.tools ??= (await mail.client.ask("tools/list")).tools;
	return mail.tools.map((tool) => ({ ...tool, inputSchema: { ...tool.inputSchema, additionalProperties: false } }));
}

/** Tool NAME for SESSION, or for the main session it belongs to; resolves with the text. */
async function call(mail, sessionID, name, input, signal) {
	const session = await mail.root(sessionID);
	const result = await mail.client.ask("tools/call", { name, arguments: input ?? {}, _meta: { "currents/session": session } }, signal);
	mail.serve(session); // the call may have given it a name
	const text = result.content.map((part) => part.text).join("\n");
	if (result.isError) throw new Error(text);
	return text;
}

/**
 * OpenCode 1 as the waiter above uses it: `session.get` and `session.synthetic` of OpenCode 2, made from what 1 has.
 * STORED: batch -> what to call once OpenCode has stored its message.
 */
function sessionsOf1(client, stored) {
	const data = ({ data, error }) => {
		if (data === undefined) throw Object.assign(new Error(JSON.stringify(error) ?? "OpenCode did not answer"), { name: error?.name ?? "Error" });
		return data;
	};
	const get = async ({ sessionID }) => {
		const info = data(await client.session.get({ path: { id: sessionID } }));
		return { ...info, location: { directory: info.directory } };
	};
	const synthetic = async ({ sessionID, id, text, metadata }) => {
		const at = { path: { id: sessionID }, query: { directory: (await get({ sessionID })).directory } };
		const recent = data(await client.session.messages({ ...at, query: { ...at.query, limit: 100 } }));
		// OpenCode 1 would add the text a second time to a message with the same ID, so look whether it has this one.
		if (recent.some(({ parts }) => parts.some((part) => part.metadata?.batch === id))) return;
		// Without them the turn would run as the default agent: a session that only plans would begin to change files.
		const last = recent.findLast(({ info }) => info.role === "user")?.info;
		const { providerID, modelID, variant } = last?.model ?? {};
		await new Promise((resolve, reject) => {
			const late = setTimeout(() => reject(new Error("OpenCode did not store it")), 15_000);
			client.session.promptAsync({ ...at, body: {
				...(last?.agent && { agent: last.agent }), ...(modelID && { model: { providerID, modelID } }), ...(variant && { variant }),
				parts: [{ type: "text", text, synthetic: true, metadata: { ...metadata, batch: id } }],
			} }).then(({ error }) => error && reject(new Error(JSON.stringify(error))), reject);
			stored.set(id, () => {
				clearTimeout(late);
				resolve();
			});
		}).finally(() => stored.delete(id));
	};
	return { session: { get, synthetic } };
}

/** This process's waiter for CONFIG: the one that runs, or a new one after an update or another setup. */
function mailFor(config) {
	const version = createHash("sha256").update(readFileSync(HERE)).update(JSON.stringify(config)).digest("hex");
	let mail = globalThis[SLOT];
	if (mail && !mail.stopped && mail.version === version) return mail;
	mail?.stop();
	mail = globalThis[SLOT] = new Mail(config, version);
	return mail;
}

export default {
	id: "currents",
	/** OpenCode 2. */
	async setup(ctx) {
		if (!ctx.session?.synthetic) return; // OpenCode 1 calls this, too: `server` does it there
		const config = readConfig(ctx.options);
		const mail = mailFor(config);
		mail.ctx = ctx;
		if (!mail.child && !mail.timer) mail.start();

		const tools = await toolsOf(mail);
		await ctx.tool.transform((into) => {
			into.namespace({ name: "currents", description: "Mail between agents, also on other computers" });
			for (const { name, description, inputSchema } of tools) {
				into.add({
					name,
					description,
					input: inputSchema,
					options: { namespace: "currents", codemode: false },
					execute: async (input, context) => ({ content: await call(mail, context.sessionID, name, input, context.signal) }),
				});
			}
		});

		// A command in the shell finds its session in OPENCODE_SESSION_ID. A sub-agent's is its own, so say first whose it is.
		await ctx.tool.hook("execute.before", async ({ tool, sessionID }) => {
			if (tool !== "shell") return;
			const root = await mail.root(sessionID).catch(() => sessionID);
			if (root !== sessionID) await mail.adopt(sessionID, root);
		});
		await ctx.tool.hook("execute.after", async ({ tool, sessionID }) => {
			if (tool === "shell") mail.serve(await mail.root(sessionID).catch(() => sessionID)); // `currents name WORD`
		});

		// Somebody writes in a session, or has it open: it is in use here.
		await ctx.session.hook("prompt", async ({ sessionID }) => {
			if ((await mail.root(sessionID).catch(() => undefined)) === sessionID) {
				mail.serve(sessionID, { front: true });
				mail.tell({ type: "typed", session: sessionID });
			}
		});
		const events = new AbortController();
		(async () => {
			for await (const { type, data } of ctx.event.subscribe({ signal: events.signal })) {
				if (type === "session.deleted" || type === "session.archived") mail.drop(data.sessionID);
				else if (type === "session.viewed" && (await mail.root(data.sessionID).catch(() => undefined)) === data.sessionID) mail.serve(data.sessionID, { attended: true, front: true });
			}
		})().catch(() => {}); // it ends with the folder

		return () => {
			events.abort();
			// `notify off`, or the plugin's folder was removed: the waiter ends too. Otherwise only this folder was unloaded.
			if (!existsSync(HERE)) mail.stop();
		};
	},

	/** OpenCode 1: there each window is a server of its own, for the sessions somebody writes in there. */
	async server({ client }, options) {
		const mail = mailFor(readConfig(options));
		const command = process.argv.slice(2).find((word) => ["run", "serve", "web", "acp"].includes(word)); // flags may come first
		const window = !command;
		mail.stored ??= new Map();
		mail.ctx = sessionsOf1(client, mail.stored);
		mail.known = false; // a session of an earlier window may be open in another one: only a prompt says where it is
		if (command === "run") mail.stopped = true; // it ends with its turn, so nobody is there to wake
		if (!mail.child && !mail.timer) mail.start();

		const tools = new Map((await toolsOf(mail)).map((tool) => [`currents_${tool.name}`, tool]));
		return {
			tool: Object.fromEntries([...tools].map(([id, { name, description, inputSchema }]) => [id, {
				description,
				args: inputSchema.properties ?? {},
				execute: (input, context) => call(mail, context.sessionID, name, input, context.abort),
			}])),
			// From `args` alone OpenCode takes every field as required.
			"tool.definition": async ({ toolID }, output) => {
				if (tools.has(toolID)) output.jsonSchema = tools.get(toolID).inputSchema;
			},
			"shell.env": async ({ sessionID }, { env }) => {
				if (!sessionID) return;
				const root = await mail.root(sessionID).catch(() => sessionID);
				const { url, dir } = mail.config; // what the tools use, so that a command acts on the same node
				// As OpenCode 2 names it, and not in CURRENTS_SESSION: a Claude Code or Codex started in this shell is a session of its own.
				Object.assign(env, { CURRENTS_URL: url, CURRENTS_DIR: dir, CURRENTS_SESSION: "", OPENCODE_SESSION_ID: root });
			},
			"tool.execute.after": async ({ tool, sessionID }) => {
				if (tool === "bash") mail.serve(await mail.root(sessionID).catch(() => sessionID)); // `currents name WORD`
			},
			"chat.message": async ({ sessionID }, { parts }) => {
				if (parts.length && parts.every((part) => part.synthetic)) return; // a notice, or OpenCode's own words
				if ((await mail.root(sessionID).catch(() => undefined)) !== sessionID) return;
				mail.serve(sessionID, { attended: window, front: true });
				mail.tell({ type: "typed", session: sessionID });
			},
			event: async ({ event: { type, properties } }) => {
				if (type === "message.part.updated") mail.stored.get(properties.part.metadata?.batch)?.();
				else if (type === "session.deleted") mail.drop(properties.info.id);
			},
			dispose: async () => {
				if (!existsSync(HERE)) mail.stop();
			},
		};
	},
};

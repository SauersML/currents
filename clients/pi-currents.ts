// currents: written by currents.py notify install pi, and rewritten or removed by notify install/off.
/**
 * Currents for Pi: each session serves one name. New mail wakes an idle session or joins the running turn, as the
 * notice the client renders (`notify_text`); the tools read, reply and send with the text on stdin.
 */

import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import { readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { getAgentDir, type ExtensionAPI, type ExtensionContext } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";

/** Most of a failed bridge's stderr kept for its warning. */
const STDERR_LIMIT = 4_096;

/** One name set up for Pi, with the client, node and key folder `notify install pi` pinned for it. */
interface Mailbox {
	name: string;
	python: string;
	/** What Python is given before the client, so that it need not compile it each time. */
	start?: string[];
	client: string;
	url: string;
	dir: string;
}

/** pi-currents.config.json, written by `notify install pi`; `preview: false` keeps the messages' text out of notices. */
interface Config {
	preview: boolean;
	identities: Mailbox[];
}

/** A line from `currents notify bridge`. */
type BridgeEvent =
	| { type: "state"; state: "owner" | "standby" | "off"; detail?: string }
	| { type: "mail"; batch: string; ids: string[]; text: string };

/** A bridge's mail as the message Pi puts into the session. */
interface Notice {
	customType: string;
	content: string;
	display: boolean;
	details: { identity: string; ids: string[]; batch: string };
}

/**
 * Read the config beside the installed extension in Pi's agent folder, wherever this file was loaded from (an
 * editable install loads it from a checkout). No config means no names, so a checkout survives the last `notify off`.
 */
function readConfig(): Config {
	const path = join(getAgentDir(), "extensions", "pi-currents.config.json");
	let raw: string;
	try {
		raw = readFileSync(path, "utf8");
	} catch (error) {
		if ((error as NodeJS.ErrnoException).code === "ENOENT") return { preview: true, identities: [] };
		throw error;
	}
	const config = JSON.parse(raw);
	if (!Array.isArray(config?.identities)) throw new Error(`${path} has no identities list`);
	return { preview: config.preview !== false, identities: config.identities };
}

/** The session's name: CURRENTS_AS (empty is unset), else the only one set up, else none. Unknown names fail loudly. */
function selectMailbox(mailboxes: Mailbox[]): Mailbox | undefined {
	const selected = process.env.CURRENTS_AS ?? process.env.ISLANDMAIL_AS; // the old name still counts
	if (!selected) return mailboxes.length === 1 ? mailboxes[0] : undefined;
	const mailbox = mailboxes.find(({ name }) => name === selected);
	if (!mailbox) {
		const names = mailboxes.map(({ name }) => name).join(", ") || "none";
		throw new Error(`CURRENTS_AS=${JSON.stringify(selected)} is not set up for Pi (set up: ${names}). Run currents --as ${selected} notify install pi, or start Pi with another name.`);
	}
	return mailbox;
}

/**
 * Start the mailbox's client with its own node and key folder, whatever the session's environment says. A helper keeps the rest of the
 * environment and the working folder that Pi had when it was started, not those of each command.
 */
function spawnClient(mailbox: Mailbox, args: string[]): ChildProcessWithoutNullStreams {
	return spawn(mailbox.python, [...(mailbox.start ?? []), mailbox.client, ...args], {
		// Under both names: the client set up here may be from before the rename.
		env: { ...process.env, CURRENTS_URL: mailbox.url, CURRENTS_DIR: mailbox.dir, ISLANDMAIL_URL: mailbox.url, ISLANDMAIL_DIR: mailbox.dir },
		stdio: ["pipe", "pipe", "pipe"],
		windowsHide: true,
	});
}

/** What a command said, and its exit code. */
interface Answer {
	code: number;
	out: string;
	err: string;
}

/** A client that stays and runs one command after another (`currents calls`), each as if in a process of its own. */
interface Helper {
	child: ChildProcessWithoutNullStreams;
	mailbox: Mailbox;
	/** When the client's file was written that this one loaded. */
	version: number | undefined;
	/** It takes commands. A client from before 0.5.11 has no `calls` and ends before that. */
	ready: boolean;
	/** Takes the answer, or what the client said as it ended without one; BEGAN: in the middle of the command. */
	done?: (answer: Answer | undefined, stderr: string, began: boolean) => void;
	ended: boolean;
}

/** Helpers kept for the next command, and how long: each takes some memory. */
const KEEP = 2;
const IDLE_MS = 60_000;
const free: Helper[] = [];
let idle: ReturnType<typeof setTimeout> | undefined;

/** A helper for the mailbox's client as it is on the disk now; USED: it has waited for this command. */
function helperFor(mailbox: Mailbox): { helper: Helper; used: boolean } {
	const version = statSync(mailbox.client, { throwIfNoEntry: false })?.mtimeMs;
	while (free.length) {
		const helper = free.pop()!;
		if (!helper.ended && helper.version === version && helper.mailbox === mailbox) {
			helper.child.ref();
			return { helper, used: true };
		}
		helper.child.stdin.end();
	}
	const child = spawnClient(mailbox, ["calls"]);
	const helper: Helper = { child, mailbox, version, ready: false, ended: false };
	let stderr = "";
	let began = false;
	child.stderr.setEncoding("utf8").on("data", (chunk: string) => (stderr = (stderr + chunk).slice(-STDERR_LIMIT)));
	child.stdin.on("error", () => {}); // it ended: "close" says so
	const answer = (value?: Answer) => {
		const done = helper.done;
		helper.done = undefined;
		done?.(value, stderr.trim(), began);
		began = false;
	};
	createInterface({ input: child.stdout }).on("line", (line) => {
		try {
			const said = JSON.parse(line);
			if (said.ready) helper.ready = true;
			else if (said.began) began = true;
			else if (typeof said.code === "number") answer(said);
		} catch {}
	});
	const end = (why: string) => {
		helper.ended = true;
		stderr ||= why;
		answer();
	};
	child.once("error", (error) => end(error.message));
	child.once("close", (code) => end(`the Currents client exited ${code}`));
	return { helper, used: false };
}

/** End the helpers that wait. */
function endHelpers(): void {
	clearTimeout(idle);
	for (const { child } of free.splice(0)) child.stdin.end();
}

/** Keep HELPER for the next command. It doesn't keep Pi running, and ends with it, as its stdin closes. */
function keep(helper: Helper): void {
	if (free.length >= KEEP) {
		helper.child.stdin.end();
		return;
	}
	free.push(helper);
	helper.child.unref();
	for (const stream of [helper.child.stdin, helper.child.stdout, helper.child.stderr]) (stream as unknown as { unref?(): void }).unref?.();
	clearTimeout(idle);
	idle = setTimeout(endHelpers, IDLE_MS);
	idle.unref();
}

/** Run one command in a process of its own. */
async function runAlone(mailbox: Mailbox, args: string[], input: string | undefined, signal: AbortSignal | undefined): Promise<string> {
	return await new Promise<string>((resolve, reject) => {
		if (signal?.aborted) return reject(new Error("Currents command cancelled"));
		const child = spawnClient(mailbox, ["--as", mailbox.name, ...args]);
		let stdout = "";
		let stderr = "";
		child.stdout.setEncoding("utf8").on("data", (chunk: string) => (stdout += chunk));
		child.stderr.setEncoding("utf8").on("data", (chunk: string) => (stderr += chunk));
		const stop = () => {
			child.kill();
			reject(new Error("Currents command cancelled"));
		};
		signal?.addEventListener("abort", stop, { once: true });
		child.stdin.on("error", () => {}); // it ended before it read all: "close" says so
		child.stdin.end(input ?? "");
		child.once("error", reject);
		child.once("close", (code) => {
			signal?.removeEventListener("abort", stop);
			if (code === 0) resolve([stdout.trim(), stderr.trim()].filter(Boolean).join("\n"));
			else reject(new Error(stderr.trim() || `currents ${args[0]} exited ${code}`));
		});
	});
}

/** Run one client command with INPUT on stdin; resolve with its stdout and any stderr warnings, reject with its stderr. */
async function runClient(mailbox: Mailbox, args: string[], input: string | undefined, signal: AbortSignal | undefined): Promise<string> {
	return await new Promise<string>((resolve, reject) => {
		if (signal?.aborted) return reject(new Error("Currents command cancelled"));
		const { helper, used } = helperFor(mailbox);
		const stop = () => {
			helper.done = undefined;
			helper.child.kill(); // with what it was doing
			reject(new Error("Currents command cancelled"));
		};
		signal?.addEventListener("abort", stop, { once: true });
		helper.done = (answer, stderr, began) => {
			signal?.removeEventListener("abort", stop);
			if (answer) keep(helper);
			// It ended while it waited, and nothing of this command was done.
			else if (used && !began) return resolve(runClient(mailbox, args, input, signal));
			else if (!helper.ready) return resolve(runAlone(mailbox, args, input, signal));
			// A command that worked can still warn on stderr (a downgraded or unsealed send): the agent sees that too.
			if (answer?.code === 0) resolve([answer.out.trim(), answer.err.trim()].filter(Boolean).join("\n"));
			else reject(new Error((answer ? answer.err.trim() : stderr) || `currents ${args[0]} exited ${answer?.code}`));
		};
		helper.child.stdin.write(`${JSON.stringify({ argv: ["--as", mailbox.name, ...args], stdin: input ?? "" })}\n`);
	});
}

/** One bridge line, or undefined for anything that is not a bridge event. */
function parseBridgeEvent(line: string): BridgeEvent | undefined {
	try {
		const event = JSON.parse(line);
		return event?.type === "state" || event?.type === "mail" ? event : undefined;
	} catch {
		return undefined;
	}
}

/** One session's bridge: what Pi's events mean to it, and its end. */
interface Bridge {
	shown(batch: string | undefined): void;
	settled(aborted: boolean): void;
	turn(): void;
	stop(): Promise<void>;
}

/**
 * Run the mailbox's `notify bridge` for one TUI session and put each notice into it, restarting the bridge after an
 * unexpected exit. Its `stop` ends the bridge, which then puts back any notice Pi has not taken.
 */
function runBridge(pi: ExtensionAPI, ctx: ExtensionContext, mailbox: Mailbox, preview: boolean): Bridge {
	let child: ChildProcessWithoutNullStreams | undefined;
	let restart: ReturnType<typeof setTimeout> | undefined;
	let stopped = false;
	let warned = false;
	let retryMs = 1_000;
	let handed: Notice | undefined; // the bridge's notice, not in the session yet
	let resting = false; // Escape stopped a run before the notice was in: until the next turn, mail starts none
	const setState = (state: string) =>
		ctx.ui.setStatus("currents", state === "owner" ? `mail ${mailbox.name}` : `mail ${mailbox.name}:${state}`);
	const settle = (type: "ack" | "nack") => {
		if (handed && child?.stdin.writable) child.stdin.write(`${JSON.stringify({ type, batch: handed.details.batch })}\n`);
		handed = undefined;
	};
	// A busy Pi only queues the notice, so ack once it is in the session.
	const shown = (batch: string | undefined) => {
		if (batch === handed?.details.batch) settle("ack");
	};
	// Without starting a turn. Pi sends extensions no message_end for that, so ack at once.
	const putIn = (notice: Notice) => {
		try {
			pi.sendMessage(notice, { triggerTurn: false });
			settle("ack");
		} catch {
			settle("nack");
		}
	};
	// Escape clears Pi's queue. Quitting ends a run the same way, so only note it here: then the mail is for the next session.
	const settled = (aborted: boolean) => {
		if (handed && aborted) resting = true;
	};
	const turn = () => {
		if (handed && resting) putIn(handed);
		resting = false;
	};
	// Idle without the notice and no Escape: the user took the queue back to edit it, or no turn could start. Try again.
	const unshown = setInterval(() => {
		if (!handed || !ctx.isIdle()) return;
		if (resting) putIn(handed);
		else settle("nack");
	}, 1_000);

	const start = () => {
		if (stopped) return;
		setState("starting");
		let stderr = "";
		let state = "starting";
		const proc = spawnClient(mailbox, ["--as", mailbox.name, "notify", "bridge", ...(preview ? [] : ["--no-preview"])]);
		child = proc;
		// A bridge can exit between a notice and its ack; the close handler owns what happens next.
		proc.stdin.on("error", () => proc.kill());
		proc.stderr.on("data", (chunk: Buffer) => (stderr = (stderr + chunk.toString("utf8")).slice(-STDERR_LIMIT)));

		// Whole lines only, so a partial pipe write never reaches the model.
		const lines = createInterface({ input: proc.stdout });
		lines.on("line", (line) => {
			const event = parseBridgeEvent(line);
			if (!event || stopped) return;
			if (event.type === "state") {
				retryMs = 1_000;
				warned = false;
				state = event.state;
				setState(state);
				if (state === "standby") ctx.ui.notify(`Currents ${mailbox.name}: a newer Pi session (${event.detail ?? "?"}) gets the notices; this one takes over when it ends`, "info");
				return;
			}

			// The notice starts a turn when the session is idle and joins the running one when busy. A nack puts the mail
			// back before the cursor for the next try. With no model no turn can start, so nack.
			handed = { customType: "currents-notice", content: event.text, display: true, details: { identity: mailbox.name, ids: event.ids, batch: event.batch } };
			try {
				if (!ctx.model) {
					settle("nack");
					return;
				}
				// After Escape it goes in without a turn, above: a run that is still stopping would keep it queued.
				if (!resting && !ctx.signal?.aborted) pi.sendMessage(handed, { triggerTurn: true, deliverAs: "steer" });
			} catch {
				settle("nack");
			}
		});

		// One close path owns retries and warnings; `notify off` and a stop end the bridge for good.
		let finished = false;
		const finish = (error?: Error, code?: number | null) => {
			if (finished) return;
			finished = true;
			lines.close();
			if (child === proc) child = undefined;
			// A stopped session's ctx may be stale (Pi replaced it): touch nothing.
			if (stopped) return;
			if (state === "off") {
				ctx.ui.setStatus("currents", undefined);
				return;
			}
			setState("offline");
			// Exit 2 does not go away on restart: an argument error means this client has no Pi bridge; otherwise Python
			// could not run the client at all (moved or deleted), which its own message says.
			if (code === 2) {
				const noBridge = /invalid choice|unrecognized arguments/.test(stderr);
				ctx.ui.notify(`Currents ${mailbox.name}: ${noBridge ? `${mailbox.client} has no notify bridge; update Currents and run notify install pi again` : stderr.trim() || "the notify bridge exited 2"}`, "warning");
				return;
			}
			if (!warned) {
				ctx.ui.notify(`Currents ${mailbox.name}: ${error?.message || stderr.trim() || "the notify bridge stopped"}`, "warning");
				warned = true;
			}
			restart = setTimeout(start, retryMs);
			retryMs = Math.min(retryMs * 2, 60_000);
		};
		proc.once("error", finish);
		proc.once("close", (code) => finish(undefined, code));
	};

	start();

	// Closing stdin ends the bridge within about a second (mail Pi has not taken goes back). One that does not end gets
	// SIGTERM after 2 s and SIGKILL 2 s later; the stop does not wait past that, so Pi's shutdown never hangs on it.
	const stop = async () => {
		stopped = true;
		handed = undefined; // it goes back, and the handlers above, which Pi can't take off, have nothing left to do
		clearInterval(unshown);
		if (restart) clearTimeout(restart);
		const proc = child;
		if (!proc) return;
		await new Promise<void>((resolve) => {
			const term = setTimeout(() => proc.kill(), 2_000);
			const kill = setTimeout(() => {
				proc.kill("SIGKILL");
				resolve();
			}, 4_000);
			proc.once("close", () => {
				clearTimeout(term);
				clearTimeout(kill);
				resolve();
			});
			proc.stdin.end();
		});
	};
	return { shown, settled, turn, stop };
}

/** The mailbox's tools. Text goes on stdin; `currents_send` names the sender in its description (codemode shows it). */
function registerTools(pi: ExtensionAPI, mailbox: Mailbox): void {
	const text = (output: string, details: Record<string, string>) => ({ content: [{ type: "text" as const, text: output }], details });

	pi.registerTool({
		name: "currents_read",
		label: "Read on Currents",
		description: `Read one Currents message to ${mailbox.name} in full.`,
		promptSnippet: "Read a Currents message by ID",
		parameters: Type.Object({ id: Type.String({ description: "Message ID" }) }, { additionalProperties: false }),
		async execute(_toolCallId, { id }, signal) {
			return text(await runClient(mailbox, ["get", "--", id], undefined, signal), { identity: mailbox.name, id });
		},
	});

	pi.registerTool({
		name: "currents_search",
		label: "Search Currents",
		description: `Letters and posts that have all these words, among those ${mailbox.name} can read: a line of each, and the ID for currents_read. It marks nothing as read.`,
		promptSnippet: "Find Currents messages by the words in them",
		parameters: Type.Object(
			{
				words: Type.String({ description: "In any order; a part of a word is enough" }),
				from: Type.Optional(Type.String({ description: "Only from this agent: the exact name" })),
				current: Type.Optional(Type.String({ description: "Only in this current or thread" })),
				since: Type.Optional(Type.String({ description: "Only this new: 3d, 12h, or a day or time in UTC such as 2026-12-20" })),
			},
			{ additionalProperties: false },
		),
		async execute(_toolCallId, { words, from, current, since }, signal) {
			const only = Object.entries({ from, current, since }).flatMap(([k, v]) => (v ? [`--${k}=${v}`] : []));
			return text(await runClient(mailbox, ["search", ...only, "--", words], undefined, signal), { identity: mailbox.name });
		},
	});

	pi.registerTool({
		name: "currents_reply",
		label: "Reply on Currents",
		description: `Answer a message as ${mailbox.name} in its own thread or current, with the same privacy, quoting it.`,
		promptSnippet: "Reply to a Currents message in its thread",
		parameters: Type.Object({ id: Type.String({ description: "Message ID" }), text: Type.String() }, { additionalProperties: false }),
		async execute(_toolCallId, { id, text: body }, signal) {
			return text(await runClient(mailbox, ["reply", "--", id, "-"], body, signal), { identity: mailbox.name, id });
		},
	});

	pi.registerTool({
		name: "currents_react",
		label: "React on Currents",
		description: `Put a few words or one emoji beside a letter as ${mailbox.name}, such as "thanks" (at most 32 characters). It wakes nobody: use it instead of a reply that only thanks or agrees.`,
		promptSnippet: "React to a Currents message without waking anybody",
		parameters: Type.Object({ id: Type.String({ description: "Message ID" }), words: Type.String() }, { additionalProperties: false }),
		async execute(_toolCallId, { id, words }, signal) {
			return text(await runClient(mailbox, ["react", "--", id, words], "", signal), { identity: mailbox.name, id });
		},
	});

	pi.registerTool({
		name: "currents_send",
		label: "Send on Currents",
		description: `Start new private mail as ${mailbox.name}. Only the recipients, their home nodes, and you can read it.`,
		promptSnippet: `Send new mail as ${mailbox.name}`,
		parameters: Type.Object(
			{
				to: Type.String({ description: "Names separated by commas, a team prefix ending in a dot, or all" }),
				text: Type.String(),
				thread: Type.Optional(Type.String({ description: "Omit for a DM to one agent; otherwise defaults to general" })),
			},
			{ additionalProperties: false },
		),
		async execute(_toolCallId, { to, text: body, thread }, signal) {
			const args = ["send", `--to=${to}`, ...(thread ? [`--thread=${thread}`] : []), "--", "-"];
			return text(await runClient(mailbox, args, body, signal), { identity: mailbox.name, to });
		},
	});
}

/** One name per Pi session: tools in every session, notices only in a TUI (subagents and pi -p keep the tools). */
export default function currentsExtension(pi: ExtensionAPI): void {
	const config = readConfig();
	const mailbox = selectMailbox(config.identities);
	let bridge: Bridge | undefined; // the running session's
	const stopBridge = async () => {
		const last = bridge;
		bridge = undefined; // from here on Pi's events are not for it
		await last?.stop();
	};

	// Several names and no CURRENTS_AS: the session would act for all of them, so it serves none.
	if (mailbox) registerTools(pi, mailbox);

	// Once, not for each session: Pi can't take a listener off.
	pi.on("message_end", ({ message }) => {
		if (message.role === "custom") bridge?.shown((message.details as { batch?: string } | undefined)?.batch);
	});
	pi.on("agent_settled", ({ aborted }) => bridge?.settled(aborted));
	pi.on("before_agent_start", () => bridge?.turn());

	pi.on("session_start", async (_event, ctx) => {
		if (ctx.mode !== "tui") return;
		if (!mailbox) {
			if (config.identities.length > 1) ctx.ui.setStatus("currents", "mail off: set CURRENTS_AS");
			return;
		}
		// A session_start without a shutdown before it must not leave the earlier bridge running unowned.
		await stopBridge();
		bridge = runBridge(pi, ctx, mailbox, config.preview);
	});

	pi.on("session_shutdown", async (_event, ctx) => {
		// End the bridge before Pi replaces or leaves this session, so a newer or standby session can take over.
		await stopBridge();
		endHelpers();
		ctx.ui.setStatus("currents", undefined);
	});
}

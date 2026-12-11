/**
 * Pi GPUI bridge.
 *
 * Pi GPUI loads this file with `pi --mode rpc --extension <path>` for its
 * own pi processes only; nothing is installed. It fills two gaps in pi's RPC
 * protocol:
 *
 * 1. Moving within the session tree: the app sends
 *    `/pi-gpui-navigate <entryId> [summarize]` as a prompt and reloads the
 *    transcript after the bridge confirms the move.
 * 2. Usage details for the context popover: the last turn's tokens, the
 *    prompt cache lifetime, whether the provider bills a subscription, and
 *    plan limits from provider response headers. They are published as JSON
 *    through `setStatus("pi-gpui:usage", ...)`, which RPC forwards.
 * 3. Component widgets: RPC forwards `setWidget` only for string arrays and
 *    drops component factories. The bridge hosts those components itself,
 *    renders them to ANSI-styled lines and forwards the lines.
 * 4. Persistent todos: rpiv-todo's overlay hides completed rows at every
 *    agent_start. The bridge mirrors the extension's persisted snapshots and
 *    renders the `rpiv-todos` widget itself, keeping completed rows visible
 *    until they are deleted or cleared. Only pi-gpui's own pi processes load
 *    this file, so the TUI overlay keeps its upstream behavior.
 */
import { existsSync, readFileSync } from "node:fs";
import { homedir } from "node:os";
import { isAbsolute, join } from "node:path";

const STATUS_KEY = "pi-gpui:usage";
const WIDGET_COLUMNS = 160;
const WIDGET_ROWS = 50;
const WIDGET_RENDER_DELAY_MS = 50;
// chalk is colorless on RPC's piped stdout, so the theme's text styles emit SGR directly.
const SGR_STYLES: Record<string, readonly [number, number]> = {
	bold: [1, 22],
	italic: [3, 23],
	underline: [4, 24],
	inverse: [7, 27],
	strikethrough: [9, 29],
};

const hostedUIs = new WeakSet<object>();

type PlanLimit = { windowMinutes: number; usedPercent: number; resetsAt?: number };

export default function (pi: any) {
	let limits: { provider: string; limits: PlanLimit[] } | undefined;

	pi.registerCommand("pi-gpui-navigate", {
		description: "Internal: used by Pi GPUI to move within the session tree",
		handler: async (args: string, ctx: any) => {
			const [targetId, mode] = args.trim().split(/\s+/);
			if (!targetId) return;
			await ctx.waitForIdle?.();
			const result = await ctx.navigateTree(targetId, { summarize: mode === "summarize" });
			if (!result.cancelled) {
				ctx.ui.setStatus("pi-gpui:navigated", targetId);
			}
		},
	});

	const publish = (ctx: any) => {
		try {
			const model = ctx.model;
			if (!model || !ctx.hasUI) return;
			const branch = ctx.sessionManager.getBranch();
			const last = latestAssistantUsage(branch);
			let touchedAt: number | undefined;
			if (last && last.provider === model.provider && last.model === model.id) {
				touchedAt = last.at;
				for (const entry of branch) {
					if (entry.type !== "usage" || entry.kind !== "cache_warm" || entry.provider !== model.provider) continue;
					const at = Date.parse(entry.timestamp);
					if (Number.isFinite(at) && at > touchedAt) touchedAt = at;
				}
			}
			const retention = process.env.PI_CACHE_RETENTION === "long" ? "long" : "short";
			let subscription = model.provider === "kimi-coding";
			try {
				subscription ||= Boolean(ctx.modelRegistry?.isUsingOAuth?.(model));
			} catch {}
			ctx.ui.setStatus(
				STATUS_KEY,
				JSON.stringify({
					subscription,
					lastTurn: last?.counts,
					cacheSeconds: model.promptCache?.[retention],
					cacheTouchedAt: touchedAt,
					limits: limits && limits.provider === model.provider ? limits.limits : undefined,
				}),
			);
		} catch {}
	};

	pi.on("session_start", (_event: unknown, ctx: any) => {
		if (ctx.hasUI) {
			hostComponentWidgets(ctx.ui);
			todoInterceptOff = todoOverlayOff();
			if (todoForegroundSid === undefined) todoForegroundSid = todoSid(ctx);
			refreshTodos(ctx);
		}
		publish(ctx);
	});
	const refreshTodos = (ctx: any) => {
		if (!ctx?.hasUI || todoSid(ctx) !== todoForegroundSid) return;
		replayTodos(ctx);
		publishTodos(ctx.ui);
	};
	pi.on("session_compact", (_event: unknown, ctx: any) => refreshTodos(ctx));
	pi.on("session_tree", (_event: unknown, ctx: any) => refreshTodos(ctx));
	pi.on("message_end", (_event: unknown, ctx: any) => refreshTodos(ctx));
	pi.on("tool_execution_end", (event: any, ctx: any) => {
		if (event.toolName !== "todo" || event.isError) return;
		if (!ctx?.hasUI || todoSid(ctx) !== todoForegroundSid) return;
		if (!isTodoState(event.result?.details)) return;
		todoState = copyTodoState(event.result.details);
		publishTodos(ctx.ui);
	});
	pi.on("session_shutdown", (_event: unknown, ctx: any) => {
		if (todoSid(ctx) !== todoForegroundSid) return;
		todoForegroundSid = undefined;
		todoState = undefined;
	});
	pi.on("model_select", (_event: unknown, ctx: any) => publish(ctx));
	pi.on("agent_settled", (_event: unknown, ctx: any) => publish(ctx));
	pi.on("after_provider_response", (event: any, ctx: any) => {
		const provider = ctx.model?.provider;
		if (!provider || event.status < 200 || event.status >= 300) return;
		const parsed = parsePlanLimits(event.headers ?? {});
		if (parsed.length === 0) return;
		limits = { provider, limits: parsed };
		publish(ctx);
	});
}

/**
 * Replaces `setWidget` on the session's UI context, which every extension
 * shares, so component factories render here instead of being dropped.
 * pi loads `--extension` files first, so this runs before other extensions'
 * `session_start` handlers.
 */
function hostComponentWidgets(ui: any) {
	if (hostedUIs.has(ui)) return;
	hostedUIs.add(ui);
	const forward = ui.setWidget;
	const theme = styledTheme(ui.theme);
	ui.theme = theme;
	const hosts = new Map<string, { dispose: () => void }>();
	todoHosts.set(ui, {
		theme,
		published: "",
		publish: (lines) => forward(TODO_WIDGET_KEY, lines, { placement: "aboveEditor" }),
	});
	ui.setWidget = (key: string, content: unknown, options?: { placement?: string }) => {
		if (key === TODO_WIDGET_KEY && !todoInterceptOff) {
			if (typeof content === "function") {
				// The extension factory would hide completed rows; render snapshots instead.
				publishTodos(ui);
				return;
			}
			if (content === undefined) {
				// The extension auto-hides once it hid every row; keep ours while tasks remain.
				if (renderTodos(theme).length === 0) {
					const host = todoHosts.get(ui);
					if (host) host.published = "";
					forward(key, undefined, options);
				}
				return;
			}
		}
		if (key === WARDEN_WIDGET_KEY) {
			// Warden's status line becomes the composer-row dot, not a card: host the
			// component but publish a level token plus the raw lines under a reserved key.
			hosts.get(WARDEN_STATUS_KEY)?.dispose();
			hosts.delete(WARDEN_STATUS_KEY);
			if (content === undefined) {
				forward(WARDEN_STATUS_KEY, undefined, options);
				return;
			}
			const publish = (lines: string[]) =>
				forward(WARDEN_STATUS_KEY, [wardenLevel(lines), ...lines.flatMap((line) => {
					const body = wardenBody(line);
					return body === undefined ? [] : [body];
				})], options);
			if (typeof content !== "function") {
				publish(content as string[]);
				return;
			}
			try {
				hosts.set(WARDEN_STATUS_KEY, hostWidget(content, theme, publish, WARDEN_COLUMNS));
			} catch (error) {
				console.error(`pi-gpui: warden status failed to start: ${error}`);
				forward(WARDEN_STATUS_KEY, undefined, options);
			}
			return;
		}
		hosts.get(key)?.dispose();
		hosts.delete(key);
		if (typeof content !== "function") {
			forward(key, content, options);
			return;
		}
		try {
			hosts.set(key, hostWidget(content, theme, (lines) => forward(key, lines, options)));
		} catch (error) {
			console.error(`pi-gpui: widget ${key} failed to start: ${error}`);
			forward(key, undefined, options);
		}
	};
}

function hostWidget(factory: (tui: unknown, theme: unknown) => any, theme: unknown, publish: (lines: string[]) => void, columns = WIDGET_COLUMNS) {
	let timer: ReturnType<typeof setTimeout> | undefined;
	let disposed = false;
	let published = "";
	const render = () => {
		timer = undefined;
		if (disposed) return;
		let lines: string[] = [];
		try {
			lines = component.render(columns);
		} catch (error) {
			console.error(`pi-gpui: widget render failed: ${error}`);
		}
		const serialized = JSON.stringify(lines);
		if (serialized === published) return;
		published = serialized;
		publish(lines);
	};
	const requestRender = () => {
		if (!disposed && !timer) timer = setTimeout(render, WIDGET_RENDER_DELAY_MS);
	};
	const tui = { requestRender, terminal: { columns, rows: WIDGET_ROWS } };
	const component = factory(tui, theme);
	requestRender();
	return {
		dispose: () => {
			disposed = true;
			clearTimeout(timer);
			component.dispose?.();
		},
	};
}

function styledTheme(theme: any) {
	return new Proxy(theme, {
		get(target, property) {
			const codes = typeof property === "string" ? SGR_STYLES[property] : undefined;
			if (codes) return (text: string) => `\x1b[${codes[0]}m${text}\x1b[${codes[1]}m`;
			const value = Reflect.get(target, property);
			return typeof value === "function" ? value.bind(target) : value;
		},
	});
}

// ---------------------------------------------------------------------------
// Persistent todos: state mirrors rpiv-todo's persisted snapshots.
// ---------------------------------------------------------------------------
const TODO_WIDGET_KEY = "rpiv-todos";
const WARDEN_WIDGET_KEY = "pi-warden";
const WARDEN_STATUS_KEY = "pi-warden-status";

/** Verdict chips warden renders, longest first; mirrors its LEVEL_COLOR families. */
const WARDEN_CHIPS: Array<[string, string]> = [
	["stopped, recovering", "error"],
	["possible credentials", "warning"],
	["appended silently", "muted"],
	["false claim", "error"],
	["confirm", "error"],
	["deny", "error"],
	["stuck", "error"],
	["stopped", "error"],
	["error", "error"],
	["unverified", "warning"],
	["nudged", "warning"],
	["reported", "warning"],
	["violation", "warning"],
	["warn", "warning"],
	["wake", "warning"],
	["allow", "success"],
	["ok", "success"],
	["skipped", "muted"],
	["silent", "muted"],
];
const WARDEN_SEVERITY: Record<string, number> = { muted: 0, success: 1, warning: 2, error: 3 };

/** The worst verdict chip across the rendered status lines, as a level token. */
function wardenLevel(lines: string[]): string {
	let worst = "";
	const consider = (level: string) => {
		if (WARDEN_SEVERITY[level] > (WARDEN_SEVERITY[worst] ?? -1)) worst = level;
	};
	for (const line of lines) {
		const text = line.replace(/\x1b\[[0-9;]*m/g, "").trimStart().toUpperCase();
		let matched = false;
		for (const [chip, level] of WARDEN_CHIPS) {
			const upper = chip.toUpperCase();
			const matches = text.startsWith(upper) && (text.length === upper.length || text[upper.length] === " ");
			if (!matches) continue;
			consider(level);
			matched = true;
			break;
		}
		if (matched) continue;
		// Live mode can show a notice line with no verdict chip; the guard names its severity.
		const guard = text.split(/\s+/)[0] ?? "";
		if (guard === "SECURITY" || guard === "NOTICE" || /INJECTION|TAINT|CREDENTIAL/.test(text)) {
			consider("warning");
		} else {
			consider("muted");
		}
	}
	return worst;
}
/** The popover strips the rail and wraps bodies itself; continuation lines would break the strip. */
const WARDEN_COLUMNS = 1000;
/** Guard names occupying the muted rail cell after the verdict chip. */
const WARDEN_GUARDS = new Set(["action", "stuck", "done", "cause", "prose", "security", "context", "runaway", "rules", "subagent", "notice"]);

/** The message without the verdict chip and guard rail; undefined when the line carries no message (folded quiet verdicts). */
function wardenBody(line: string): string | undefined {
	const plain = line.replace(/\x1b\[[0-9;]*m/g, "");
	let i = 0;
	const spaces = () => {
		while (plain[i] === " ") i++;
	};
	const token = () => /^[^\s]+/.exec(plain.slice(i))?.[0] ?? "";
	spaces();
	const upper = plain.slice(i).toUpperCase();
	for (const [chip] of WARDEN_CHIPS) {
		const word = chip.toUpperCase();
		if (upper.startsWith(word) && (upper.length === word.length || upper[word.length] === " ")) {
			i += word.length;
			spaces();
			break;
		}
	}
	const guard = token();
	if (!WARDEN_GUARDS.has(guard)) return line; // unknown shape: keep as rendered
	i += guard.length;
	spaces();
	if (token() === "·" || i >= plain.length) return undefined; // rail only, no message
	// Map the plain-text offset back past the SGR escapes.
	let raw = 0;
	let seen = 0;
	while (raw < line.length && seen < i) {
		if (line[raw] === "\x1b") {
			const escape = /^\x1b\[[0-9;]*m/.exec(line.slice(raw));
			raw += escape ? escape[0].length : 1;
		} else {
			raw++;
			seen++;
		}
	}
	return line.slice(raw);
}
const TODO_STATE_ENTRY = "rpiv-todo-state";
const TODO_STATUSES = new Set(["pending", "in_progress", "completed", "deleted"]);

type TodoTask = {
	id: number;
	subject: string;
	status: string;
	activeForm?: string;
	blockedBy?: number[];
};
type TodoState = { tasks: TodoTask[]; nextId: number };

let todoState: TodoState | undefined;
let todoForegroundSid: string | undefined;
let todoInterceptOff = false;
const todoHosts = new WeakMap<
	object,
	{ theme: any; published: string; publish: (lines: string[] | undefined) => void }
>();

const todoSid = (ctx: any): string => ctx?.sessionManager?.getSessionId?.() ?? "";

function isTodoTask(value: unknown): boolean {
	if (!value || typeof value !== "object") return false;
	const t = value as Record<string, unknown>;
	if (!Number.isSafeInteger(t.id) || typeof t.subject !== "string" || !TODO_STATUSES.has(t.status as string)) {
		return false;
	}
	if (t.activeForm !== undefined && typeof t.activeForm !== "string") return false;
	if (t.blockedBy !== undefined && !Array.isArray(t.blockedBy)) return false;
	return !t.blockedBy || t.blockedBy.every(Number.isSafeInteger);
}

/** Shape guard for the `TaskDetails` snapshot (tasks + nextId), as replay.ts validates it. */
function isTodoState(value: unknown): value is TodoState {
	if (!value || typeof value !== "object") return false;
	const v = value as Record<string, unknown>;
	return Number.isSafeInteger(v.nextId) && Array.isArray(v.tasks) && v.tasks.every(isTodoTask);
}

function copyTodoState(state: TodoState): TodoState {
	return {
		tasks: state.tasks.map((t) => ({ ...t, blockedBy: t.blockedBy ? [...t.blockedBy] : undefined })),
		nextId: state.nextId,
	};
}

/** Last-write-wins branch replay, mirroring rpiv-todo state/replay.ts: state entries win over toolResult snapshots. */
function replayTodos(ctx: any): void {
	let fromEntries: TodoState | undefined;
	let fromResults: TodoState | undefined;
	for (const entry of ctx.sessionManager.getBranch()) {
		if (entry?.type === "custom") {
			if (entry.customType === TODO_STATE_ENTRY && isTodoState(entry.data)) fromEntries = entry.data;
			continue;
		}
		const msg = entry?.type === "message" ? entry.message : undefined;
		if (msg?.role === "toolResult" && msg.toolName === "todo" && isTodoState(msg.details)) fromResults = msg.details;
	}
	const found = fromEntries ?? fromResults;
	todoState = found ? copyTodoState(found) : { tasks: [], nextId: 1 };
}

/** rpiv-todo's `maxWidgetLines: 0` turns the overlay off; honor it in the GUI too. */
function todoOverlayOff(): boolean {
	const home = homedir();
	const raw = (process.env.XDG_CONFIG_HOME ?? "").trim();
	const expanded = raw === "~" ? home : raw.startsWith("~/") ? join(home, raw.slice(2)) : raw;
	const xdgDir = raw && isAbsolute(expanded) ? expanded : join(home, ".config");
	for (const dir of [xdgDir, join(home, ".config")]) {
		const path = join(dir, "rpiv-todo", "config.json");
		if (!existsSync(path)) continue;
		try {
			return JSON.parse(readFileSync(path, "utf-8"))?.maxWidgetLines === 0;
		} catch {
			return false;
		}
	}
	return false;
}

/** Same control-character stripping as rpiv-todo tool/sanitize.ts, so task text cannot inject SGR or break rows. */
function sanitizeTodoText(value: string): string {
	return value
		.replace(/(?:\u001b\[|\u009b)[0-?]*[ -/]*[@-~]/g, "")
		.replace(/(?:\u001b\]|\u009d)[^\u0007\u009c\u001b]*(?:\u0007|\u009c|\u001b\\)?/g, "")
		.replace(/\u001b./g, "")
		.replace(/[\u2028\u2029]/g, " ")
		.replace(/[\u0000-\u001f\u007f-\u009f]/g, (character) =>
			character === "\n" || character === "\r" || character === "\t" ? " " : "",
		)
		.replace(/[\u200e\u200f\u202a-\u202e\u2066-\u2069]/g, "");
}

/** Overlay row grammar (view/format.ts), without the hide filter, line budget or width truncation: the GUI card wraps and expands. */
function renderTodos(theme: any): string[] {
	const tasks = (todoState?.tasks ?? []).filter((t) => t.status !== "deleted");
	if (tasks.length === 0) return [];
	const completed = tasks.filter((t) => t.status === "completed").length;
	const active = tasks.some((t) => t.status === "in_progress");
	const headingColor = active ? "accent" : "dim";
	const showIds = tasks.some((t) => t.blockedBy && t.blockedBy.length > 0);
	const lines = [
		theme.fg(headingColor, `${active ? "●" : "○"} Todos (${completed}/${tasks.length})`),
	];
	tasks.forEach((task, index) => {
		const glyph =
			task.status === "completed"
				? theme.fg("success", "✓")
				: task.status === "in_progress"
					? theme.fg("warning", "◐")
					: theme.fg("dim", "○");
		let subject = theme.fg(
			task.status === "in_progress" ? "accent" : task.status === "completed" ? "muted" : "text",
			sanitizeTodoText(task.subject),
		);
		if (task.status === "completed") subject = theme.strikethrough(subject);
		let row = glyph;
		if (showIds) row += ` ${theme.fg("dim", `#${task.id}`)}`;
		row += ` ${subject}`;
		if (task.status === "in_progress" && task.activeForm) {
			row += ` ${theme.fg("muted", `(${sanitizeTodoText(task.activeForm)})`)}`;
		}
		if (task.blockedBy && task.blockedBy.length > 0) {
			row += ` ${theme.fg("muted", `⛓ ${task.blockedBy.map((id) => `#${id}`).join(",")}`)}`;
		}
		lines.push(`${theme.fg("dim", index === tasks.length - 1 ? "└─" : "├─")} ${row}`);
	});
	return lines;
}

/**
 * Summary token for the composer-row TODO indicator: `active` while any
 * task is unfinished, plus the done/total counts. Prepend it to the lines;
 * the GUI splits it off before rendering the rows.
 */
function todoSummary(): string {
	const tasks = (todoState?.tasks ?? []).filter((t) => t.status !== "deleted");
	const completed = tasks.filter((t) => t.status === "completed").length;
	const unfinished = tasks.some((t) => t.status !== "completed");
	return `${unfinished ? "active" : "idle"} ${completed}/${tasks.length}`;
}

function publishTodos(ui: any): void {
	const host = todoHosts.get(ui);
	if (!host || todoInterceptOff) return;
	const lines = renderTodos(host.theme);
	const payload = lines.length > 0 ? [todoSummary(), ...lines] : undefined;
	const serialized = JSON.stringify(payload);
	if (serialized === host.published) return;
	host.published = serialized;
	host.publish(payload);
}

function latestAssistantUsage(branch: any[]) {
	for (let index = branch.length - 1; index >= 0; index -= 1) {
		const entry = branch[index];
		if (entry?.type !== "message" || entry.message?.role !== "assistant") continue;
		const message = entry.message;
		if (message.stopReason === "aborted" || message.stopReason === "error") continue;
		const { input = 0, output = 0, cacheRead = 0, cacheWrite = 0 } = message.usage ?? {};
		if (input + output + cacheRead + cacheWrite === 0) continue;
		return {
			counts: { input, output, cacheRead, cacheWrite },
			provider: message.provider,
			model: message.model,
			at: message.timestamp,
		};
	}
	return undefined;
}

/** Subscription limits: ChatGPT (Codex) and Claude unified rate-limit headers. */
function parsePlanLimits(raw: Record<string, string>): PlanLimit[] {
	const headers = new Map(Object.entries(raw).map(([name, value]) => [name.toLowerCase(), value]));
	const number = (name: string) => {
		const value = headers.get(name);
		if (value === undefined || value.trim() === "") return undefined;
		const parsed = Number(value);
		return Number.isFinite(parsed) ? parsed : undefined;
	};
	const limits: PlanLimit[] = [];
	for (const slot of ["primary", "secondary"]) {
		const windowMinutes = number(`x-codex-${slot}-window-minutes`);
		const usedPercent = number(`x-codex-${slot}-used-percent`);
		if (!windowMinutes || usedPercent === undefined) continue;
		const resetAt = number(`x-codex-${slot}-reset-at`);
		const resetAfter = number(`x-codex-${slot}-reset-after-seconds`);
		const resetsAt = resetAt ? resetAt * 1000 : resetAfter ? Date.now() + resetAfter * 1000 : undefined;
		limits.push({ windowMinutes, usedPercent, resetsAt });
	}
	for (const [slot, windowMinutes] of [["5h", 300], ["7d", 10080]] as const) {
		const utilization = number(`anthropic-ratelimit-unified-${slot}-utilization`);
		if (utilization === undefined) continue;
		const reset = number(`anthropic-ratelimit-unified-${slot}-reset`);
		limits.push({ windowMinutes, usedPercent: utilization * 100, resetsAt: reset ? reset * 1000 : undefined });
	}
	return limits;
}

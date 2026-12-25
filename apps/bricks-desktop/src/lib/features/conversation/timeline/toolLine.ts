// One trace line per tool call (its title says what it does or did), and the
// one-line trace of a refused approval. Shared by the timeline and the
// sub-agent lines. Pure functions only.

import { t } from '$lib/i18n/i18n';
import { DECIDED_BY_LABEL, formatDuration, formatToolName } from '../format';
import type { DecidedBy } from '$lib/ipc/engine';
import type { MessageKey } from '$lib/i18n/messages/en';

/** What the line says about a call. */
export type ToolLineState = 'running' | 'done' | 'failed' | 'interrupted';

export const TOOL_LINE_LABEL: Record<ToolLineState, string> = {
	get running() { return t('common.running') },
	get done() { return t('common.finished') },
	get failed() { return t('common.failed') },
	get interrupted() { return t('common.interrupted') }
};

/** The facts of a call that the line depends on (a timeline tool or a sub-agent tool). */
export interface ToolCallFacts {
	status: 'running' | 'ok' | 'error';
	durationMs?: number;
	output?: string;
}

/**
 * State of a call. `interrupted` is true when the run (or sub-agent) that made the
 * call ended by cancellation or interruption. The reducer marks the calls still
 * running at the end of a run as errors without a result: under such a run, those
 * calls are interruptions, not failures. A call with a result stays done or failed.
 */
export function toolLineState(call: ToolCallFacts, interrupted: boolean): ToolLineState {
	if (call.status === 'ok') return 'done';
	if (call.status === 'running') return interrupted ? 'interrupted' : 'running';
	if (interrupted && call.durationMs === undefined && call.output === undefined) {
		return 'interrupted';
	}
	return 'failed';
}

type Verb = 'read' | 'edit' | 'search' | 'run' | 'fetch' | 'inspect' | 'stop';

const VERB_OF: Record<string, Verb> = {
	Read: 'read', ViewImage: 'read',
	Write: 'edit', Edit: 'edit', MultiEdit: 'edit', apply_patch: 'edit', NotebookEdit: 'edit', DocBuild: 'edit',
	Search: 'search',
	Bash: 'run', bash: 'run', Shell: 'run', PowerShell: 'run',
	WebFetch: 'fetch', WebSearch: 'fetch'
};

const VERB_KEY: Record<Verb, { now: MessageKey; past: MessageKey }> = {
	read: { now: 'conversation.toolReading', past: 'conversation.toolRead' },
	edit: { now: 'conversation.toolEditing', past: 'conversation.toolEdited' },
	search: { now: 'conversation.toolSearching', past: 'conversation.toolSearched' },
	run: { now: 'conversation.toolRunning', past: 'conversation.toolRan' },
	fetch: { now: 'conversation.toolFetching', past: 'conversation.toolFetched' },
	inspect: { now: 'conversation.toolInspecting', past: 'conversation.toolInspected' },
	stop: { now: 'conversation.toolStopping', past: 'conversation.toolStopped' }
};

function field(input: unknown, keys: string[]): string | null {
	if (typeof input !== 'object' || input === null) return null;
	const record = input as Record<string, unknown>;
	for (const key of keys) {
		const value = record[key];
		if (typeof value === 'string' && value.trim() !== '') return value.trim().replace(/\s+/g, ' ');
	}
	return null;
}

const PARTIAL_FILE_PATH_RE =
	/(?:^|[{,])\s*"(?:file_path|path|notebook_path)"\s*:\s*"((?:[^"\\]|\\.)*)"/;

/**
 * Safely extracts `"file_path"`, `"path"`, or `"notebook_path"` from a partial/incomplete
 * JSON tool-input buffer without invoking `JSON.parse` on the incomplete object.
 */
export function extractPartialFilePath(rawJson: string): string | null {
	if (!rawJson) return null;
	const match = PARTIAL_FILE_PATH_RE.exec(rawJson);
	if (!match) return null;
	let value = match[1];
	try {
		value = JSON.parse(`"${match[1]}"`) as string;
	} catch {
		// Keep raw capture if unescaping fails.
	}
	const normalized = value.trim().replace(/\s+/g, ' ');
	return normalized === '' ? null : normalized;
}

const PARTIAL_DESCRIPTION_RE = /(?:^|[{,])\s*"description"\s*:\s*("(?:[^"\\]|\\.)*")/;

/**
 * What a command does: its description, readable as soon as it has streamed. A call without one
 * (PowerShell, an older conversation) shows the first line of the command.
 */
export function commandTitle(input: unknown, streamingInput?: string): string | null {
	const described = field(input, ['description']);
	if (described) return described;
	const streamed = streamingInput ? PARTIAL_DESCRIPTION_RE.exec(streamingInput)?.[1] : undefined;
	if (streamed) {
		const partial = field({ description: parsedString(streamed) }, ['description']);
		if (partial) return partial;
	}
	const command = (input as { command?: unknown } | null)?.command;
	if (typeof command !== 'string') return null;
	return command.trim().split('\n')[0].trim() || null;
}

function parsedString(json: string): string {
	try {
		return JSON.parse(json) as string;
	} catch {
		return '';
	}
}

function verbFor(name: string, input: unknown): Verb | null {
	const base = VERB_OF[name] ?? null;
	if (base !== 'run') return base;
	const action = field(input, ['action']);
	if (action === 'list' || action === 'status' || action === 'output' || action === 'wait') {
		return 'inspect';
	}
	if (action === 'stop') return 'stop';
	return 'run';
}

/** What the call works on: a file name, a pattern, a command, an address, or a job. */
function target(verb: Verb, input: unknown): string | null {
	switch (verb) {
		case 'read':
		case 'edit': {
			const path = field(input, ['file_path', 'path', 'notebook_path']);
			return path ? (path.split(/[\\/]/).filter(Boolean).pop() ?? path) : null;
		}
		case 'search':
			return field(input, ['pattern', 'query']);
		case 'run':
			return field(input, ['command']);
		case 'fetch':
			return field(input, ['url', 'query']);
		case 'inspect':
			return field(input, ['action']) === 'list'
				? t('conversation.toolJobsTarget')
				: field(input, ['job_id']);
		case 'stop':
			return field(input, ['job_id']);
	}
}

/**
 * The title of a call's line: « Exécute cargo test » while it runs, « A exécuté
 * cargo test » once it ended. A tool without a known verb, or a call without a
 * target, is named by the tool.
 */
export function toolTitle(
	name: string,
	input: unknown,
	state: ToolLineState,
	streamingInput?: string,
): string {
	const verb = verbFor(name, input);
	let what = verb ? target(verb, input) : null;
	if (!what && (verb === 'read' || verb === 'edit') && streamingInput) {
		const extracted = extractPartialFilePath(streamingInput);
		if (extracted) {
			what = extracted.split(/[\\/]/).filter(Boolean).pop() ?? extracted;
		}
	}
	if (!verb || !what) return formatToolName(name);
	const key = VERB_KEY[verb][state === 'running' ? 'now' : 'past'];
	return t(key, { target: what });
}

/** Compact elapsed time; `null` when the engine gave no valid duration. */
export function formatToolDuration(ms: number | undefined): string | null {
	if (ms === undefined || !Number.isFinite(ms) || ms < 0) return null;
	return formatDuration(ms);
}

/** A refused approval in one line: the tool, and who refused it. */
export function refusalTrace(tool: string, by: DecidedBy): string {
	return `${t('common.refused2')} · ${formatToolName(tool)} · ${DECIDED_BY_LABEL[by]}`;
}

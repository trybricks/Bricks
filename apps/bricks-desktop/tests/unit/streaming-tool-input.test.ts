// @vitest-environment happy-dom
// Unit tests for Lot 4 streaming tool inputs: `tool_input_start` -> `tool_input_delta` ->
// `tool_started` in-place merge without duplicates, `extractPartialFilePath`, opportunistic
// file_path preview in `toolLine.ts`, and live line/byte counters in `ToolRow.tsx`.
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { flushReact, mountReact, type MountedComponent } from './react-test-utils';
import { setLanguage } from '../../src/lib/i18n/i18n';
import { Conversation, type ToolItem } from '../../src/lib/state/conversation';
import {
	extractPartialFilePath,
	toolTitle,
} from '../../src/lib/features/conversation/timeline/toolLine';
import ToolRow, {
	type ToolRowProps,
} from '../../src/lib/features/conversation/timeline/ToolRow';
import { EnvelopeFeed, PROJECT_ID, T0, openedSession } from './fixtures';

const RUN = 'run-stream-tool';
const plain = (s: string) => s.replace(/[\u00a0\u202f]/g, ' ');

function openRun() {
	const conv = new Conversation(openedSession(), PROJECT_ID);
	const feed = new EnvelopeFeed({ runId: RUN });
	conv.apply(feed.next({ type: 'run_started', prompt: 'Écris', attachments: [], model: 'm' }, { at: T0 }));
	return { conv, feed };
}

function toolItems(conv: Conversation): ToolItem[] {
	return conv.items.filter((i): i is ToolItem => i.kind === 'tool');
}

let target: HTMLDivElement;
let mounted: MountedComponent<ToolRowProps> | null = null;

beforeEach(() => {
	setLanguage('fr');
	target = document.createElement('div');
	document.body.appendChild(target);
});

afterEach(() => {
	mounted?.unmount();
	mounted = null;
	target.remove();
	setLanguage('fr');
});

describe('extractPartialFilePath', () => {
	it('extracts file_path, path, and notebook_path from incomplete JSON', () => {
		expect(extractPartialFilePath('{"file_path":"src/foo.ts","content":"hello')).toBe('src/foo.ts');
		expect(extractPartialFilePath('{"other": 1, "path": "/work/bar.md", "body":')).toBe('/work/bar.md');
		expect(extractPartialFilePath('{"notebook_path":"nb/demo.ipynb","source":')).toBe('nb/demo.ipynb');
		expect(extractPartialFilePath('{"file_path":"C:\\\\work\\\\a.ts","content":')).toBe('C:\\work\\a.ts');
	});

	it('returns null until the string literal is closed or when absent', () => {
		expect(extractPartialFilePath('')).toBeNull();
		expect(extractPartialFilePath('{"file_path":"src/partial')).toBeNull();
		expect(extractPartialFilePath('{"command":"echo hi"}')).toBeNull();
		expect(extractPartialFilePath('not json')).toBeNull();
	});
});

describe('toolTitle with streamingInput fallback', () => {
	it('uses extracted path when input has no file_path yet', () => {
		setLanguage('en');
		expect(
			toolTitle('Write', {}, 'running', '{"file_path":"src/app.ts","content":"export const x = 1;'),
		).toBe('Editing app.ts');
		setLanguage('fr');
		expect(
			toolTitle('Write', {}, 'running', '{"file_path":"src/app.ts","content":"export const x = 1;'),
		).toBe('Modifie app.ts');
	});
});

describe('Conversation streaming tool input lifecycle', () => {
	it('creates one ToolItem on tool_input_start, updates on deltas, and merges in place on tool_started', () => {
		const { conv, feed } = openRun();

		conv.apply(
			feed.next({
				type: 'tool_input_start',
				tool_call_id: 'tc-w1',
				name: 'Write',
			}),
		);

		let items = toolItems(conv);
		expect(items).toHaveLength(1);
		const stableId = items[0].id;
		expect(items[0]).toMatchObject({
			toolCallId: 'tc-w1',
			name: 'Write',
			status: 'running',
			input: {},
			inputStreaming: true,
			streamingInput: '',
			streamingBytes: 0,
			streamingLines: 0,
		});

		conv.apply(
			feed.next({
				type: 'tool_input_delta',
				tool_call_id: 'tc-w1',
				name: 'Write',
				delta: '{"file_path":"src/foo.ts","content":"line1\nline2',
				bytes: 45,
			}),
		);
		conv.apply(
			feed.next({
				type: 'tool_input_delta',
				tool_call_id: 'tc-w1',
				name: 'Write',
				delta: '\nline3"}',
				bytes: 53,
			}),
		);

		items = toolItems(conv);
		expect(items).toHaveLength(1);
		expect(items[0].id).toBe(stableId);
		expect(items[0].inputStreaming).toBe(true);
		expect(items[0].streamingBytes).toBe(53);
		expect(items[0].streamingLines).toBe(3);
		expect(items[0].input).toEqual({ file_path: 'src/foo.ts' });

		// tool_started updates the same item in place without creating a duplicate
		conv.apply(
			feed.next({
				type: 'tool_started',
				tool_call_id: 'tc-w1',
				name: 'Write',
				input: { file_path: 'src/foo.ts', content: 'line1\nline2\nline3' },
			}),
		);

		items = toolItems(conv);
		expect(items).toHaveLength(1);
		expect(items[0].id).toBe(stableId);
		expect(items[0].inputStreaming).toBe(false);
		expect(items[0].streamingInput).toBeUndefined();
		expect(items[0].input).toEqual({
			file_path: 'src/foo.ts',
			content: 'line1\nline2\nline3',
		});

		// Subsequent late/spurious delta after tool_started does not overwrite finalized input
		conv.apply(
			feed.next({
				type: 'tool_input_delta',
				tool_call_id: 'tc-w1',
				name: 'Write',
				delta: 'extra',
				bytes: 99,
			}),
		);
		expect(toolItems(conv)[0].input).toEqual({
			file_path: 'src/foo.ts',
			content: 'line1\nline2\nline3',
		});
	});

	it('clears inputStreaming on run_finished when a streaming call is interrupted', () => {
		const { conv, feed } = openRun();
		conv.apply(feed.next({ type: 'tool_input_start', tool_call_id: 'tc-cancel', name: 'Edit' }));
		conv.apply(
			feed.next({
				type: 'tool_input_delta',
				tool_call_id: 'tc-cancel',
				name: 'Edit',
				delta: '{"file_path":"a.ts"',
				bytes: 20,
			}),
		);
		conv.apply(feed.next({ type: 'run_finished', outcome: 'cancelled', text: '', turns: 1 }));
		const item = toolItems(conv)[0];
		expect(item.status).toBe('error');
		expect(item.inputStreaming).toBe(false);
		expect(item.streamingInput).toBeUndefined();
	});

	it('ignores tool_input_start and tool_input_delta when replaying idle history', () => {
		const feed = new EnvelopeFeed({ runId: 'idle-run' });
		const conv = new Conversation(
			openedSession({
				recent_events: [
					feed.next({ type: 'run_started', prompt: 'Hi', attachments: [], model: 'm' }),
					feed.next({ type: 'tool_input_start', tool_call_id: 'tc-idle', name: 'Write' }),
					feed.next({
						type: 'tool_input_delta',
						tool_call_id: 'tc-idle',
						name: 'Write',
						delta: '{"file_path":"x.ts"}',
						bytes: 20,
					}),
					feed.next({ type: 'run_finished', outcome: 'succeeded', text: 'Done', turns: 1 }),
				],
			}),
			PROJECT_ID,
		);
		expect(toolItems(conv)).toHaveLength(0);
	});
});

describe('ToolRow live streaming indicator', () => {
	it('displays live line and byte counters while inputStreaming is active, then clears them', () => {
		const { conv, feed } = openRun();
		conv.apply(feed.next({ type: 'tool_input_start', tool_call_id: 'tc-ui', name: 'Write' }));

		const initialItem = toolItems(conv)[0];
		mounted = mountReact(ToolRow, {
			target,
			props: { item: initialItem, conversation: conv },
		});

		expect(plain(target.textContent ?? '')).toContain('Write');
		expect(plain(target.textContent ?? '')).toContain('0 ligne · 0 o');

		flushReact(() => {
			conv.apply(
				feed.next({
					type: 'tool_input_delta',
					tool_call_id: 'tc-ui',
					name: 'Write',
					delta: '{"file_path":"src/hello.ts","content":"a\nb\nc',
					bytes: 42,
				}),
			);
		});

		expect(plain(target.textContent ?? '')).toContain('Modifie hello.ts');
		expect(plain(target.textContent ?? '')).toContain('3 lignes · 42 o');

		flushReact(() => {
			conv.apply(
				feed.next({
					type: 'tool_started',
					tool_call_id: 'tc-ui',
					name: 'Write',
					input: { file_path: 'src/hello.ts', content: 'a\nb\nc' },
				}),
			);
		});

		expect(plain(target.textContent ?? '')).toContain('Modifie hello.ts');
		expect(plain(target.textContent ?? '')).not.toContain('3 lignes · 42 o');
	});
});

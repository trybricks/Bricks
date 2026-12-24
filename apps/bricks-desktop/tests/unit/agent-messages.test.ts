// Sub-agent reports and Messagent messages in the conversation: parsing
// `<agent_message>` system notes, live `agent_message` events, waking `main`
// (continuing the previous response with one copy anchor), waiting after Stop,
// and reopening from stored history.
import { describe, expect, it } from 'vitest';
import { timelineBlocks } from '../../src/lib/features/conversation/runBlocks';
import type { HistoryMessage, RunRecord } from '../../src/lib/ipc/client';
import { parseAgentMessage } from '../../src/lib/state/agentMessages';
import { Conversation, openedRun, type AgentMessageItem } from '../../src/lib/state/conversation';
import { EnvelopeFeed, MODEL, PROJECT_ID, T0, openedSession } from './fixtures';

const FIRST = 'run-first';
const WOKEN = 'run-woken';

const BODY = '[general-1 ended: completed]\nAll tests pass.';
const NOTE = `<agent_message from="general-1" to="main" report="true">\n${BODY}\n</agent_message>`;

const text = (role: HistoryMessage['role'], value: string, opened_run?: string): HistoryMessage => ({
	role,
	attachments: [],
	blocks: [{ type: 'text', text: value }],
	...(opened_run ? { opened_run } : {}),
});

const HISTORY: HistoryMessage[] = [
	text('user', 'Start a sub-agent'),
	text('assistant', 'Started general-1.'),
	text('system', NOTE, WOKEN),
	text('assistant', 'The sub-agent passed all tests.'),
];

const record = (run_id: string, user_index: number | null, assistant_text: string): RunRecord => ({
	version: 1,
	run_id,
	user_index,
	started_at: T0,
	finished_at: T0 + 5_000,
	outcome: 'succeeded',
	files: [],
	commands: [],
	assistant_text,
	usage: null,
});

const kinds = (conv: Conversation) => conv.items.map((i) => (openedRun(i) ? 'opening' : i.kind));

const shape = (conv: Conversation) =>
	timelineBlocks(conv.items, conv.items, conv.runs, conv.runningRunId).map((b) =>
		b.kind === 'work' ? 'work' : b.answer ? 'answer' : openedRun(b.item) ? 'opening' : b.item.kind,
	);

function firstRun(): Conversation {
	const conv = new Conversation(openedSession(), PROJECT_ID);
	const feed = new EnvelopeFeed({ runId: FIRST });
	conv.apply(feed.next({ type: 'run_started', prompt: 'Start a sub-agent', attachments: [], model: MODEL }, { at: T0 }));
	return conv;
}

describe('parseAgentMessage', () => {
	it('parses sender, recipients, text, and report flag from a system note', () => {
		expect(parseAgentMessage(NOTE)).toEqual({
			sender: 'general-1',
			recipients: ['main'],
			text: BODY,
			report: true,
		});
		const team = '<agent_message from="explore-1" to="team" report="false">\nHello\n</agent_message>';
		expect(parseAgentMessage(team)).toEqual({
			sender: 'explore-1',
			recipients: ['team'],
			text: 'Hello',
			report: false,
		});
		expect(parseAgentMessage('<background_job_update>\nnope\n</background_job_update>')).toBeNull();
	});
});

describe('a run opened by an agent message', () => {
	it('starts with the message line and continues the previous response', () => {
		const conv = firstRun();
		const start = new EnvelopeFeed({ runId: FIRST });
		conv.apply({ ...start.next({ type: 'text_delta', text: 'Started general-1.' }), seq: 10 });
		conv.apply({
			...start.next({ type: 'run_finished', outcome: 'succeeded', text: 'Started general-1.', turns: 1 }),
			seq: 11,
		});

		const feed = new EnvelopeFeed({ runId: WOKEN });
		conv.apply({
			...feed.next({ type: 'run_started', prompt: '', attachments: [], model: MODEL, woken: true }),
			seq: 20,
		});
		conv.apply({
			...feed.next({
				type: 'agent_message',
				sender: 'general-1',
				recipients: ['main'],
				text: BODY,
				report: true,
			}),
			seq: 21,
		});
		conv.apply({ ...feed.next({ type: 'text_delta', text: 'The sub-agent passed all tests.' }), seq: 22 });

		expect(kinds(conv)).toEqual(['user', 'assistant', 'run_end', 'opening', 'assistant']);
		expect(conv.items[3] as AgentMessageItem).toMatchObject({
			kind: 'agent_message',
			sender: 'general-1',
			recipients: ['main'],
			text: BODY,
			report: true,
		});
		expect(conv.running).toBe(true);
		expect(conv.items.some((i) => conv.responseByAnchor(i.id))).toBe(false);

		conv.apply({
			...feed.next({
				type: 'run_finished',
				outcome: 'succeeded',
				text: 'The sub-agent passed all tests.',
				turns: 1,
			}),
			seq: 23,
		});
		expect(shape(conv).slice(-3)).toEqual(['opening', 'answer', 'run_end']);
		const anchors = conv.items.filter((i) => conv.responseByAnchor(i.id));
		expect(anchors.map((i) => i.id)).toEqual([conv.items[5].id]);
		expect(conv.responseByAnchor(anchors[0].id)?.copyText).toBe(
			'Started general-1.\n\nThe sub-agent passed all tests.',
		);
	});

	it('coalesces two reports in one woken run under a single opener', () => {
		const conv = firstRun();
		const start = new EnvelopeFeed({ runId: FIRST });
		conv.apply({ ...start.next({ type: 'text_delta', text: 'Started.' }), seq: 10 });
		conv.apply({ ...start.next({ type: 'run_finished', outcome: 'succeeded', text: 'Started.', turns: 1 }), seq: 11 });

		const feed = new EnvelopeFeed({ runId: WOKEN });
		conv.apply({ ...feed.next({ type: 'run_started', prompt: '', attachments: [], model: MODEL, woken: true }), seq: 20 });
		conv.apply({
			...feed.next({ type: 'agent_message', sender: 'general-1', recipients: ['main'], text: 'one', report: true }),
			seq: 21,
		});
		conv.apply({
			...feed.next({ type: 'agent_message', sender: 'explore-1', recipients: ['main'], text: 'two', report: true }),
			seq: 22,
		});
		expect(kinds(conv)).toEqual(['user', 'assistant', 'run_end', 'opening', 'agent_message']);
		expect(openedRun(conv.items[3])).toBe(WOKEN);
		expect(openedRun(conv.items[4])).toBeUndefined();
	});

	it('shows the line without opening a run after Stop', () => {
		const conv = firstRun();
		const feed = new EnvelopeFeed({ runId: FIRST });
		conv.apply({ ...feed.next({ type: 'run_finished', outcome: 'cancelled', text: '', turns: 1 }), seq: 10 });
		conv.apply({
			...feed.next({
				type: 'agent_message',
				sender: 'general-1',
				recipients: ['main'],
				text: BODY,
				report: true,
			}),
			run_id: undefined,
			seq: 11,
		});
		expect(conv.items.at(-1)).toMatchObject({
			kind: 'agent_message',
			sender: 'general-1',
			text: BODY,
			report: true,
		});
		expect(openedRun(conv.items.at(-1)!)).toBeUndefined();
		expect(conv.running).toBe(false);
	});

	it('comes back with its own summary when reopened from history', () => {
		const conv = new Conversation(
			openedSession({
				history: HISTORY,
				run_records: [record(FIRST, 0, 'Started general-1.'), record(WOKEN, null, 'The sub-agent passed all tests.')],
			}),
			PROJECT_ID,
		);
		expect(kinds(conv)).toEqual(['user', 'assistant', 'run_end', 'opening', 'assistant', 'run_end']);
		expect(conv.items.map((i) => i.runId)).toEqual([FIRST, FIRST, FIRST, WOKEN, WOKEN, WOKEN]);
		const anchors = conv.items.filter((i) => conv.responseByAnchor(i.id));
		expect(anchors.map((i) => i.id)).toEqual([conv.items[5].id]);
		expect(conv.responseByAnchor(anchors[0].id)?.copyText).toBe(
			'Started general-1.\n\nThe sub-agent passed all tests.',
		);
	});

	it('is not doubled when reopened while running', () => {
		const feed = new EnvelopeFeed({ runId: WOKEN });
		const base = openedSession();
		const conv = new Conversation(
			openedSession({
				history: HISTORY,
				run_records: [record(FIRST, 0, 'Started general-1.')],
				snapshot: { ...base.snapshot, activity: { state: 'running', run_id: WOKEN } },
				recent_events: [
					feed.next({ type: 'run_started', prompt: '', attachments: [], model: MODEL, woken: true }),
					feed.next({ type: 'agent_message', sender: 'general-1', recipients: ['main'], text: BODY, report: true }),
					feed.next({ type: 'text_delta', text: 'The sub-agent passed all tests.' }),
				],
			}),
			PROJECT_ID,
		);
		expect(kinds(conv)).toEqual(['user', 'assistant', 'run_end', 'opening', 'assistant']);
	});
});

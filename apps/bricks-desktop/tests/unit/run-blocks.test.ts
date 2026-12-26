// The timeline's blocks (runBlocks.ts): the steps of a run gather in one work block under the
// message that started it; once the run has ended, its answer follows the bar and its end follows
// the answer. Items without a run keep their place. Built with the reducer, from the envelopes
// the engine sends, so the items have the shape the view really gets.
import { describe, expect, it } from 'vitest';
import {
	Conversation,
	type ApprovalItem,
	type AssistantItem,
	type QuestionItem,
	type TimelineItem,
} from '../../src/lib/state/conversation';
import {
	answerOf,
	needsAttention,
	planPlace,
	timelineBlocks,
	turnWindow,
	turnsRequiredForKey,
	type TimelineBlock,
	type WorkBlock,
} from '../../src/lib/features/conversation/runBlocks';
import type { ApprovalRequest, QuestionRequest } from '../../src/lib/ipc/engine';
import { EnvelopeFeed, PROJECT_ID, T0, openedSession } from './fixtures';

const RUN = 'run-blocks';

/** A conversation whose run has started: the run's message is its first item, as the reducer makes it. */
function startedRun() {
	const conv = new Conversation(openedSession(), PROJECT_ID);
	const feed = new EnvelopeFeed({ runId: RUN });
	conv.apply(feed.next({ type: 'run_started', prompt: 'Lis le fichier', attachments: [], model: 'm' }, { at: T0 }));
	return { conv, feed };
}

function readCall(conv: Conversation, feed: EnvelopeFeed, id: string, name = 'Read') {
	conv.apply(feed.next({ type: 'tool_started', tool_call_id: id, name, input: { file_path: 'a.ts' } }));
	conv.apply(feed.next({ type: 'tool_finished', tool_call_id: id, name, is_error: false, duration_ms: 12, output: 'ok' }));
}

function blocksOf(conv: Conversation): TimelineBlock[] {
	return timelineBlocks(conv.items, conv.items, conv.runs, conv.runningRunId);
}

/** A compact reading of the blocks: `work:<steps>`, `answer`, or the kind of an item. */
function shape(blocks: TimelineBlock[]): string[] {
	return blocks.map((b) => (b.kind === 'work' ? `work:${b.items.length}` : b.answer ? 'answer' : b.item.kind));
}

function workOf(blocks: TimelineBlock[], index: number): WorkBlock {
	const block = blocks[index];
	if (block.kind !== 'work') throw new Error(`block ${index} is not a work block`);
	return block;
}

const APPROVAL: ApprovalRequest = {
	approval_id: 'ap-1',
	tool_call_id: 'tc-9',
	tool: 'Bash',
	is_read_only: false,
	description: 'Lancer les tests',
	input: { command: 'npm test' },
	preview: null,
};

const QUESTION: QuestionRequest = {
	question_id: 'q-1',
	tool_call_id: 'tc-8',
	questions: [{ question: 'Quelle option ?', options: [] }],
};

describe('timelineBlocks: the steps of a run gather under its message', () => {
	it('keeps Extensions propose cards standalone outside the folded work block', () => {
		const { conv, feed } = startedRun();
		conv.apply(
			feed.next({
				type: 'tool_started',
				tool_call_id: 'tc-ext-search',
				name: 'Extensions',
				input: { action: 'search', kind: 'mcp', query: 'shadcn' },
			}),
		);
		conv.apply(
			feed.next({
				type: 'tool_finished',
				tool_call_id: 'tc-ext-search',
				name: 'Extensions',
				is_error: false,
				duration_ms: 40,
				output: '{"hits":[]}',
			}),
		);
		conv.apply(
			feed.next({
				type: 'tool_started',
				tool_call_id: 'tc-ext-propose',
				name: 'Extensions',
				input: {
					action: 'propose',
					reference: 'registry:com.shadcndesign.manager/ds-manager',
					reason: 'Design system manager for shadcn/ui',
				},
			}),
		);
		conv.apply(
			feed.next({
				type: 'tool_finished',
				tool_call_id: 'tc-ext-propose',
				name: 'Extensions',
				is_error: false,
				duration_ms: 2,
				output: 'Proposed',
			}),
		);
		conv.apply(feed.next({ type: 'text_delta', text: 'Click Install on the card.' }));
		conv.apply(feed.next({ type: 'run_finished', outcome: 'succeeded', text: 'Click Install on the card.', turns: 2 }));

		const blocks = blocksOf(conv);
		expect(shape(blocks)).toEqual(['user', 'work:1', 'tool', 'answer', 'run_end']);
		const proposal = blocks[2];
		expect(proposal.kind).toBe('item');
		if (proposal.kind === 'item' && proposal.item.kind === 'tool') {
			expect(proposal.item.name).toBe('Extensions');
		}
	});

	it('a run that has just started is a bar with no step, after its message', () => {
		const { conv } = startedRun();
		const blocks = blocksOf(conv);
		expect(shape(blocks)).toEqual(['user', 'work:0']);
		expect(workOf(blocks, 1)).toMatchObject({ runId: RUN, answerReasoning: null });
	});

	it('a running run keeps all its steps in the bar, the messages between them included', () => {
		const { conv, feed } = startedRun();
		conv.apply(feed.next({ type: 'text_delta', text: 'Je lis le fichier.' }));
		readCall(conv, feed, 'tc-1');
		conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-2', name: 'Bash', input: { command: 'rg -n x' } }));
		const blocks = blocksOf(conv);
		expect(conv.runningRunId).toBe(RUN);
		expect(shape(blocks)).toEqual(['user', 'work:3']);
		expect(workOf(blocks, 1).items.map((i) => i.kind)).toEqual(['assistant', 'tool', 'tool']);
	});

	it('a finished run moves its answer out of the bar, and its end follows the answer', () => {
		const { conv, feed } = startedRun();
		conv.apply(feed.next({ type: 'text_delta', text: 'Je lis le fichier.' }));
		readCall(conv, feed, 'tc-1');
		conv.apply(feed.next({ type: 'text_delta', text: 'Voici la réponse.' }));
		conv.apply(feed.next({ type: 'run_finished', outcome: 'succeeded', text: 'Voici la réponse.', turns: 2 }));
		const blocks = blocksOf(conv);
		expect(shape(blocks)).toEqual(['user', 'work:2', 'answer', 'run_end']);
		expect(blocks[2]).toMatchObject({ kind: 'item', answer: true, item: { kind: 'assistant', text: 'Voici la réponse.' } });
		// The intermediate message stays with the steps: only the last message with text is the answer.
		expect(workOf(blocks, 1).items.map((i) => i.kind)).toEqual(['assistant', 'tool']);
	});

	it('a run that failed without any text has no answer: its steps, then its end', () => {
		const { conv, feed } = startedRun();
		conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-1', name: 'Bash', input: { command: 'false' } }));
		conv.apply(feed.next({ type: 'tool_finished', tool_call_id: 'tc-1', name: 'Bash', is_error: true, duration_ms: 3, output: 'exit 1' }));
		conv.apply(feed.next({ type: 'run_finished', outcome: 'failed', error: 'Quota', text: '', turns: 1 }));
		expect(shape(blocksOf(conv))).toEqual(['user', 'work:1', 'run_end']);
	});

	it('the answer keeps its reasoning with the steps while it stands apart from them', () => {
		const { conv, feed } = startedRun();
		conv.apply(feed.next({ type: 'thinking_delta', text: 'Je compare les deux options.' }));
		conv.apply(feed.next({ type: 'text_delta', text: 'Je retiens la seconde.' }));
		conv.apply(feed.next({ type: 'run_finished', outcome: 'succeeded', text: 'Je retiens la seconde.', turns: 1 }));
		const blocks = blocksOf(conv);
		const answer = blocks[2];
		expect(answer).toMatchObject({ kind: 'item', answer: true });
		const reasoning = workOf(blocks, 1).answerReasoning;
		expect(reasoning).toMatchObject({ kind: 'assistant', thinking: 'Je compare les deux options.' });
		if (answer.kind !== 'item') throw new Error('the answer is an item');
		expect(reasoning).toBe(answer.item);
	});

	it('a window that starts inside a run still finds its answer, and shows only its own steps', () => {
		const { conv, feed } = startedRun();
		readCall(conv, feed, 'tc-1', 'Read');
		readCall(conv, feed, 'tc-2', 'CodeStats');
		conv.apply(feed.next({ type: 'text_delta', text: 'Réponse.' }));
		conv.apply(feed.next({ type: 'run_finished', outcome: 'succeeded', text: 'Réponse.', turns: 1 }));
		const from = conv.items.findIndex((i) => i.kind === 'tool' && i.name === 'CodeStats');
		const blocks = timelineBlocks(conv.items.slice(from), conv.items, conv.runs, conv.runningRunId);
		expect(shape(blocks)).toEqual(['work:1', 'answer', 'run_end']);
		expect(workOf(blocks, 0).items).toEqual([expect.objectContaining({ kind: 'tool', name: 'CodeStats' })]);
	});

	it('a window that ends before the answer does not show it', () => {
		const { conv, feed } = startedRun();
		conv.apply(feed.next({ type: 'text_delta', text: 'Je lis.' }));
		readCall(conv, feed, 'tc-1');
		conv.apply(feed.next({ type: 'text_delta', text: 'Réponse.' }));
		conv.apply(feed.next({ type: 'run_finished', outcome: 'succeeded', text: 'Réponse.', turns: 1 }));
		const blocks = timelineBlocks(conv.items.slice(0, 3), conv.items, conv.runs, conv.runningRunId);
		expect(shape(blocks)).toEqual(['user', 'work:2']);
	});

	it('a run that only answered has no bar; one that was stopped before any step still says so', () => {
		const answered = startedRun();
		answered.conv.apply(answered.feed.next({ type: 'text_delta', text: 'Bonjour.' }));
		answered.conv.apply(answered.feed.next({ type: 'run_finished', outcome: 'succeeded', text: 'Bonjour.', turns: 1 }));
		expect(shape(blocksOf(answered.conv))).toEqual(['user', 'answer', 'run_end']);

		const stopped = startedRun();
		stopped.conv.apply(stopped.feed.next({ type: 'run_finished', outcome: 'cancelled', text: '', turns: 0 }));
		expect(shape(blocksOf(stopped.conv))).toEqual(['user', 'work:0', 'run_end']);
	});

	it('items without a run keep their place as they are', () => {
		const conv = new Conversation(openedSession(), PROJECT_ID);
		conv.items.push({ kind: 'user', id: 'old-1', text: 'Ancien message', attachments: [] });
		conv.items.push({ kind: 'notice', id: 'old-2', level: 'info', message: 'Ancienne note' });
		expect(blocksOf(conv)).toEqual([
			{ kind: 'item', key: 'old-1', item: conv.items[0] },
			{ kind: 'item', key: 'old-2', item: conv.items[1] },
		]);
	});

	it('items of a run the timeline does not know keep their place too', () => {
		const conv = new Conversation(openedSession(), PROJECT_ID);
		conv.items.push({ kind: 'user', id: 'ghost-1', runId: 'run-inconnu', text: 'Perdu', attachments: [] });
		expect(shape(blocksOf(conv))).toEqual(['user']);
	});

	it('compaction and context_cleared events produce separator notices outside WorkBlock', () => {
		const { conv, feed } = startedRun();
		readCall(conv, feed, 'tc-1');
		conv.apply(feed.next({ type: 'compaction', reason: 'auto', outcome: 'compacted', compacted: true }));
		conv.apply(feed.next({ type: 'context_cleared', messages_removed: 4 }));
		conv.apply(feed.next({ type: 'text_delta', text: 'Suite.' }));
		conv.apply(feed.next({ type: 'run_finished', outcome: 'succeeded', text: 'Suite.', turns: 1 }));

		const blocks = blocksOf(conv);
		expect(shape(blocks)).toEqual(['user', 'work:1', 'notice', 'notice', 'answer', 'run_end']);
		expect(workOf(blocks, 1).items.map((i) => i.kind)).toEqual(['tool']);
		expect(blocks[2]).toMatchObject({ kind: 'item', item: { kind: 'notice', separator: true } });
		expect(blocks[3]).toMatchObject({ kind: 'item', item: { kind: 'notice', separator: true } });
	});
});

describe('answerOf: the answer of an ended run', () => {
	it('is the last message with text of the run, and none while the run goes on', () => {
		const items: TimelineItem[] = [
			message('a1', 'Premier'),
			message('a2', 'Dernier'),
			{ ...message('a3', 'Autre'), runId: 'run-autre' },
		];
		expect(answerOf(items, RUN, false)).toBe(items[1]);
		expect(answerOf(items, RUN, true)).toBeNull();
	});

	it('is none when the run wrote no text, or only blanks', () => {
		expect(answerOf([message('a1', '   ')], RUN, false)).toBeNull();
		expect(answerOf([], RUN, false)).toBeNull();
	});
});

describe('needsAttention: what asks the person something stays visible', () => {
	const approval = (resolved?: boolean): ApprovalItem => ({
		kind: 'approval',
		id: 'ap',
		runId: RUN,
		approval: APPROVAL,
		...(resolved ? { refusedBy: 'user' } : {}),
	});
	const question = (answered: boolean): QuestionItem => ({
		kind: 'question',
		id: 'qu',
		runId: RUN,
		question: QUESTION,
		...(answered ? { outcome: { state: 'skipped', reason: 'cancelled' } } : {}),
	});

	it('an approval waiting for an answer, and a question still open, need the person', () => {
		expect(needsAttention(approval(false))).toBe(true);
		expect(needsAttention(question(false))).toBe(true);
	});

	it('a decided approval or an answered question no longer does', () => {
		expect(needsAttention(approval(true))).toBe(false);
		expect(needsAttention(question(true))).toBe(false);
	});

	it('the steps and the messages never do', () => {
		const items: TimelineItem[] = [
			{ kind: 'user', id: 'u', text: 'x', attachments: [] },
			{ kind: 'tool', id: 't', toolCallId: 'tc', name: 'Bash', input: {}, status: 'running' },
			message('a'),
		];
		expect(items.map(needsAttention)).toEqual([false, false, false]);
	});
});

function message(id: string, text = '', thinking = '', streaming = false): AssistantItem {
	return { kind: 'assistant', id, runId: RUN, text, thinking, streaming };
}

describe('planPlace: where the plan shows', () => {
	const place = (conv: Conversation) =>
		planPlace(conv.plan, blocksOf(conv), conv.items, conv.responses, conv.runningRunId);
	let revision = 0;
	const write = (conv: Conversation, feed: EnvelopeFeed, ...todos: ('pending' | 'completed')[]) => {
		readCall(conv, feed, `plan-${++revision}`, 'TodoWrite');
		conv.apply(
			feed.next({
				type: 'plan_updated',
				plan: { version: 1, revision, updated_at: T0, todos: todos.map((status, i) => ({ content: `step ${i}`, status })) },
			}),
		);
	};
	const end = (conv: Conversation, feed: EnvelopeFeed) => {
		conv.apply(feed.next({ type: 'text_delta', text: 'Voilà.' }));
		conv.apply(feed.next({ type: 'run_finished', outcome: 'succeeded', text: 'Voilà.', turns: 1 }));
	};
	let seq = 1_000;
	const next = (conv: Conversation, id: string, woken: boolean) => {
		const inner = new EnvelopeFeed({ runId: id });
		const feed = { next: (event: Parameters<typeof inner.next>[0]) => ({ ...inner.next(event), seq: ++seq }) } as EnvelopeFeed;
		conv.apply(feed.next({ type: 'run_started', prompt: woken ? '' : 'Autre chose', attachments: [], model: 'm', ...(woken ? { woken } : {}) }));
		if (woken) conv.apply(feed.next({ type: 'agent_message', sender: 'worker', recipients: ['main'], text: 'done', report: true }));
		return feed;
	};

	it('is a card at work, then folds beside the first line, and comes back when the response resumes', () => {
		const { conv, feed } = startedRun();
		expect(place(conv)).toBeNull();
		write(conv, feed, 'completed', 'pending');
		expect(place(conv)).toMatchObject({ as: 'card', blockKey: `work-${RUN}` });
		end(conv, feed);
		expect(place(conv)).toMatchObject({ as: 'line', blockKey: `work-${RUN}` });

		const woken = next(conv, 'run-woken', true);
		expect(place(conv)).toMatchObject({ as: 'card', blockKey: 'work-run-woken' });
		write(conv, woken, 'completed', 'completed');
		end(conv, woken);
		expect(place(conv)).toEqual({ as: 'line', blockKey: `work-${RUN}`, runIds: [RUN, 'run-woken'] });
	});

	it('stays beside its line when a finished plan resumes, or when another message starts', () => {
		const { conv, feed } = startedRun();
		write(conv, feed, 'completed');
		end(conv, feed);
		end(conv, next(conv, 'run-woken', true));
		next(conv, 'run-other', false);
		expect(place(conv)).toMatchObject({ as: 'line', blockKey: `work-${RUN}` });
	});
});

describe('turnWindow and turnsRequiredForKey', () => {
	it('keeps all items when there are no user turns or within maxTurns', () => {
		const noUsers: TimelineItem[] = [
			{ kind: 'tool', id: 't1', toolCallId: 'tc1', name: 'Read', input: {}, status: 'ok' },
			message('a1', 'Done'),
		];
		expect(turnWindow(noUsers, 20)).toEqual({
			visible: noUsers,
			hiddenTurns: 0,
			totalTurns: 0,
			startIndex: 0,
		});

		const twoTurns: TimelineItem[] = [
			{ kind: 'user', id: 'u1', text: 'One', attachments: [], runId: 'r1' },
			message('a1', 'Ans 1', '', false),
			{ kind: 'user', id: 'u2', text: 'Two', attachments: [], runId: 'r2' },
			message('a2', 'Ans 2', '', false),
		];
		expect(turnWindow(twoTurns, 2).hiddenTurns).toBe(0);
		expect(turnWindow(twoTurns, 2).visible).toBe(twoTurns);
	});

	it('slices by user turns and never splits an earlier item sharing the starting runId', () => {
		const items: TimelineItem[] = [
			{ kind: 'user', id: 'u1', text: 'First', attachments: [], runId: 'r1' },
			{ kind: 'tool', id: 't1', toolCallId: 'tc1', name: 'Read', input: {}, status: 'ok', runId: 'r1' },
			{ kind: 'assistant', id: 'a1', text: 'R1', thinking: '', streaming: false, runId: 'r1' },
			{ kind: 'assistant', id: 'pre2', text: 'Lead', thinking: '', streaming: false, runId: 'r2' },
			{ kind: 'user', id: 'u2', text: 'Second', attachments: [], runId: 'r2' },
			{ kind: 'tool', id: 't2', toolCallId: 'tc2', name: 'Bash', input: {}, status: 'ok', runId: 'r2' },
			{ kind: 'user', id: 'u3', text: 'Third', attachments: [], runId: 'r3' },
			{ kind: 'assistant', id: 'a3', text: 'R3', thinking: '', streaming: false, runId: 'r3' },
		];
		const win = turnWindow(items, 2);
		expect(win.totalTurns).toBe(3);
		expect(win.hiddenTurns).toBe(1);
		expect(win.startIndex).toBe(3);
		expect(win.visible.map((i) => i.id)).toEqual(['pre2', 'u2', 't2', 'u3', 'a3']);
	});

	it('computes the trailing turns required to reveal a user message', () => {
		const items: TimelineItem[] = [
			{ kind: 'user', id: 'u1', text: '1', attachments: [] },
			{ kind: 'assistant', id: 'a1', text: 'R1', thinking: '', streaming: false },
			{ kind: 'user', id: 'u2', text: '2', attachments: [] },
			{ kind: 'user', id: 'u3', text: '3', attachments: [] },
		];
		expect(turnsRequiredForKey(items, 'u1')).toBe(3);
		expect(turnsRequiredForKey(items, 'u2')).toBe(2);
		expect(turnsRequiredForKey(items, 'u3')).toBe(1);
		expect(turnsRequiredForKey(items, 'missing')).toBeNull();
	});
});

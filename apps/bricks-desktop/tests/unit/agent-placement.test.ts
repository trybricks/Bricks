// Where a sub-agent sits in the thread (Conversation.apply and hydrateAgents)
// under protocol v13.
import { describe, expect, it } from 'vitest';
import { Conversation, type TimelineItem } from '../../src/lib/state/conversation';
import type { InstanceRecord } from '../../src/lib/ipc/engine';
import { EnvelopeFeed, PROJECT_ID, T0, openedSession, spawnInfo } from './fixtures';

const RUN_1 = 'run-1';

function openConversation(): Conversation {
	return new Conversation(openedSession(), PROJECT_ID);
}

function startRun(conv: Conversation, feed: EnvelopeFeed) {
	conv.apply(feed.next({ type: 'run_started', prompt: 'Cherche', attachments: [], model: 'anthropic/claude-test' }, { at: T0 }));
}

function toolStarted(conv: Conversation, feed: EnvelopeFeed, toolCallId: string, name = 'Agent') {
	conv.apply(feed.next({ type: 'tool_started', tool_call_id: toolCallId, name, input: {} }));
}

function finishRun(conv: Conversation, feed: EnvelopeFeed) {
	conv.apply(feed.next({ type: 'run_finished', outcome: 'succeeded', text: 'Fait.', turns: 1 }, { at: T0 + 9_000 }));
}

function spawned(feed: EnvelopeFeed, name: string, runId?: string) {
	return feed.next(
		{
			type: 'agent_spawned',
			name,
			profile: 'explore',
			model: 'anthropic/claude-test',
			effort: 'low',
			workspace: '/work',
			task: `Task for ${name}`,
		},
		runId === undefined ? {} : { runId },
	);
}

function layout(items: readonly TimelineItem[]): string[] {
	return items
		.filter((item) => item.kind !== 'user')
		.map((item) => {
			switch (item.kind) {
				case 'tool':
					return `tool:${item.toolCallId}`;
				case 'agent':
					return `agent:${item.agentId}#${item.execution}`;
				case 'run_end':
					return 'end';
				default:
					return item.kind;
			}
		});
}

describe('sub-agents in the thread: placement', () => {
	it('places spawned agents in order inside their run, and before run_end once finished', () => {
		const conv = openConversation();
		const feed = new EnvelopeFeed({ runId: RUN_1 });
		startRun(conv, feed);
		toolStarted(conv, feed, 'tc-A');
		conv.apply(spawned(feed, 'ag-1'));
		conv.apply(spawned(feed, 'ag-2'));
		finishRun(conv, feed);
		expect(layout(conv.items)).toEqual(['tool:tc-A', 'agent:ag-1#1', 'agent:ag-2#1', 'end']);

		conv.apply(spawned(feed, 'ag-3', RUN_1));
		expect(layout(conv.items)).toEqual(['tool:tc-A', 'agent:ag-1#1', 'agent:ag-2#1', 'agent:ag-3#1', 'end']);

		conv.apply(spawned(feed, 'ag-4', 'run-unknown'));
		expect(layout(conv.items)).toEqual([
			'tool:tc-A',
			'agent:ag-1#1',
			'agent:ag-2#1',
			'agent:ag-3#1',
			'end',
			'agent:ag-4#1',
		]);
	});

	it('does not add a second item when the same agent name is emitted again', () => {
		const conv = openConversation();
		const feed = new EnvelopeFeed({ runId: RUN_1 });
		startRun(conv, feed);
		conv.apply(spawned(feed, 'ag-1'));
		conv.apply(spawned(feed, 'ag-1'));
		expect(layout(conv.items)).toEqual(['agent:ag-1#1']);
	});
});

describe('sub-agents in the thread: state transitions', () => {
	it('tracks running -> idle (with last_outcome) -> running -> killed and unapplied changes', () => {
		const conv = openConversation();
		const feed = new EnvelopeFeed({ runId: RUN_1 });
		startRun(conv, feed);
		conv.apply(spawned(feed, 'ag-1'));
		expect(conv.agents.get('ag-1')).toMatchObject({ state: 'running', execution: 1, hasUnappliedChanges: false });

		conv.apply(
			feed.next(
				{ type: 'agent_state', name: 'ag-1', state: 'idle', last_outcome: 'completed', has_unapplied_changes: true },
				{ at: T0 + 2_000 },
			),
		);
		expect(conv.agents.get('ag-1')).toMatchObject({
			state: 'idle',
			lastOutcome: 'completed',
			hasUnappliedChanges: true,
		});

		conv.apply(
			feed.next(
				{ type: 'agent_state', name: 'ag-1', state: 'running', has_unapplied_changes: true },
				{ at: T0 + 5_000 },
			),
		);
		expect(conv.agents.get('ag-1')).toMatchObject({ state: 'running', execution: 2, hasUnappliedChanges: true });

		conv.apply(
			feed.next(
				{ type: 'agent_state', name: 'ag-1', state: 'killed', has_unapplied_changes: false },
				{ at: T0 + 7_000 },
			),
		);
		expect(conv.agents.get('ag-1')).toMatchObject({
			state: 'killed',
			hasUnappliedChanges: false,
		});
	});
});

describe('sub-agents in the thread: hydrated after a reopen', () => {
	function record(overrides: Partial<InstanceRecord['info']> = {}, extra: Partial<InstanceRecord> = {}): InstanceRecord {
		return {
			info: spawnInfo(overrides),
			state: 'idle',
			last_outcome: 'completed',
			has_unapplied_changes: false,
			updated_at_ms: T0 + 500,
			...extra,
		};
	}

	it('places a restored agent after its launching call and an orphan before the run end', () => {
		const conv = openConversation();
		const feed = new EnvelopeFeed({ runId: RUN_1 });
		startRun(conv, feed);
		toolStarted(conv, feed, 'tc-H');
		finishRun(conv, feed);

		conv.hydrateAgents([record({ agent_id: 'ag-h', tool_call_id: 'tc-H' }), record({ agent_id: 'ag-o' })]);
		expect(layout(conv.items)).toEqual(['tool:tc-H', 'agent:ag-h#1', 'agent:ag-o#1', 'end']);
	});

	it('keeps a live agent untouched and hydrates unapplied changes and user messages', () => {
		const conv = openConversation();
		const feed = new EnvelopeFeed({ runId: RUN_1 });
		startRun(conv, feed);
		conv.apply(spawned(feed, 'ag-h'));
		const live = conv.agents.get('ag-h');

		conv.hydrateAgents([
			record({ agent_id: 'ag-h' }, { execution: 2, state: 'running' }),
			record({ agent_id: 'ag-r' }, { execution: 2, state: 'idle', has_unapplied_changes: true, messages: [{ sender: 'user', text: 'follow up' }] }),
		]);

		expect(conv.agents.get('ag-h')).toBe(live);
		expect(conv.agents.get('ag-r')).toMatchObject({ execution: 2, state: 'idle', hasUnappliedChanges: true });
		expect(conv.agents.get('ag-r')?.log.some((s) => s.event.type === 'run_started' && s.event.prompt === 'follow up')).toBe(true);
	});
});

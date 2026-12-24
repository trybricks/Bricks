// The branch of a sub-agent (features/agents/branch.ts) under protocol v13.
import { describe, expect, it } from 'vitest';
import { Conversation, type AgentInfo, type TimelineItem } from '../../src/lib/state/conversation';
import {
	agentBranch,
	agentName,
	branchRunId,
	applyAgentSteps,
	commonLogPrefix,
	createBranchCursor,
	syncAgentLogChange,
} from '../../src/lib/features/agents/branch';
import type { InstanceRecord, SpawnInfo } from '../../src/lib/ipc/engine';
import { EnvelopeFeed, MODEL, PROJECT_ID, T0, agentResult, openedSession, spawnInfo } from './fixtures';

const RUN = 'run-1';
const AGENT = 'ag-1';

function parentWithAgent(task = 'Chercher les occurrences') {
	const conv = new Conversation(openedSession(), PROJECT_ID);
	const feed = new EnvelopeFeed({ runId: RUN });
	conv.apply(feed.next({ type: 'run_started', prompt: 'Cherche', attachments: [], model: MODEL }, { at: T0 }));
	conv.apply(
		feed.next(
			{
				type: 'agent_spawned',
				name: AGENT,
				profile: 'explore',
				model: MODEL,
				effort: 'low',
				workspace: '/work',
				task,
			},
			{ at: T0 + 100 },
		),
	);
	return { conv, feed, agent: conv.agents.get(AGENT)! };
}

function kinds(agent: AgentInfo): string[] {
	return agent.log.map((step) => step.event.type);
}

function itemKinds(items: readonly TimelineItem[]): string[] {
	return items.map((item) => item.kind);
}

describe('the log of a sub-agent', () => {
	it('starts with its mission and records tool calls, text deltas, and direct user messages', () => {
		const { conv, feed, agent: initial } = parentWithAgent();
		expect(initial.log).toEqual([
			{ event: expect.objectContaining({ type: 'run_started', prompt: 'Chercher les occurrences' }), at: T0 + 100, execution: 1 },
		]);

		conv.apply(
			feed.next(
				{ type: 'agent_delta', name: AGENT, delta: { kind: 'tool_started', tool_call_id: 'tc-1', name: 'Read', input: { file_path: 'a.ts' } } },
				{ at: T0 + 200 },
			),
		);
		conv.apply(
			feed.next(
				{
					type: 'agent_delta',
					name: AGENT,
					delta: { kind: 'tool_finished', tool_call_id: 'tc-1', name: 'Read', is_error: false, duration_ms: 30, executed: true, status: 'success', output: 'const a = 1;', output_truncated: false },
				},
				{ at: T0 + 230 },
			),
		);
		conv.apply(feed.next({ type: 'agent_delta', name: AGENT, delta: { kind: 'text', text: 'Je regarde.' } }, { at: T0 + 240 }));
		conv.apply(
			feed.next(
				{ type: 'agent_message', sender: 'user', recipients: [AGENT], text: 'Focus on tests', report: false },
				{ at: T0 + 260 },
			),
		);

		const agent = conv.agents.get(AGENT)!;
		expect(kinds(agent)).toEqual(['run_started', 'tool_started', 'tool_finished', 'text_delta', 'message_injected']);
		expect(agent.log[4].event).toMatchObject({ type: 'message_injected', text: 'Focus on tests' });
		// Direct message from user to sub-agent must NOT appear on main's timeline.
		expect(conv.items.some((i) => i.kind === 'agent_message')).toBe(false);
	});
});

describe('agentBranch: the branch is a conversation of its own', () => {
	it('reads like a conversation: mission, tool call with output, and text', () => {
		const { conv, feed } = parentWithAgent();
		conv.apply(feed.next({ type: 'agent_delta', name: AGENT, delta: { kind: 'tool_started', tool_call_id: 'tc-1', name: 'Read', input: { file_path: 'a.ts' } } }));
		conv.apply(
			feed.next({
				type: 'agent_delta',
				name: AGENT,
				delta: { kind: 'tool_finished', tool_call_id: 'tc-1', name: 'Read', is_error: false, duration_ms: 30, executed: true, status: 'success', output: 'const a = 1;', output_truncated: false },
			}),
		);
		conv.apply(feed.next({ type: 'agent_delta', name: AGENT, delta: { kind: 'text', text: 'Voilà.' } }));

		const branch = agentBranch(conv, conv.agents.get(AGENT)!);
		expect(itemKinds(branch.items)).toEqual(['user', 'tool', 'assistant']);
		expect(branch.items[0]).toMatchObject({ kind: 'user', text: 'Chercher les occurrences', runId: branchRunId(AGENT, 1) });
		expect(branch.items[1]).toMatchObject({ kind: 'tool', name: 'Read', status: 'ok', output: 'const a = 1;' });
		expect(branch.items[2]).toMatchObject({ kind: 'assistant', text: 'Voilà.' });
	});

	it('is read-only on timeline items, titled after the agent, and isolated from parent items', () => {
		const { conv, agent } = parentWithAgent();
		const parentItems = conv.items.length;
		const branch = agentBranch(conv, agent);
		expect(branch.readOnly).toBe(true);
		expect(conv.readOnly).toBe(false);
		expect(branch.title).toBe(AGENT);
		expect(conv.items).toHaveLength(parentItems);
	});
});

describe('agentName', () => {
	it('is its agent_id when non-empty, else its profile', () => {
		expect(agentName({ spawn: spawnInfo({ agent_id: 'review-tests' }) })).toBe('review-tests');
		expect(agentName({ spawn: spawnInfo({ agent_id: '   ' }) })).toBe('Agent explore');
		expect(agentName({ spawn: spawnInfo({ agent_id: '', profile: 'review' }) })).toBe('Agent review');
	});
});

describe('hydrateAgents: reopened session keeps readable branches', () => {
	function record(overrides: Partial<SpawnInfo> = {}, extra: Partial<InstanceRecord> = {}): InstanceRecord {
		return {
			info: spawnInfo(overrides),
			state: 'idle',
			last_outcome: 'completed',
			has_unapplied_changes: false,
			updated_at_ms: T0 + 500,
			...extra,
		};
	}

	it('restores mission, received messages, answer, and run_end', () => {
		const conv = new Conversation(openedSession(), PROJECT_ID);
		conv.hydrateAgents([
			record(
				{ agent_id: AGENT },
				{
					result: agentResult({ agent_id: AGENT, summary: 'Fait après reprise.' }),
					messages: [
						{ sender: 'main', text: 'Read the tests' },
						{ sender: 'user', text: 'Second thought' },
					],
				},
			),
		]);
		const branch = agentBranch(conv, conv.agents.get(AGENT)!);
		expect(itemKinds(branch.items)).toEqual(['user', 'agent_message', 'user', 'assistant', 'run_end']);
		expect(branch.items[1]).toMatchObject({ sender: 'main', text: 'Read the tests' });
		expect(branch.items[2]).toMatchObject({ kind: 'user', text: 'Second thought' });
		expect(branch.items[3]).toMatchObject({ kind: 'assistant', text: 'Fait après reprise.' });
		expect(branch.running).toBe(false);
	});
});

describe('sub-agent live delta concatenation and stream_retry', () => {
	it('concatenates consecutive thinking and text deltas and truncates on stream_retry', () => {
		const { conv, feed } = parentWithAgent();
		conv.apply(feed.next({ type: 'agent_delta', name: AGENT, delta: { kind: 'thinking', text: 'Step 1. ' } }, { at: T0 + 110 }));
		conv.apply(feed.next({ type: 'agent_delta', name: AGENT, delta: { kind: 'thinking', text: 'Step 2.' } }, { at: T0 + 120 }));
		conv.apply(feed.next({ type: 'agent_delta', name: AGENT, delta: { kind: 'text', text: 'Hello ' } }, { at: T0 + 130 }));
		conv.apply(feed.next({ type: 'agent_delta', name: AGENT, delta: { kind: 'text', text: 'world' } }, { at: T0 + 140 }));

		let agent = conv.agents.get(AGENT)!;
		expect(kinds(agent)).toEqual(['run_started', 'thinking_delta', 'text_delta']);
		expect(agent.log[1].event).toEqual({ type: 'thinking_delta', text: 'Step 1. Step 2.' });
		expect(agent.log[2].event).toEqual({ type: 'text_delta', text: 'Hello world' });

		const branch = agentBranch(conv, agent);
		let cursor = createBranchCursor(agent);
		const sync = () => {
			agent = conv.agents.get(AGENT)!;
			const common = commonLogPrefix(cursor.steps, agent.log);
			if (common === cursor.applied) {
				applyAgentSteps(branch, agent, cursor.applied);
			} else {
				expect(syncAgentLogChange(branch, agent, cursor, common)).toBe(true);
			}
			cursor = createBranchCursor(agent);
		};

		conv.apply(
			feed.next({
				type: 'agent_delta',
				name: AGENT,
				delta: { kind: 'stream_retry', attempt: 1, max: 5, reason: 'network', delay_ms: 200 },
			}),
		);
		sync();
		expect(itemKinds(branch.items)).toEqual(['user', 'notice']);

		conv.apply(feed.next({ type: 'agent_delta', name: AGENT, delta: { kind: 'text', text: 'Recovered' } }));
		sync();
		expect(itemKinds(branch.items)).toEqual(['user', 'notice', 'assistant']);
		expect(branch.items[2]).toMatchObject({ kind: 'assistant', text: 'Recovered' });
	});
});

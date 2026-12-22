// @vitest-environment happy-dom
// ActivityGroup rendering and WorkBlock grouping integration tests.
// Test assertions run under French (configured by tests/unit/setup-language.ts).
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { flushReact, mountReact, type MountedComponent } from './react-test-utils';
import ActivityGroup, {
	type ActivityGroupProps,
} from '../../src/lib/features/conversation/timeline/ActivityGroup';
import {
	groupActivities,
	type ActivityGroup as ActivityGroupData,
} from '../../src/lib/features/conversation/timeline/groupActivities';
import WorkBlock, {
	type WorkBlockProps,
} from '../../src/lib/features/conversation/timeline/WorkBlock';
import {
	timelineBlocks,
	type WorkBlock as WorkBlockData,
} from '../../src/lib/features/conversation/runBlocks';
import {
	Conversation,
	type EditItem,
	type TimelineItem,
	type ToolItem,
} from '../../src/lib/state/conversation';
import type { ApprovalRequest } from '../../src/lib/ipc/engine';
import { EnvelopeFeed, PROJECT_ID, T0, openedSession } from './fixtures';

const RUN = 'run-activity';

const APPROVAL: ApprovalRequest = {
	approval_id: 'ap-group-1',
	tool_call_id: 'tc-ap',
	tool: 'Bash',
	is_read_only: false,
	description: 'Run deployment',
	input: { command: 'rm -rf dist' },
	preview: null,
};

let target: HTMLDivElement;
let mountedGroup: MountedComponent<ActivityGroupProps> | null = null;
let mountedWorkBlock: MountedComponent<WorkBlockProps> | null = null;

function makeTool(overrides: Partial<ToolItem> & { id: string; name: string }): ToolItem {
	return {
		kind: 'tool',
		toolCallId: overrides.id,
		runId: RUN,
		input: {},
		status: 'ok',
		...overrides,
	};
}

function makeEdit(overrides: Partial<EditItem> & { id: string; toolCallId: string }): EditItem {
	return {
		kind: 'edit',
		runId: RUN,
		tool: 'Edit',
		changesetId: `cs-${overrides.id}`,
		files: [],
		...overrides,
	};
}

function makeConversation(items: TimelineItem[] = []): Conversation {
	const conv = new Conversation(openedSession(), PROJECT_ID);
	if (items.length > 0) {
		conv.items = items;
	}
	return conv;
}

function requireGroup(
	items: TimelineItem[],
	options?: { ownAgentId?: string | null; interrupted?: boolean },
): ActivityGroupData {
	const grouped = groupActivities(items, options);
	const found = grouped.find((entry): entry is ActivityGroupData => entry.kind === 'activity');
	if (!found) {
		throw new Error('Expected groupActivities to produce an ActivityGroup entry');
	}
	return found;
}

function visibleText(): string {
	const clone = target.cloneNode(true) as HTMLElement;
	for (const closed of clone.querySelectorAll(
		'[data-slot="collapsible-content"][data-state="closed"], [hidden]',
	)) {
		closed.remove();
	}
	return (clone.textContent ?? '').replace(/\s+/g, ' ').trim();
}

function mountGroup(group: ActivityGroupData, conversation: Conversation): void {
	mountedGroup = mountReact(ActivityGroup, {
		target,
		props: { group, conversation },
	});
}

function firstTrigger(): HTMLButtonElement {
	const btn = target.querySelector<HTMLButtonElement>('[data-slot="trace-collapsible-trigger"]');
	if (!btn) throw new Error('Expected a trace collapsible trigger');
	return btn;
}

function barOf(conv: Conversation): Pick<WorkBlockData, 'items' | 'answerReasoning'> {
	const block = timelineBlocks(conv.items, conv.items, conv.runs, conv.runningRunId).find(
		(b): b is WorkBlockData => b.kind === 'work' && b.runId === RUN,
	);
	return block ?? { items: [], answerReasoning: null };
}

beforeEach(() => {
	target = document.createElement('div');
	document.body.appendChild(target);
});

afterEach(() => {
	mountedGroup?.unmount();
	mountedGroup = null;
	mountedWorkBlock?.unmount();
	mountedWorkBlock = null;
	target.remove();
});

describe('ActivityGroup rendering', () => {
	it('renders exploration group folded when ok, toggleable, with inner ToolRows when expanded', () => {
		const items: TimelineItem[] = [
			makeTool({
				id: 't1',
				name: 'Read',
				input: { file_path: 'src/a.ts' },
				output: 'content a',
				durationMs: 1234,
			}),
			makeTool({
				id: 't2',
				name: 'Search',
				input: { pattern: 'hello' },
				output: 'match 1',
				durationMs: 4500,
			}),
		];
		const conv = makeConversation(items);
		const group = requireGroup(items);
		mountGroup(group, conv);

		const trigger = firstTrigger();
		expect(trigger.getAttribute('aria-expanded')).toBe('false');
		expect(visibleText()).toContain('Exploration du projet');
		expect(visibleText()).toContain('2 opérations');
		expect(visibleText()).not.toContain('Read');
		// Durations must never appear on ActivityGroup headers.
		expect(visibleText()).not.toMatch(/\d+\s*(ms|s|m|h)\b/);

		flushReact(() => {
			trigger.click();
		});
		expect(trigger.getAttribute('aria-expanded')).toBe('true');
		expect(visibleText()).toContain('Read');
		expect(visibleText()).toContain('Search');
		expect(visibleText()).not.toContain('a.ts');
		expect(visibleText()).not.toContain('hello');
	});

	it('opens exploration group automatically when a tool is running', () => {
		const items: TimelineItem[] = [
			makeTool({
				id: 't1',
				name: 'Read',
				input: { file_path: 'src/a.ts' },
				output: 'ok',
			}),
			makeTool({
				id: 't2',
				name: 'Read',
				input: { file_path: 'src/b.ts' },
				status: 'running',
			}),
		];
		const conv = makeConversation(items);
		const group = requireGroup(items);
		mountGroup(group, conv);

		expect(firstTrigger().getAttribute('aria-expanded')).toBe('true');
		expect(target.querySelector('[data-status="running"]')).not.toBeNull();
		expect(visibleText()).toContain('Read');
		expect(visibleText()).not.toContain('a.ts');
		expect(visibleText()).not.toContain('b.ts');
	});

	it('renders edit group with DiffStat when EditItems carry countable files, without duplicating EditRow', () => {
		const items: TimelineItem[] = [
			makeTool({
				id: 't1',
				toolCallId: 'tc-1',
				name: 'Edit',
				input: { file_path: 'src/one.ts' },
				durationMs: 2500,
			}),
			makeEdit({
				id: 'e1',
				toolCallId: 'tc-1',
				files: [
					{ path: 'src/one.ts', kind: 'modify', added: 100, removed: 60 },
				],
			}),
			makeTool({
				id: 't2',
				toolCallId: 'tc-2',
				name: 'Write',
				input: { file_path: 'src/two.ts' },
				durationMs: 3000,
			}),
			makeEdit({
				id: 'e2',
				toolCallId: 'tc-2',
				files: [
					{ path: 'src/two.ts', kind: 'create', added: 24, removed: 26 },
				],
			}),
		];
		const conv = makeConversation(items);
		const group = requireGroup(items);
		mountGroup(group, conv);

		expect(firstTrigger().getAttribute('aria-expanded')).toBe('false');
		const header = visibleText();
		expect(header).toContain('Modification de 2 fichiers');
		expect(header).toContain('+124');
		expect(header).toContain('−86');
		expect(header).not.toMatch(/\d+\s*(ms|s)\b/);

		flushReact(() => {
			firstTrigger().click();
		});
		// EditRow is rendered once per EditItem (inside its ToolRow), never duplicated.
		expect(target.querySelectorAll('[data-slot="edit-row"]').length).toBeLessThanOrEqual(2);
		expect(visibleText()).toContain('one.ts');
		expect(visibleText()).toContain('two.ts');
	});

	it('renders binary label instead of numeric DiffStat when an edited file is binary', () => {
		const items: TimelineItem[] = [
			makeTool({
				id: 't1',
				toolCallId: 'tc-1',
				name: 'Write',
				input: { file_path: 'assets/logo.png' },
			}),
			makeEdit({
				id: 'e1',
				toolCallId: 'tc-1',
				files: [
					{ path: 'assets/logo.png', kind: 'create', added: 0, removed: 0, binary: true },
				],
			}),
			makeTool({
				id: 't2',
				toolCallId: 'tc-2',
				name: 'Write',
				input: { file_path: 'assets/icon.png' },
			}),
			makeEdit({
				id: 'e2',
				toolCallId: 'tc-2',
				files: [
					{ path: 'assets/icon.png', kind: 'create', added: 0, removed: 0, binary: true },
				],
			}),
		];
		const conv = makeConversation(items);
		const group = requireGroup(items);
		mountGroup(group, conv);

		const header = visibleText();
		expect(header).toContain('Modification de 2 fichiers');
		expect(header).toContain('binaire');
		expect(header).not.toContain('+0');
	});

	it('falls back to operation count when reloaded edit history has no EditItem or file target', () => {
		const items: TimelineItem[] = [
			makeTool({ id: 't1', toolCallId: 'tc-1', name: 'Edit', input: {} }),
			makeTool({ id: 't2', toolCallId: 'tc-2', name: 'Write', input: {} }),
		];
		const conv = makeConversation(items);
		const group = requireGroup(items);
		mountGroup(group, conv);

		const header = visibleText();
		expect(header).toContain('Modification');
		expect(header).toContain('2 opérations');
		expect(header).not.toContain('fichier');
		expect(header).not.toContain('+');
	});

	it('distinguishes browser-only and computer-use groups', () => {
		const browserItems: TimelineItem[] = [
			makeTool({ id: 'b1', name: 'mcp__computer-use__browser_navigate', input: { url: 'https://example.com' } }),
			makeTool({ id: 'b2', name: 'mcp__computer-use__browser_click', input: { selector: 'button' } }),
		];
		mountGroup(requireGroup(browserItems), makeConversation(browserItems));
		expect(visibleText()).toContain('Navigation web');
		expect(visibleText()).toContain('2 interactions');

		mountedGroup?.unmount();
		mountedGroup = null;

		const computerItems: TimelineItem[] = [
			makeTool({ id: 'c1', name: 'mcp__computer-use__click', input: { x: 10, y: 20 } }),
			makeTool({ id: 'c2', name: 'mcp__computer-use__browser_navigate', input: { url: 'https://example.com' } }),
		];
		mountGroup(requireGroup(computerItems), makeConversation(computerItems));
		expect(visibleText()).toContain('Utilisation de l’ordinateur');
		expect(visibleText()).toContain('2 interactions');
	});

	it('renders verify group with and without parsed testCounts', () => {
		const withCounts: TimelineItem[] = [
			makeTool({
				id: 'v1',
				name: 'Bash',
				input: { command: 'cargo test' },
				output: 'test result: ok. 12 passed; 0 failed; 0 ignored',
				durationMs: 9100,
			}),
			makeTool({
				id: 'v2',
				name: 'Bash',
				input: { command: 'cargo test --lib' },
				output: 'test result: FAILED. 5 passed; 2 failed; 0 ignored',
				durationMs: 4200,
			}),
		];
		mountGroup(requireGroup(withCounts), makeConversation(withCounts));
		const withCountsText = visibleText();
		expect(withCountsText).toContain('Vérification');
		expect(withCountsText).toContain('17 réussis, 2 échoués');
		expect(withCountsText).not.toMatch(/\d+\s*(ms|s)\b/);

		mountedGroup?.unmount();
		mountedGroup = null;

		const withoutCounts: TimelineItem[] = [
			makeTool({
				id: 'v3',
				name: 'Bash',
				input: { command: 'cargo check' },
				output: 'Finished dev profile',
			}),
			makeTool({
				id: 'v4',
				name: 'Bash',
				input: { command: 'npm run test:types' },
				output: 'ok',
			}),
		];
		mountGroup(requireGroup(withoutCounts), makeConversation(withoutCounts));
		expect(visibleText()).toContain('Vérification');
		expect(visibleText()).toContain('2 commandes');
	});

	it('keeps groups with failed tools folded, neutral, and uncontaminated without durations', () => {
		const items: TimelineItem[] = [
			makeTool({
				id: 't1',
				name: 'Bash',
				input: { command: 'cargo check' },
				status: 'error',
				output: 'error[E0425]',
				durationMs: 18500,
			}),
			makeTool({
				id: 't2',
				name: 'Bash',
				input: { command: 'cargo test' },
				status: 'ok',
				output: 'ok',
				durationMs: 6200,
			}),
		];
		const conv = makeConversation(items);
		mountGroup(requireGroup(items), conv);

		expect(firstTrigger().getAttribute('aria-expanded')).toBe('false');
		expect(target.querySelector('[data-status="error"]')).toBeNull();
		const text = visibleText();
		expect(text).not.toContain('1 échec');
		expect(text).not.toMatch(/\d+\s*(ms|s)\b/);

		flushReact(() => {
			firstTrigger().click();
		});
		expect(target.querySelector('[data-status="error"]')).toBeNull();
		expect(target.querySelector('[data-variant="destructive"]')).toBeNull();
		expect(visibleText()).toMatch(/Failed|Échec/);
	});

	it('keeps verify groups folded and neutral while preserving parsed test counts', () => {
		const items: TimelineItem[] = [
			makeTool({
				id: 'v1',
				name: 'Bash',
				input: { command: 'cargo test -p a' },
				output: 'test result: ok. 12 passed; 0 failed; 0 ignored',
				status: 'ok',
			}),
			makeTool({
				id: 'v2',
				name: 'Bash',
				input: { command: 'cargo test -p b' },
				output: 'test result: FAILED. 8 passed; 2 failed; 0 ignored',
				status: 'error',
			}),
		];
		mountGroup(requireGroup(items), makeConversation(items));

		expect(firstTrigger().getAttribute('aria-expanded')).toBe('false');
		expect(target.querySelector('[data-status="error"]')).toBeNull();
		const text = visibleText();
		expect(text).toContain('20 réussis, 2 échoués');
		expect(text).not.toContain('1 échec');
	});

	it('renders interrupted groups folded by default with the interrupted label', () => {
		const items: TimelineItem[] = [
			makeTool({ id: 't1', name: 'Read', input: { file_path: 'src/a.ts' }, status: 'ok' }),
			makeTool({ id: 't2', name: 'Read', input: { file_path: 'src/b.ts' }, status: 'error' }),
		];
		mountGroup(requireGroup(items, { interrupted: true }), makeConversation(items));

		expect(firstTrigger().getAttribute('aria-expanded')).toBe('false');
		expect(visibleText()).toContain('Interrompu');
		expect(visibleText()).not.toContain('échec');
	});

	it('shows operation count for reloaded edit groups with file paths but no EditItem', () => {
		const items: TimelineItem[] = [
			makeTool({ id: 't1', toolCallId: 'tc-1', name: 'Edit', input: { file_path: 'src/a.ts' } }),
			makeTool({ id: 't2', toolCallId: 'tc-2', name: 'Write', input: { file_path: 'src/b.ts' } }),
		];
		mountGroup(requireGroup(items), makeConversation(items));

		const header = visibleText();
		expect(header).toContain('Modification de 2 fichiers');
		expect(header).toContain('2 opérations');
		flushReact(() => {
			firstTrigger().click();
		});
		const contentInner = target.querySelector('[data-slot="trace-collapsible-content-inner"]');
		expect(contentInner).not.toBeNull();
		expect(contentInner!.className).not.toMatch(/\bml-2\b/);
		expect(contentInner!.className).not.toContain('border-border/60');
	});

	it('keeps verify groups folded without failed command badge when a test command exits in error', () => {
		const items: TimelineItem[] = [
			makeTool({
				id: 'v1',
				name: 'Bash',
				input: { command: 'npx vitest run tests/unit/classify-tool.test.ts' },
				output: 'Tests 33 passed (33)',
				status: 'error',
			}),
			makeTool({
				id: 'v2',
				name: 'Bash',
				input: { command: 'npx vitest run tests/unit/group-activities.test.ts' },
				output: 'Tests 16 passed (16)',
				status: 'ok',
			}),
		];
		mountGroup(requireGroup(items), makeConversation(items));

		expect(firstTrigger().getAttribute('aria-expanded')).toBe('false');
		expect(target.querySelector('[data-status="error"]')).toBeNull();
		const text = visibleText();
		expect(text).toContain('49 réussis');
		expect(text).not.toContain('1 commande échouée');
		expect(text).not.toContain('1 échec');
	});

	it('shows raw tool name collapsed and full command plus output when expanding a ToolRow', () => {
		const items: TimelineItem[] = [
			makeTool({
				id: 'v1',
				name: 'Bash',
				input: { command: 'cd apps/bricks-desktop && pwd && npx vitest run tests/unit/classify-shell.test.ts' },
				output: '101 passed',
				status: 'ok',
			}),
			makeTool({
				id: 'v2',
				name: 'Bash',
				input: { command: 'cargo check -p bricks-agent' },
				output: 'Finished dev',
				status: 'ok',
			}),
		];
		mountGroup(requireGroup(items), makeConversation(items));
		flushReact(() => {
			firstTrigger().click();
		});
		// Collapsed ToolRow shows only raw tool name, never the full command.
		expect(visibleText()).toContain('Bash');
		expect(visibleText()).not.toContain('pwd && npx vitest');

		const toolTriggers = Array.from(
			target.querySelectorAll<HTMLButtonElement>('[data-slot="trace-collapsible-content-inner"] [data-slot="trace-collapsible-trigger"]'),
		);
		expect(toolTriggers.length).toBe(2);
		flushReact(() => {
			toolTriggers[0].click();
		});
		const expanded = visibleText();
		expect(expanded).toContain('Commande');
		expect(expanded).toContain('cd apps/bricks-desktop && pwd && npx vitest run tests/unit/classify-shell.test.ts');
		expect(expanded).toContain('Sortie');
		expect(expanded).toContain('101 passed');
	});
});

describe('WorkBlock activity grouping integration', () => {
	it('groups compatible tools while keeping standalone items ungrouped and pending approvals visible when folded', () => {
		const conv = new Conversation(openedSession(), PROJECT_ID);
		const feed = new EnvelopeFeed({ runId: RUN });
		conv.apply(feed.next({ type: 'run_started', prompt: 'Inspect', attachments: [], model: 'm' }, { at: T0 }));
		conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-1', name: 'Read', input: { file_path: 'a.ts' } }));
		conv.apply(feed.next({ type: 'tool_finished', tool_call_id: 'tc-1', name: 'Read', is_error: false, duration_ms: 1000, output: 'a' }));
		conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-2', name: 'Search', input: { pattern: 'foo' } }));
		conv.apply(feed.next({ type: 'tool_finished', tool_call_id: 'tc-2', name: 'Search', is_error: false, duration_ms: 2000, output: 'b' }));
		conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-ask', name: 'Ask', input: { questions: [] } }));
		conv.apply(feed.next({ type: 'tool_finished', tool_call_id: 'tc-ask', name: 'Ask', is_error: false, duration_ms: 500, output: 'ok' }));
		conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-agent', name: 'Agent', input: { prompt: 'sub' } }));
		conv.apply(feed.next({ type: 'tool_finished', tool_call_id: 'tc-agent', name: 'Agent', is_error: false, duration_ms: 3000, output: 'done' }));
		conv.apply(feed.next({ type: 'approval_requested', approval: APPROVAL }, { at: T0 + 1_000 }));

		const { items, answerReasoning } = barOf(conv);
		mountedWorkBlock = mountReact(WorkBlock, {
			target,
			props: {
				conversation: conv,
				runId: RUN,
				items,
				answerReasoning,
			},
		});

		// Exploration group is rendered inside the open WorkBlock and folded by default because it succeeded.
		const groups = target.querySelectorAll('[data-slot="activity-group"]');
		expect(groups.length).toBe(1);
		expect(groups[0].getAttribute('data-category')).toBe('exploration');

		const openText = visibleText();
		expect(openText).toContain('Exploration du projet');
		expect(openText).toContain('2 opérations');
		expect(openText).not.toContain('Read');
		// Standalone Ask and Agent remain directly visible outside any ActivityGroup.
		expect(openText).toContain('Ask');
		expect(openText).toContain('Agent');
		expect(openText).toContain('Une commande attend votre approbation.');

		// Fold the WorkBlock: pending approval stays visible, activity group hides.
		const workTrigger = target.querySelector<HTMLButtonElement>('button');
		expect(workTrigger).not.toBeNull();
		flushReact(() => {
			workTrigger!.click();
		});
		expect(workTrigger!.getAttribute('aria-expanded')).toBe('false');
		const foldedText = visibleText();
		expect(foldedText).toContain('Une commande attend votre approbation.');
		expect(foldedText).not.toContain('Exploration du projet');
	});
});

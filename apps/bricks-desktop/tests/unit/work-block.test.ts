// @vitest-environment happy-dom
// The work block (timeline/WorkBlock.tsx): the steps of a run. While it works they are shown with no
// bar and no clock, and something always says that it is alive. When the run ends they fold under one
// line that says how long it worked, or how it ended, and what asks the person something stays visible.
// Mounted in happy-dom and fed by the reducer.
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { flushReact, mountReact, type MountedComponent } from './react-test-utils';
import WorkBlock, { type WorkBlockProps } from '../../src/lib/features/conversation/timeline/WorkBlock';
import { timelineBlocks, type WorkBlock as WorkBlockData } from '../../src/lib/features/conversation/runBlocks';
import { Conversation } from '../../src/lib/state/conversation';
import type { ApprovalRequest } from '../../src/lib/ipc/engine';
import { EnvelopeFeed, PROJECT_ID, T0, openedSession } from './fixtures';

const RUN = 'run-bar';

const APPROVAL: ApprovalRequest = {
	approval_id: 'ap-1',
	tool_call_id: 'tc-9',
	tool: 'Bash',
	is_read_only: false,
	description: 'Lancer les tests',
	input: { command: 'npm test' },
	preview: null,
};

/** A conversation whose run started at `T0` and is still going. */
function runningRun() {
	const conv = new Conversation(openedSession(), PROJECT_ID);
	const feed = new EnvelopeFeed({ runId: RUN });
	conv.apply(feed.next({ type: 'run_started', prompt: 'Travaille', attachments: [], model: 'm' }, { at: T0 }));
	return { conv, feed };
}

type Feed = ReturnType<typeof runningRun>['feed'];

function readCall(conv: Conversation, feed: Feed, id: string, name: string) {
	conv.apply(feed.next({ type: 'tool_started', tool_call_id: id, name, input: { file_path: 'a.ts' } }));
	conv.apply(feed.next({ type: 'tool_finished', tool_call_id: id, name, is_error: false, duration_ms: 12, output: 'ok' }));
}

/** The work block's steps and reasoning, as the timeline gives them to the block. */
function barOf(conv: Conversation): Pick<WorkBlockData, 'items' | 'answerReasoning'> {
	const block = timelineBlocks(conv.items, conv.items, conv.runs, conv.runningRunId).find(
		(b): b is WorkBlockData => b.kind === 'work' && b.runId === RUN,
	);
	return block ?? { items: [], answerReasoning: null };
}

let target: HTMLDivElement;
let app: MountedComponent<WorkBlockProps> | null = null;

/** Mounts the block with the run's current steps and reasoning. */
function show(conv: Conversation, plan: WorkBlockProps['plan'] = null): void {
	const { items, answerReasoning } = barOf(conv);
	app = mountReact(WorkBlock, {
		target,
		props: {
			conversation: conv,
			runId: RUN,
			items,
			answerReasoning,
			plan,
			hidePlanCalls: plan !== null,
		},
	});
}

/** Re-renders the mounted block with the latest timeline items from `conv`. */
function sync(conv: Conversation, mutate?: () => void): void {
	flushReact(() => {
		mutate?.();
	});
	const { items, answerReasoning } = barOf(conv);
	app?.rerender({ items, answerReasoning });
}

/**
 * The text on screen. A folded block keeps its steps in the DOM, as closed collapsible content
 * (`data-state="closed"`): once folded they are not on screen, so they are left out. happy-dom has
 * no closing animation to wait for, so the closed content is what the settled state looks like.
 */
function text(): string {
	const shown = target.cloneNode(true) as HTMLElement;
	for (const closed of shown.querySelectorAll('[data-slot="collapsible-content"][data-state="closed"], [hidden]')) {
		closed.remove();
	}
	return (shown.textContent ?? '').replace(/\s+/g, ' ').trim();
}

/** The arrow of the bar: the first button of the block, when the block has steps to fold. */
function trigger(): HTMLButtonElement | null {
	return target.querySelector('button');
}

function expanded(): string | null {
	return trigger()?.getAttribute('aria-expanded') ?? null;
}

function toggle(): void {
	flushReact(() => {
		trigger()!.click();
	});
}

beforeEach(() => {
	target = document.createElement('div');
	document.body.appendChild(target);
});

afterEach(() => {
	app?.unmount();
	app = null;
	target.remove();
});

/** The line that shimmers, if any. */
function live(): string | null {
	return target.querySelector('[data-status="running"]')?.textContent ?? null;
}

describe('WorkBlock while the run works', () => {
	it('shows every step, with no bar, no clock and nothing to fold', () => {
		const { conv, feed } = runningRun();
		readCall(conv, feed, 'tc-1', 'Read');
		conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-2', name: 'Bash', input: { description: 'Desktop build', command: 'npm run build' } }));
		show(conv);
		expect(text()).toContain('A lu');
		expect(text()).toContain('a.ts');
		expect(text()).toContain('Desktop build');
		expect(text()).not.toContain('Bash');
		expect(text()).not.toContain('A exécuté');
		expect(text()).not.toMatch(/Travaille|A travaillé/);
		expect(live()).toContain('Desktop build');
		expect(text()).not.toContain('Réfléchit');
	});

	it('says « Travaille » before the first step, and between two steps', () => {
		const { conv, feed } = runningRun();
		show(conv);
		expect(text()).toBe('Travaille');
		sync(conv, () => readCall(conv, feed, 'tc-1', 'Read'));
		expect(text()).toContain('A lu');
		expect(live()).toBe('Travaille');
	});

	it('groups steps under collapsible UpdateFocus phase headers, folding earlier phases automatically', () => {
		const { conv, feed } = runningRun();
		show(conv);
		sync(conv, () => {
			conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-f1', name: 'UpdateFocus', input: { focus: 'Analyse du module auth' } }));
			conv.apply(feed.next({ type: 'tool_finished', tool_call_id: 'tc-f1', name: 'UpdateFocus', is_error: false, duration_ms: 2, output: 'OK' }));
			conv.apply(feed.next({ type: 'focus_updated', focus: 'Analyse du module auth' }));
			readCall(conv, feed, 'tc-1', 'Read');
		});
		expect(text()).not.toContain('UpdateFocus');
		expect(live()).toBe('Analyse du module auth');
		expect(target.querySelector('[data-slot="run-focus"]')?.textContent).toBe('Travaille');
		expect(text()).toContain('A lu');

		// A second UpdateFocus folds the first phase and opens the new active phase.
		sync(conv, () => {
			conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-f2', name: 'UpdateFocus', input: { focus: 'Correction des tests' } }));
			conv.apply(feed.next({ type: 'tool_finished', tool_call_id: 'tc-f2', name: 'UpdateFocus', is_error: false, duration_ms: 2, output: 'OK' }));
			conv.apply(feed.next({ type: 'focus_updated', focus: 'Correction des tests' }));
			conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-2', name: 'Bash', input: { description: 'Run unit tests', command: 'npm test' } }));
		});
		const sections = [...target.querySelectorAll<HTMLElement>('[data-slot="focus-section"]')];
		expect(sections).toHaveLength(2);
		expect(sections[0].dataset.active).toBe('false');
		expect(sections[0].querySelector('button')?.getAttribute('aria-expanded')).toBe('false');
		expect(sections[1].dataset.active).toBe('true');
		expect(sections[1].querySelector('button')?.getAttribute('aria-expanded')).toBe('true');
		expect(text()).toContain('Analyse du module auth');
		expect(text()).toContain('Correction des tests');
		expect(text()).toContain('Run unit tests');

		sync(conv, () => {
			conv.apply(feed.next({ type: 'run_finished', outcome: 'succeeded', text: '', turns: 1 }, { at: T0 + 4_000 }));
		});
		expect(text()).toBe('A travaillé 4s');
		expect(conv.run(RUN)?.focus).toBeNull();
		toggle();
		expect(text()).toContain('Analyse du module auth');
		expect(text()).toContain('Correction des tests');
	});

	it('does not say it works while it waits for an approval', () => {
		const { conv, feed } = runningRun();
		readCall(conv, feed, 'tc-1', 'Read');
		conv.apply(feed.next({ type: 'approval_requested', approval: APPROVAL }, { at: T0 + 1_000 }));
		show(conv);
		expect(text()).toContain('Une commande attend votre approbation.');
		expect(text()).not.toContain('Travaille');
		expect(text()).not.toContain('Réfléchit');
	});

	it('shows running tasks instead of Travaille while waiting on background jobs', () => {
		const { conv, feed } = runningRun();
		readCall(conv, feed, 'tc-1', 'Read');
		conv.apply(
			feed.next({
				type: 'job_started',
				job_id: 'job-1',
				agent_id: '',
				root_run_id: RUN,
				command: 'cargo build',
				label: 'Build workspace',
				cwd: '.',
				pid: 1234,
			}),
		);
		show(conv);
		expect(target.querySelector('[data-slot="run-focus"]')).toBeNull();
		expect(target.querySelector('[data-slot="running-tasks"]')).not.toBeNull();
		expect(text()).not.toContain('Travaille');
	});
});

describe('WorkBlock once the run has ended', () => {
	it('reads how long it worked and folds by itself', () => {
		const { conv, feed } = runningRun();
		readCall(conv, feed, 'tc-1', 'Read');
		show(conv);
		expect(text()).toContain('A lu');

		sync(conv, () => {
			conv.apply(feed.next({ type: 'run_finished', outcome: 'succeeded', text: '', turns: 1 }, { at: T0 + 6_000 }));
		});
		expect(text()).toBe('A travaillé 6s');
		expect(expanded()).toBe('false');
		toggle();
		expect(text()).toContain('A lu');
	});

	it.each([
		['failed', 'Échec après 6s'],
		['incomplete', 'Incomplet après 6s'],
		['cancelled', 'Annulé après 6s'],
	] as const)('a run that ended as %s says « %s »', (outcome, label) => {
		const { conv, feed } = runningRun();
		readCall(conv, feed, 'tc-1', 'Bash');
		conv.apply(feed.next({ type: 'run_finished', outcome, text: '', turns: 1 }, { at: T0 + 6_000 }));
		show(conv);
		expect(text()).toBe(label);
	});
});

describe('WorkBlock with the plan', () => {
	const planned = () => {
		const { conv, feed } = runningRun();
		readCall(conv, feed, 'tc-1', 'Read');
		readCall(conv, feed, 'tc-plan', 'TodoWrite');
		conv.apply(
			feed.next({
				type: 'plan_updated',
				plan: {
					version: 1,
					revision: 1,
					updated_at: T0 + 1,
					todos: [
						{ content: 'Installer @base-ui/react', status: 'completed' },
						{ content: 'Remplacer Radix', status: 'in_progress' },
						{ content: 'Ignorer les vieux styles', status: 'skipped' },
						{ content: 'Vérifier les types', status: 'failed' },
					],
				},
			}),
		);
		conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-2', name: 'Bash', input: { description: 'Types check', command: 'tsc' } }));
		return { conv, feed };
	};

	it('shows its steps in a card where the run wrote it, without the call itself', () => {
		const { conv } = planned();
		show(conv, 'card');
		const card = target.querySelector('[data-slot="plan-card"]')!;
		expect([...card.querySelectorAll('li')].map((li) => li.dataset.status)).toEqual(['completed', 'in_progress', 'skipped', 'failed']);
		const shown = text();
		expect(shown).not.toContain('TodoWrite');
		expect(shown.indexOf('A lu')).toBeLessThan(shown.indexOf('Remplacer Radix'));
		expect(shown.indexOf('Remplacer Radix')).toBeLessThan(shown.indexOf('Types check'));
	});

	it('hides UpdateFocus before TodoWrite without dropping subsequent steps in card mode', () => {
		const { conv, feed } = runningRun();
		conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-focus', name: 'UpdateFocus', input: { focus: 'Mise en place du plan' } }));
		conv.apply(feed.next({ type: 'tool_finished', tool_call_id: 'tc-focus', name: 'UpdateFocus', is_error: false, duration_ms: 1, output: 'OK' }));
		conv.apply(feed.next({ type: 'focus_updated', focus: 'Mise en place du plan' }));
		readCall(conv, feed, 'tc-1', 'Read');
		readCall(conv, feed, 'tc-plan', 'TodoWrite');
		conv.apply(
			feed.next({
				type: 'plan_updated',
				plan: {
					version: 1,
					revision: 1,
					updated_at: T0 + 1,
					todos: [{ content: 'Étape 1', status: 'in_progress' }],
				},
			}),
		);
		conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-after', name: 'Bash', input: { description: 'After plan step', command: 'echo ok' } }));

		show(conv, 'card');
		const shown = text();
		expect(shown).not.toContain('UpdateFocus');
		expect(shown).toContain('A lu');
		expect(shown).toContain('Étape 1');
		expect(shown).toContain('After plan step');
	});

	it('folds beside the line of the work once the run has ended, and opens on click', () => {
		const { conv, feed } = planned();
		conv.apply(feed.next({ type: 'run_finished', outcome: 'succeeded', text: '', turns: 1 }, { at: T0 + 21_000 }));
		show(conv, 'line');
		expect(target.querySelector('[data-slot="plan-card"]')).toBeNull();
		expect(text()).toBe('A travaillé 21s1/4 étapes');

		flushReact(() => {
			target.querySelector<HTMLButtonElement>('[data-slot="work-plan-trigger"]')!.click();
		});
		const popover = document.querySelector<HTMLElement>('[data-slot="work-plan-popover"]')!;
		expect(popover.textContent).toContain('1 sur 4 faites');
		expect(popover.textContent).toContain('Remplacer Radix');
		expect(popover.textContent).toContain('ignorée');
		expect(popover.textContent).toContain('échouée');
	});
});

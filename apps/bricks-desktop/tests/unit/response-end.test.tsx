// @vitest-environment happy-dom
// The end of a response: one card for all the files its runs changed, shown whenever the model
// rests, and one line for what still runs.
import { act } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { flushReact, mountReact, type MountedComponent } from './react-test-utils';
import TimelineEntry from '../../src/lib/features/conversation/timeline/TimelineEntry';
import { runningLabel } from '../../src/lib/features/conversation/format';
import { app } from '../../src/lib/state/app';
import { Conversation, type TimelineItem } from '../../src/lib/state/conversation';
import type { Event as EngineEvent } from '../../src/lib/ipc/engine';
import { EnvelopeFeed, MODEL, PROJECT_ID, T0, openedSession } from './fixtures';

let target: HTMLDivElement;
let mounted: MountedComponent<{ item: TimelineItem; conversation: Conversation }>[] = [];

beforeEach(() => {
	vi.stubGlobal(
		'ResizeObserver',
		class {
			observe() {}
			unobserve() {}
			disconnect() {}
		},
	);
	target = document.createElement('div');
	document.body.appendChild(target);
});

afterEach(() => {
	mounted.forEach((m) => m.unmount());
	mounted = [];
	target.remove();
	vi.unstubAllGlobals();
});

/** Two runs of one response, each writing the same file; `events` come between them. */
function twoRuns(...events: EngineEvent[]) {
	const conv = new Conversation(openedSession(), PROJECT_ID);
	let seq = 0;
	const first = new EnvelopeFeed({ runId: 'run-1' });
	const second = new EnvelopeFeed({ runId: 'run-2' });
	const apply = (feed: EnvelopeFeed, event: EngineEvent) =>
		conv.apply({ ...feed.next(event, { at: T0 + seq * 1_000 }), seq: ++seq });
	const write = (feed: EnvelopeFeed, id: string, path: string) =>
		apply(feed, {
			type: 'edit_applied',
			tool_call_id: id,
			tool: 'Write',
			files: [{ path, kind: 'modify', added: 10, removed: 2 }],
		} as EngineEvent);
	apply(first, { type: 'run_started', prompt: 'Go', attachments: [], model: MODEL });
	write(first, 'tc-1', 'a.ts');
	events.forEach((event) => apply(first, event));
	apply(first, { type: 'text_delta', text: 'Started.' });
	apply(first, { type: 'run_finished', outcome: 'succeeded', text: 'Started.', turns: 1 });
	const wake = () => {
		apply(second, { type: 'run_started', prompt: '', attachments: [], model: MODEL, woken: true });
		apply(second, { type: 'agent_message', sender: 'worker', recipients: ['main'], text: 'done', report: true });
	};
	const finish = () => {
		write(second, 'tc-2', 'a.ts');
		write(second, 'tc-3', 'b.ts');
		apply(second, { type: 'text_delta', text: 'Ready.' });
		apply(second, { type: 'run_finished', outcome: 'succeeded', text: 'Ready.', turns: 1 });
	};
	return { conv, wake, finish };
}

/** Mounts the end of each run, as the timeline does. */
function show(conv: Conversation) {
	mounted.forEach((m) => m.unmount());
	target.replaceChildren();
	mounted = conv.items
		.filter((item) => item.kind === 'run_end')
		.map((item) => {
			const host = document.createElement('div');
			target.appendChild(host);
			return mountReact(TimelineEntry, { target: host, props: { item, conversation: conv } });
		});
}

const cards = () => [...target.querySelectorAll('section')].map((s) => s.textContent ?? '');
const line = () => target.querySelector<HTMLButtonElement>('[data-slot="running-tasks"]');

const AGENT: EngineEvent = {
	type: 'agent_spawned',
	name: 'worker',
	profile: 'general',
	model: MODEL,
	effort: 'low',
	workspace: '/w',
	task: 'work',
} as EngineEvent;
const JOB: EngineEvent = {
	type: 'job_started',
	job_id: 'job_1',
	agent_id: 'main_1',
	root_run_id: 'run-1',
	label: 'Local server', command: 'npm run dev',
	cwd: '/tmp',
	pid: 1,
} as EngineEvent;

describe('the files a response changed', () => {
	it('have one card, at the end, that goes while the model works and adds up its runs', () => {
		const { conv, wake, finish } = twoRuns();
		show(conv);
		expect(cards()).toHaveLength(1);
		expect(cards()[0]).toContain('1 fichier modifié');

		flushReact(wake);
		expect(cards()).toEqual([]);

		finish();
		show(conv);
		expect(cards()).toHaveLength(1);
		expect(cards()[0]).toContain('2 fichiers modifiés');
		expect(cards()[0]).toContain('+30');
		expect(cards()[0]).toContain('−6');
	});

	it('are reviewed together', () => {
		const { conv, wake, finish } = twoRuns();
		wake();
		finish();
		show(conv);
		const review = [...target.querySelectorAll('button')].find((b) => b.textContent === 'Examiner')!;
		flushReact(() => review.click());
		expect(app.changesFocus).toMatchObject({ runIds: ['run-1', 'run-2'], filePath: null });
		app.clearChangesFocus();
	});

	it('are shown even while a sub-agent still works, under the line that says so', () => {
		const { conv } = twoRuns(AGENT);
		show(conv);
		expect(line()?.textContent).toBe('1 sous-agent en cours');
		expect(cards()).toHaveLength(1);
		expect(line()!.compareDocumentPosition(target.querySelector('section')!)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
	});
});

describe('what still runs', () => {
	it('names the sub-agents, the tasks, or both', () => {
		expect([runningLabel(1, 0), runningLabel(3, 0), runningLabel(0, 1), runningLabel(0, 2), runningLabel(1, 1)]).toEqual([
			'1 sous-agent en cours',
			'3 sous-agents en cours',
			'1 tâche en cours',
			'2 tâches en cours',
			'2 sous-agents/tâches en cours',
		]);
	});

	it('goes while the model works', () => {
		const { conv, wake } = twoRuns(AGENT);
		show(conv);
		expect(line()).not.toBeNull();
		flushReact(wake);
		expect(line()).toBeNull();
	});

	it('lists them when the pointer is on it', async () => {
		const { conv } = twoRuns(AGENT, JOB);
		show(conv);
		expect(line()?.textContent).toBe('2 sous-agents/tâches en cours');
		await act(async () => {
			line()!.focus();
			await new Promise((r) => setTimeout(r, 200));
		});
		const list = document.querySelector('[data-slot="hover-card-content"]');
		expect(list?.textContent).toContain('worker');
		expect(list?.textContent).toContain('Local server');
	});
});

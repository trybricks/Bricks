// Finished background jobs in the conversation: the text of a `<background_job_update>`
// (jobUpdates.ts), and the run it opens when the model is resumed without a message
// (`run_started` with `woken`), live, replayed and reopened from the stored history.
import { describe, expect, it } from 'vitest';
import { timelineBlocks } from '../../src/lib/features/conversation/runBlocks';
import type { HistoryMessage, RunRecord } from '../../src/lib/ipc/client';
import { Conversation, openedRun, type AgentInfo, type JobsItem } from '../../src/lib/state/conversation';
import type { Event as EngineEvent } from '../../src/lib/ipc/engine';
import { finishedJobs } from '../../src/lib/state/jobUpdates';
import { EnvelopeFeed, MODEL, PROJECT_ID, T0, openedSession } from './fixtures';

const FIRST = 'run-first';
const WOKEN = 'run-woken';

const UPDATE = [
	'<background_job_update>',
	'- job_0123456789ab [completed (exit 0)] (10420 ms) `npm test` (logs: /tmp/jobs/a (stdout.log, stderr.log))',
	'✓ [Bash] Success (10420 ms) — code 0',
	'--- stdout ---',
	'- a line of output',
	'</background_job_update>',
].join('\n');

const text = (role: HistoryMessage['role'], value: string, opened_run?: string): HistoryMessage => ({
	role,
	attachments: [],
	blocks: [{ type: 'text', text: value }],
	...(opened_run ? { opened_run } : {}),
});

const HISTORY: HistoryMessage[] = [
	text('user', 'Run the tests in the background'),
	text('assistant', 'Started.'),
	text('system', UPDATE, WOKEN),
	text('assistant', 'They pass.'),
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

/** The blocks as read: `work`, `answer`, `opening` or the kind of an item. */
const shape = (conv: Conversation) =>
	timelineBlocks(conv.items, conv.items, conv.runs, conv.runningRunId).map((b) =>
		b.kind === 'work' ? 'work' : b.answer ? 'answer' : openedRun(b.item) ? 'opening' : b.item.kind,
	);

function firstRun(): Conversation {
	const conv = new Conversation(openedSession(), PROJECT_ID);
	const feed = new EnvelopeFeed({ runId: FIRST });
	conv.apply(feed.next({ type: 'run_started', prompt: 'Run the tests', attachments: [], model: MODEL }, { at: T0 }));
	return conv;
}

describe('finishedJobs', () => {
	it('reads each finished job with its output, and nothing for a check-in or another text', () => {
		const text = [
			'<background_job_update>',
			'- job_0123456789ab [completed (exit 0)] (900 ms) `echo `date`` (logs: /tmp/a (stdout.log))',
			'✓ [Bash] Success (900 ms) — code 0',
			'--- stdout ---',
			'one',
			'two',
			'- job_ba9876543210 [failed (exit 2)] (61000 ms) `server`',
			'✗ [Bash] Failed (61000 ms) — code 2',
			'--- stderr ---',
			'port in use',
			'- job_aaaaaaaaaaaa still running (build): elapsed 600000 ms, idle 10 ms (logs: /tmp/b)',
			'  building…',
			'</background_job_update>',
		].join('\n');
		expect(finishedJobs(text)).toEqual([
			{ id: 'job_0123456789ab', label: 'echo `date`', failed: false, output: 'one\ntwo' },
			{ id: 'job_ba9876543210', label: 'server', failed: true, output: 'port in use' },
		]);
		expect(finishedJobs(text.replace('<background_job_update>', ''))).toEqual([]);
	});
});

describe('a run opened by a finished job', () => {
	it('starts with the line of the job, never with an empty user message', () => {
		const conv = firstRun();
		const start = new EnvelopeFeed({ runId: FIRST });
		conv.apply({ ...start.next({ type: 'text_delta', text: 'Started.' }), seq: 10 });
		conv.apply({ ...start.next({ type: 'run_finished', outcome: 'succeeded', text: 'Started.', turns: 1 }), seq: 11 });
		const feed = new EnvelopeFeed({ runId: WOKEN });
		const events = [
			feed.next({ type: 'run_started', prompt: '', attachments: [], model: MODEL, woken: true }),
			feed.next({ type: 'background_job_update', text: UPDATE }),
			feed.next({ type: 'text_delta', text: 'They pass.' }),
		];
		events.forEach((e, i) => conv.apply({ ...e, seq: 20 + i }));

		expect(kinds(conv)).toEqual(['user', 'assistant', 'run_end', 'opening', 'assistant']);
		expect((conv.items[3] as JobsItem).jobs).toMatchObject([{ label: 'npm test', output: '- a line of output' }]);
		expect(conv.running).toBe(true);
		expect(conv.items.some((i) => conv.responseByAnchor(i.id))).toBe(false);
		conv.apply({
			...feed.next({ type: 'run_finished', outcome: 'succeeded', text: 'They pass.', turns: 1 }),
			seq: 30,
		});
		expect(shape(conv).slice(-3)).toEqual(['work', 'answer', 'run_end']);
		expect(conv.items.filter((i) => conv.responseByAnchor(i.id)).map((i) => i.id)).toEqual([conv.items[5].id]);
	});

	it('keeps a job that ends during a run among its steps', () => {
		const conv = firstRun();
		const feed = new EnvelopeFeed({ runId: FIRST });
		conv.apply({ ...feed.next({ type: 'background_job_update', text: UPDATE }), seq: 10 });
		expect(kinds(conv)).toEqual(['user', 'jobs']);
		expect(shape(conv)).toEqual(['user', 'work']);
	});

	it('comes back with its own summary when the conversation is reopened', () => {
		const conv = new Conversation(
			openedSession({
				history: HISTORY,
				run_records: [record(FIRST, 0, 'Started.'), record(WOKEN, null, 'They pass.')],
			}),
			PROJECT_ID,
		);
		expect(kinds(conv)).toEqual(['user', 'assistant', 'run_end', 'opening', 'assistant', 'run_end']);
		expect(conv.items.map((i) => i.runId)).toEqual([FIRST, FIRST, FIRST, WOKEN, WOKEN, WOKEN]);
		// One end of response, after the last answer, that copies both.
		expect(conv.items.filter((i) => conv.responseByAnchor(i.id)).map((i) => i.id)).toEqual([conv.items[5].id]);
		expect(conv.responseByAnchor(conv.items[5].id)?.copyText).toBe('Started.\n\nThey pass.');
	});

	it('is not doubled when the conversation is reopened while it runs', () => {
		const feed = new EnvelopeFeed({ runId: WOKEN });
		const base = openedSession();
		const conv = new Conversation(
			openedSession({
				history: HISTORY,
				run_records: [record(FIRST, 0, 'Started.')],
				snapshot: { ...base.snapshot, activity: { state: 'running', run_id: WOKEN } },
				recent_events: [
					feed.next({ type: 'run_started', prompt: '', attachments: [], model: MODEL, woken: true }),
					feed.next({ type: 'background_job_update', text: UPDATE }),
					feed.next({ type: 'text_delta', text: 'They pass.' }),
				],
			}),
			PROJECT_ID,
		);
		expect(kinds(conv)).toEqual(['user', 'assistant', 'run_end', 'opening', 'assistant']);
	});
});

describe('the jobs still running', () => {
	const started = (job_id: string, agent_id: string): EngineEvent => ({
		type: 'job_started',
		job_id,
		agent_id,
		root_run_id: FIRST,
		label: 'Dev server', command: 'npm run dev',
		cwd: '/tmp',
		pid: 1,
	});

	it('are counted until they end, without those of a sub-agent', () => {
		const conv = firstRun();
		const feed = new EnvelopeFeed({ runId: FIRST });
		conv.agents.set('general-1', {} as AgentInfo);
		conv.apply({ ...feed.next(started('job_a', 'main_1')), seq: 10 });
		conv.apply({ ...feed.next(started('job_b', 'main_1')), seq: 11 });
		conv.apply({ ...feed.next(started('job_c', 'general-1')), seq: 12 });
		expect(conv.runningJobs).toBe(2);
		conv.apply({
			...feed.next({ type: 'job_finished', job_id: 'job_a', state: 'completed', code: 0, duration_ms: 5 } as EngineEvent),
			seq: 13,
		});
		expect(conv.runningJobs).toBe(1);
	});
});

describe('a job that fails after a stopped run', () => {
	it('gets its line, and opens no run', () => {
		const conv = firstRun();
		const feed = new EnvelopeFeed({ runId: FIRST });
		conv.apply({ ...feed.next({ type: 'run_finished', outcome: 'cancelled', text: '', turns: 1 }), seq: 10 });
		const failed: EngineEvent = {
			type: 'background_job_failed',
			job_id: 'job_a',
			label: 'server',
			output: '--- stderr ---\nport in use\n',
		};
		conv.apply({ ...feed.next(failed), run_id: undefined, seq: 11 });
		expect(conv.items.at(-1)).toMatchObject({
			kind: 'jobs',
			jobs: [{ label: 'server', failed: true, output: 'port in use' }],
		});
		expect(openedRun(conv.items.at(-1)!)).toBeUndefined();
		expect(conv.running).toBe(false);
	});
});

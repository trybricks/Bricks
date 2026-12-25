// @vitest-environment happy-dom
// Mid-run user steering (`Command::Inject`, `Event::MessageInjected`, `SCHEMA_VERSION = 13`):
// protocol contract, `Conversation.inject`, `apply` / `replay` / `userIndexOf` / `timelineBlocks`,
// `composerSendState`, and mounted `Composer` UI behaviour while a run is active.
import { act, createElement } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { flushReact, mountReact, tickReact, type MountedComponent } from './react-test-utils';
import { TooltipProvider } from '../../src/lib/components/ui/tooltip';
import Composer, { composerSendState } from '../../src/lib/features/composer/Composer';
import { timelineBlocks, turnWindow } from '../../src/lib/features/conversation/runBlocks';
import UserMessage from '../../src/lib/features/conversation/timeline/UserMessage';
import { setLanguage, t } from '../../src/lib/i18n/i18n';
import {
	SCHEMA_VERSION,
	type Command,
	type Event as EngineEvent,
	type ModelChoice,
} from '../../src/lib/ipc/engine';
import { app } from '../../src/lib/state/app';
import { Conversation, type AssistantItem, type UserItem } from '../../src/lib/state/conversation';
import { EnvelopeFeed, MODEL, PROJECT_ID, SESSION_ID, T0, openedSession, snapshot } from './fixtures';

const ipc = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', async (importOriginal) => {
	const actual = await importOriginal<typeof import('@tauri-apps/api/core')>();
	class Channel {
		onmessage: ((event: unknown) => void) | null = null;
	}
	return {
		...actual,
		Channel,
		invoke: (cmd: string, args?: unknown) => ipc.invoke(cmd, args),
	};
});
vi.mock('@tauri-apps/api/dialog', () => ({ open: vi.fn() }));
vi.mock('@tauri-apps/api/opener', () => ({ openUrl: vi.fn() }));

const RUN_1 = 'run-inject-1';

function startedConversation(): { conv: Conversation; feed: EnvelopeFeed } {
	const conv = new Conversation(openedSession(), PROJECT_ID);
	const feed = new EnvelopeFeed({ runId: RUN_1 });
	conv.apply(feed.next({ type: 'run_started', prompt: 'Start work', attachments: [], model: MODEL }, { at: T0 }));
	return { conv, feed };
}

function setupComposerApp(conv: Conversation) {
	app.projects = [
		{
			id: PROJECT_ID,
			name: 'Demo',
			folders: ['/work/demo'],
			added_at: T0,
			last_opened_at: T0,
			missing: false,
			chats: false,
		},
	];
	app.currentProjectId = PROJECT_ID;
	app.models = [
		{
			selection: MODEL,
			name: 'Claude Test',
			provider: 'anthropic',
			profiles: [],
			default_profile: null,
			max_input_tokens: 180_000,
			input: ['text'],
			priced: false,
		} satisfies ModelChoice,
	];
	app.conversations.clear();
	app.conversations.set(conv.sessionId, conv);
	app.currentSessionId = conv.sessionId;
}

function mountComposer(conv: Conversation | null) {
	const target = document.createElement('div');
	document.body.appendChild(target);
	const Wrapper = ({ conversation }: { conversation: Conversation | null }) =>
		createElement(TooltipProvider, null, createElement(Composer, { conversation }));
	const mounted = mountReact(Wrapper, { target, props: { conversation: conv } });
	return { target, mounted };
}

describe('protocol schema for mid-run steering', () => {
	it('uses SCHEMA_VERSION 13 and supports inject command and message_injected event', () => {
		expect(SCHEMA_VERSION).toBe(13);
		const cmd: Command = { type: 'inject', text: 'Focus on unit tests' };
		const event: EngineEvent = { type: 'message_injected', id: 'inj-1', text: 'Focus on unit tests' };
		expect(cmd).toEqual({ type: 'inject', text: 'Focus on unit tests' });
		expect(event).toEqual({ type: 'message_injected', id: 'inj-1', text: 'Focus on unit tests' });
	});
});

describe('Conversation.inject and message_injected handling', () => {
	beforeEach(() => {
		ipc.invoke.mockReset();
		ipc.invoke.mockResolvedValue(undefined);
	});

	it('sends Command::Inject with trimmed text and skips blank strings', async () => {
		const { conv } = startedConversation();

		await conv.inject('   ');
		expect(ipc.invoke).not.toHaveBeenCalled();

		await conv.inject('  Check edge cases  ');
		expect(ipc.invoke).toHaveBeenCalledTimes(1);
		expect(ipc.invoke).toHaveBeenCalledWith('session_command', {
			sessionId: SESSION_ID,
			command: { type: 'inject', text: 'Check edge cases' },
			display: null,
		});
	});

	it('propagates IPC errors from session_command', async () => {
		const { conv } = startedConversation();
		ipc.invoke.mockRejectedValueOnce(new Error('transport failure'));
		await expect(conv.inject('Steer')).rejects.toThrow('transport failure');
	});

	it('appends message_injected as a steered UserItem and closes any streaming assistant item', () => {
		const { conv, feed } = startedConversation();
		conv.apply(feed.next({ type: 'text_delta', text: 'Working on step 1...' }));
		conv.apply(feed.next({ type: 'command_rejected', command: 'inject', reason: 'too fast' }, { runId: null }));
		expect(conv.lastRejection?.command).toBe('inject');

		conv.apply(feed.next({ type: 'message_injected', id: 'inj-1', text: 'Skip step 2' }));

		expect(conv.lastRejection).toBeNull();
		expect(conv.items.map((i) => i.kind)).toEqual(['user', 'assistant', 'user']);
		const assistant = conv.items[1] as AssistantItem;
		expect(assistant.streaming).toBe(false);
		const steered = conv.items[2] as UserItem;
		expect(steered).toMatchObject({
			kind: 'user',
			runId: RUN_1,
			text: 'Skip step 2',
			attachments: [],
			steered: true,
		});
	});

	it('keeps timelineBlocks segmented around steered messages and turnWindow intact without breaking revise user_index assumptions', async () => {
		const { conv, feed } = startedConversation();
		conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-1', name: 'Read', input: { file_path: 'a.ts' } }));
		conv.apply(feed.next({ type: 'tool_finished', tool_call_id: 'tc-1', name: 'Read', is_error: false, duration_ms: 5, output: 'ok' }));
		conv.apply(feed.next({ type: 'message_injected', id: 'inj-2', text: 'Only fix tests' }));
		conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-2', name: 'Bash', input: { command: 'npm test' } }));
		conv.apply(feed.next({ type: 'tool_finished', tool_call_id: 'tc-2', name: 'Bash', is_error: false, duration_ms: 9, output: 'pass' }));
		conv.apply(feed.next({ type: 'text_delta', text: 'Done.' }));
		conv.apply(feed.next({ type: 'run_finished', outcome: 'succeeded', text: 'Done.', turns: 2 }));

		const blocks = timelineBlocks(conv.items, conv.items, conv.runs, conv.runningRunId);
		expect(blocks.map((b) => (b.kind === 'work' ? `work:${b.items.length}` : b.answer ? 'answer' : b.item.kind))).toEqual([
			'user',
			'work:1',
			'user',
			'work:1',
			'answer',
			'run_end',
		]);
		const preSteerWork = blocks[1];
		const postSteerWork = blocks[3];
		if (preSteerWork.kind !== 'work' || postSteerWork.kind !== 'work') throw new Error('expected work blocks');
		expect(preSteerWork.items[0]).toMatchObject({ kind: 'tool', toolCallId: 'tc-1' });
		expect(postSteerWork.items[0]).toMatchObject({ kind: 'tool', toolCallId: 'tc-2' });

		// Slicing to the last 1 user turn backs up to the start of the run so its WorkBlock stays intact.
		const windowed = turnWindow(conv.items, 1);
		expect(windowed.startIndex).toBe(0);
		expect(windowed.totalTurns).toBe(2);

		// A live steered message never queries sessionRunUserIndex for the parent run's user_index.
		const steered = conv.items[2] as UserItem;
		expect(await conv.userIndexOf(steered)).toBeNull();
		expect(ipc.invoke).not.toHaveBeenCalled();

		// A non-steered run prompt still resolves via session_run_user_index.
		ipc.invoke.mockResolvedValueOnce(0);
		const initial = conv.items[0] as UserItem;
		expect(await conv.userIndexOf(initial)).toBe(0);
		expect(ipc.invoke).toHaveBeenCalledWith('session_run_user_index', {
			sessionId: SESSION_ID,
			runId: RUN_1,
		});
	});

	it('keeps pre-steer assistant answers visible and tracks separate segment durations and active state', () => {
		const { conv, feed } = startedConversation();
		conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-1', name: 'Read', input: { file_path: 'a.ts' } }, { at: 1_000 }));
		conv.apply(feed.next({ type: 'tool_finished', tool_call_id: 'tc-1', name: 'Read', is_error: false, duration_ms: 5, output: 'ok' }, { at: 1_500 }));
		conv.apply(feed.next({ type: 'text_delta', text: 'First reply before steer.' }, { at: 2_000 }));
		conv.apply(feed.next({ type: 'message_injected', id: 'inj-seg', text: 'Second thought' }, { at: 3_000 }));

		// While running: only the post-steer segment is active; the pre-steer reply is already visible.
		let blocks = timelineBlocks(conv.items, conv.items, conv.runs, conv.runningRunId);
		expect(blocks.map((b) => (b.kind === 'work' ? `work:${b.items.length}:${b.active ? 'on' : 'off'}` : b.answer ? 'answer' : b.item.kind))).toEqual([
			'user',
			'work:1:off',
			'answer',
			'user',
			'work:0:on',
		]);

		conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-2', name: 'Bash', input: { command: 'ls' } }, { at: 4_000 }));
		conv.apply(feed.next({ type: 'tool_finished', tool_call_id: 'tc-2', name: 'Bash', is_error: false, duration_ms: 9, output: 'ok' }, { at: 5_000 }));
		conv.apply(feed.next({ type: 'text_delta', text: 'Final reply.' }, { at: 6_000 }));
		conv.apply(feed.next({ type: 'run_finished', outcome: 'succeeded', text: 'Final reply.', turns: 2 }, { at: 8_000 }));

		blocks = timelineBlocks(conv.items, conv.items, conv.runs, conv.runningRunId);
		expect(blocks.map((b) => (b.kind === 'work' ? `work:${b.items.length}` : b.answer ? 'answer' : b.item.kind))).toEqual([
			'user',
			'work:1',
			'answer',
			'user',
			'work:1',
			'answer',
			'run_end',
		]);
		const pre = blocks[1];
		const post = blocks[4];
		if (pre.kind !== 'work' || post.kind !== 'work') throw new Error('expected work blocks');
		expect(pre.segmented).toBe(true);
		expect(post.segmented).toBe(true);
		expect(pre.finishedAt).toBe(3_000);
		expect(post.startedAt).toBe(3_000);
		expect(post.finishedAt).toBe(8_000);
		expect(pre.startedAt !== post.startedAt).toBe(true);
		expect(blocks[2]).toMatchObject({ kind: 'item', answer: true, item: { kind: 'assistant', text: 'First reply before steer.' } });
		expect(blocks[5]).toMatchObject({ kind: 'item', answer: true, item: { kind: 'assistant', text: 'Final reply.' } });
	});

	it('does not duplicate injected messages when replaying an idle reopened session', () => {
		const feed = new EnvelopeFeed({ runId: RUN_1 });
		const conv = new Conversation(
			openedSession({
				snapshot: snapshot({ activity: { state: 'idle' } }),
				history: [
					{ role: 'user', attachments: [], blocks: [{ type: 'text', text: 'Start work' }] },
					{ role: 'user', attachments: [], blocks: [{ type: 'text', text: 'Steer mid-run' }] },
					{ role: 'assistant', attachments: [], blocks: [{ type: 'text', text: 'Finished' }] },
				],
				recent_events: [
					feed.next({ type: 'run_started', prompt: 'Start work', attachments: [], model: MODEL }, { at: T0 }),
					feed.next({ type: 'message_injected', id: 'inj-3', text: 'Steer mid-run' }),
					feed.next({ type: 'text_delta', text: 'Finished' }),
					feed.next({ type: 'run_finished', outcome: 'succeeded', text: 'Finished', turns: 2 }),
				],
				last_seq: 0,
			}),
			PROJECT_ID,
		);

		const userTexts = conv.items.filter((i): i is UserItem => i.kind === 'user').map((u) => u.text);
		expect(userTexts).toEqual(['Start work', 'Steer mid-run']);
	});
});

describe('composerSendState: send-while-running rules', () => {
	const base = {
		editable: true,
		running: true,
		sending: false,
		saving: 0,
		importing: false,
		blocked: false,
		hasConversation: true,
		text: 'Focus on tests',
		attachmentCount: 0,
	};

	it('allows inject during a run only when all constraints pass', () => {
		expect(composerSendState(base)).toMatchObject({
			isSlashLine: false,
			canSend: false,
			canInject: true,
			slashReady: false,
		});
	});

	it('disallows inject when idle, non-editable, sending, saving, importing, blocked, no conversation, blank, with attachments, or on slash lines', () => {
		expect(composerSendState({ ...base, running: false }).canInject).toBe(false);
		expect(composerSendState({ ...base, editable: false }).canInject).toBe(false);
		expect(composerSendState({ ...base, sending: true }).canInject).toBe(false);
		expect(composerSendState({ ...base, saving: 1 }).canInject).toBe(false);
		expect(composerSendState({ ...base, importing: true }).canInject).toBe(false);
		expect(composerSendState({ ...base, blocked: true }).canInject).toBe(false);
		expect(composerSendState({ ...base, hasConversation: false }).canInject).toBe(false);
		expect(composerSendState({ ...base, text: '   ' }).canInject).toBe(false);
		expect(composerSendState({ ...base, attachmentCount: 1 }).canInject).toBe(false);
		expect(composerSendState({ ...base, text: '/compact' })).toMatchObject({
			isSlashLine: true,
			canInject: false,
			slashReady: true,
		});
	});
});

describe('Composer UI: mid-run steering and Stop button', () => {
	let mounted: MountedComponent<object> | null = null;
	let target: HTMLElement | null = null;

	beforeEach(() => {
		setLanguage('en');
		ipc.invoke.mockReset();
		ipc.invoke.mockImplementation((cmd: string) => {
			if (cmd === 'slash_commands') return Promise.resolve([]);
			return Promise.resolve(undefined);
		});
	});

	afterEach(() => {
		mounted?.unmount();
		mounted = null;
		target?.remove();
		target = null;
	});

	it('keeps Stop clickable beside the steering Send button and injects on click and Enter', async () => {
		const { conv } = startedConversation();
		setupComposerApp(conv);
		conv.setDraft({ text: '  Switch to Rust tests  ' });

		const rendered = mountComposer(conv);
		mounted = rendered.mounted;
		target = rendered.target;

		const steerBtn = target.querySelector<HTMLButtonElement>(
			`button[aria-label="${t('composer.sendSteeringMessage')}"]`,
		);
		const stopBtn = target.querySelector<HTMLButtonElement>(
			`button[aria-label="${t('composer.stopGenerating')}"]`,
		);
		expect(steerBtn).not.toBeNull();
		expect(stopBtn).not.toBeNull();
		expect(steerBtn?.disabled).toBe(false);
		expect(stopBtn?.disabled).toBe(false);

		flushReact(() => {
			steerBtn?.click();
		});
		await tickReact();

		expect(ipc.invoke).toHaveBeenCalledWith('session_command', {
			sessionId: SESSION_ID,
			command: { type: 'inject', text: 'Switch to Rust tests' },
			display: null,
		});
		expect(conv.draft.text).toBe('');

		// With empty text, steering button is disabled while Stop remains clickable.
		const steerBtnAfter = target.querySelector<HTMLButtonElement>(
			`button[aria-label="${t('composer.sendSteeringMessage')}"]`,
		);
		expect(steerBtnAfter?.disabled).toBe(true);

		// Pressing Enter with new text injects; Shift+Enter does not inject.
		flushReact(() => {
			conv.setDraft({ text: 'Steer via Enter' });
		});
		const textarea = target.querySelector('[role="combobox"]');
		expect(textarea).not.toBeNull();

		flushReact(() => {
			textarea?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', shiftKey: true, bubbles: true }));
		});
		await tickReact();
		expect(ipc.invoke).not.toHaveBeenCalledWith(
			'session_command',
			expect.objectContaining({ command: { type: 'inject', text: 'Steer via Enter' } }),
		);

		flushReact(() => {
			textarea?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
		});
		await tickReact();
		expect(ipc.invoke).toHaveBeenCalledWith('session_command', {
			sessionId: SESSION_ID,
			command: { type: 'inject', text: 'Steer via Enter' },
			display: null,
		});
		expect(conv.draft.text).toBe('');

		// Clicking Stop still sends cancel.
		flushReact(() => {
			stopBtn?.click();
		});
		await tickReact();
		expect(ipc.invoke).toHaveBeenCalledWith('session_command', {
			sessionId: SESSION_ID,
			command: { type: 'cancel' },
			display: null,
		});
	});

	it('disables steering when attachments are present and displays inject rejections', () => {
		const { conv, feed } = startedConversation();
		setupComposerApp(conv);
		conv.setDraft({
			text: 'With attachment',
			attachments: [{ id: 'a1', kind: 'file', path: '/work/demo/a.txt', name: 'a.txt' }],
		});

		const rendered = mountComposer(conv);
		mounted = rendered.mounted;
		target = rendered.target;

		const steerBtn = target.querySelector<HTMLButtonElement>(
			`button[aria-label="${t('composer.sendSteeringMessage')}"]`,
		);
		expect(steerBtn?.disabled).toBe(true);

		flushReact(() => {
			conv.apply(feed.next({ type: 'command_rejected', command: 'inject', reason: 'queue is full' }, { runId: null }));
		});
		const banner = target.querySelector('[data-slot="chat-error-banner"]');
		expect(banner?.textContent).toContain(t('composer.steeringRefused'));
		expect(banner?.textContent).toContain('queue is full');
	});

	it('does not render an Edit button on a live steered UserMessage after the run finishes', () => {
		const { conv, feed } = startedConversation();
		conv.apply(feed.next({ type: 'message_injected', id: 'inj-4', text: 'Steer now' }));
		conv.apply(feed.next({ type: 'run_finished', outcome: 'succeeded', text: 'Ok', turns: 2 }));

		const initial = conv.items.find((i): i is UserItem => i.kind === 'user' && !i.steered)!;
		const steered = conv.items.find((i): i is UserItem => i.kind === 'user' && !!i.steered)!;

		const container = document.createElement('div');
		document.body.appendChild(container);
		target = container;
		const Both = () =>
			createElement(
				'div',
				null,
				createElement(UserMessage, { item: initial, conversation: conv }),
				createElement(UserMessage, { item: steered, conversation: conv }),
			);
		mounted = mountReact(Both, { target: container });

		const editButtons = container.querySelectorAll(`button[aria-label="${t('conversation.editTheMessage')}"]`);
		expect(editButtons).toHaveLength(1);
	});

	it('keeps streaming turn-1 deltas in the previous assistant message while a message is queued, then splits cleanly on message_injected', () => {
		const { conv, feed } = startedConversation();

		conv.apply(feed.next({ type: 'text_delta', text: 'First half ' }));
		conv.apply(feed.next({ type: 'message_queued', id: 'q-1', text: 'yo' }));

		// Queued message is tracked separately; streaming assistant stays open.
		expect(conv.queuedMessages).toHaveLength(1);
		expect(conv.queuedMessages[0]).toMatchObject({ id: 'q-1', text: 'yo' });
		expect(conv.items.map((i) => i.kind)).toEqual(['user', 'assistant']);
		expect((conv.items[1] as AssistantItem).streaming).toBe(true);

		// Remaining deltas of turn 1 stay in the first assistant message.
		conv.apply(feed.next({ type: 'text_delta', text: 'and second half.' }));
		expect(conv.items.map((i) => i.kind)).toEqual(['user', 'assistant']);
		expect((conv.items[1] as AssistantItem).text).toBe('First half and second half.');

		// At the turn boundary, message_injected closes turn 1, clears the queue, and appends the steered user bubble.
		conv.apply(feed.next({ type: 'message_injected', id: 'q-1', text: 'yo' }));
		expect(conv.queuedMessages).toHaveLength(0);
		expect(conv.items.map((i) => i.kind)).toEqual(['user', 'assistant', 'user']);
		expect((conv.items[1] as AssistantItem).streaming).toBe(false);
		expect((conv.items[1] as AssistantItem).text).toBe('First half and second half.');
		expect((conv.items[2] as UserItem).text).toBe('yo');

		// Turn 2 streams into a brand new assistant message below the steered bubble.
		conv.apply(feed.next({ type: 'text_delta', text: 'New reply!' }));
		expect(conv.items.map((i) => i.kind)).toEqual(['user', 'assistant', 'user', 'assistant']);
		expect((conv.items[3] as AssistantItem).text).toBe('New reply!');
	});

	it('renders the QueuedMessages panel above the composer and supports remove, edit, and send-now', async () => {
		const { conv, feed } = startedConversation();
		setupComposerApp(conv);

		const rendered = mountComposer(conv);
		mounted = rendered.mounted;
		target = rendered.target;

		flushReact(() => {
			conv.apply(feed.next({ type: 'message_queued', id: 'q-1', text: 'yo' }));
			conv.apply(feed.next({ type: 'message_queued', id: 'q-2', text: 'second' }));
		});

		expect(target.textContent).toContain(t('composer.queuedMessages'));
		expect(target.textContent).toContain('yo');
		expect(target.textContent).toContain('second');

		// Remove the second queued message.
		const removeButtons = target.querySelectorAll<HTMLButtonElement>(
			`button[aria-label="${t('composer.queuedRemove')}"]`,
		);
		expect(removeButtons).toHaveLength(2);
		await act(async () => {
			removeButtons[1].click();
			await new Promise((r) => setTimeout(r, 0));
		});
		flushReact(() => {
			conv.apply(feed.next({ type: 'message_dequeued', id: 'q-2' }));
		});
		expect(ipc.invoke).toHaveBeenCalledWith('session_command', {
			sessionId: SESSION_ID,
			command: { type: 'dequeue', id: 'q-2' },
			display: null,
		});
		expect(conv.queuedMessages.map((m) => m.id)).toEqual(['q-1']);

		// Edit the remaining queued message: dequeues and puts text into draft.
		ipc.invoke.mockClear();
		const editBtn = target.querySelector<HTMLButtonElement>(
			`button[aria-label="${t('composer.queuedEdit')}"]`,
		);
		expect(editBtn?.disabled).toBe(false);
		await act(async () => {
			editBtn?.click();
			await new Promise((r) => setTimeout(r, 0));
		});
		expect(ipc.invoke).toHaveBeenCalledWith('session_command', {
			sessionId: SESSION_ID,
			command: { type: 'dequeue', id: 'q-1' },
			display: null,
		});
		expect(conv.draft.text).toBe('yo');
	});
});

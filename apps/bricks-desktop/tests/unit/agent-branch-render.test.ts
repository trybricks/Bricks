// @vitest-environment happy-dom
// The branch of a sub-agent mounted (AgentBranch.tsx): mission, tool call,
// answer, direct composer (`send_to_agent`), Stop button (`stop_agent`) while
// running, and disabled composer when killed.
import { act } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { flushReact, mountReact, type MountedComponent } from './react-test-utils';
import AgentBranch from '../../src/lib/features/agents/AgentBranch';
import AgentLine from '../../src/lib/features/conversation/timeline/AgentLine';
import AssistantMessage from '../../src/lib/features/conversation/timeline/AssistantMessage';
import TimelineEntry from '../../src/lib/features/conversation/timeline/TimelineEntry';
import UserMessage from '../../src/lib/features/conversation/timeline/UserMessage';
import { app as store } from '../../src/lib/state/app';
import { ui } from '../../src/lib/state/ui';
import { Conversation, type AgentItem, type AssistantItem, type UserItem } from '../../src/lib/state/conversation';
import { EnvelopeFeed, PROJECT_ID, T0, openedSession } from './fixtures';

const ipc = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => {
	class Channel {
		onmessage: ((event: unknown) => void) | null = null;
	}
	return { Channel, invoke: (cmd: string, args?: unknown) => ipc.invoke(cmd, args) };
});
vi.mock('@tauri-apps/api/dialog', () => ({ open: vi.fn() }));
vi.mock('@tauri-apps/api/opener', () => ({ openUrl: vi.fn() }));

const AGENT = 'ag-1';
const RUN = 'run-1';

function spawnedEnv(feed: EnvelopeFeed, overrides: { name?: string; profile?: string; task?: string } = {}) {
	return feed.next({
		type: 'agent_spawned',
		name: overrides.name ?? AGENT,
		profile: overrides.profile ?? 'explore',
		model: 'test/a',
		effort: 'low',
		workspace: '/work',
		task: overrides.task ?? 'Chercher les occurrences',
	});
}

function finishedParent(): { conv: Conversation } {
	const conv = new Conversation(openedSession(), PROJECT_ID);
	const feed = new EnvelopeFeed({ runId: RUN });
	conv.apply(feed.next({ type: 'run_started', prompt: 'Cherche', attachments: [], model: 'm' }, { at: T0 }));
	conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-A', name: 'Agent', input: {} }));
	conv.apply(spawnedEnv(feed));
	conv.apply(
		feed.next({
			type: 'agent_delta',
			name: AGENT,
			delta: { kind: 'tool_started', tool_call_id: 'tc-1', name: 'Read', input: { file_path: 'a.ts' } },
		}),
	);
	conv.apply(
		feed.next({
			type: 'agent_delta',
			name: AGENT,
			delta: {
				kind: 'tool_finished',
				tool_call_id: 'tc-1',
				name: 'Read',
				is_error: false,
				duration_ms: 30,
				executed: true,
				status: 'success',
				output: 'const a = 1;',
				output_truncated: false,
			},
		}),
	);
	conv.apply(
		feed.next({
			type: 'agent_delta',
			name: AGENT,
			delta: { kind: 'text', text: 'La constante vaut un.' },
		}),
	);
	conv.apply(
		feed.next({
			type: 'agent_state',
			name: AGENT,
			state: 'idle',
			last_outcome: 'completed',
			has_unapplied_changes: false,
		}),
	);
	return { conv };
}

let target: HTMLDivElement;
let app: MountedComponent<object> | null = null;

beforeEach(() => {
	vi.stubGlobal(
		'ResizeObserver',
		class {
			observe() {}
			unobserve() {}
			disconnect() {}
		},
	);
	ipc.invoke.mockReset();
	ipc.invoke.mockResolvedValue(undefined);
	target = document.createElement('div');
	document.body.appendChild(target);
});

afterEach(() => {
	app?.unmount();
	app = null;
	target.remove();
	store.conversations = new Map();
	store.currentSessionId = null;
	vi.unstubAllGlobals();
});

function text(): string {
	return (target.textContent ?? '').replace(/\s+/g, ' ').trim();
}

describe('AgentBranch: interactive composer and Stop button', () => {
	it('shows its mission, tool call, answer, and an enabled composer when idle', () => {
		const { conv } = finishedParent();
		const agent = conv.agents.get(AGENT)!;
		app = mountReact(AgentBranch, { target, props: { conversation: conv, agent } }) as MountedComponent<object>;

		const shown = text();
		expect(shown).toContain('Chercher les occurrences');
		expect(shown).toContain('La constante vaut un.');
		const textarea = target.querySelector('textarea');
		expect(textarea).not.toBeNull();
		expect(textarea!.disabled).toBe(false);
		expect(target.querySelector('form')).not.toBeNull();
		// The stop square is there only while it works.
		expect(target.querySelector('[aria-label="Arrêter"]')).toBeNull();
	});

	it('disables the composer cleanly when killed', () => {
		const { conv } = finishedParent();
		conv.apply({
			type: 'agent_state',
			name: AGENT,
			state: 'killed',
			has_unapplied_changes: false,
			schema: 13,
			session_id: conv.sessionId,
			run_id: RUN,
			seq: conv.lastSeq + 1,
			at: T0 + 5_000,
		});
		app = mountReact(AgentBranch, {
			target,
			props: { conversation: conv, agent: conv.agents.get(AGENT)! },
		}) as MountedComponent<object>;

		const textarea = target.querySelector('textarea');
		expect(textarea).not.toBeNull();
		expect(textarea!.disabled).toBe(true);
		expect(textarea!.placeholder).toContain('tué');
	});

	/** A sub-agent at work, in the open conversation. */
	function mountRunning(): { conv: Conversation; feed: EnvelopeFeed } {
		const conv = new Conversation(openedSession(), PROJECT_ID);
		const feed = new EnvelopeFeed({ runId: RUN });
		conv.apply(feed.next({ type: 'run_started', prompt: 'Cherche', attachments: [], model: 'm' }, { at: T0 }));
		conv.apply(spawnedEnv(feed));
		store.conversations = new Map([[conv.sessionId, conv]]);
		store.currentSessionId = conv.sessionId;
		app = mountReact(AgentBranch, {
			target,
			props: { conversation: conv, agent: conv.agents.get(AGENT)! },
		}) as MountedComponent<object>;
		return { conv, feed };
	}

	function write(value: string) {
		const textarea = target.querySelector('textarea')!;
		flushReact(() => {
			Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(textarea, value);
			textarea.dispatchEvent(new Event('input', { bubbles: true }));
		});
	}

	it('shows the stop square in the composer while it works, without a state or a second button', async () => {
		const { conv } = mountRunning();
		expect(target.querySelector('section')!.textContent).toBe('');
		const stop = target.querySelectorAll<HTMLButtonElement>('form [aria-label="Arrêter"]');
		expect(stop).toHaveLength(1);
		await act(async () => {
			stop[0].click();
		});
		expect(ipc.invoke).toHaveBeenCalledWith('session_command', {
			sessionId: conv.sessionId,
			command: { type: 'stop_agent', name: AGENT },
			display: null,
		});
	});

	it('keeps the text and says why when the message is refused, and clears it once taken', async () => {
		const { conv, feed } = mountRunning();
		const textarea = target.querySelector('textarea')!;
		const send = () =>
			act(async () => {
				target.querySelector<HTMLButtonElement>('form [type="submit"]')!.click();
			});
		const answer = (ok: boolean, reply: string) =>
			flushReact(() => {
				conv.apply(feed.next({ type: 'agent_control_result', action: 'send_to_agent', ok, text: reply }));
			});

		write('Continue');
		await send();
		answer(false, 'its profile is gone');
		expect(target.querySelector('[role="alert"]')?.textContent).toBe('its profile is gone');
		expect(textarea.value).toBe('Continue');

		await send();
		answer(true, 'sent');
		expect(target.querySelector('[role="alert"]')).toBeNull();
		expect(textarea.value).toBe('');
	});

	const working = () => /Réfléchit/.test(text());
	const state = (feed: EnvelopeFeed, value: 'running' | 'idle', last_outcome: 'completed' | null) =>
		feed.next({ type: 'agent_state', name: AGENT, state: value, last_outcome, has_unapplied_changes: false });
	const says = (feed: EnvelopeFeed, value: string) =>
		feed.next({ type: 'agent_delta', name: AGENT, delta: { kind: 'text', text: value } });
	const direct = (feed: EnvelopeFeed, value: string) =>
		feed.next({ type: 'agent_message', sender: 'user', recipients: [AGENT], text: value, report: false });

	it.each(['message first', 'state first', 'woken by main'])(
		'works only while a turn goes on, the next ones included (%s)',
		(order) => {
			const { conv, feed } = mountRunning();
			const apply = (...events: Parameters<Conversation['apply']>[0][]) =>
				flushReact(() => events.forEach((event) => conv.apply(event)));
			expect(working()).toBe(true);
			apply(says(feed, 'Premier résultat.'), state(feed, 'idle', 'completed'));
			expect(working()).toBe(false);

			if (order === 'message first') apply(direct(feed, 'Continue'), state(feed, 'running', null));
			else if (order === 'state first') apply(state(feed, 'running', null), direct(feed, 'Continue'));
			else apply(state(feed, 'running', null));
			expect(working()).toBe(true);
			apply(says(feed, 'Second résultat.'), state(feed, 'idle', 'completed'));
			expect(working()).toBe(false);

			const shown = [...target.querySelectorAll('[data-block-key]')].map((b) => b.textContent).join(' ');
			expect(target.querySelector('[aria-label="Forker"]')).toBeNull();
			expect(shown.match(/Premier résultat\./g)).toHaveLength(1);
			expect(shown.match(/Second résultat\./g)).toHaveLength(1);
			expect(shown.match(/Continue/g) ?? []).toHaveLength(order === 'woken by main' ? 0 : 1);
			expect(target.querySelector('[aria-label="Arrêter"]')).toBeNull();
		},
	);

	it('says what main wrote to it, folded, before the answer', () => {
		const { conv, feed } = mountRunning();
		flushReact(() => {
			conv.apply(says(feed, 'Tout est en ordre.'));
			conv.apply(state(feed, 'idle', 'completed'));
			conv.apply(state(feed, 'running', null));
			conv.apply(feed.next({ type: 'agent_delta', name: AGENT, delta: { kind: 'message', sender: 'main', text: 'Regarde les tests' } }));
			conv.apply(says(feed, 'Les tests passent.'));
			conv.apply(state(feed, 'idle', 'completed'));
		});
		const shown = [...target.querySelectorAll('[data-block-key]')].map((b) => b.textContent);
		const line = shown.findIndex((b) => b === 'Message de main');
		expect(line).toBeGreaterThan(shown.findIndex((b) => b?.includes('Tout est en ordre.')));
		expect(line).toBeLessThan(shown.findIndex((b) => b?.includes('Les tests passent.')));
		// It stays on this page.
		expect(conv.items.some((i) => i.kind === 'agent_message')).toBe(false);
	});

	it('shows a message sent during a turn without starting another one', () => {
		const { conv, feed } = mountRunning();
		flushReact(() => {
			conv.apply(says(feed, 'Je lis.'));
			conv.apply(direct(feed, 'Regarde aussi les tests'));
			conv.apply(says(feed, 'Entendu.'));
			conv.apply(state(feed, 'idle', 'completed'));
		});
		expect(text()).toContain('Regarde aussi les tests');
		expect(text()).toContain('Entendu.');
		expect(working()).toBe(false);
		expect(conv.agents.get(AGENT)!.execution).toBe(1);
	});

	it('offers no revision on the mission, but still offers a copy', () => {
		const { conv } = finishedParent();
		app = mountReact(AgentBranch, { target, props: { conversation: conv, agent: conv.agents.get(AGENT)! } }) as MountedComponent<object>;

		expect(target.querySelector('[aria-label="Modifier le message"]')).toBeNull();
		expect(target.querySelector('[aria-label="Copier le message"]')).not.toBeNull();
	});
});

describe('AgentLine: one quiet line Started <name>', () => {
	it('displays Started <name> without icon row or stats, and opens the branch on click', () => {
		const conv = new Conversation(openedSession(), PROJECT_ID);
		const feed = new EnvelopeFeed({ runId: RUN });
		conv.apply(feed.next({ type: 'run_started', prompt: 'Cherche', attachments: [], model: 'm' }, { at: T0 }));
		conv.apply(spawnedEnv(feed, { name: AGENT, profile: 'general' }));

		const item = conv.items.find((i): i is AgentItem => i.kind === 'agent' && i.agentId === AGENT)!;
		app = mountReact(AgentLine, { target, props: { item, conversation: conv } }) as MountedComponent<object>;

		expect(text()).toBe(`Démarré ${AGENT}`);
		expect(target.querySelectorAll('svg')).toHaveLength(0);

		const button = target.querySelector('button');
		expect(button).not.toBeNull();
		const openSpy = vi.spyOn(ui, 'openAgent');
		button!.click();
		expect(openSpy).toHaveBeenCalledWith(AGENT);
		openSpy.mockRestore();
	});

	it('TimelineEntry renders standalone AgentLine cleanly', () => {
		const { conv } = finishedParent();
		const item = conv.items.find((i): i is AgentItem => i.kind === 'agent' && i.agentId === AGENT)!;
		app = mountReact(TimelineEntry, { target, props: { item, conversation: conv } }) as MountedComponent<object>;
		expect(text()).toContain(`Démarré ${AGENT}`);
	});
});

describe('UserMessage: a read-only conversation offers no revision', () => {
	const item: UserItem = { kind: 'user', id: 'u-1', text: 'Bonjour', attachments: [] };

	function mountWith(readOnly: boolean) {
		const conv = new Conversation(openedSession(), PROJECT_ID);
		conv.readOnly = readOnly;
		app = mountReact(UserMessage, { target, props: { item, conversation: conv } }) as MountedComponent<object>;
	}

	it('a conversation offers « Modifier le message » on its messages', () => {
		mountWith(false);
		expect(target.querySelector('[aria-label="Modifier le message"]')).not.toBeNull();
	});

	it('a branch does not offer it, and keeps the copy', () => {
		mountWith(true);
		expect(target.querySelector('[aria-label="Modifier le message"]')).toBeNull();
		expect(target.querySelector('[aria-label="Copier le message"]')).not.toBeNull();
	});
});

describe('AgentBranch: live thinking, text deltas, and stream retry', () => {
	function runningParent() {
		const conv = new Conversation(openedSession(), PROJECT_ID);
		const feed = new EnvelopeFeed({ runId: RUN });
		conv.apply(feed.next({ type: 'run_started', prompt: 'Cherche', attachments: [], model: 'm' }, { at: T0 }));
		conv.apply(spawnedEnv(feed));
		conv.apply(feed.next({ type: 'agent_state', name: AGENT, state: 'running', has_unapplied_changes: false }));
		return { conv, feed };
	}

	it('keeps thinking collapsed by default in sub-agent branches even during thinkingNow, and streams live once opened', async () => {
		const { conv, feed } = runningParent();
		conv.apply(feed.next({ type: 'agent_delta', name: AGENT, delta: { kind: 'thinking', text: 'First thought ' } }));
		app = mountReact(AgentBranch, {
			target,
			props: { conversation: conv, agent: conv.agents.get(AGENT)! },
		}) as MountedComponent<object>;

		// Inside the steps of the turn, which are shown while it works.
		const thinkingNode = target.querySelector<HTMLElement>('[data-slot="trace-collapsible"] [data-slot="trace-collapsible"]');
		expect(thinkingNode).not.toBeNull();
		expect(thinkingNode!.getAttribute('data-state')).toBe('closed');
		expect(text()).not.toContain('First thought');

		const trigger = thinkingNode!.querySelector<HTMLButtonElement>('[data-slot="trace-collapsible-trigger"]');
		expect(trigger).not.toBeNull();
		flushReact(() => trigger!.click());
		expect(thinkingNode!.getAttribute('data-state')).toBe('open');
		expect(text()).toContain('First thought');

		flushReact(() => {
			conv.apply(feed.next({ type: 'agent_delta', name: AGENT, delta: { kind: 'thinking', text: 'second part' } }));
		});
		await act(async () => {
			await new Promise((r) => setTimeout(r, 40));
		});
		expect(text()).toContain('First thought second part');

		flushReact(() => {
			conv.apply(feed.next({ type: 'agent_delta', name: AGENT, delta: { kind: 'text', text: 'Streamed answer' } }));
		});
		await act(async () => {
			await new Promise((r) => setTimeout(r, 100));
		});
		expect(text()).toContain('Streamed answer');

		flushReact(() => {
			conv.apply(
				feed.next({
					type: 'agent_delta',
					name: AGENT,
					delta: { kind: 'stream_retry', attempt: 1, max: 5, reason: 'network', delay_ms: 250 },
				}),
			);
		});
		expect(text()).not.toContain('First thought second part');
		expect(text()).not.toContain('Streamed answer');
		expect(text()).toContain('1/5');

		flushReact(() => {
			conv.apply(feed.next({ type: 'agent_delta', name: AGENT, delta: { kind: 'text', text: 'Recovered answer' } }));
		});
		await act(async () => {
			await new Promise((r) => setTimeout(r, 100));
		});
		expect(text()).toContain('Recovered answer');
	});

	it('still auto-expands thinking by default in the main conversation while thinkingNow is true', () => {
		const conv = new Conversation(openedSession(), PROJECT_ID);
		const item: AssistantItem = {
			kind: 'assistant',
			id: 'a-main',
			text: '',
			thinking: 'Main thread reasoning',
			streaming: true,
		};
		app = mountReact(AssistantMessage, { target, props: { item, conversation: conv } }) as MountedComponent<object>;
		const thinkingNode = target.querySelector<HTMLElement>('[data-slot="trace-collapsible"]');
		expect(thinkingNode).not.toBeNull();
		expect(thinkingNode!.getAttribute('data-state')).toBe('open');
	});
});

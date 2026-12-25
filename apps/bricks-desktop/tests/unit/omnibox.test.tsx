// @vitest-environment happy-dom
import { act, createElement } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { flushReact, mountReact, tickReact, type MountedComponent } from './react-test-utils';
import Omnibox from '../../src/lib/features/omnibox/Omnibox';
import { setLanguage, t } from '../../src/lib/i18n/i18n';
import type { Project, SessionItem } from '../../src/lib/ipc/client';
import { DEFAULT_PREFERENCES, app } from '../../src/lib/state/app';
import { Conversation, type AgentInfo } from '../../src/lib/state/conversation';
import { router } from '../../src/lib/state/router';
import { ui } from '../../src/lib/state/ui';
import { PROJECT_ID, T0, openedSession } from './fixtures';

const ipc = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => {
	class Channel {
		onmessage: ((event: unknown) => void) | null = null;
	}
	return { Channel, invoke: (cmd: string, args?: unknown) => ipc.invoke(cmd, args) };
});
vi.mock('@tauri-apps/api/dialog', () => ({ open: vi.fn() }));

const PROJECT: Project = {
	id: PROJECT_ID,
	name: 'Alpha Repo',
	folders: ['/work/alpha'],
	added_at: T0,
	last_opened_at: T0,
	missing: false,
	chats: false,
};

const CHATS_PROJECT: Project = {
	id: 'proj-chats',
	name: 'Chats',
	folders: [],
	added_at: T0,
	last_opened_at: T0,
	missing: false,
	chats: true,
};

function session(id: string, title: string, projectId: string, updated = T0): SessionItem {
	return {
		id,
		project_id: projectId,
		title,
		created_at: T0,
		updated_at: updated,
		message_count: 2,
		model: 'anthropic/claude-test',
		reasoning: null,
		working_dir: projectId === PROJECT_ID ? '/work/alpha' : null,
		open: false,
		running: false,
		parent_id: null,
		side_question: false,
	};
}

let target: HTMLDivElement;
let component: MountedComponent<object> | null = null;
const originalResizeObserver = globalThis.ResizeObserver;
const originalScrollIntoView = Element.prototype.scrollIntoView;

beforeEach(() => {
	setLanguage('fr');
	if (!globalThis.ResizeObserver) {
		globalThis.ResizeObserver = class {
			observe() {}
			unobserve() {}
			disconnect() {}
		} as unknown as typeof ResizeObserver;
	}
	Element.prototype.scrollIntoView = vi.fn();
	ipc.invoke.mockReset().mockResolvedValue(undefined);

	app.projects = [PROJECT, CHATS_PROJECT];
	app.currentProjectId = PROJECT_ID;
	app.conversations.clear();
	app.sessionsByProject.clear();
	app.sessionsByProject.set(PROJECT_ID, [
		session('sess-alpha-1111', 'Refactor auth flow', PROJECT_ID, T0 + 200),
		session('sess-beta-2222', 'Database schema migration', PROJECT_ID, T0 + 100),
	]);
	app.sessionsByProject.set(CHATS_PROJECT.id, [
		session('sess-chat-3333', 'Quick weekend recipe', CHATS_PROJECT.id, T0 + 50),
	]);
	app.prefs = { ...DEFAULT_PREFERENCES, last_project_id: PROJECT_ID, last_session_id: 'sess-alpha-1111' };
	app.currentSessionId = null;
	ui.closeAgent();
	router.reset();

	target = document.createElement('div');
	document.body.appendChild(target);
});

afterEach(() => {
	component?.unmount();
	component = null;
	target.remove();
	document.body.innerHTML = '';
	globalThis.ResizeObserver = originalResizeObserver;
	Element.prototype.scrollIntoView = originalScrollIntoView;
	vi.restoreAllMocks();
});

function mountOmnibox() {
	component = mountReact(() => createElement(Omnibox), { target });
}

function triggerButton() {
	return target.querySelector<HTMLButtonElement>(`button[aria-label="${t('omnibox.ariaLabel')}"]`)!;
}

describe('Omnibox', () => {
	it('displays the destination label for home, sessions, settings, and session routes', async () => {
		mountOmnibox();
		expect(triggerButton().textContent).toBe(t('router.home'));

		flushReact(() => router.openSessions());
		expect(triggerButton().textContent).toBe(t('router.sessions'));

		flushReact(() => router.openSettings());
		expect(triggerButton().textContent).toBe(t('router.settings'));

		await act(async () => {
			await router.openNewSession(PROJECT_ID);
		});
		expect(triggerButton().textContent).toContain('Alpha Repo');
		expect(triggerButton().textContent).toContain(t('router.newSession'));

		const base = openedSession();
		const conv = new Conversation(
			{
				...base,
				session: { ...base.session, id: 'sess-alpha-1111', title: 'Refactor auth flow' },
				snapshot: { ...base.snapshot, session_id: 'sess-alpha-1111', title: 'Refactor auth flow' },
			},
			PROJECT_ID,
		);
		app.conversations.set(conv.sessionId, conv);
		await act(async () => {
			await router.openSession('sess-alpha-1111');
		});
		expect(triggerButton().textContent).toContain('Alpha Repo');
		expect(triggerButton().textContent).toContain('Refactor auth flow');
	});

	it('wires the Home button to router.openHome() and the + button to router.openNewSession()', () => {
		const homeSpy = vi.spyOn(router, 'openHome').mockImplementation(() => {});
		const newSessionSpy = vi.spyOn(router, 'openNewSession').mockResolvedValue(undefined);
		mountOmnibox();

		const homeBtn = target.querySelector<HTMLButtonElement>(`button[aria-label="${t('router.home')}"]`);
		const plusBtn = target.querySelector<HTMLButtonElement>(`button[aria-label="${t('router.newSession')}"]`);
		expect(homeBtn).not.toBeNull();
		expect(plusBtn).not.toBeNull();

		flushReact(() => homeBtn!.click());
		expect(homeSpy).toHaveBeenCalledTimes(1);

		flushReact(() => plusBtn!.click());
		expect(newSessionSpy).toHaveBeenCalledTimes(1);
	});

	it('opens the cmdk popup on trigger click and closes on Escape', async () => {
		mountOmnibox();
		expect(triggerButton().getAttribute('aria-expanded')).toBe('false');
		expect(document.body.querySelector('input[cmdk-input]')).toBeNull();

		flushReact(() => triggerButton().click());
		await tickReact();

		const input = document.body.querySelector<HTMLInputElement>('input[cmdk-input]');
		expect(triggerButton().getAttribute('aria-expanded')).toBe('true');
		expect(input).not.toBeNull();

		flushReact(() => {
			input!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
		});
		await tickReact();

		expect(triggerButton().getAttribute('aria-expanded')).toBe('false');
		expect(document.body.querySelector('input[cmdk-input]')).toBeNull();
	});

	it('opens on Cmd+L and Ctrl+L and filters sessions by title, project, ID, and action', async () => {
		mountOmnibox();

		flushReact(() => {
			window.dispatchEvent(new KeyboardEvent('keydown', { key: 'l', metaKey: true, bubbles: true }));
		});
		await tickReact();
		let input = document.body.querySelector<HTMLInputElement>('input[cmdk-input]');
		expect(input).not.toBeNull();

		// Close, then reopen via Ctrl+L.
		flushReact(() => {
			input!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
		});
		await tickReact();
		await tickReact();
		expect(document.body.querySelector('input[cmdk-input]')).toBeNull();
		// Closing gives the focus back to its button a frame or two later: reopened before, it would close again.
		await act(() => new Promise<void>((r) => setTimeout(r, 60)));

		flushReact(() => {
			window.dispatchEvent(new KeyboardEvent('keydown', { key: 'l', ctrlKey: true, bubbles: true }));
		});
		await tickReact();
		await tickReact();
		input = document.body.querySelector<HTMLInputElement>('input[cmdk-input]')!;
		expect(input).not.toBeNull();

		const itemTexts = () =>
			Array.from(document.body.querySelectorAll('[cmdk-item]')).map((el) => el.textContent ?? '');

		const setFilter = async (value: string) => {
			flushReact(() => {
				const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
				setter.call(input, value);
				input.dispatchEvent(new Event('input', { bubbles: true }));
			});
			await tickReact();
		};

		// Filter by session title
		await setFilter('Database');
		expect(itemTexts().some((txt) => txt.includes('Database schema migration'))).toBe(true);
		expect(itemTexts().some((txt) => txt.includes('Refactor auth flow'))).toBe(false);

		// Filter by project name
		await setFilter('Alpha Repo');
		expect(itemTexts().some((txt) => txt.includes('Refactor auth flow'))).toBe(true);
		expect(itemTexts().some((txt) => txt.includes('Quick weekend recipe'))).toBe(false);

		// Filter by session ID
		await setFilter('sess-chat-3333');
		expect(itemTexts().some((txt) => txt.includes('Quick weekend recipe'))).toBe(true);
		expect(itemTexts().some((txt) => txt.includes('Database schema migration'))).toBe(false);

		// Filter by action
		await setFilter('paramètres');
		expect(itemTexts().some((txt) => txt.includes(t('omnibox.openSettings')))).toBe(true);
		expect(itemTexts().some((txt) => txt.includes('Database schema migration'))).toBe(false);
	});

	it('renders non-nested sub-agent breadcrumbs, closes the branch on conversation click, and lists sub-agents in Cmd+L', async () => {
		const base = openedSession();
		const conv = new Conversation(
			{
				...base,
				session: { ...base.session, id: 'sess-alpha-1111', title: 'Refactor auth flow' },
				snapshot: { ...base.snapshot, session_id: 'sess-alpha-1111', title: 'Refactor auth flow' },
			},
			PROJECT_ID,
		);
		const runningAgent: AgentInfo = {
			id: 'agent-explorer-1',
			spawn: {
				agent_id: 'agent-explorer-1',
				root_run_id: 'run-1',
				profile: 'explore',
				profile_source: 'builtin',
				profile_revision: '1',
				task: 'Inspect auth middleware',
				workspace: '/work/alpha',
				isolation: 'shared',
				model: { requested: 'anthropic/claude-test', applied: 'anthropic/claude-test' },
				reasoning: { requested: 'auto', applied: 'auto' },
				created_at: new Date(T0).toISOString(),
				background: false,
			},
			state: 'running',
			hasUnappliedChanges: false,
			spawnedAt: T0,
			tools: [],
			execution: 1,
			log: [],
		};
		const doneAgent: AgentInfo = {
			id: 'agent-worker-2',
			hasUnappliedChanges: false,
			spawn: {
				agent_id: 'agent-worker-2',
				root_run_id: 'run-1',
				profile: 'worker',
				profile_source: 'builtin',
				profile_revision: '1',
				task: 'Add unit tests',
				workspace: '/work/alpha',
				isolation: 'shared',
				model: { requested: 'anthropic/claude-test', applied: 'anthropic/claude-test' },
				reasoning: { requested: 'auto', applied: 'auto' },
				created_at: new Date(T0).toISOString(),
				background: false,
			},
			state: 'idle',
			spawnedAt: T0,
			tools: [],
			execution: 1,
			log: [],
		};
		conv.agents.set(runningAgent.id, runningAgent);
		conv.agents.set(doneAgent.id, doneAgent);
		app.conversations.set(conv.sessionId, conv);
		await act(async () => {
			await router.openSession('sess-alpha-1111');
		});
		flushReact(() => ui.openAgent(runningAgent.id));

		mountOmnibox();

		// Project / Conversation / Sub-agent segments with no nested buttons.
		expect(target.textContent).toContain('Alpha Repo');
		expect(target.textContent).toContain('Refactor auth flow');
		expect(target.textContent).toContain('agent-explorer-1');
		expect(target.querySelector('button button')).toBeNull();

		// Open Cmd+L and verify popover width ceiling and sub-agents group.
		flushReact(() => triggerButton().click());
		await tickReact();

		const popover = document.body.querySelector<HTMLElement>('[data-slot="popover-content"]');
		expect(popover?.className).toContain('max-w-[min(92vw,720px)]');

		const items = Array.from(document.body.querySelectorAll<HTMLElement>('[cmdk-item]'));
		expect(items.some((el) => el.textContent?.includes('agent-explorer-1'))).toBe(true);
		const workerItem = items.find((el) => el.textContent?.includes('agent-worker-2'));
		expect(workerItem).toBeDefined();
		// Only the one at work is marked.
		const explorerItem = items.find((el) => el.textContent?.includes('agent-explorer-1'));
		expect(explorerItem!.querySelector('[data-status="running"]')).not.toBeNull();
		expect(workerItem!.querySelector('[data-status="running"]')).toBeNull();

		// Clicking the conversation breadcrumb segment closes the sub-agent branch.
		const closeSpy = vi.spyOn(ui, 'closeAgent');
		const convBreadcrumbBtn = Array.from(target.querySelectorAll<HTMLButtonElement>('button')).find(
			(btn) => btn.textContent?.trim() === 'Refactor auth flow',
		);
		expect(convBreadcrumbBtn).toBeDefined();
		flushReact(() => convBreadcrumbBtn!.click());
		expect(closeSpy).toHaveBeenCalledTimes(1);
	});
});

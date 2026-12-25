import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Project, SessionItem } from '../../src/lib/ipc/client';
import { DEFAULT_PREFERENCES, app } from '../../src/lib/state/app';
import { router } from '../../src/lib/state/router';
import { ui } from '../../src/lib/state/ui';
import { PROJECT_ID, T0, openedSession } from './fixtures';

const ipc = vi.hoisted(() => ({
	invoke: vi.fn(),
	sessionOpen: vi.fn(),
	prefsSet: vi.fn(),
	sessionsList: vi.fn(),
	errorMessage: (e: unknown) => (e instanceof Error ? e.message : String(e)),
}));

vi.mock('@tauri-apps/api/core', () => {
	class Channel {
		onmessage: ((event: unknown) => void) | null = null;
	}
	return { Channel, invoke: (cmd: string, args?: unknown) => ipc.invoke(cmd, args) };
});
vi.mock('@tauri-apps/api/dialog', () => ({ open: vi.fn() }));
vi.mock('$lib/ipc/client', async (importOriginal) => ({
	...(await importOriginal<typeof import('../../src/lib/ipc/client')>()),
	sessionOpen: (req: unknown) => ipc.sessionOpen(req),
	prefsSet: (prefs: unknown) => ipc.prefsSet(prefs),
	sessionsList: (pid: string) => ipc.sessionsList(pid),
}));

const PROJECT: Project = {
	id: PROJECT_ID,
	name: 'Alpha',
	folders: ['/work/alpha'],
	added_at: T0,
	last_opened_at: T0,
	missing: false,
	chats: false,
};

function makeSession(id: string, title = `Session ${id}`, updated = T0): SessionItem {
	return {
		id,
		project_id: PROJECT_ID,
		title,
		created_at: T0,
		updated_at: updated,
		message_count: 1,
		model: 'anthropic/claude-test',
		reasoning: null,
		working_dir: '/work/alpha',
		open: false,
		running: false,
		parent_id: null,
		side_question: false,
	};
}

function makeOpened(id: string, title = `Session ${id}`) {
	const base = openedSession();
	return {
		...base,
		session: { ...base.session, id, title },
		snapshot: { ...base.snapshot, session_id: id, title },
	};
}

beforeEach(() => {
	vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
	ipc.invoke.mockReset();
	ipc.sessionOpen.mockReset();
	ipc.prefsSet.mockReset().mockResolvedValue(undefined);
	ipc.sessionsList.mockReset().mockResolvedValue([]);

	app.projects = [PROJECT];
	app.currentProjectId = PROJECT_ID;
	app.conversations.clear();
	app.sessionsByProject.clear();
	app.sessionsByProject.set(PROJECT_ID, [
		makeSession('s-1', 'First', T0 + 100),
		makeSession('s-2', 'Second', T0 + 200),
	]);
	app.prefs = { ...DEFAULT_PREFERENCES, last_project_id: PROJECT_ID, last_session_id: null };
	app.currentSessionId = null;
	app.folderRequest = null;

	ipc.sessionOpen.mockImplementation(async ({ session_id }: { session_id: string | null }) => {
		const id = session_id ?? 's-created';
		return makeOpened(id, `Title ${id}`);
	});

	router.reset();
});

afterEach(() => {
	vi.clearAllTimers();
	vi.useRealTimers();
	vi.restoreAllMocks();
});

describe('RouterStore', () => {
	it('starts on home with no back or forward history', () => {
		expect(router.route).toBe('home');
		expect(router.currentStop).toEqual({ route: 'home', sessionId: null, settingsSection: null });
		expect(router.canGoBack).toBe(false);
		expect(router.canGoForward).toBe(false);
	});

	it('navigates home -> sessions -> session -> settings and steps back/forward across stops', async () => {
		router.openSessions();
		expect(router.route).toBe('sessions');
		expect(router.canGoBack).toBe(true);
		expect(router.canGoForward).toBe(false);

		const opened = await router.openSession('s-1');
		expect(opened).toBe(true);
		expect(router.route).toBe('session');
		expect(router.currentStop.sessionId).toBe('s-1');
		expect(app.currentSessionId).toBe('s-1');

		router.openSettings('models');
		expect(router.route).toBe('settings');
		expect(ui.settingsOpen).toBe(true);
		expect(ui.settingsSection).toBe('models');
		expect(router.stops).toHaveLength(4);

		await router.back();
		expect(router.route).toBe('session');
		expect(router.currentStop.sessionId).toBe('s-1');
		expect(ui.settingsOpen).toBe(false);
		expect(router.canGoBack).toBe(true);
		expect(router.canGoForward).toBe(true);

		await router.back();
		expect(router.route).toBe('sessions');

		await router.back();
		expect(router.route).toBe('home');
		expect(router.canGoBack).toBe(false);
		expect(router.canGoForward).toBe(true);

		await router.forward();
		expect(router.route).toBe('sessions');

		await router.forward();
		expect(router.route).toBe('session');
		expect(app.currentSessionId).toBe('s-1');

		await router.forward();
		expect(router.route).toBe('settings');
		expect(ui.settingsOpen).toBe(true);
		expect(ui.settingsSection).toBe('models');
		expect(router.canGoForward).toBe(false);
	});

	it('prunes deleted or unopenable sessions during back()', async () => {
		await router.openSession('s-1');
		await router.openSession('s-2');
		router.openSessions();
		expect(router.stops.map((s) => `${s.route}:${s.sessionId}`)).toEqual([
			'home:null',
			'session:s-1',
			'session:s-2',
			'sessions:null',
		]);

		// Simulate s-2 having been deleted (removed from open conversations and backend fails to open).
		app.conversations.delete('s-2');
		ipc.sessionOpen.mockImplementation(async ({ session_id }: { session_id: string | null }) => {
			if (session_id === 's-2') throw new Error('missing session');
			return makeOpened(session_id ?? 's-new');
		});

		await router.back();
		expect(router.route).toBe('session');
		expect(router.currentStop.sessionId).toBe('s-1');
		expect(router.stops.some((s) => s.sessionId === 's-2')).toBe(false);
	});

	it('syncCurrentSession replaces a blank session stop in place with the newly created sessionId', async () => {
		await router.openNewSession(PROJECT_ID);
		expect(router.route).toBe('session');
		expect(router.currentStop.sessionId).toBeNull();
		const countBefore = router.stops.length;

		router.syncCurrentSession('s-created');
		expect(router.stops).toHaveLength(countBefore);
		expect(router.currentStop).toEqual({
			route: 'session',
			sessionId: 's-created',
			settingsSection: null,
		});

		// From home or sessions, syncCurrentSession pushes a new session stop.
		router.openHome();
		router.syncCurrentSession('s-1');
		expect(router.route).toBe('session');
		expect(router.currentStop.sessionId).toBe('s-1');
	});

	it('resumeLastSession returns false when no resumable session exists and opens prefs.last_session_id when valid', async () => {
		expect(await router.resumeLastSession()).toBe(false);
		expect(router.route).toBe('home');

		app.setPrefs({ last_session_id: 's-2' });
		expect(app.resumableSession?.id).toBe('s-2');

		expect(await router.resumeLastSession()).toBe(true);
		expect(router.route).toBe('session');
		expect(router.currentStop.sessionId).toBe('s-2');
		expect(app.currentSessionId).toBe('s-2');
	});

	it('keeps ui.openSettings(section) and ui.setSettingsOpen(false) synchronized with router', async () => {
		router.openSessions();
		ui.openSettings('usage');
		expect(router.route).toBe('settings');
		expect(router.currentStop.settingsSection).toBe('usage');
		expect(ui.settingsOpen).toBe(true);
		expect(ui.settingsSection).toBe('usage');

		ui.setSettingsOpen(false);
		await vi.waitFor(() => {
			expect(router.route).toBe('sessions');
		});
		expect(ui.settingsOpen).toBe(false);
	});
});

// @vitest-environment happy-dom
import { createElement } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { flushReact, mountReact, type MountedComponent } from './react-test-utils';
import HomePage from '../../src/lib/features/home/HomePage';
import { setLanguage, t } from '../../src/lib/i18n/i18n';
import type { SessionItem } from '../../src/lib/ipc/client';
import { DEFAULT_PREFERENCES, app } from '../../src/lib/state/app';
import { router } from '../../src/lib/state/router';
import { PROJECT_ID, T0 } from './fixtures';

vi.mock('@tauri-apps/api/core', () => {
	class Channel {
		onmessage: ((event: unknown) => void) | null = null;
	}
	return { Channel, invoke: vi.fn() };
});
vi.mock('@tauri-apps/api/dialog', () => ({ open: vi.fn() }));

function session(id: string, title = 'Last Session'): SessionItem {
	return {
		id,
		project_id: PROJECT_ID,
		title,
		created_at: T0,
		updated_at: T0,
		message_count: 1,
		model: 'anthropic/claude-test',
		reasoning: null,
		working_dir: '/work/demo',
		open: false,
		running: false,
		parent_id: null,
		side_question: false,
	};
}

let target: HTMLDivElement;
let component: MountedComponent<object> | null = null;

beforeEach(() => {
	setLanguage('en');
	app.sessionsByProject.clear();
	app.prefs = { ...DEFAULT_PREFERENCES, last_session_id: null };
	router.reset();
	target = document.createElement('div');
	document.body.appendChild(target);
});

afterEach(() => {
	component?.unmount();
	component = null;
	target.remove();
	document.body.innerHTML = '';
	vi.restoreAllMocks();
});

function mountHome() {
	component = mountReact(() => createElement(HomePage), { target });
}

describe('HomePage', () => {
	it('renders the Galaxy backdrop inside an aria-hidden="true" container', () => {
		mountHome();
		const galaxy = target.querySelector('.galaxy-container');
		expect(galaxy).not.toBeNull();
		const hiddenBackdrop = galaxy?.closest('[aria-hidden="true"]');
		expect(hiddenBackdrop).not.toBeNull();
		const canvas = galaxy?.querySelector('canvas.galaxy-canvas');
		expect(canvas).not.toBeNull();
		expect(canvas?.getAttribute('aria-hidden')).toBe('true');
	});

	it('renders the 4 tiles in exact order with accessible aria-labels and zero visible text', () => {
		app.sessionsByProject.set(PROJECT_ID, [session('sess-last', 'Recent work')]);
		app.prefs = { ...DEFAULT_PREFERENCES, last_session_id: 'sess-last' };
		mountHome();

		const nav = target.querySelector(`nav[aria-label="${t('home.landmark')}"]`);
		expect(nav).not.toBeNull();
		expect(nav?.textContent?.trim()).toBe('');

		const buttons = Array.from(nav!.querySelectorAll('button'));
		expect(buttons).toHaveLength(4);
		expect(buttons.map((b) => b.getAttribute('aria-label'))).toEqual([
			t('home.tileNew'),
			t('home.tileResume'),
			t('home.tileSessions'),
			t('home.tileSettings'),
		]);
		for (const btn of buttons) {
			expect(btn.textContent?.trim()).toBe('');
		}
	});

	it('disables Resume when resumableSession is null and enables + invokes resumeLastSession when valid', () => {
		const resumeSpy = vi.spyOn(router, 'resumeLastSession').mockResolvedValue(true);
		const newSpy = vi.spyOn(router, 'openNewSession').mockResolvedValue(undefined);
		const sessionsSpy = vi.spyOn(router, 'openSessions').mockImplementation(() => {});
		const settingsSpy = vi.spyOn(router, 'openSettings').mockImplementation(() => {});

		mountHome();
		let buttons = Array.from(target.querySelectorAll('nav button')) as HTMLButtonElement[];
		expect(buttons[1].disabled).toBe(true);
		expect(buttons[1].getAttribute('aria-label')).toBe(t('home.tileResumeUnavailable'));

		flushReact(() => buttons[1].click());
		expect(resumeSpy).not.toHaveBeenCalled();

		// Wire a valid resumable session via prefs.last_session_id.
		flushReact(() => {
			app.sessionsByProject.set(PROJECT_ID, [session('sess-valid', 'Design review')]);
			app.setPrefs({ last_session_id: 'sess-valid' });
		});

		buttons = Array.from(target.querySelectorAll('nav button')) as HTMLButtonElement[];
		expect(buttons[1].disabled).toBe(false);
		expect(buttons[1].getAttribute('aria-label')).toBe(t('home.tileResume'));

		flushReact(() => buttons[0].click());
		expect(newSpy).toHaveBeenCalledTimes(1);
		flushReact(() => buttons[1].click());
		expect(resumeSpy).toHaveBeenCalledTimes(1);
		flushReact(() => buttons[2].click());
		expect(sessionsSpy).toHaveBeenCalledTimes(1);
		flushReact(() => buttons[3].click());
		expect(settingsSpy).toHaveBeenCalledTimes(1);
	});
});

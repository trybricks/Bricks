// @vitest-environment happy-dom
// Forks in the new Sessions view (SessionsPage.tsx): the row actions menu offers « Forker »
// and invokes app.forkSession(session.id).
import { createElement } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { flushReact, mountReact, type MountedComponent } from './react-test-utils';
import { TooltipProvider } from '../../src/lib/components/ui/tooltip';
import SessionsPage from '../../src/lib/features/sessions/SessionsPage';
import type { Project, SessionItem } from '../../src/lib/ipc/client';
import { t } from '../../src/lib/i18n/i18n';
import { app } from '../../src/lib/state/app';

const ipc = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => {
	class Channel {
		onmessage: ((event: unknown) => void) | null = null;
	}
	return { Channel, invoke: (cmd: string, args?: unknown) => ipc.invoke(cmd, args) };
});
vi.mock('@tauri-apps/api/dialog', () => ({ open: vi.fn() }));
vi.mock('@tauri-apps/api/opener', () => ({ revealItemInDir: vi.fn(() => Promise.resolve()) }));

const PROJECT: Project = {
	id: 'proj-forks-1',
	name: 'Forks Project',
	folders: ['/work/forks'],
	added_at: 1_000,
	last_opened_at: 1_000,
	missing: false,
	chats: false,
};

function item(id: string, title: string, updated: number, overrides: Partial<SessionItem> = {}): SessionItem {
	return {
		id,
		project_id: PROJECT.id,
		title,
		created_at: updated,
		updated_at: updated,
		message_count: 2,
		model: 'test/a',
		reasoning: null,
		working_dir: '/work/forks',
		open: false,
		running: false,
		parent_id: null,
		side_question: false,
		...overrides,
	};
}

let target: HTMLDivElement;
let component: MountedComponent<object> | null = null;

beforeEach(() => {
	ipc.invoke.mockReset();
	ipc.invoke.mockResolvedValue(undefined);
	app.projects = [PROJECT];
	app.sessionsByProject.clear();
	app.sessionsByProject.set(PROJECT.id, [
		item('root', 'Plan Atlas', 1_000),
		item('fork', 'Plan Atlas (fork)', 2_000, { parent_id: 'root' }),
	]);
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

function renderSessions() {
	const Wrapper = () => createElement(TooltipProvider, null, createElement(SessionsPage));
	component = mountReact(Wrapper, { target });
}

describe('the actions of a conversation in SessionsPage', () => {
	it('offers « Forker » in the row menu and forks the selected session', async () => {
		const forkSpy = vi.spyOn(app, 'forkSession').mockResolvedValue(undefined);
		renderSessions();

		const trigger = target.querySelector<HTMLButtonElement>(
			`button[aria-label="${t('navigation.actionsForConversation', { title: 'Plan Atlas' })}"]`,
		);
		expect(trigger, 'the row has an actions button').not.toBeNull();

		flushReact(() => {
			trigger!.dispatchEvent(
				new PointerEvent('pointerdown', { bubbles: true, cancelable: true, button: 0, pointerType: 'mouse' }),
			);
		});

		let forkItem: HTMLElement | undefined;
		await vi.waitFor(() => {
			const items = Array.from(document.body.querySelectorAll<HTMLElement>('[role="menuitem"]'));
			expect(items.map((el) => el.textContent?.trim())).toContain(t('navigation.fork'));
			forkItem = items.find((el) => el.textContent?.trim() === t('navigation.fork'));
		});

		flushReact(() => {
			forkItem?.click();
		});

		expect(forkSpy).toHaveBeenCalledWith('root');
	});
});

// @vitest-environment happy-dom
import { createElement } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { flushReact, mountReact, tickReact, type MountedComponent } from './react-test-utils';
import { TooltipProvider } from '../../src/lib/components/ui/tooltip';
import SessionsPage from '../../src/lib/features/sessions/SessionsPage';
import { setLanguage, t } from '../../src/lib/i18n/i18n';
import type { Project, SessionItem } from '../../src/lib/ipc/client';
import { app } from '../../src/lib/state/app';
import { Conversation, type JobInfo } from '../../src/lib/state/conversation';
import { T0, openedSession } from './fixtures';

const ipc = vi.hoisted(() => ({ invoke: vi.fn() }));
const opener = vi.hoisted(() => ({ revealItemInDir: vi.fn(() => Promise.resolve()) }));

vi.mock('@tauri-apps/api/core', () => {
	class Channel {
		onmessage: ((event: unknown) => void) | null = null;
	}
	return { Channel, invoke: (cmd: string, args?: unknown) => ipc.invoke(cmd, args) };
});
vi.mock('@tauri-apps/api/dialog', () => ({ open: vi.fn() }));
vi.mock('@tauri-apps/api/opener', () => ({ revealItemInDir: opener.revealItemInDir }));

const ALPHA: Project = {
	id: 'proj-alpha',
	name: 'Alpha',
	path: '/work/alpha',
	added_at: T0,
	last_opened_at: T0,
	missing: false,
	chats: false,
};

const CHATS: Project = {
	id: 'proj-chats',
	name: 'Chats',
	path: '',
	added_at: T0,
	last_opened_at: T0,
	missing: false,
	chats: true,
};

function makeSession(
	id: string,
	title: string,
	projectId: string,
	createdAt: number,
	updatedAt: number,
	workingDir: string | null = '/work/alpha',
): SessionItem {
	return {
		id,
		project_id: projectId,
		title,
		created_at: createdAt,
		updated_at: updatedAt,
		message_count: 3,
		model: 'anthropic/claude-test',
		reasoning: null,
		working_dir: workingDir,
		open: false,
		running: false,
		parent_id: null,
		side_question: false,
	};
}

let target: HTMLDivElement;
let component: MountedComponent<object> | null = null;
const originalScrollIntoView = Element.prototype.scrollIntoView;

beforeEach(() => {
	setLanguage('en');
	Element.prototype.scrollIntoView = vi.fn();
	ipc.invoke.mockReset().mockResolvedValue(undefined);
	opener.revealItemInDir.mockClear();

	app.projects = [ALPHA, CHATS];
	app.conversations.clear();
	app.sessionsByProject.clear();
	app.sessionsByProject.set(ALPHA.id, [
		makeSession('s-old-created-new-open', 'Zebra Review', ALPHA.id, T0 + 100, T0 + 900, '/work/alpha'),
		makeSession('s-new-created-old-open', 'Apple Setup', ALPHA.id, T0 + 500, T0 + 300, '/work/alpha'),
	]);
	app.sessionsByProject.set(CHATS.id, [
		makeSession('s-chat-mid', 'Middle Chat', CHATS.id, T0 + 200, T0 + 600, null),
	]);

	target = document.createElement('div');
	document.body.appendChild(target);
});

afterEach(() => {
	component?.unmount();
	component = null;
	target.remove();
	document.body.innerHTML = '';
	Element.prototype.scrollIntoView = originalScrollIntoView;
	vi.restoreAllMocks();
});

function mountSessions() {
	component = mountReact(
		() => createElement(TooltipProvider, null, createElement(SessionsPage)),
		{ target },
	);
}

function rowTitles() {
	return Array.from(target.querySelectorAll('tbody tr')).map((row) =>
		row.querySelector('td:first-child button')?.textContent?.trim() ?? '',
	);
}

describe('SessionsPage', () => {
	it('renders the 4 columns, sorts by last opened descending by default, supports sort changes, and filters locally', async () => {
		mountSessions();

		const headers = Array.from(target.querySelectorAll('thead th')).map((th) => th.textContent?.trim());
		expect(headers).toEqual([
			t('sessions.columnConversation'),
			t('sessions.columnProject'),
			t('sessions.columnCreated'),
			t('sessions.columnOpened'),
		]);

		// Default sort: opened_desc -> 900, 600, 300
		expect(rowTitles()).toEqual(['Zebra Review', 'Middle Chat', 'Apple Setup']);

		// Change sort via Radix Select to Title (A–Z).
		const selectTrigger = target.querySelector<HTMLButtonElement>(`button[aria-label="${t('sessions.sortBy')}"]`)!;
		flushReact(() => {
			selectTrigger.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, button: 0, pointerType: 'mouse' }));
			selectTrigger.click();
		});
		await tickReact();

		const titleOpt = Array.from(document.body.querySelectorAll<HTMLElement>('[role="option"]')).find(
			(el) => el.textContent?.trim() === t('sessions.sortTitleAsc'),
		);
		expect(titleOpt).toBeDefined();
		flushReact(() => titleOpt!.click());
		await tickReact();
		expect(rowTitles()).toEqual(['Apple Setup', 'Middle Chat', 'Zebra Review']);

		// Filter locally by text (project / title / ID).
		const filterInput = target.querySelector<HTMLInputElement>(`input[aria-label="${t('sessions.filterPlaceholder')}"]`)!;
		const setFilter = (value: string) => {
			flushReact(() => {
				const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
				setter.call(filterInput, value);
				filterInput.dispatchEvent(new Event('input', { bubbles: true }));
			});
		};

		setFilter('s-chat-mid');
		expect(rowTitles()).toEqual(['Middle Chat']);

		setFilter('Alpha');
		expect(rowTitles()).toEqual(['Apple Setup', 'Zebra Review']);

		setFilter('nonexistent-query');
		expect(target.querySelectorAll('tbody tr')).toHaveLength(0);
		expect(target.textContent).toContain(t('sessions.noMatches'));
	});

	it('marks the conversation whose background job still runs', () => {
		const conversation = new Conversation(openedSession(), CHATS.id);
		conversation.jobs.set('job_a', { jobId: 'job_a', agentId: 'main_1', state: 'running' } as JobInfo);
		app.conversations.set('s-chat-mid', conversation);
		mountSessions();
		const marked = Array.from(target.querySelectorAll('tbody tr')).filter((row) =>
			row.querySelector(`[aria-label="${t('conversation.jobsRunning', { count: 1 })}"]`),
		);
		expect(marked).toHaveLength(1);
		expect(marked[0].textContent).toContain('Middle Chat');
		app.conversations.delete('s-chat-mid');
	});

	it('supports inline rename on clicking conversation name with IME-safe Enter commit and Escape cancel', () => {
		const renameSpy = vi.spyOn(app, 'renameSession').mockResolvedValue(undefined);
		mountSessions();

		const nameBtn = target.querySelector<HTMLButtonElement>('tbody tr:first-child td:first-child button')!;
		flushReact(() => nameBtn.click());

		let input = target.querySelector<HTMLInputElement>(`input[aria-label="${t('navigation.newConversationTitle')}"]`)!;
		expect(input).not.toBeNull();
		expect(input.value).toBe('Zebra Review');

		// Change draft value.
		flushReact(() => {
			const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
			setter.call(input, 'Renamed Zebra');
			input.dispatchEvent(new Event('input', { bubbles: true }));
		});

		// Escape cancels without committing.
		flushReact(() => {
			input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
		});
		expect(renameSpy).not.toHaveBeenCalled();
		expect(target.querySelector(`input[aria-label="${t('navigation.newConversationTitle')}"]`)).toBeNull();

		// Re-open inline rename, test IME composing Enter is ignored, then real Enter commits.
		flushReact(() => target.querySelector<HTMLButtonElement>('tbody tr:first-child td:first-child button')!.click());
		input = target.querySelector<HTMLInputElement>(`input[aria-label="${t('navigation.newConversationTitle')}"]`)!;

		flushReact(() => {
			const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
			setter.call(input, 'Renamed Zebra');
			input.dispatchEvent(new Event('input', { bubbles: true }));
		});

		flushReact(() => {
			input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', isComposing: true, bubbles: true }));
		});
		expect(renameSpy).not.toHaveBeenCalled();
		expect(target.querySelector(`input[aria-label="${t('navigation.newConversationTitle')}"]`)).not.toBeNull();

		flushReact(() => {
			input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
		});
		expect(renameSpy).toHaveBeenCalledWith('s-old-created-new-open', 'Renamed Zebra');
	});

	it('renders native FileManagerButton and confirms deletion via AlertDialog calling app.deleteSession', async () => {
		const deleteSpy = vi.spyOn(app, 'deleteSession').mockResolvedValue(true);
		mountSessions();

		const rows = Array.from(target.querySelectorAll('tbody tr'));
		// Row 0 (Zebra Review, Alpha project) has a FileManagerButton enabled; Row 1 (Middle Chat, no working_dir) is disabled.
		const alphaRevealBtn = rows[0].querySelector<HTMLButtonElement>('button[aria-label*="Alpha"]');
		const chatRevealBtn = rows[1].querySelector<HTMLButtonElement>(`button[title="${t('sessions.openFolder')}"]`);
		expect(alphaRevealBtn).not.toBeNull();
		expect(alphaRevealBtn!.disabled).toBe(false);
		expect(chatRevealBtn).not.toBeNull();
		expect(chatRevealBtn!.disabled).toBe(true);

		flushReact(() => alphaRevealBtn!.click());
		expect(opener.revealItemInDir).toHaveBeenCalledWith('/work/alpha');

		// Open row actions menu and click Delete -> AlertDialog opens.
		const actionsBtn = rows[0].querySelector<HTMLButtonElement>(
			`button[aria-label="${t('navigation.actionsForConversation', { title: 'Zebra Review' })}"]`,
		)!;
		flushReact(() => {
			actionsBtn.dispatchEvent(
				new PointerEvent('pointerdown', { bubbles: true, cancelable: true, button: 0, pointerType: 'mouse' }),
			);
		});

		let deleteMenuItem: HTMLElement | undefined;
		await vi.waitFor(() => {
			const items = Array.from(document.body.querySelectorAll<HTMLElement>('[role="menuitem"]'));
			deleteMenuItem = items.find((el) => el.textContent?.trim() === t('common.delete'));
			expect(deleteMenuItem).toBeDefined();
		});

		flushReact(() => deleteMenuItem!.click());
		await tickReact();

		const alertDialog = document.body.querySelector('[role="alertdialog"]');
		expect(alertDialog).not.toBeNull();
		expect(alertDialog?.textContent).toContain(t('sessions.deleteConfirmTitle'));
		expect(deleteSpy).not.toHaveBeenCalled();

		const confirmBtn = Array.from(alertDialog!.querySelectorAll<HTMLButtonElement>('button')).find(
			(b) => b.textContent?.trim() === t('common.delete'),
		)!;
		flushReact(() => confirmBtn.click());
		await tickReact();

		expect(deleteSpy).toHaveBeenCalledWith('s-old-created-new-open');
	});
});

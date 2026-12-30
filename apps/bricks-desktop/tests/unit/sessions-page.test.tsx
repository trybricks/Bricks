// @vitest-environment happy-dom
import { createElement } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { flushReact, mountReact, tickReact, type MountedComponent } from './react-test-utils';
import { TooltipProvider } from '../../src/lib/components/ui/tooltip';
import SessionsPage from '../../src/lib/features/sessions/SessionsPage';
import { fileManagerRevealLabel, fileManagerRevealTitle } from '../../src/lib/features/file-icons/FileManagerButton';
import { setLanguage, t } from '../../src/lib/i18n/i18n';
import type { Project, SessionItem } from '../../src/lib/ipc/client';
import { app } from '../../src/lib/state/app';
import { router } from '../../src/lib/state/router';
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
	folders: ['/work/alpha'],
	added_at: T0,
	last_opened_at: T0,
	missing: false,
	chats: false,
};

const EMPTY_MULTI: Project = {
	id: 'proj-multi',
	name: 'Beta Multi',
	folders: ['/work/api', '/work/web'],
	added_at: T0,
	last_opened_at: T0,
	missing: false,
	chats: false,
};

const CHATS: Project = {
	id: 'proj-chats',
	name: 'Chats',
	folders: [],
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

function sessionRowTitles() {
	return Array.from(target.querySelectorAll('tbody tr'))
		.filter((row) => !row.querySelector('td[colspan="5"]'))
		.map((row) => row.querySelector('td:first-child button')?.textContent?.trim() ?? '');
}

function groupLabels() {
	return Array.from(target.querySelectorAll('tbody tr td[colspan="5"]')).map(
		(cell) => cell.querySelector('span.truncate')?.textContent?.trim() ?? '',
	);
}

describe('SessionsPage', () => {
	it('renders the 5 columns (with a dedicated actions column), defaults to project_asc grouping with empty projects and No project last, supports sort changes and filtering', async () => {
		app.projects = [EMPTY_MULTI, ALPHA, CHATS];
		mountSessions();

		const headers = Array.from(target.querySelectorAll('thead th')).map((th) => th.textContent?.trim());
		expect(headers).toEqual([
			t('sessions.columnConversation'),
			t('sessions.columnProject'),
			t('sessions.columnCreated'),
			t('sessions.columnOpened'),
			'',
		]);

		// Default sort: project_asc -> Alpha, Beta Multi (empty), No project (last).
		expect(groupLabels()).toEqual(['Alpha', 'Beta Multi', t('sessionInfo.noProject')]);
		expect(sessionRowTitles()).toEqual(['Zebra Review', 'Apple Setup', 'Middle Chat']);

		// No project group has no FolderCogIcon button.
		expect(
			target.querySelector(`button[aria-label="${t('sessions.projectActions', { name: 'Alpha' })}"]`),
		).not.toBeNull();
		expect(
			target.querySelector(`button[aria-label="${t('sessions.projectActions', { name: 'Beta Multi' })}"]`),
		).not.toBeNull();
		expect(
			target.querySelector(`button[aria-label="${t('sessions.projectActions', { name: t('sessionInfo.noProject') })}"]`),
		).toBeNull();

		// Header New project and New chat buttons.
		const openCreateSpy = vi.spyOn(app, 'openCreateProject').mockImplementation(() => {});
		const newSessionSpy = vi.spyOn(router, 'openNewSession').mockResolvedValue(undefined);
		const newProjectBtn = target.querySelector<HTMLButtonElement>(`button[aria-label="${t('sessions.newProject')}"]`)!;
		const newChatBtn = target.querySelector<HTMLButtonElement>(`button[aria-label="${t('sessions.newChat')}"]`)!;
		flushReact(() => newProjectBtn.click());
		expect(openCreateSpy).toHaveBeenCalledTimes(1);
		flushReact(() => newChatBtn.click());
		expect(newSessionSpy).toHaveBeenCalledTimes(1);

		// While searching, empty groups are hidden.
		const filterInput = target.querySelector<HTMLInputElement>(`input[aria-label="${t('sessions.filterPlaceholder')}"]`)!;
		const setFilter = (value: string) => {
			flushReact(() => {
				const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
				setter.call(filterInput, value);
				filterInput.dispatchEvent(new Event('input', { bubbles: true }));
			});
		};

		setFilter('s-chat-mid');
		expect(groupLabels()).toEqual([t('sessionInfo.noProject')]);
		expect(sessionRowTitles()).toEqual(['Middle Chat']);

		setFilter('Alpha');
		expect(groupLabels()).toEqual(['Alpha']);
		expect(sessionRowTitles()).toEqual(['Zebra Review', 'Apple Setup']);

		setFilter('nonexistent-query');
		expect(target.querySelectorAll('tbody tr')).toHaveLength(0);
		expect(target.textContent).toContain(t('sessions.noMatches'));

		// Clear filter and switch sort via Radix Select to Title (A–Z).
		setFilter('');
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
		expect(sessionRowTitles()).toEqual(['Apple Setup', 'Middle Chat', 'Zebra Review']);
	});

	it('opens the project cog menu with copy name, copy path, reveal, and delete project confirmation', async () => {
		const removeSpy = vi.spyOn(app, 'removeProject').mockResolvedValue(true);
		const writeText = vi.fn(() => Promise.resolve());
		Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
		app.projects = [EMPTY_MULTI, ALPHA, CHATS];
		mountSessions();

		// Multi-folder project shows one copy path and one reveal entry per folder by basename.
		const multiCog = target.querySelector<HTMLButtonElement>(
			`button[aria-label="${t('sessions.projectActions', { name: 'Beta Multi' })}"]`,
		)!;
		flushReact(() => {
			multiCog.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true, button: 0, pointerType: 'mouse' }));
		});

		await vi.waitFor(() => {
			const labels = Array.from(document.body.querySelectorAll<HTMLElement>('[role="menuitem"]')).map((el) =>
				el.textContent?.trim(),
			);
			expect(labels).toEqual([
				t('sessions.copyProjectName'),
				t('sessions.copyFolderPath', { name: 'api' }),
				t('sessions.copyFolderPath', { name: 'web' }),
				fileManagerRevealLabel('api', app.info?.platform),
				fileManagerRevealLabel('web', app.info?.platform),
				t('sessions.deleteProject'),
			]);
		});

		// Clicking copy api path copies '/work/api'.
		const copyApiItem = Array.from(document.body.querySelectorAll<HTMLElement>('[role="menuitem"]')).find(
			(el) => el.textContent?.trim() === t('sessions.copyFolderPath', { name: 'api' }),
		)!;
		flushReact(() => copyApiItem.click());
		await tickReact();
		expect(writeText).toHaveBeenCalledWith('/work/api');

		// Single-folder project menu shows singular Copy project path + Show in Finder + Delete project.
		const alphaCog = target.querySelector<HTMLButtonElement>(
			`button[aria-label="${t('sessions.projectActions', { name: 'Alpha' })}"]`,
		)!;
		flushReact(() => {
			alphaCog.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true, button: 0, pointerType: 'mouse' }));
		});

		await vi.waitFor(() => {
			const labels = Array.from(document.body.querySelectorAll<HTMLElement>('[role="menuitem"]')).map((el) =>
				el.textContent?.trim(),
			);
			expect(labels).toEqual([
				t('sessions.copyProjectName'),
				t('sessions.copyProjectPath'),
				fileManagerRevealTitle(app.info?.platform),
				t('sessions.deleteProject'),
			]);
		});

		const deleteItem = Array.from(document.body.querySelectorAll<HTMLElement>('[role="menuitem"]')).find(
			(el) => el.textContent?.trim() === t('sessions.deleteProject'),
		)!;
		flushReact(() => deleteItem.click());
		await tickReact();

		const dialog = document.body.querySelector('[role="alertdialog"]')!;
		expect(dialog.textContent).toContain(t('sessions.deleteProjectTitle', { name: 'Alpha' }));
		expect(dialog.textContent).toContain(t('sessions.deleteProjectDescription'));

		const confirmBtn = Array.from(dialog.querySelectorAll<HTMLButtonElement>('button')).find(
			(b) => b.textContent?.trim() === t('common.delete'),
		)!;
		flushReact(() => confirmBtn.click());
		await tickReact();
		expect(removeSpy).toHaveBeenCalledWith('proj-alpha');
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

		const firstSessionRow = Array.from(target.querySelectorAll('tbody tr')).find(
			(row) => !row.querySelector('td[colspan="5"]'),
		)!;
		const nameBtn = firstSessionRow.querySelector<HTMLButtonElement>('td:first-child button')!;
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
		flushReact(() => firstSessionRow.querySelector<HTMLButtonElement>('td:first-child button')!.click());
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

		const sessionRows = Array.from(target.querySelectorAll('tbody tr')).filter(
			(row) => !row.querySelector('td[colspan="5"]'),
		);
		// Row 0 (Zebra Review, Alpha project) enabled; Row 2 (Middle Chat, no working_dir) disabled.
		const alphaRevealBtn = sessionRows[0].querySelector<HTMLButtonElement>('button[aria-label*="Alpha"]');
		const chatRevealBtn = sessionRows[2].querySelector<HTMLButtonElement>(`button[title="${t('sessions.openFolder')}"]`);
		expect(alphaRevealBtn).not.toBeNull();
		expect(alphaRevealBtn!.disabled).toBe(false);
		expect(chatRevealBtn).not.toBeNull();
		expect(chatRevealBtn!.disabled).toBe(true);

		flushReact(() => alphaRevealBtn!.click());
		expect(opener.revealItemInDir).toHaveBeenCalledWith('/work/alpha');

		// Open row actions menu and click Delete -> AlertDialog opens.
		const actionsBtn = sessionRows[0].querySelector<HTMLButtonElement>(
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

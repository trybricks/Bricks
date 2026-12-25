// @vitest-environment happy-dom
import { createElement } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { flushReact, mountReact, tickReact, type MountedComponent } from './react-test-utils';
import CreateProjectDialog from '../../src/lib/features/projects/CreateProjectDialog';
import { setLanguage, t } from '../../src/lib/i18n/i18n';
import type { Project } from '../../src/lib/ipc/client';
import { app } from '../../src/lib/state/app';
import { router } from '../../src/lib/state/router';
import { T0 } from './fixtures';

const ipc = vi.hoisted(() => ({ invoke: vi.fn() }));
const dialogMock = vi.hoisted(() => ({ open: vi.fn() }));

vi.mock('@tauri-apps/api/core', () => {
	class Channel {
		onmessage: ((event: unknown) => void) | null = null;
	}
	return { Channel, invoke: (cmd: string, args?: unknown) => ipc.invoke(cmd, args) };
});
vi.mock('@tauri-apps/api/dialog', () => ({ open: (opts: unknown) => dialogMock.open(opts) }));

const EXISTING: Project = {
	id: 'proj-existing',
	name: 'Alpha',
	folders: ['/work/alpha'],
	added_at: T0,
	last_opened_at: T0 + 50,
	missing: false,
	chats: false,
};

const EXISTING_NEWEST: Project = {
	id: 'proj-newest',
	name: 'Alpha Copy',
	folders: ['/work/alpha', '/work/shared'],
	added_at: T0,
	last_opened_at: T0 + 500,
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

let target: HTMLDivElement;
let component: MountedComponent<object> | null = null;

beforeEach(() => {
	setLanguage('en');
	ipc.invoke.mockReset().mockResolvedValue(undefined);
	dialogMock.open.mockReset();
	app.projects = [EXISTING, EXISTING_NEWEST, CHATS];
	app.createProjectDialog = { open: false, initialFolders: [] };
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

function mountDialog() {
	component = mountReact(() => createElement(CreateProjectDialog), { target });
}

function dialogEl(): HTMLElement {
	const el = document.body.querySelector<HTMLElement>('[role="dialog"]');
	expect(el).not.toBeNull();
	return el!;
}

function buttonByText(text: string): HTMLButtonElement {
	const btn = Array.from(dialogEl().querySelectorAll<HTMLButtonElement>('button')).find(
		(b) => b.textContent?.trim() === text,
	);
	expect(btn).toBeDefined();
	return btn!;
}

function setInputValue(input: HTMLInputElement, value: string) {
	flushReact(() => {
		const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
		setter.call(input, value);
		input.dispatchEvent(new Event('input', { bubbles: true }));
	});
}

describe('CreateProjectDialog', () => {
	it('creates immediately when 1 unused folder with a free name is chosen and opens its new session', async () => {
		const created: Project = {
			id: 'proj-gamma',
			name: 'gamma',
			folders: ['/work/gamma'],
			added_at: T0,
			last_opened_at: T0,
			missing: false,
			chats: false,
		};
		const createSpy = vi.spyOn(app, 'createProject').mockResolvedValue(created);
		const newSessionSpy = vi.spyOn(router, 'openNewSession').mockResolvedValue(undefined);

		mountDialog();
		flushReact(() => app.openCreateProject(['/work/gamma']));
		await tickReact();

		// Shows only basename, never full path.
		expect(dialogEl().textContent).toContain('gamma');
		expect(dialogEl().textContent).not.toContain('/work/gamma');

		const primary = buttonByText(t('createProject.create'));
		expect(primary.disabled).toBe(false);
		flushReact(() => primary.click());
		await tickReact();

		expect(createSpy).toHaveBeenCalledWith(null, ['/work/gamma']);
		expect(newSessionSpy).toHaveBeenCalledWith('proj-gamma');
	});

	it('routes to existing project step picking the most recently opened match, and Back keeps folders', async () => {
		const newSessionSpy = vi.spyOn(router, 'openNewSession').mockResolvedValue(undefined);
		mountDialog();
		flushReact(() => app.openCreateProject(['/work/alpha']));
		await tickReact();

		flushReact(() => buttonByText(t('createProject.next')).click());
		await tickReact();

		expect(dialogEl().textContent).toContain(t('createProject.existingTitle'));
		expect(dialogEl().textContent).toContain(
			t('createProject.existingDescription', { name: 'Alpha Copy' }),
		);

		// Back keeps chosen folder.
		flushReact(() => buttonByText(t('common.back')).click());
		await tickReact();
		expect(dialogEl().textContent).toContain('alpha');
		expect(dialogEl().textContent).not.toContain('/work/alpha');

		// Go back to existing and choose "Use the existing project".
		flushReact(() => buttonByText(t('createProject.next')).click());
		await tickReact();
		flushReact(() => buttonByText(t('createProject.useExisting')).click());
		await tickReact();

		expect(app.createProjectDialog.open).toBe(false);
		expect(newSessionSpy).toHaveBeenCalledWith('proj-newest');
	});

	it('routes multiple folders to name step with joined default, validates empty/reserved/taken names, and Back keeps folders', async () => {
		const created: Project = {
			id: 'proj-combo',
			name: 'api + web',
			folders: ['/work/api', '/work/web'],
			added_at: T0,
			last_opened_at: T0,
			missing: false,
			chats: false,
		};
		const createSpy = vi.spyOn(app, 'createProject').mockResolvedValue(created);
		const newSessionSpy = vi.spyOn(router, 'openNewSession').mockResolvedValue(undefined);

		mountDialog();
		flushReact(() => app.openCreateProject(['/work/api', '/work/web']));
		await tickReact();

		expect(dialogEl().textContent).toContain('api');
		expect(dialogEl().textContent).toContain('web');
		expect(dialogEl().textContent).not.toContain('/work/api');

		flushReact(() => buttonByText(t('createProject.next')).click());
		await tickReact();

		expect(dialogEl().textContent).toContain(t('createProject.nameTitle'));
		const input = dialogEl().querySelector<HTMLInputElement>(
			`input[aria-label="${t('createProject.nameLabel')}"]`,
		)!;
		expect(input.value).toBe('api + web');

		// Empty name error.
		setInputValue(input, '   ');
		expect(dialogEl().textContent).toContain(t('createProject.nameEmpty'));
		expect(buttonByText(t('createProject.create')).disabled).toBe(true);

		// Reserved name error.
		setInputValue(input, 'No Project');
		expect(dialogEl().textContent).toContain(t('createProject.nameReserved'));
		expect(buttonByText(t('createProject.create')).disabled).toBe(true);

		setInputValue(input, 'sans projet');
		expect(dialogEl().textContent).toContain(t('createProject.nameReserved'));
		expect(buttonByText(t('createProject.create')).disabled).toBe(true);

		// Taken name error (never silently appends a number).
		setInputValue(input, 'alpha');
		expect(dialogEl().textContent).toContain(t('createProject.nameTaken'));
		expect(buttonByText(t('createProject.create')).disabled).toBe(true);

		// Back keeps chosen folders.
		flushReact(() => buttonByText(t('common.back')).click());
		await tickReact();
		expect(dialogEl().textContent).toContain('api');
		expect(dialogEl().textContent).toContain('web');

		// Forward again and submit a valid name.
		flushReact(() => buttonByText(t('createProject.next')).click());
		await tickReact();
		const createBtn = buttonByText(t('createProject.create'));
		expect(createBtn.disabled).toBe(false);
		flushReact(() => createBtn.click());
		await tickReact();

		expect(createSpy).toHaveBeenCalledWith('api + web', ['/work/api', '/work/web']);
		expect(newSessionSpy).toHaveBeenCalledWith('proj-combo');
	});
});

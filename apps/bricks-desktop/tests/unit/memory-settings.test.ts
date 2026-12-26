// @vitest-environment happy-dom
// Memory settings (MemorySettings.tsx): switch state, concise stats from MemoryStats,
// View navigation, confirmed deletions keeping conversation history, and retired stores.
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { flushReact, mountReact, tickReact, type MountedComponent } from './react-test-utils';
import { bound, call, tkey } from './french-keys';

vi.mock('@tauri-apps/api/core', () => {
	class Channel {
		onmessage: ((event: unknown) => void) | null = null;
	}
	return { Channel, invoke: vi.fn() };
});

vi.mock('$lib/ipc/client', async (importOriginal) => ({
	...(await importOriginal<typeof import('../../src/lib/ipc/client')>()),
	memoryOverview: vi.fn(),
	memoryDelete: vi.fn(),
	memoryDeleteRetired: vi.fn(),
	prefsSet: vi.fn(),
}));

import MemorySettings from '../../src/lib/features/settings/MemorySettings';
import * as ipc from '../../src/lib/ipc/client';
import type { MemoryOverview, Project } from '../../src/lib/ipc/client';
import { DEFAULT_PREFERENCES, app } from '../../src/lib/state/app';
import { ui } from '../../src/lib/state/ui';

const src = (path: string) => readFileSync(resolve(import.meta.dirname, '../../src', path), 'utf8');

const SETTINGS = 'lib/features/settings/MemorySettings.tsx';
const PAGE = 'lib/features/settings/SettingsPage.tsx';
const KEPT = 'L’historique des conversations est conservé.';

const PROJECT: Project = {
	id: 'p-alpha',
	name: 'Alpha',
	folders: ['/work/alpha'],
	added_at: 0,
	last_opened_at: 0,
	missing: false,
	chats: false,
};

let target: HTMLDivElement;
let component: MountedComponent<object> | null = null;

async function settle(turns = 4) {
	for (let i = 0; i < turns; i++) {
		await tickReact();
	}
}

beforeEach(() => {
	target = document.createElement('div');
	document.body.appendChild(target);
	app.prefs = { ...DEFAULT_PREFERENCES, memory_enabled: false };
	app.projects = [PROJECT];
	app.currentProjectId = PROJECT.id;
	ui.close();
	vi.mocked(ipc.memoryOverview).mockReset();
	vi.mocked(ipc.memoryDelete).mockReset();
	vi.mocked(ipc.memoryDeleteRetired).mockReset();
	vi.mocked(ipc.prefsSet).mockReset();
});

afterEach(() => {
	component?.unmount();
	component = null;
	target.remove();
	ui.close();
});

describe('the settings section', () => {
	const page = src(PAGE);
	const sectionsStart = page.indexOf('const SECTIONS: Section[] = [');
	const agentGroup = page.slice(page.indexOf("id: 'profiles'", sectionsStart), page.indexOf("id: 'usage'", sectionsStart));

	it('is one section of the settings, named Mémoire, showing MemorySettings', () => {
		expect(page).toContain(`{ id: 'memory', get label() { return ${call('Mémoire')} }, icon: BrainIcon, content: MemorySettings }`);
		expect(page).toContain("import MemorySettings from './MemorySettings'");
	});

	it('sits in the agent group, before Extensions', () => {
		expect(agentGroup).toContain("id: 'memory'");
		expect(agentGroup.indexOf("id: 'memory'")).toBeLessThan(agentGroup.indexOf("id: 'extensions'"));
	});

	it('loads the overview for the open project, or for no project', () => {
		const settings = src(SETTINGS);
		expect(settings).toContain('ipc.memoryOverview(projectId)');
		expect(settings).toContain('const projectId = project?.id ?? null');
		expect(settings).toContain('const project = currentProject && !currentProject.chats ? currentProject : null');
	});
});

describe('the switch', () => {
	const settings = src(SETTINGS);

	it('shows the saved state on one switch, labelled Mémoire', () => {
		expect(settings).toContain('const memoryEnabled = useApp((s) => s.prefs.memory_enabled)');
		expect(settings).toMatch(
			/\{t\('common\.memory'\)\}\s*<Switch\s+checked=\{memoryEnabled\}\s+onCheckedChange=\{\(on\) => void toggle\(on\)\}\s+disabled=\{toggling\}/,
		);
		expect(settings).not.toContain('<Badge');
	});

	it('only saves the preference: turning it off deletes nothing', () => {
		const toggle = settings.slice(settings.indexOf('async function toggle('), settings.indexOf('function formatStats('));
		expect(toggle).toContain('app.setMemoryEnabled(on)');
		expect(toggle).not.toContain('memoryDelete');
	});

	it('shows a refused save as an alert with its reason', () => {
		expect(settings).toContain(`${tkey('Le réglage n’a pas été enregistré : {saveError}')}, { saveError: toggleError })`);
		expect(settings).toMatch(/role="alert"[^>]*>\s*\{t\('settings\.theSettingWasntSaved'/);
	});
});

describe('stats, view actions, and confirmations', () => {
	const settings = src(SETTINGS);

	it('shows each memory under its title, with a dash until stats load', () => {
		expect(settings).toContain(bound('title', 'Mémoire globale'));
		expect(settings).toContain(bound('title', 'Mémoire par projet'));
		expect(settings).toContain("{overview ? formatStats(overview.global) : '—'}");
		expect(settings).toContain("{overview?.project ? formatStats(overview.project) : '—'}");
	});

	it('keeps conversation history sentences in delete confirmations', () => {
		expect(settings).toContain(`title: ${call('Supprimer la mémoire globale')}`);
		expect(settings).toContain(`title: ${call('Supprimer la mémoire de ce projet')}`);
		expect(settings).toContain(`title: ${call('Supprimer la mémoire de ce projet retiré')}`);
		for (const text of [
			'{c}. Tous les projets perdent l’accès à cette mémoire partagée. L’historique des conversations est conservé.',
			'{name} : {c}. L’historique des conversations est conservé.',
			'{id}. L’historique des conversations est conservé.',
		]) {
			expect(settings).toContain(tkey(text));
		}
		expect(KEPT).toBe('L’historique des conversations est conservé.');
	});

	it('renders Empty for 0 lines, disables empty deletes, and enables populated deletes', async () => {
		const overview: MemoryOverview = {
			global: { bytes: 0, lines: 0, updated_at: null },
			project: { bytes: 420, lines: 12, updated_at: Date.UTC(2026, 11, 12) },
			retired: [{ project_id: 'p-old', name: 'OldRepo' }],
		};
		vi.mocked(ipc.memoryOverview).mockResolvedValue(overview);

		component = mountReact(MemorySettings, { target });
		await settle();

		expect(target.textContent).toContain('Vide');
		expect(target.textContent).toContain('Alpha');
		expect(target.textContent).toContain('12 lignes, 420 o');
		expect(target.textContent).toContain('OldRepo');

		const sections = [...target.querySelectorAll('section')];
		const globalDelete = [...sections[1].querySelectorAll('button')].find((b) =>
			b.textContent?.includes('Supprimer'),
		) as HTMLButtonElement;
		const globalView = [...sections[1].querySelectorAll('button')].find((b) =>
			b.textContent?.includes('Voir'),
		) as HTMLButtonElement;
		const projectDelete = [...sections[2].querySelectorAll('button')].find((b) =>
			b.textContent?.includes('Supprimer'),
		) as HTMLButtonElement;

		expect(globalView.disabled).toBe(false);
		expect(globalDelete.disabled).toBe(true);
		expect(projectDelete.disabled).toBe(false);

		flushReact(() => globalView.click());
		expect(ui.inspector).toEqual({ view: 'memory', args: { scope: 'global' } });
	});

	it('confirms retired project deletion via DeleteDialog and reloads overview', async () => {
		const first: MemoryOverview = {
			global: { bytes: 0, lines: 0, updated_at: null },
			project: { bytes: 0, lines: 0, updated_at: null },
			retired: [{ project_id: 'p-old', name: null }],
		};
		const after: MemoryOverview = {
			global: { bytes: 0, lines: 0, updated_at: null },
			project: { bytes: 0, lines: 0, updated_at: null },
			retired: [],
		};
		vi.mocked(ipc.memoryOverview).mockResolvedValueOnce(first).mockResolvedValueOnce(after);
		vi.mocked(ipc.memoryDeleteRetired).mockResolvedValue(undefined);

		component = mountReact(MemorySettings, { target });
		await settle();

		expect(target.textContent).toContain('Projet sans nom');
		const sections = [...target.querySelectorAll('section')];
		const retiredDelete = [...sections[3].querySelectorAll('button')].find((b) =>
			b.textContent?.includes('Supprimer'),
		) as HTMLButtonElement;
		flushReact(() => retiredDelete.click());
		await settle(2);

		expect(ipc.memoryDeleteRetired).not.toHaveBeenCalled();
		const dialog = document.body.querySelector('[role="alertdialog"]')!;
		const confirmBtn = [...dialog.querySelectorAll('button')].find((b) =>
			b.textContent?.includes('Supprimer'),
		) as HTMLButtonElement;
		flushReact(() => confirmBtn.click());
		await settle();

		expect(ipc.memoryDeleteRetired).toHaveBeenCalledWith('p-old');
		expect(ipc.memoryOverview).toHaveBeenCalledTimes(2);
	});

	it('confirms project deletion via DeleteDialog and reloads overview', async () => {
		const first: MemoryOverview = {
			global: { bytes: 64, lines: 2, updated_at: 100 },
			project: { bytes: 420, lines: 12, updated_at: 200 },
			retired: [],
		};
		const after: MemoryOverview = {
			global: { bytes: 64, lines: 2, updated_at: 100 },
			project: { bytes: 0, lines: 0, updated_at: null },
			retired: [],
		};
		vi.mocked(ipc.memoryOverview).mockResolvedValueOnce(first).mockResolvedValueOnce(after);
		vi.mocked(ipc.memoryDelete).mockResolvedValue(undefined);

		component = mountReact(MemorySettings, { target });
		await settle();

		const sections = [...target.querySelectorAll('section')];
		const projectDelete = [...sections[2].querySelectorAll('button')].find((b) =>
			b.textContent?.includes('Supprimer'),
		) as HTMLButtonElement;
		flushReact(() => projectDelete.click());
		await settle(2);

		expect(ipc.memoryDelete).not.toHaveBeenCalled();
		expect(document.body.textContent).toContain('Supprimer la mémoire de ce projet');
		expect(document.body.textContent).toContain(KEPT);

		const dialog = document.body.querySelector('[role="alertdialog"]')!;
		const confirmBtn = [...dialog.querySelectorAll('button')].find((b) =>
			b.textContent?.includes('Supprimer'),
		) as HTMLButtonElement;
		flushReact(() => confirmBtn.click());
		await settle();

		expect(ipc.memoryDelete).toHaveBeenCalledWith('project', PROJECT.id);
		expect(ipc.memoryOverview).toHaveBeenCalledTimes(2);
		expect(document.body.querySelector('[role="alertdialog"]')).toBeNull();
	});

	it('disables project actions without an open project and shows read errors as an alert', async () => {
		app.currentProjectId = null;
		vi.mocked(ipc.memoryOverview).mockRejectedValue(new Error('unreadable store'));

		component = mountReact(MemorySettings, { target });
		await settle();

		expect(target.textContent).toContain('Aucun projet ouvert');
		expect(target.querySelector('[role="alert"]')?.textContent).toContain('unreadable store');
		const sections = [...target.querySelectorAll('section')];
		const projectButtons = [...sections[2].querySelectorAll('button')] as HTMLButtonElement[];
		expect(projectButtons.every((b) => b.disabled)).toBe(true);
	});
});

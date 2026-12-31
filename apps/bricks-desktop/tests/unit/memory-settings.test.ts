// @vitest-environment happy-dom
// Memory settings (MemorySettings.tsx): switch state, concise stats from MemoryStats,
// View navigation, and confirmed deletion of global memory keeping conversation history.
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
	prefsSet: vi.fn(),
}));

import MemorySettings from '../../src/lib/features/settings/MemorySettings';
import * as ipc from '../../src/lib/ipc/client';
import type { MemoryOverview } from '../../src/lib/ipc/client';
import { DEFAULT_PREFERENCES, app } from '../../src/lib/state/app';
import { ui } from '../../src/lib/state/ui';

const src = (path: string) => readFileSync(resolve(import.meta.dirname, '../../src', path), 'utf8');

const SETTINGS = 'lib/features/settings/MemorySettings.tsx';
const PAGE = 'lib/features/settings/SettingsPage.tsx';
const KEPT = 'L’historique des conversations est conservé.';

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
	ui.close();
	vi.mocked(ipc.memoryOverview).mockReset();
	vi.mocked(ipc.memoryDelete).mockReset();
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

	it('loads the global memory overview without any project id', () => {
		const settings = src(SETTINGS);
		expect(settings).toContain('ipc.memoryOverview()');
		expect(settings).not.toContain('projectId');
		expect(settings).not.toContain('memoryPerProject');
		expect(settings).not.toContain('memoryDeleteRetired');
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

	it('shows global memory stats with a dash until stats load', () => {
		expect(settings).toContain(bound('title', 'Mémoire globale'));
		expect(settings).toContain("{overview ? formatStats(overview.global) : '—'}");
	});

	it('keeps the conversation history sentence in the global delete confirmation', () => {
		expect(settings).toContain(`title: ${call('Supprimer la mémoire globale')}`);
		expect(settings).toContain(
			tkey('{c}. Tous les projets perdent l’accès à cette mémoire partagée. L’historique des conversations est conservé.'),
		);
		expect(KEPT).toBe('L’historique des conversations est conservé.');
	});

	it('renders Empty for 0 lines, disables empty delete, and opens MemoryView', async () => {
		const overview: MemoryOverview = {
			global: { bytes: 0, lines: 0, updated_at: null },
		};
		vi.mocked(ipc.memoryOverview).mockResolvedValue(overview);

		component = mountReact(MemorySettings, { target });
		await settle();

		expect(target.textContent).toContain('Vide');

		const sections = [...target.querySelectorAll('section')];
		expect(sections).toHaveLength(2);
		const globalDelete = [...sections[1].querySelectorAll('button')].find((b) =>
			b.textContent?.includes('Supprimer'),
		) as HTMLButtonElement;
		const globalView = [...sections[1].querySelectorAll('button')].find((b) =>
			b.textContent?.includes('Voir'),
		) as HTMLButtonElement;

		expect(globalView.disabled).toBe(false);
		expect(globalDelete.disabled).toBe(true);

		flushReact(() => globalView.click());
		expect(ui.inspector).toEqual({ view: 'memory', args: {} });
	});

	it('confirms global memory deletion via DeleteDialog and reloads overview', async () => {
		const first: MemoryOverview = {
			global: { bytes: 420, lines: 12, updated_at: Date.UTC(2026, 11, 12) },
		};
		const after: MemoryOverview = {
			global: { bytes: 0, lines: 0, updated_at: null },
		};
		vi.mocked(ipc.memoryOverview).mockResolvedValueOnce(first).mockResolvedValueOnce(after);
		vi.mocked(ipc.memoryDelete).mockResolvedValue(undefined);

		component = mountReact(MemorySettings, { target });
		await settle();

		expect(target.textContent).toContain('12 lignes, 420 o');
		const sections = [...target.querySelectorAll('section')];
		const globalDelete = [...sections[1].querySelectorAll('button')].find((b) =>
			b.textContent?.includes('Supprimer'),
		) as HTMLButtonElement;
		flushReact(() => globalDelete.click());
		await settle(2);

		expect(ipc.memoryDelete).not.toHaveBeenCalled();
		expect(document.body.textContent).toContain('Supprimer la mémoire globale');
		expect(document.body.textContent).toContain(KEPT);

		const dialog = document.body.querySelector('[role="alertdialog"]')!;
		const confirmBtn = [...dialog.querySelectorAll('button')].find((b) =>
			b.textContent?.includes('Supprimer'),
		) as HTMLButtonElement;
		flushReact(() => confirmBtn.click());
		await settle();

		expect(ipc.memoryDelete).toHaveBeenCalledWith();
		expect(ipc.memoryOverview).toHaveBeenCalledTimes(2);
		expect(document.body.querySelector('[role="alertdialog"]')).toBeNull();
	});

	it('shows read errors as an alert', async () => {
		vi.mocked(ipc.memoryOverview).mockRejectedValue(new Error('unreadable store'));

		component = mountReact(MemorySettings, { target });
		await settle();

		expect(target.querySelector('[role="alert"]')?.textContent).toContain('unreadable store');
	});
});

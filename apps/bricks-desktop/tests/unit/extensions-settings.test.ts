// @vitest-environment happy-dom
// Extensions (ExtensionsSettings.tsx), mounted in happy-dom with the Computer Use IPC functions
// replaced: the built-in row carries its badge and its switch; the switch saves the choice and tells
// the app; each permission reads granted, missing or unknown, with « Ouvrir les Réglages » only for a
// missing one; the switch is off while the driver is missing or unsupported; the state is read again
// when the window comes back to the front. The section sits in the agent group of the settings, after Skills.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi, type MockInstance } from 'vitest';
import { flushReact, mountReact, tickReact, type MountedComponent } from './react-test-utils';
import ExtensionsSettings from '../../src/lib/features/settings/ExtensionsSettings';
import * as ipc from '../../src/lib/ipc/client';
import type { ComputerUseStatus } from '../../src/lib/ipc/bindings/ComputerUseStatus';
import { DEFAULT_PREFERENCES, app } from '../../src/lib/state/app';
import { call } from './french-keys';

vi.mock('@tauri-apps/api/core', () => {
	class Channel {
		onmessage: ((event: unknown) => void) | null = null;
	}
	return { Channel, invoke: vi.fn() };
});
vi.mock('@tauri-apps/api/dialog', () => ({ open: vi.fn() }));
vi.mock('$lib/ipc/client', async (importOriginal) => ({
	...(await importOriginal<typeof import('../../src/lib/ipc/client')>()),
	computerUseStatus: vi.fn(),
	computerUseSetEnabled: vi.fn(),
	computerUseRestart: vi.fn(),
	computerUseFixDuplicates: vi.fn(),
	computerUseSetCursorOverlay: vi.fn(),
	computerUseRequestPermission: vi.fn()
}));

// The npm scripts run from apps/bricks-desktop (happy-dom gives no file URL to resolve from).
const src = (path: string) => readFileSync(join(process.cwd(), 'src', path), 'utf8');

function status(over: Partial<ComputerUseStatus> = {}): ComputerUseStatus {
	return {
		enabled: false,
		state: 'off',
		error: null,
		tools: 0,
		driver: { path: '/Applications/CuaDriver.app', version: '1.2.0', bundled: true },
		accessibility: 'granted',
		screen_recording: 'granted',
		duplicate_copies: 0,
		...over
	};
}

let target: HTMLDivElement;
let component: MountedComponent<object> | null = null;
let noteSpy: MockInstance<typeof app.noteComputerUse>;
let noteCursorSpy: MockInstance<typeof app.noteComputerUseCursorOverlay>;

// Lets the pending IPC promises and the component's updates settle.
async function settle() {
	for (let i = 0; i < 3; i++) {
		await tickReact();
	}
}

async function open(first: ComputerUseStatus = status()) {
	vi.mocked(ipc.computerUseStatus).mockResolvedValue(first);
	component = mountReact(ExtensionsSettings, { target });
	await settle();
}

function switchControl(labelId = 'computer-use-label'): HTMLButtonElement {
	return target.querySelector<HTMLButtonElement>(`button[role="switch"][aria-labelledby="${labelId}"]`)!;
}

function row(id: 'accessibility' | 'screen_recording'): HTMLElement | null {
	return target.querySelector<HTMLElement>(`[data-testid="permission-${id}"]`);
}

function buttonIn(element: Element | null, text: string): HTMLButtonElement | undefined {
	return [...(element?.querySelectorAll('button') ?? [])].find((b) => b.textContent?.includes(text));
}

beforeEach(() => {
	vi.mocked(ipc.computerUseStatus).mockReset();
	vi.mocked(ipc.computerUseSetEnabled).mockReset();
	vi.mocked(ipc.computerUseRestart).mockReset();
	vi.mocked(ipc.computerUseFixDuplicates).mockReset();
	vi.mocked(ipc.computerUseSetCursorOverlay).mockReset();
	vi.mocked(ipc.computerUseRequestPermission).mockReset();
	vi.mocked(ipc.computerUseRequestPermission).mockResolvedValue(undefined);
	app.prefs = { ...DEFAULT_PREFERENCES, computer_use_enabled: false, computer_use_cursor_overlay: true };
	// The permissions are macOS grants: these tests run as on a Mac unless they say otherwise.
	app.info = { platform: 'macos' } as typeof app.info;
	noteSpy = vi.spyOn(app, 'noteComputerUse');
	noteCursorSpy = vi.spyOn(app, 'noteComputerUseCursorOverlay');
	target = document.createElement('div');
	document.body.appendChild(target);
});

afterEach(() => {
	component?.unmount();
	component = null;
	noteSpy.mockRestore();
	noteCursorSpy.mockRestore();
	app.info = null;
	target.remove();
});

describe('the Computer Use row', () => {
	it('is a built-in MCP server: its name, the « Intégré » badge and its switches', async () => {
		await open();
		expect(target.textContent).toContain('Serveurs MCP');
		expect(target.textContent).toContain('Computer Use');
		expect(target.textContent).toContain('Intégré');
		const labelId = switchControl().getAttribute('aria-labelledby');
		expect(labelId).toBe('computer-use-label');
		expect(target.querySelector(`#${labelId}`)?.textContent).toBe('Computer Use');
		expect(switchControl('computer-use-cursor-label')).not.toBeNull();
		expect(target.textContent).toContain('Afficher le curseur de l’agent');
	});

	it('shows the state off, and the switch off, when the choice is off', async () => {
		await open(status({ enabled: false, state: 'off' }));
		expect(target.querySelector('[data-testid="computer-use-state"]')?.textContent?.trim()).toBe('Désactivé');
		expect(switchControl().getAttribute('aria-checked')).toBe('false');
		expect(switchControl().disabled).toBe(false);
		expect(target.querySelector('[data-testid="computer-use-restart"]')).toBeNull();
	});

	it('names the driver found with Built-in or External origin, without showing its raw path', async () => {
		await open(status({ driver: { path: '/Applications/CuaDriver.app', version: '1.2.0', bundled: true } }));
		const driverRow = target.querySelector('[data-testid="computer-use-driver"]');
		expect(driverRow?.textContent).toContain('Cua Driver 1.2.0');
		expect(driverRow?.textContent).toContain('Intégré');
		expect(target.textContent).not.toContain('/Applications/CuaDriver.app');

		component?.unmount();
		component = null;
		await open(status({ driver: { path: '/opt/custom/CuaDriver.app', version: '1.3.0', bundled: false } }));
		const externalRow = target.querySelector('[data-testid="computer-use-driver"]');
		expect(externalRow?.textContent).toContain('Cua Driver 1.3.0');
		expect(externalRow?.textContent).toContain('Externe');
		expect(target.textContent).not.toContain('/opt/custom/CuaDriver.app');
	});

	it('shows a Restart button when enabled and calls computerUseRestart', async () => {
		await open(status({ enabled: true, state: 'ready', tools: 2 }));
		vi.mocked(ipc.computerUseRestart).mockResolvedValue(status({ enabled: true, state: 'starting', tools: 0 }));

		const restartBtn = target.querySelector<HTMLButtonElement>('[data-testid="computer-use-restart"]')!;
		expect(restartBtn).not.toBeNull();
		expect(restartBtn.textContent).toContain('Redémarrer');
		flushReact(() => restartBtn.click());
		await settle();

		expect(ipc.computerUseRestart).toHaveBeenCalledTimes(1);
		expect(target.querySelector('[data-testid="computer-use-state"]')?.textContent?.trim()).toBe('Démarrage…');
	});

	it('toggling the agent cursor overlay calls computerUseSetCursorOverlay and updates app prefs', async () => {
		await open(status({ enabled: true, state: 'ready', tools: 2 }));
		vi.mocked(ipc.computerUseSetCursorOverlay).mockResolvedValue(status({ enabled: true, state: 'ready', tools: 2 }));

		const cursorSwitch = switchControl('computer-use-cursor-label');
		expect(cursorSwitch.getAttribute('aria-checked')).toBe('true');

		flushReact(() => cursorSwitch.click());
		await settle();

		expect(ipc.computerUseSetCursorOverlay).toHaveBeenCalledTimes(1);
		expect(ipc.computerUseSetCursorOverlay).toHaveBeenCalledWith(false);
		expect(noteCursorSpy).toHaveBeenCalledWith(false);
		expect(app.prefs.computer_use_cursor_overlay).toBe(false);
	});

	it('shows the driver error when it did not start', async () => {
		await open(status({ state: 'error', error: 'le pilote ne répond pas' }));
		expect(target.querySelector('[data-testid="computer-use-state"]')?.textContent?.trim()).toBe('Erreur');
		expect(target.querySelector('[role="alert"]')?.textContent?.trim()).toBe('le pilote ne répond pas');
	});

	it('turning it on saves the choice and tells the app, which keeps it', async () => {
		await open(status({ enabled: false, state: 'off' }));
		vi.mocked(ipc.computerUseSetEnabled).mockResolvedValue(status({ enabled: true, state: 'ready', tools: 2 }));

		flushReact(() => switchControl().click());
		await settle();

		expect(ipc.computerUseSetEnabled).toHaveBeenCalledTimes(1);
		expect(ipc.computerUseSetEnabled).toHaveBeenCalledWith(true);
		expect(noteSpy).toHaveBeenCalledWith(true);
		expect(app.prefs.computer_use_enabled).toBe(true);
		expect(target.querySelector('[data-testid="computer-use-state"]')?.textContent?.trim()).toBe('Actif · 2 outils');
	});

	it('a refused change shows its reason and tells the app nothing', async () => {
		await open(status({ enabled: false, state: 'off' }));
		vi.mocked(ipc.computerUseSetEnabled).mockRejectedValue(new Error('refusé par le système'));

		flushReact(() => switchControl().click());
		await settle();

		expect(ipc.computerUseSetEnabled).toHaveBeenCalledWith(true);
		expect(noteSpy).not.toHaveBeenCalled();
		expect(target.querySelector('[role="alert"]')?.textContent).toContain('refusé par le système');
	});

	it('is disabled while the driver is missing', async () => {
		await open(status({ state: 'missing', driver: null }));
		expect(target.querySelector('[data-testid="computer-use-state"]')?.textContent?.trim()).toBe('Cua Driver introuvable');
		expect(switchControl().disabled).toBe(true);
	});

	it('is disabled on a system that does not support it', async () => {
		await open(status({ state: 'unsupported', driver: null }));
		expect(target.querySelector('[data-testid="computer-use-state"]')?.textContent?.trim()).toBe('Indisponible sur ce système');
		expect(switchControl().disabled).toBe(true);
	});
});

describe('the permissions of the driver', () => {
	it('shows each one as granted, missing or unknown, and none needs a request when granted or unknown', async () => {
		await open(status({ state: 'ready', enabled: true, accessibility: 'granted', screen_recording: 'unknown' }));
		expect(row('accessibility')?.textContent).toContain('Accessibilité');
		expect(row('accessibility')?.textContent).toContain('Autorisée');
		expect(row('screen_recording')?.textContent).toContain('Capture d’écran');
		expect(row('screen_recording')?.textContent).toContain('Non vérifiée');
		expect(target.textContent).not.toContain('Ouvrir les Réglages');
	});

	it('shows a missing permission as not granted, with a button to open the Réglages', async () => {
		await open(status({ state: 'ready', enabled: true, accessibility: 'missing', screen_recording: 'granted' }));
		expect(row('accessibility')?.textContent).toContain('Non autorisée');
		expect(row('screen_recording')?.textContent).toContain('Autorisée');
		expect(buttonIn(row('accessibility'), 'Ouvrir les Réglages')).toBeDefined();
		expect(buttonIn(row('screen_recording'), 'Ouvrir les Réglages')).toBeUndefined();
	});

	it('opens the Réglages for the permission chosen', async () => {
		await open(status({ state: 'ready', enabled: true, accessibility: 'granted', screen_recording: 'missing' }));
		flushReact(() => buttonIn(row('screen_recording'), 'Ouvrir les Réglages')!.click());
		await settle();
		expect(ipc.computerUseRequestPermission).toHaveBeenCalledTimes(1);
		expect(ipc.computerUseRequestPermission).toHaveBeenCalledWith('screen_recording');
	});

	it('lists no permissions on Windows, where the driver has none to ask for', async () => {
		app.info = { platform: 'windows' } as typeof app.info;
		await open(status({ state: 'ready', enabled: true, accessibility: 'unknown', screen_recording: 'unknown' }));
		expect(row('accessibility')).toBeNull();
		expect(row('screen_recording')).toBeNull();
		expect(target.textContent).not.toContain('Ouvrir les Réglages');
	});

	it('the permissions are not listed while the driver is missing', async () => {
		await open(status({ state: 'missing', driver: null, accessibility: 'missing', screen_recording: 'missing' }));
		expect(row('accessibility')).toBeNull();
		expect(row('screen_recording')).toBeNull();
		expect(target.textContent).not.toContain('Ouvrir les Réglages');
	});

	it('warns when duplicate copies exist on macOS and cleans them via computerUseFixDuplicates', async () => {
		await open(status({ state: 'ready', enabled: true, duplicate_copies: 2 }));
		vi.mocked(ipc.computerUseFixDuplicates).mockResolvedValue(status({ state: 'ready', enabled: true, duplicate_copies: 0 }));

		const warning = target.querySelector('[data-testid="duplicate-copies-warning"]');
		expect(warning).not.toBeNull();
		expect(warning?.textContent).toContain('2 autres copies de Cua Driver');

		const cleanBtn = buttonIn(warning, 'Nettoyer')!;
		expect(cleanBtn).toBeDefined();
		flushReact(() => cleanBtn.click());
		await settle();

		expect(ipc.computerUseFixDuplicates).toHaveBeenCalledTimes(1);
		expect(target.querySelector('[data-testid="duplicate-copies-warning"]')).toBeNull();
	});

	it('uses singular wording for a single duplicate copy', async () => {
		await open(status({ state: 'ready', enabled: true, duplicate_copies: 1 }));
		const warning = target.querySelector('[data-testid="duplicate-copies-warning"]');
		expect(warning?.textContent).toContain('1 autre copie de Cua Driver');
	});
});

describe('the grants read again when the window comes back', () => {
	it('reads the status once on mount, and again on each focus of the window', async () => {
		await open(status({ state: 'ready', enabled: true, accessibility: 'missing' }));
		expect(ipc.computerUseStatus).toHaveBeenCalledTimes(1);

		vi.mocked(ipc.computerUseStatus).mockResolvedValue(status({ state: 'ready', enabled: true, accessibility: 'granted' }));
		flushReact(() => window.dispatchEvent(new Event('focus')));
		await settle();

		expect(ipc.computerUseStatus).toHaveBeenCalledTimes(2);
		expect(row('accessibility')?.textContent).toContain('Autorisée');
		expect(buttonIn(row('accessibility'), 'Ouvrir les Réglages')).toBeUndefined();
	});

	it('stops reading it once unmounted', async () => {
		await open(status());
		const calls = vi.mocked(ipc.computerUseStatus).mock.calls.length;
		component?.unmount();
		component = null;
		flushReact(() => window.dispatchEvent(new Event('focus')));
		await settle();
		expect(vi.mocked(ipc.computerUseStatus).mock.calls.length).toBe(calls);
	});
});

describe('the Extensions section of the settings', () => {
	const page = src('lib/features/settings/SettingsPage.tsx');
	const sectionsStart = page.indexOf('const SECTIONS: Section[] = [');
	const agentGroup = page.slice(page.indexOf("id: 'profiles'", sectionsStart), page.indexOf("id: 'usage'", sectionsStart));

	it('is a section named Extensions, showing ExtensionsSettings', () => {
		expect(page).toContain(
			`{ id: 'extensions', get label() { return ${call('Extensions')} }, icon: PlugIcon, content: ExtensionsSettings }`
		);
		expect(page).toContain("import ExtensionsSettings from './ExtensionsSettings'");
	});

	it('sits in the agent group, after Skills', () => {
		expect(agentGroup).toContain("id: 'extensions'");
		expect(agentGroup.indexOf("id: 'skills'")).toBeLessThan(agentGroup.indexOf("id: 'extensions'"));
	});

	it('comes after the basics group, so after Application', () => {
		expect(page.indexOf("id: 'application'")).toBeLessThan(page.indexOf("id: 'extensions'"));
	});
});

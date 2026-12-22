// @vitest-environment happy-dom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { setLanguage, t } from '../../src/lib/i18n/i18n';
import GeneralSettings from '../../src/lib/features/settings/GeneralSettings';
import { DEFAULT_PREFERENCES, app } from '../../src/lib/state/app';
import { flushReact, mountReact, renderHtml, type MountedComponent } from './react-test-utils';

const ipc = vi.hoisted(() => ({
	prefsSet: vi.fn().mockResolvedValue(undefined),
	permissionsDefaultGet: vi.fn().mockResolvedValue({ policy: null, error: null }),
	knownTools: vi.fn().mockResolvedValue([]),
	permissionsDefaultSet: vi.fn().mockResolvedValue(undefined),
	errorMessage: (e: unknown) => (e instanceof Error ? e.message : String(e)),
}));

vi.mock('$lib/ipc/client', () => ipc);
vi.mock('@tauri-apps/api/dialog', () => ({ open: vi.fn() }));

let target: HTMLDivElement;
let component: MountedComponent<object> | null = null;

beforeEach(() => {
	setLanguage('en');
	vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
	app.prefs = { ...DEFAULT_PREFERENCES };
	target = document.createElement('div');
	document.body.appendChild(target);
});

afterEach(() => {
	component?.unmount();
	component = null;
	target.remove();
	vi.useRealTimers();
	setLanguage('fr');
});

describe('compression level setting in GeneralSettings', () => {
	it('defaults to null in DEFAULT_PREFERENCES and displays Minimal (default)', () => {
		expect(DEFAULT_PREFERENCES.compression_level).toBeNull();
		const html = renderHtml(GeneralSettings);
		expect(html).toContain(t('settings.compressionLevel'));
		expect(html).toContain(t('settings.compressionLevelHint'));
		expect(html).toContain(t('settings.compressionMinimal'));
	});

	it('displays the selected compression level label when configured', () => {
		app.prefs = { ...DEFAULT_PREFERENCES, compression_level: 'aggressive' };
		const html = renderHtml(GeneralSettings);
		expect(html).toContain(t('settings.compressionAggressive'));

		app.prefs = { ...DEFAULT_PREFERENCES, compression_level: 'off' };
		const offHtml = renderHtml(GeneralSettings);
		expect(offHtml).toContain(t('settings.compressionOff'));
	});

	it('updates and persists compression_level via app.setPrefs', () => {
		component = mountReact(GeneralSettings, { target });
		flushReact(() => {
			app.setPrefs({ compression_level: 'aggressive' });
		});
		expect(app.prefs.compression_level).toBe('aggressive');
		vi.advanceTimersByTime(350);
		expect(ipc.prefsSet).toHaveBeenCalledWith(
			expect.objectContaining({ compression_level: 'aggressive' }),
		);
	});
});

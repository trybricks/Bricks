// Appearance: the settings page shows three groups: theme mode, app icon, and sub-agents graph
// icon options. The component is rendered as the app renders it, so the test reads the markup the user gets.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { renderHtml } from './react-test-utils';
import AppearanceSettings from '../../src/lib/features/settings/AppearanceSettings';
import { DEFAULT_PREFERENCES, app } from '../../src/lib/state/app';

const ipc = vi.hoisted(() => ({
	prefsSet: vi.fn(),
	sessionDelete: vi.fn(),
	errorMessage: (e: unknown) => (e instanceof Error ? e.message : String(e)),
}));
vi.mock('$lib/ipc/client', () => ipc);

function page(): string {
	return renderHtml(AppearanceSettings);
}

/** The radio buttons of the page, as [group name, value, checked], in the order they are shown. */
function radios(html: string): [string, string, boolean][] {
	return (html.match(/<input\b[^>]*>/g) ?? []).map((tag) => {
		const name = /\bname="([^"]*)"/.exec(tag)?.[1] ?? '';
		const value = /\bvalue="([^"]*)"/.exec(tag)?.[1] ?? '';
		// The class names mention « :checked », so only the checked attribute itself is read.
		const checked = /\bchecked\b/.test(tag.replace(/\bclass="[^"]*"/, ''));
		return [name, value, checked];
	});
}

/** The values of one radio group, in the order they are shown. */
function values(group: string, html: string): string[] {
	return radios(html)
		.filter(([name]) => name === group)
		.map(([, value]) => value);
}

beforeEach(() => {
	app.prefs = { ...DEFAULT_PREFERENCES };
});

describe('appearance settings', () => {
	it('shows three groups in order: theme, app icon, and sub-agents graph', () => {
		const html = page();
		expect(html.match(/<section\b/g)).toHaveLength(3);
		expect(html.match(/<fieldset\b/g)).toHaveLength(4);
	});

	it('offers the light, dark and system theme modes', () => {
		expect(values('theme-mode', page())).toEqual(['light', 'dark', 'system']);
	});

	it('offers the light, dark and aligned app icons', () => {
		expect(values('app-icon', page())).toEqual(['light', 'dark', 'aligned']);
	});

	it('offers brain, bricks and workflow for the main agent and state or initial for sub-agents', () => {
		const html = page();
		expect(values('graph-main-icon', html)).toEqual(['brain', 'bricks', 'workflow']);
		expect(values('graph-agent-icon', html)).toEqual(['state', 'initial']);
		expect(html).toContain('agent-relay');
	});

	it('has only radio button controls and no colour picker', () => {
		const inputs = page().match(/<input\b[^>]*>/g) ?? [];
		expect(inputs).toHaveLength(11);
		expect(inputs.every((tag) => tag.includes('type="radio"'))).toBe(true);
	});

	it('marks the saved theme mode, app icon, and graph icon choices as checked', () => {
		app.prefs = {
			...DEFAULT_PREFERENCES,
			theme: 'dark',
			app_icon: 'light',
			graph_main_icon: 'bricks',
			graph_agent_icon: 'initial',
		};
		const checked = radios(page())
			.filter(([, , isChecked]) => isChecked)
			.map(([name, value]) => `${name}=${value}`);
		expect(checked).toEqual([
			'theme-mode=dark',
			'app-icon=light',
			'graph-main-icon=bricks',
			'graph-agent-icon=initial',
		]);
	});
});

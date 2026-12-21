// @vitest-environment happy-dom
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { flushReact, mountReact, tickReact, type MountedComponent } from './react-test-utils';
import WebSearchSettings from '../../src/lib/features/settings/WebSearchSettings';
import { t } from '../../src/lib/i18n/i18n';
import type { WebSearchSettingsView } from '../../src/lib/ipc/client';

const ipc = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => {
	class Channel {
		onmessage: ((event: unknown) => void) | null = null;
	}
	return { Channel, invoke: (cmd: string, args?: unknown) => ipc.invoke(cmd, args) };
});

const src = (path: string) => readFileSync(join(process.cwd(), 'src', path), 'utf8');

const INITIAL_VIEW: WebSearchSettingsView = {
	native_web_search: true,
	provider: 'tavily',
	fallback: ['duckduckgo', 'ddg_lite'],
	providers: [
		{
			id: 'duckduckgo',
			needs_key: false,
			has_api_key: false,
			api_key: null,
			api_key_env: null,
			endpoint: 'https://html.duckduckgo.com/html/',
			mode: null,
		},
		{
			id: 'ddg_lite',
			needs_key: false,
			has_api_key: false,
			api_key: null,
			api_key_env: null,
			endpoint: 'https://lite.duckduckgo.com/lite/',
			mode: null,
		},
		{
			id: 'tavily',
			needs_key: true,
			has_api_key: true,
			api_key: 'tvly-existing-key',
			api_key_env: null,
			endpoint: 'https://api.tavily.com/search',
			mode: null,
		},
		{
			id: 'brave',
			needs_key: true,
			has_api_key: false,
			api_key: null,
			api_key_env: null,
			endpoint: 'https://api.search.brave.com/res/v1/web/search',
			mode: null,
		},
		{
			id: 'exa',
			needs_key: true,
			has_api_key: false,
			api_key: null,
			api_key_env: null,
			endpoint: 'https://api.exa.ai/search',
			mode: null,
		},
		{
			id: 'searxng',
			needs_key: false,
			has_api_key: false,
			api_key: null,
			api_key_env: null,
			endpoint: 'http://127.0.0.1:8080/search',
			mode: null,
		},
	],
	error: null,
};

let target: HTMLDivElement;
let component: MountedComponent<object> | null = null;

beforeEach(() => {
	Element.prototype.scrollIntoView ??= () => {};
	ipc.invoke.mockReset();
	ipc.invoke.mockResolvedValue(INITIAL_VIEW);
	target = document.createElement('div');
	document.body.appendChild(target);
});

afterEach(() => {
	component?.unmount();
	component = null;
	target.remove();
});

async function mountAndFlush() {
	component = mountReact(WebSearchSettings, { target });
	await tickReact();
	await tickReact();
}

function setInputValue(input: HTMLInputElement, value: string) {
	const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
	setter?.call(input, value);
	input.dispatchEvent(new Event('input', { bubbles: true }));
	input.dispatchEvent(new Event('change', { bubbles: true }));
}

async function selectPrimaryProvider(label: string) {
	const trigger = target.querySelector<HTMLButtonElement>('button[role="combobox"]');
	expect(trigger).not.toBeNull();
	flushReact(() => {
		trigger!.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }));
		trigger!.click();
	});
	await tickReact();
	const options = [...document.body.querySelectorAll<HTMLElement>('[role="option"]')];
	const option = options.find((el) => el.textContent?.trim() === label);
	expect(option).toBeDefined();
	flushReact(() => {
		option!.click();
	});
	await tickReact();
	await tickReact();
}

describe('SettingsPage registration', () => {
	it('registers webSearch in the Basics group after browser', () => {
		const page = src('lib/features/settings/SettingsPage.tsx');
		expect(page).toContain("import WebSearchSettings from './WebSearchSettings'");
		expect(page).toContain("id: 'webSearch'");
		expect(page.indexOf("id: 'browser'")).toBeLessThan(page.indexOf("id: 'webSearch'"));
	});
});

describe('WebSearchSettings', () => {
	it('only toggles native_web_search when clicking the switch itself and shows no saved banner', async () => {
		await mountAndFlush();
		expect(ipc.invoke).toHaveBeenCalledWith('web_search_settings_get', undefined);

		const labelEl = [...target.querySelectorAll('p')].find((p) =>
			p.textContent?.includes(t('settings.webSearchNativeLabel')),
		);
		expect(labelEl).toBeDefined();
		flushReact(() => {
			labelEl!.click();
		});
		await tickReact();
		expect(ipc.invoke).toHaveBeenCalledTimes(1);

		const toggle = target.querySelector<HTMLButtonElement>('button[role="switch"]');
		expect(toggle?.getAttribute('aria-checked')).toBe('true');

		ipc.invoke.mockResolvedValueOnce({ ...INITIAL_VIEW, native_web_search: false });
		flushReact(() => {
			toggle!.click();
		});
		await tickReact();
		await tickReact();

		expect(ipc.invoke).toHaveBeenLastCalledWith('web_search_settings_set', {
			patch: {
				native_web_search: false,
				provider: null,
				fallback: null,
				providers: [],
			},
		});
		expect(target.textContent).not.toContain('Web search settings saved');
	});

	it('renders the inline masked API key under Primary provider and restores saved keys when switching back', async () => {
		await mountAndFlush();
		const keyValue = target.querySelector<HTMLElement>('#web-search-api-key');
		expect(keyValue).not.toBeNull();
		expect(keyValue?.querySelectorAll('.key-reveal__dot').length).toBeGreaterThan(0);
		expect(keyValue?.textContent).toContain('tvl');
		expect(keyValue?.textContent).toContain('-key');
		expect(target.textContent).not.toContain('API keys and endpoints');

		// Switch to Brave (no key yet -> localized "No API key set" inline without invalid IPC call)
		await selectPrimaryProvider(t('settings.webSearchProviderBrave'));
		expect(ipc.invoke).toHaveBeenCalledTimes(1);
		expect(target.querySelector<HTMLInputElement>('#web-search-api-key')?.value).toBe('');
		expect(target.textContent).toContain(t('settings.webSearchNoApiKey'));

		// Paste Brave API key and blur to persist
		const updatedWithBrave: WebSearchSettingsView = {
			...INITIAL_VIEW,
			provider: 'brave',
			fallback: ['duckduckgo', 'ddg_lite'],
			providers: INITIAL_VIEW.providers.map((p) =>
				p.id === 'brave' ? { ...p, has_api_key: true, api_key: 'BSA-secret-123' } : p, // gitleaks:allow
			),
		};
		ipc.invoke.mockResolvedValueOnce(updatedWithBrave);
		const braveInput = target.querySelector<HTMLInputElement>('#web-search-api-key')!;
		flushReact(() => {
			braveInput.focus();
			setInputValue(braveInput, 'BSA-secret-123');
		});
		flushReact(() => {
			braveInput.dispatchEvent(new FocusEvent('focusout', { bubbles: true }));
		});
		await tickReact();
		await tickReact();

		expect(ipc.invoke).toHaveBeenLastCalledWith('web_search_settings_set', {
			patch: {
				native_web_search: null,
				provider: 'brave',
				fallback: ['duckduckgo', 'ddg_lite'],
				providers: [
					{ id: 'brave', api_key: 'BSA-secret-123', api_key_env: null, endpoint: null, mode: null }, // gitleaks:allow
				],
			},
		});

		// Switch to DuckDuckGo then back to Brave -> Brave's key is still restored
		const withDdg: WebSearchSettingsView = { ...updatedWithBrave, provider: 'duckduckgo' };
		ipc.invoke.mockResolvedValueOnce(withDdg);
		await selectPrimaryProvider(t('settings.webSearchProviderDuckDuckGo'));
		expect(target.querySelector('#web-search-api-key')).toBeNull();

		ipc.invoke.mockResolvedValueOnce(updatedWithBrave);
		await selectPrimaryProvider(t('settings.webSearchProviderBrave'));
		const restoredBrave = target.querySelector<HTMLElement>('#web-search-api-key');
		expect(restoredBrave?.textContent).toContain('BSA');
		expect(restoredBrave?.textContent).toContain('-123');
		expect(restoredBrave?.querySelectorAll('.key-reveal__dot').length).toBeGreaterThan(0);
	});

	it('renders numbered fallback SortableList without delete buttons and toggles fallback entries', async () => {
		await mountAndFlush();
		expect(target.querySelector('[data-testid="fallback-order-duckduckgo"]')?.textContent).toBe(
			'1',
		);
		expect(target.querySelector('[data-testid="fallback-order-ddg_lite"]')?.textContent).toBe('2');
		expect(target.textContent).not.toContain('(HTML, no key)');
		expect(target.textContent).not.toContain('(no key)');

		const deleteButtons = [...target.querySelectorAll('button')].filter((b) =>
			/remove|delete|supprimer/i.test(b.textContent ?? ''),
		);
		expect(deleteButtons).toHaveLength(0);

		const exaToggle = target.querySelector<HTMLButtonElement>(
			`button[role="checkbox"][aria-label*="${t('settings.webSearchProviderExa')}"]`,
		);
		expect(exaToggle?.disabled).toBe(true);
		expect(target.querySelector('[data-slot="sortable-list-inactive"]')?.textContent).not.toContain(
			'–',
		);

		const ddgLiteToggle = target.querySelector<HTMLButtonElement>(
			'button[role="checkbox"][aria-label*="DuckDuckGo Lite"]',
		);
		expect(ddgLiteToggle).not.toBeNull();

		ipc.invoke.mockResolvedValueOnce({ ...INITIAL_VIEW, fallback: ['duckduckgo'] });
		flushReact(() => {
			ddgLiteToggle!.click();
		});
		await tickReact();
		await tickReact();

		expect(ipc.invoke).toHaveBeenLastCalledWith('web_search_settings_set', {
			patch: {
				native_web_search: null,
				provider: 'tavily',
				fallback: ['duckduckgo'],
				providers: [],
			},
		});
	});
});

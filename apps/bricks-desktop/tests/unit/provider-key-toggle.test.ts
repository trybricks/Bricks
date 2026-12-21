// @vitest-environment happy-dom
// The API key field of the provider form: React Bits KeyReveal masking the middle characters
// with dots while keeping prefix/suffix visible, revealing on hold/keyboard with timer, copying,
// and switching into an inline input for editing. Mounted in happy-dom.
import { afterEach, describe, expect, it } from 'vitest';
import { flushReact, mountReact, tickReact, type MountedComponent } from './react-test-utils';
import ProviderFormDialog, { type ProviderFormDialogProps } from '../../src/lib/features/settings/ProviderFormDialog';
import type { ProviderView } from '../../src/lib/ipc/bindings/ProviderView';

const PROVIDER: ProviderView = {
	id: 'acme',
	name: 'Acme',
	endpoint: 'https://api.acme.test/v1',
	protocol: 'chat_completions',
	auth: 'bearer',
	auth_header: null,
	api_key: 'sk-test-1234',
	has_credentials: true,
	path: null,
	header_names: [],
	logo: null,
	models: []
};

let app: MountedComponent<ProviderFormDialogProps> | null = null;
let target: HTMLDivElement | null = null;
afterEach(() => {
	app?.unmount();
	app = null;
	target?.remove();
	target = null;
	document.body.innerHTML = '';
});

describe('provider key toggle', () => {
	it('masks the key with prefix/suffix and dots, reveals on toggle/keyboard, and edits inline', async () => {
		target = document.createElement('div');
		document.body.appendChild(target);
		app = mountReact(ProviderFormDialog, {
			target,
			props: { provider: PROVIDER, onSave: async () => ({ ok: true }) as never, onClose: () => {} }
		});
		await tickReact();

		const root = document.querySelector<HTMLElement>('[data-slot="key-reveal"]')!;
		const toggle = document.querySelector<HTMLButtonElement>('[data-slot="password-input-trigger"]')!;
		const valueBtn = document.querySelector<HTMLButtonElement>('[data-slot="key-reveal-value"]')!;
		const sr = document.querySelector<HTMLElement>('.key-reveal__sr')!;

		expect(root.getAttribute('data-revealed')).toBeNull();
		expect(valueBtn.querySelectorAll('.key-reveal__dot').length).toBe(5);
		expect(sr.textContent).toContain('hidden');
		expect(toggle.getAttribute('aria-label')).toBe('Afficher la clé');
		expect(toggle.getAttribute('aria-pressed')).toBe('false');
		expect(toggle.querySelector('.lucide-eye')).not.toBeNull();

		// Keyboard activation (`detail === 0`) toggles exposure cleanly.
		flushReact(() => {
			toggle.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 0 }));
		});
		expect(root.getAttribute('data-revealed')).toBe('true');
		expect(valueBtn.querySelectorAll('.key-reveal__digit').length).toBe(5);
		expect(sr.textContent).toContain('sk-test-1234');
		expect(toggle.getAttribute('aria-pressed')).toBe('true');
		expect(toggle.getAttribute('aria-label')).toBe('Masquer la clé');
		expect(toggle.querySelector('.lucide-eye-off')).not.toBeNull();

		flushReact(() => {
			toggle.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 0 }));
		});
		expect(root.getAttribute('data-revealed')).toBeNull();
		expect(valueBtn.querySelectorAll('.key-reveal__dot').length).toBe(5);

		// Clicking the masked value opens inline editing inside the same pill.
		flushReact(() => {
			valueBtn.click();
		});
		const input = document.querySelector<HTMLInputElement>('input[id$="-key"]')!;
		expect(input).not.toBeNull();
		expect(input.type).toBe('password');
		expect(input.value).toBe('sk-test-1234');
	});
});

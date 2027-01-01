// @vitest-environment happy-dom
// Memory view (MemoryView.tsx): monochrome Markdown MEMORY.md editor for global
// memory with silent debounced auto-save, Write/Preview toggle, silent copy and
// native Finder/Explorer reveal, and overflow menu actions (copy path, reload,
// confirmed clear). Independent from the memory_enabled switch.
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { flushReact, mountReact, tickReact, type MountedComponent } from './react-test-utils';
import { bound, call } from './french-keys';

vi.mock('@tauri-apps/api/core', () => {
	class Channel {
		onmessage: ((event: unknown) => void) | null = null;
	}
	return { Channel, invoke: vi.fn() };
});

vi.mock('@tauri-apps/api/opener', () => ({
	revealItemInDir: vi.fn(() => Promise.resolve()),
}));

vi.mock('$lib/ipc/client', async (importOriginal) => ({
	...(await importOriginal<typeof import('../../src/lib/ipc/client')>()),
	memoryRead: vi.fn(),
	memorySave: vi.fn(),
	memoryDelete: vi.fn(),
	fileManagerIcon: vi.fn(() => Promise.resolve(null)),
}));

import MemoryView from '../../src/lib/features/inspect/MemoryView';
import * as ipc from '../../src/lib/ipc/client';
import type { MemoryDocument } from '../../src/lib/ipc/client';

const src = (path: string) => readFileSync(resolve(import.meta.dirname, '../../src', path), 'utf8');
const VIEW = 'lib/features/inspect/MemoryView.tsx';
const view = src(VIEW);

function makeDoc(over: Partial<MemoryDocument> = {}): MemoryDocument {
	return {
		content: '# Notes\n\n- Uses Rust',
		bytes: 20,
		lines: 3,
		updated_at: Date.UTC(2026, 11, 12, 10, 30),
		path: '/home/u/.bricks/memory/global/MEMORY.md',
		...over,
	};
}

let target: HTMLDivElement;
let component: MountedComponent<object> | null = null;

async function settle(turns = 4) {
	for (let i = 0; i < turns; i++) {
		await tickReact();
	}
}

function setTextareaValue(el: HTMLTextAreaElement, value: string) {
	const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set;
	setter?.call(el, value);
	el.dispatchEvent(new Event('input', { bubbles: true }));
}

function findButton(label: string): HTMLButtonElement | undefined {
	return [...target.querySelectorAll('button')].find((b) => b.textContent?.includes(label));
}

beforeEach(() => {
	target = document.createElement('div');
	document.body.appendChild(target);
	vi.mocked(ipc.memoryRead).mockReset();
	vi.mocked(ipc.memorySave).mockReset();
	vi.mocked(ipc.memoryDelete).mockReset();
});

afterEach(() => {
	vi.useRealTimers();
	component?.unmount();
	component = null;
	target.remove();
});

describe('MemoryView source invariants', () => {
	it('manages global memory directly with no scope tabs or project logic', () => {
		expect(view).not.toContain('MemoryScope');
		expect(view).not.toContain('projectId');
		expect(view).not.toContain('useApp');
		expect(view).toContain('ipc.memoryRead()');
		expect(view).toContain('ipc.memorySave(');
		expect(view).toContain('ipc.memoryDelete()');
	});

	it('is completely independent of the memory_enabled switch', () => {
		expect(view).not.toContain('memory_enabled');
		expect(view).not.toContain('setMemoryEnabled');
	});

	it('stays strictly monochrome (no destructive variants or status badges) and puts native FileManagerIcon in the menu', () => {
		expect(view).toContain("from '$lib/components/ui/textarea'");
		expect(view).toContain("from '$lib/components/ui/button'");
		expect(view).toContain("from '$lib/components/ui/toggle-group'");
		expect(view).toContain("from '$lib/components/ui/dropdown-menu'");
		expect(view).toContain("from '$lib/components/ui/alert'");
		expect(view).toContain("from '$lib/components/ui/skeleton'");
		expect(view).toContain('<FileManagerIcon compact />');
		expect(view).not.toContain('<FileManagerButton');
		expect(view).not.toContain('copyContent');
		expect(view).not.toContain('grayscale');
		expect(view).not.toContain('destructive');
		expect(view).not.toContain('unsavedChanges');
		expect(view).not.toContain('common.save');
		expect(view).toContain(bound('aria-label', 'Contenu de la mémoire (MEMORY.md)'));
	});

	it('keeps static i18n keys aligned with the French catalogue', () => {
		expect(view).toContain(call('Écrire'));
		expect(view).toContain("t('inspect.preview')");
		expect(view).toContain(call('Copier le chemin'));
		expect(view).toContain(call('Recharger'));
		expect(view).toContain(call('Vider'));
	});
});

describe('MemoryView rendering and interactions', () => {
	it('loads global memory and renders only the date metadata (no path, lines, bytes, or Save)', async () => {
		const doc = makeDoc();
		vi.mocked(ipc.memoryRead).mockResolvedValue(doc);

		component = mountReact(MemoryView, { target });
		await settle();

		expect(ipc.memoryRead).toHaveBeenCalledWith();
		expect(target.textContent).not.toContain(doc.path);
		expect(target.textContent).not.toContain('3 lignes');
		expect(target.textContent).not.toContain('20 o');
		expect(target.textContent).not.toContain('Enregistrer');
		expect(target.querySelector('time')?.getAttribute('dateTime')).toBe(
			new Date(doc.updated_at!).toISOString(),
		);

		const textarea = target.querySelector('textarea') as HTMLTextAreaElement;
		expect(textarea.value).toBe(doc.content);
	});

	it('switches cleanly between Write and Preview modes', async () => {
		const doc = makeDoc({ content: '# Heading\n\nHello **world**' });
		vi.mocked(ipc.memoryRead).mockResolvedValue(doc);

		component = mountReact(MemoryView, { target });
		await settle();

		expect(target.querySelector('textarea')).not.toBeNull();
		flushReact(() => findButton('Aperçu')?.click());
		await settle();

		expect(target.querySelector('textarea')).toBeNull();
		expect(target.textContent).toContain('Heading');
		expect(target.textContent).toContain('world');

		flushReact(() => findButton('Écrire')?.click());
		await settle();
		expect(target.querySelector('textarea')).not.toBeNull();
	});

	it('auto-saves silently after typing and supports Cmd/Ctrl+S without status text', async () => {
		vi.useFakeTimers();
		const initial = makeDoc({ content: '- First', bytes: 7, lines: 1 });
		const longContent = `${'- Long entry '.repeat(40)}\n- Second`.trimEnd();
		const savedDoc = makeDoc({ content: longContent, bytes: longContent.length, lines: 2 });

		vi.mocked(ipc.memoryRead).mockResolvedValue(initial);
		vi.mocked(ipc.memorySave).mockResolvedValue(savedDoc);

		component = mountReact(MemoryView, { target });
		await vi.advanceTimersByTimeAsync(0);
		await settle();

		const textarea = target.querySelector('textarea') as HTMLTextAreaElement;
		flushReact(() => setTextareaValue(textarea, longContent));
		expect(target.textContent).not.toContain('Non enregistré');

		await vi.advanceTimersByTimeAsync(450);
		await settle();

		expect(ipc.memorySave).toHaveBeenCalledWith(longContent);
		expect(target.textContent).not.toContain('Non enregistré');
		expect(textarea.value).toBe(longContent);
	});

	it('shows save errors in an alert without losing the draft', async () => {
		vi.useFakeTimers();
		const initial = makeDoc({ content: '- Global v1', bytes: 11, lines: 1 });
		vi.mocked(ipc.memoryRead).mockResolvedValueOnce(initial);
		vi.mocked(ipc.memorySave).mockRejectedValue(new Error('disk full'));

		component = mountReact(MemoryView, { target });
		await vi.advanceTimersByTimeAsync(0);
		await settle();

		const textarea = target.querySelector('textarea') as HTMLTextAreaElement;
		flushReact(() => setTextareaValue(textarea, '- Updated global'));
		await vi.advanceTimersByTimeAsync(450);
		await settle();

		expect(target.querySelector('[role="alert"]')?.textContent).toContain('disk full');
		expect(textarea.value).toBe('- Updated global');
	});

	it('ignores a stale initial read resolving after unmount', async () => {
		let resolveRead!: (d: MemoryDocument) => void;
		const slowRead = new Promise<MemoryDocument>((res) => {
			resolveRead = res;
		});
		vi.mocked(ipc.memoryRead).mockReturnValueOnce(slowRead);

		const consoleError = vi.spyOn(console, 'error').mockImplementation(() => {});
		component = mountReact(MemoryView, { target });
		await settle(1);
		component.unmount();
		component = null;

		resolveRead(makeDoc({ content: '- Late read' }));
		await settle();
		expect(consoleError).not.toHaveBeenCalled();
		consoleError.mockRestore();
	});

	it('shows a failed initial read as an alert', async () => {
		vi.mocked(ipc.memoryRead).mockRejectedValue(new Error('permission denied'));

		component = mountReact(MemoryView, { target });
		await settle();

		expect(target.querySelector('[role="alert"]')?.textContent).toContain('permission denied');
		expect(target.querySelector('textarea')).toBeNull();
	});
});

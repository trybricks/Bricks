// @vitest-environment happy-dom
// Memory view (MemoryView.tsx): Markdown MEMORY.md editor for global memory,
// independent from the memory_enabled switch, race-safe loading, dirty tracking,
// Cmd/Ctrl+S save without a 280-char limit, reload, and confirmed clearing.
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

vi.mock('$lib/ipc/client', async (importOriginal) => ({
	...(await importOriginal<typeof import('../../src/lib/ipc/client')>()),
	memoryRead: vi.fn(),
	memorySave: vi.fn(),
	memoryDelete: vi.fn(),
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
	component?.unmount();
	component = null;
	target.remove();
});

describe('MemoryView source invariants', () => {
	it('manages global memory directly with no scope tabs or project logic', () => {
		expect(view).not.toContain('Tabs');
		expect(view).not.toContain('MemoryScope');
		expect(view).not.toContain('projectId');
		expect(view).not.toContain('useApp');
		expect(view).toContain('ipc.memoryRead()');
		expect(view).toContain('ipc.memorySave(draft)');
		expect(view).toContain('ipc.memoryDelete()');
	});

	it('is completely independent of the memory_enabled switch', () => {
		expect(view).not.toContain('memory_enabled');
		expect(view).not.toContain('setMemoryEnabled');
	});

	it('uses shadcn UI primitives, lucide-react icons, and no 280-char limit or paginated notes', () => {
		expect(view).toContain("from '$lib/components/ui/textarea'");
		expect(view).toContain("from '$lib/components/ui/button'");
		expect(view).toContain("from '$lib/components/ui/button-group'");
		expect(view).toContain("from '$lib/components/ui/alert'");
		expect(view).toContain("from '$lib/components/ui/skeleton'");
		expect(view).toMatch(/from 'lucide-react'/);
		expect(view).not.toContain('NOTE_MAX_CHARS');
		expect(view).not.toContain('maxLength');
		expect(view).not.toContain('memoryEntries');
		expect(view).not.toContain('memoryUpdateNote');
		expect(view).not.toContain('memoryDeleteEntry');
		expect(view).toContain(bound('aria-label', 'Contenu de la mémoire (MEMORY.md)'));
	});
});

describe('MemoryView rendering and interactions', () => {
	it('loads global memory and renders path, stats, timestamp, and content', async () => {
		const doc = makeDoc();
		vi.mocked(ipc.memoryRead).mockResolvedValue(doc);

		component = mountReact(MemoryView, { target });
		await settle();

		expect(ipc.memoryRead).toHaveBeenCalledWith();
		expect(target.textContent).toContain(doc.path);
		expect(target.textContent).toContain('3 lignes');
		expect(target.textContent).toContain('20 o');
		expect(target.querySelector('time')?.getAttribute('dateTime')).toBe(new Date(doc.updated_at!).toISOString());

		const textarea = target.querySelector('textarea') as HTMLTextAreaElement;
		expect(textarea.value).toBe(doc.content);
		expect(findButton('Enregistrer')?.disabled).toBe(true);
		expect(findButton('Vider')?.disabled).toBe(false);
	});

	it('renders the empty state hint when global memory is empty', async () => {
		vi.mocked(ipc.memoryRead).mockResolvedValue(
			makeDoc({
				content: '',
				bytes: 0,
				lines: 0,
				updated_at: null,
			}),
		);

		component = mountReact(MemoryView, { target });
		await settle();

		expect(target.textContent).toContain('0 ligne');
		expect(target.textContent).toContain('0 o');
		expect(target.querySelector('time')).toBeNull();
		expect(target.textContent).toContain(
			'Ce fichier MEMORY.md est vide. Ajoutez des notes en Markdown ou laissez Bricks le mettre à jour lors des prochaines exécutions.',
		);
		expect(findButton('Vider')?.disabled).toBe(true);
	});

	it('tracks dirty state, saves long Markdown content, and supports Cmd/Ctrl+S', async () => {
		const initial = makeDoc({ content: '- First', bytes: 7, lines: 1 });
		const longContent = `${'- Long entry '.repeat(40)}\n- Second`.trimEnd();
		expect(longContent.length).toBeGreaterThan(280);
		const savedDoc = makeDoc({ content: longContent, bytes: longContent.length, lines: 2 });

		vi.mocked(ipc.memoryRead).mockResolvedValue(initial);
		vi.mocked(ipc.memorySave).mockResolvedValue(savedDoc);

		component = mountReact(MemoryView, { target });
		await settle();

		const textarea = target.querySelector('textarea') as HTMLTextAreaElement;
		flushReact(() => setTextareaValue(textarea, longContent));
		await settle(2);

		expect(target.textContent).toContain('Non enregistré');
		expect(findButton('Enregistrer')?.disabled).toBe(false);

		flushReact(() => {
			textarea.dispatchEvent(new KeyboardEvent('keydown', { key: 's', metaKey: true, bubbles: true }));
		});
		await settle();

		expect(ipc.memorySave).toHaveBeenCalledWith(longContent);
		expect(target.textContent).not.toContain('Non enregistré');
		expect(findButton('Enregistrer')?.disabled).toBe(true);
		expect(textarea.value).toBe(longContent);
	});

	it('reloads from disk and discards unsaved draft edits', async () => {
		const initial = makeDoc({ content: '- Disk v1', bytes: 9, lines: 1 });
		const diskV2 = makeDoc({ content: '- Disk v2', bytes: 9, lines: 1 });
		vi.mocked(ipc.memoryRead).mockResolvedValueOnce(initial).mockResolvedValueOnce(diskV2);

		component = mountReact(MemoryView, { target });
		await settle();

		const textarea = target.querySelector('textarea') as HTMLTextAreaElement;
		flushReact(() => setTextareaValue(textarea, '- Unsaved edit'));
		await settle(2);
		expect(target.textContent).toContain('Non enregistré');

		flushReact(() => findButton('Recharger')?.click());
		await settle();

		expect(ipc.memoryRead).toHaveBeenCalledTimes(2);
		expect(textarea.value).toBe('- Disk v2');
		expect(target.textContent).not.toContain('Non enregistré');
	});

	it('requires confirmation before clearing and clears on confirm', async () => {
		const doc = makeDoc();
		vi.mocked(ipc.memoryRead).mockResolvedValue(doc);
		vi.mocked(ipc.memoryDelete).mockResolvedValue(undefined);

		component = mountReact(MemoryView, { target });
		await settle();

		flushReact(() => findButton('Vider')?.click());
		await settle(2);
		expect(ipc.memoryDelete).not.toHaveBeenCalled();

		flushReact(() => findButton('Annuler')?.click());
		await settle(2);
		expect(ipc.memoryDelete).not.toHaveBeenCalled();
		expect(findButton('Vider')).toBeDefined();

		flushReact(() => findButton('Vider')?.click());
		await settle(2);
		flushReact(() => findButton('Supprimer')?.click());
		await settle();

		expect(ipc.memoryDelete).toHaveBeenCalledWith();
		const textarea = target.querySelector('textarea') as HTMLTextAreaElement;
		expect(textarea.value).toBe('');
		expect(target.textContent).toContain('0 ligne');
		expect(target.textContent).toContain(doc.path);
	});

	it('shows save errors in an alert without losing the draft', async () => {
		const initial = makeDoc({ content: '- Global v1', bytes: 11, lines: 1 });
		vi.mocked(ipc.memoryRead).mockResolvedValueOnce(initial);
		vi.mocked(ipc.memorySave).mockRejectedValue(new Error('disk full'));

		component = mountReact(MemoryView, { target });
		await settle();

		const textarea = target.querySelector('textarea') as HTMLTextAreaElement;
		flushReact(() => setTextareaValue(textarea, '- Updated global'));
		await settle(2);
		flushReact(() => findButton('Enregistrer')?.click());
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

	it('keeps static i18n keys aligned with the French catalogue', () => {
		expect(view).toContain(call('Recharger'));
		expect(view).toContain(call('Enregistrer'));
		expect(view).toContain(call('Vider'));
		expect(view).toContain(call('Non enregistré'));
	});
});

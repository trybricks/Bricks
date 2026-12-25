// @vitest-environment happy-dom
// Memory view (MemoryView.tsx): Markdown MEMORY.md editor per scope (project / global),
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
import type { MemoryDocument, Project } from '../../src/lib/ipc/client';
import { app } from '../../src/lib/state/app';

const src = (path: string) => readFileSync(resolve(import.meta.dirname, '../../src', path), 'utf8');
const VIEW = 'lib/features/inspect/MemoryView.tsx';
const view = src(VIEW);

const PROJECT: Project = {
	id: 'p-demo',
	name: 'Demo',
	folders: ['/work/demo'],
	added_at: 0,
	last_opened_at: 0,
	missing: false,
	chats: false,
};

const CHATS_PROJECT: Project = {
	id: 'chats',
	name: 'Conversations',
	folders: [],
	added_at: 0,
	last_opened_at: 0,
	missing: false,
	chats: true,
};

function makeDoc(over: Partial<MemoryDocument> = {}): MemoryDocument {
	return {
		content: '# Notes\n\n- Uses Rust',
		bytes: 20,
		lines: 3,
		updated_at: Date.UTC(2026, 11, 12, 10, 30),
		path: '/home/u/.bricks/memory/projects/p-demo/MEMORY.md',
		...over,
	};
}

let target: HTMLDivElement;
let component: MountedComponent<{ args: Record<string, string | boolean | undefined> }> | null = null;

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

function switchTab(label: string) {
	const tab = [...target.querySelectorAll('[role="tab"]')].find((el) => el.textContent?.includes(label));
	if (!tab) throw new Error(`missing tab ${label}`);
	flushReact(() => {
		tab.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 0 }));
		tab.dispatchEvent(new MouseEvent('click', { bubbles: true, button: 0 }));
	});
}

beforeEach(() => {
	target = document.createElement('div');
	document.body.appendChild(target);
	app.projects = [PROJECT, CHATS_PROJECT];
	app.currentProjectId = PROJECT.id;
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
	it('keeps scope rules and filters out the built-in chats project', () => {
		expect(view).toContain(
			"const defaultScope: MemoryScope = args.scope === 'global' || !project ? 'global' : 'project'",
		);
		expect(view).toContain("scope === 'project' ? projectId : null");
		expect(view).toMatch(/<TabsTrigger value="project" disabled=\{!project\}>\s*\{t\('common\.project'\)\}\s*<\/TabsTrigger>/);
		expect(view).toContain('const project = app.currentProject && !app.currentProject.chats ? app.currentProject : null');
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
		expect(view).toContain("from '$lib/components/ui/tabs'");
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
	it('loads the project scope when a real project is open and renders path, stats, timestamp, and content', async () => {
		const doc = makeDoc();
		vi.mocked(ipc.memoryRead).mockResolvedValue(doc);

		component = mountReact(MemoryView, { target, props: { args: { scope: 'project' } } });
		await settle();

		expect(ipc.memoryRead).toHaveBeenCalledWith('project', PROJECT.id);
		expect(target.textContent).toContain(doc.path);
		expect(target.textContent).toContain('3 lignes');
		expect(target.textContent).toContain('20 o');
		expect(target.querySelector('time')?.getAttribute('dateTime')).toBe(new Date(doc.updated_at!).toISOString());

		const textarea = target.querySelector('textarea') as HTMLTextAreaElement;
		expect(textarea.value).toBe(doc.content);
		expect(findButton('Enregistrer')?.disabled).toBe(true);
		expect(findButton('Vider')?.disabled).toBe(false);
	});

	it('defaults to global and disables the project tab when no project or only the chats project is open', async () => {
		app.currentProjectId = CHATS_PROJECT.id;
		vi.mocked(ipc.memoryRead).mockResolvedValue(
			makeDoc({
				content: '',
				bytes: 0,
				lines: 0,
				updated_at: null,
				path: '/home/u/.bricks/memory/global/MEMORY.md',
			}),
		);

		component = mountReact(MemoryView, { target, props: { args: { scope: 'project' } } });
		await settle();

		expect(ipc.memoryRead).toHaveBeenCalledWith('global', null);
		const projectTab = [...target.querySelectorAll('[role="tab"]')].find((el) =>
			el.textContent?.includes('Projet'),
		) as HTMLButtonElement;
		expect(projectTab.disabled).toBe(true);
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

		component = mountReact(MemoryView, { target, props: { args: { scope: 'project' } } });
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

		expect(ipc.memorySave).toHaveBeenCalledWith('project', PROJECT.id, longContent);
		expect(target.textContent).not.toContain('Non enregistré');
		expect(findButton('Enregistrer')?.disabled).toBe(true);
		expect(textarea.value).toBe(longContent);
	});

	it('reloads from disk and discards unsaved draft edits', async () => {
		const initial = makeDoc({ content: '- Disk v1', bytes: 9, lines: 1 });
		const diskV2 = makeDoc({ content: '- Disk v2', bytes: 9, lines: 1 });
		vi.mocked(ipc.memoryRead).mockResolvedValueOnce(initial).mockResolvedValueOnce(diskV2);

		component = mountReact(MemoryView, { target, props: { args: { scope: 'project' } } });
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

		component = mountReact(MemoryView, { target, props: { args: { scope: 'project' } } });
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

		expect(ipc.memoryDelete).toHaveBeenCalledWith('project', PROJECT.id);
		const textarea = target.querySelector('textarea') as HTMLTextAreaElement;
		expect(textarea.value).toBe('');
		expect(target.textContent).toContain('0 ligne');
		expect(target.textContent).toContain(doc.path);
	});

	it('shows load and save errors in alerts and drops stale responses on scope switch', async () => {
		let resolveProject!: (d: MemoryDocument) => void;
		const slowProject = new Promise<MemoryDocument>((res) => {
			resolveProject = res;
		});
		const globalDoc = makeDoc({
			content: '- Global rule',
			bytes: 13,
			lines: 1,
			path: '/home/u/.bricks/memory/global/MEMORY.md',
		});

		vi.mocked(ipc.memoryRead)
			.mockReturnValueOnce(slowProject)
			.mockResolvedValueOnce(globalDoc);

		component = mountReact(MemoryView, { target, props: { args: { scope: 'project' } } });
		await settle(2);

		// While project read is still pending, switch to Global.
		switchTab('Globale');
		await settle();

		const textarea = target.querySelector('textarea') as HTMLTextAreaElement;
		expect(textarea.value).toBe('- Global rule');

		// Resolving the stale project read must not overwrite Global.
		resolveProject(makeDoc({ content: '- Stale project' }));
		await settle();
		expect(textarea.value).toBe('- Global rule');

		// Save failure shows an alert without losing the draft.
		vi.mocked(ipc.memorySave).mockRejectedValue(new Error('disk full'));
		flushReact(() => setTextareaValue(textarea, '- Updated global'));
		await settle(2);
		flushReact(() => findButton('Enregistrer')?.click());
		await settle();

		expect(target.querySelector('[role="alert"]')?.textContent).toContain('disk full');
		expect(textarea.value).toBe('- Updated global');
	});

	it('shows a failed initial read as an alert', async () => {
		vi.mocked(ipc.memoryRead).mockRejectedValue(new Error('permission denied'));

		component = mountReact(MemoryView, { target, props: { args: { scope: 'global' } } });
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

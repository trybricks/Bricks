// @vitest-environment happy-dom
// Redesigned `+` menu, single-line `/` command + skills palette, and bold bottom skill indicator.
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { act, createElement } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { flushReact, mountReact, tickReact, type MountedComponent } from './react-test-utils';
import { TooltipProvider } from '../../src/lib/components/ui/tooltip';
import Composer from '../../src/lib/features/composer/Composer';
import CommandPalette from '../../src/lib/features/commands/CommandPalette';
import type { SlashCommandInfo } from '../../src/lib/ipc/bindings/SlashCommandInfo';
import type { PaletteItem } from '../../src/lib/features/commands/palette';
import { slashRegistry } from '../../src/lib/features/commands/slash-registry';
import { setLanguage, t } from '../../src/lib/i18n/i18n';
import { SCHEMA_VERSION, type ModelChoice } from '../../src/lib/ipc/engine';
import { app } from '../../src/lib/state/app';
import { Conversation } from '../../src/lib/state/conversation';
import { ui } from '../../src/lib/state/ui';
import { MODEL, PROJECT_ID, T0, openedSession } from './fixtures';

const ipc = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', async (importOriginal) => {
	const actual = await importOriginal<typeof import('@tauri-apps/api/core')>();
	class Channel {
		onmessage: ((event: unknown) => void) | null = null;
	}
	return {
		...actual,
		Channel,
		invoke: (cmd: string, args?: unknown) => ipc.invoke(cmd, args),
	};
});
vi.mock('@tauri-apps/api/dialog', () => ({ open: vi.fn() }));
vi.mock('@tauri-apps/api/opener', () => ({ openUrl: vi.fn() }));

const readSrc = (rel: string) =>
	readFileSync(resolve(import.meta.dirname, '../../src', rel), 'utf8');

const COMMANDS: SlashCommandInfo[] = [
	{
		name: 'browser',
		aliases: [],
		args: '[task]',
		description: 'Invoke the browser agent for web tasks',
		description_fr: 'Invoquer l’agent navigateur pour des tâches web',
	},
	{
		name: 'model',
		aliases: ['m'],
		args: '[provider/model [profile]]',
		description: 'choose the model and reasoning profile',
		description_fr: 'choisir le modèle et le profil de raisonnement',
	},
	{
		name: 'compact',
		aliases: [],
		args: '',
		description: 'summarise the context now',
		description_fr: 'résumer le contexte maintenant',
	},
];

function setupApp(conv: Conversation | null = null) {
	app.projects = [
		{
			id: PROJECT_ID,
			name: 'Demo',
			folders: ['/work/demo'],
			added_at: T0,
			last_opened_at: T0,
			missing: false,
			chats: false,
		},
	];
	app.currentProjectId = PROJECT_ID;
	app.models = [
		{
			selection: MODEL,
			name: 'Claude Test',
			provider: 'anthropic',
			profiles: [],
			default_profile: null,
			max_input_tokens: 180_000,
			input: ['text'],
			priced: false,
		} satisfies ModelChoice,
	];
	app.conversations.clear();
	if (conv) {
		app.conversations.set(conv.sessionId, conv);
		app.currentSessionId = conv.sessionId;
	} else {
		app.currentSessionId = null;
	}
	app.setRightView('home');
}

function mountComposer(conv: Conversation | null) {
	const target = document.createElement('div');
	document.body.appendChild(target);
	const Wrapper = ({ conversation }: { conversation: Conversation | null }) =>
		createElement(TooltipProvider, null, createElement(Composer, { conversation }));
	const mounted = mountReact(Wrapper, { target, props: { conversation: conv } });
	return { target, mounted };
}

function setEditorText(editor: HTMLElement, value: string) {
	editor.focus();
	const instance = (editor as HTMLElement & { editor?: { commands: { setContent: (content: unknown, opts?: { emitUpdate?: boolean }) => boolean; focus: (pos?: string) => boolean }; state: { doc: { content: { size: number } } } } }).editor;
	if (!instance) throw new Error('Tiptap editor instance not found');
	const lines = value.split('\n');
	instance.commands.setContent(
		{
			type: 'doc',
			content: lines.map((line) =>
				line ? { type: 'paragraph', content: [{ type: 'text', text: line }] } : { type: 'paragraph' },
			),
		},
		{ emitUpdate: true },
	);
	instance.commands.focus('end');
}

function appendTextAtEnd(editor: HTMLElement, text: string) {
	editor.focus();
	const instance = (editor as HTMLElement & { editor?: { commands: { focus: (pos?: string) => boolean; insertContent: (content: string) => boolean } } }).editor;
	if (!instance) throw new Error('Tiptap editor instance not found');
	instance.commands.focus('end');
	instance.commands.insertContent(text);
}

describe('Composer `+` menu, `/` palette + skills, and bold skills indicator', () => {
	let mounted: MountedComponent<object> | null = null;
	let target: HTMLElement | null = null;

	beforeEach(() => {
		setLanguage('en');
		slashRegistry.state = { status: 'ready', commands: COMMANDS };
		ipc.invoke.mockReset();
		ipc.invoke.mockImplementation((cmd: string) => {
			if (cmd === 'slash_commands') return Promise.resolve(COMMANDS);
			if (cmd === 'skills_catalog') {
				return Promise.resolve({
					listing: {
						generation: 1,
						project_decision: 'allowed',
						entries: [
							{ name: 'pdf-reader', source: 'user', state: 'available', description: 'Read PDF documents' },
							{ name: 'pending-skill', source: 'project', state: 'pending_approval', description: 'Needs trust' },
							{ name: 'commit', source: 'built_in', state: 'active', description: 'Create git commits' },
						],
						total: 3,
						page: 0,
						catalog_omitted: 0,
					},
				});
			}
			return Promise.resolve(undefined);
		});
	});

	afterEach(() => {
		mounted?.unmount();
		mounted = null;
		target?.remove();
		target = null;
		document.body.innerHTML = '';
	});

	it('updates AttachMenu, SkillPicker, and MentionPalette styling with browser, @mention, skills, and /commands triggers', () => {
		const attachSrc = readSrc('lib/features/composer/AttachMenu.tsx');
		expect(attachSrc).toContain('min-w-44 rounded-xl p-1 shadow-float');
		expect(attachSrc).toContain('sideOffset={8}');
		expect(attachSrc).toContain('h-7 gap-2 rounded-md px-2 text-xs');
		expect(attachSrc).not.toContain('DropdownMenuSeparator');
		expect(attachSrc).not.toMatch(/text-(sky|amber|emerald|violet)-500/);
		expect(attachSrc).toContain('GlobeIcon');
		expect(attachSrc).toContain('AtSignIcon');
		expect(attachSrc).toContain('SparklesIcon');
		expect(attachSrc).toContain('SlashIcon');
		expect(attachSrc).toContain('onBrowser');
		expect(attachSrc).toContain('onInsertToken');
		expect(attachSrc).toContain('onOpenSkills');
		expect(attachSrc).toContain("t('composer.mentionFile')");
		expect(attachSrc).toContain("t('composer.useSkill')");
		expect(attachSrc).toContain("t('composer.runCommand')");

		const skillPickerSrc = readSrc('lib/features/composer/SkillPicker.tsx');
		expect(skillPickerSrc).toContain('rounded-xl border bg-popover');

		const mentionPaletteSrc = readSrc('lib/features/composer/MentionPalette.tsx');
		expect(mentionPaletteSrc).toContain('mention-deck__menu');
		expect(mentionPaletteSrc).not.toContain('font-mono');
	});

	it('renders CommandPalette with single-line rows, colored icons, short names, and no args or alias badges', () => {
		const container = document.createElement('div');
		document.body.appendChild(container);
		target = container;
		const description = 'Read and extract structured content from a range of PDF documents';
		const items: PaletteItem[] = [
			{ kind: 'command', cmd: COMMANDS[0] },
			{ kind: 'command', cmd: COMMANDS[1] },
			{ kind: 'skill', skill: { name: 'pdf-reader', source: 'user', description, active: false } },
		];
		mounted = mountReact(CommandPalette, {
			target: container,
			props: {
				id: 'pal',
				items,
				activeIndex: 0,
				status: 'ready',
				query: 'pdf',
				onPick: () => {},
				onHover: () => {},
			},
		});

		const wrapper = container.firstElementChild as HTMLElement;
		expect(wrapper.className).toContain('mention-deck__menu');

		const options = container.querySelectorAll('[role="option"]');
		expect(options).toHaveLength(3);
		expect(options[0].classList.contains('mention-deck__option')).toBe(true);
		expect(options[0].textContent).toContain('browser');
		expect(options[0].textContent).toContain('Invoke the browser agent for web tasks');
		expect(options[0].textContent).not.toContain('[task]');
		expect(options[1].textContent).not.toContain('[provider/model');
		expect(options[1].textContent).not.toContain('alias:');
		expect(container.querySelector('.font-mono')).toBeNull();
		expect(options[0].querySelector('.mention-deck__badge svg')).not.toBeNull();
		expect(options[2].querySelector('.mention-deck__badge svg')).not.toBeNull();
		expect(Array.from(options[2].querySelectorAll('mark'), (part) => part.textContent)).toEqual(['pdf', 'PDF']);
		expect(options[2].textContent).toContain('…');
		expect(options[2].textContent).toContain(t('settings.personal'));
		expect(options[2].getAttribute('aria-label')).toContain(description);
	});

	it('clicking Browser in `+` inserts an inline bold browser token inside the prompt editor without opening the right panel', async () => {
		setupApp(null);
		const rendered = mountComposer(null);
		mounted = rendered.mounted;
		target = rendered.target;

		const plusBtn = target.querySelector<HTMLButtonElement>(
			`button[aria-label="${t('composer.attachAFileOrFolder')}"]`,
		);
		expect(plusBtn).not.toBeNull();

		await act(async () => {
			plusBtn?.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, button: 0, pointerType: 'mouse' }));
			plusBtn?.click();
			await new Promise((r) => setTimeout(r, 0));
		});

		const menuItems = Array.from(document.body.querySelectorAll('[role="menuitem"]'));
		expect(menuItems.map((el) => el.textContent?.trim())).toEqual([
			t('composer.files'),
			t('composer.folder'),
			t('common.browser'),
			t('composer.mentionFile'),
			t('composer.useSkill'),
			t('composer.runCommand'),
		]);

		const browserItem = menuItems.find((el) => el.textContent?.trim() === t('common.browser')) as HTMLElement | undefined;
		expect(browserItem).toBeDefined();

		await act(async () => {
			browserItem?.click();
			await new Promise((r) => setTimeout(r, 30));
		});

		const editor = target.querySelector('[role="combobox"]') as HTMLElement;
		expect(editor.className).toContain('text-ui');
		const token = editor.querySelector('[data-inline-token="browser"]');
		expect(token).not.toBeNull();
		expect(token?.textContent).toBe('browser');
		expect((token as HTMLElement).className).toContain('font-semibold');
		expect((token as HTMLElement).className).not.toContain('underline');
		expect(token?.querySelector('svg')).not.toBeNull();
		expect(app.draftFor(PROJECT_ID).browser).toBe(true);
		expect(app.rightView).toBe('home');
		expect(document.activeElement).toBe(editor);
	});

	it('includes usable skills in `/` palette, replaces `/...` inline inside the editor at the caret, and handles `/browser` only when Tab-selected', async () => {
		const conv = new Conversation(openedSession(), PROJECT_ID);
		conv.setDraft({
			attachments: [{ id: 'att-1', kind: 'file', path: '/work/demo/a.txt', name: 'a.txt' }],
		});
		setupApp(conv);
		const rendered = mountComposer(conv);
		mounted = rendered.mounted;
		target = rendered.target;

		const editor = target.querySelector('[role="combobox"]') as HTMLElement;
		expect(editor).not.toBeNull();

		// Typing `/` opens the palette and requests conversation skills.
		await act(async () => {
			setEditorText(editor, '/');
		});

		await vi.waitFor(() => {
			expect(ipc.invoke).toHaveBeenCalledWith('session_command', {
				sessionId: conv.sessionId,
				command: { type: 'list_skills', query: '' },
				display: null,
			});
		});

		flushReact(() => {
			conv.apply({
				schema: SCHEMA_VERSION,
				session_id: conv.sessionId,
				seq: 1,
				at: Date.now() + 10,
				type: 'skills',
				listing: {
					generation: 1,
					project_decision: 'allowed',
					entries: [
						{ name: 'pdf-reader', source: 'user', state: 'available', description: 'Read PDF documents' },
						{ name: 'blocked-skill', source: 'project', state: 'pending_approval', description: 'Not trusted' },
						{ name: 'commit', source: 'built_in', state: 'active', description: 'Create git commits' },
					],
					total: 3,
					page: 0,
					catalog_omitted: 0,
				},
			});
		});

		const options = Array.from(target.querySelectorAll('[role="option"]'));
		expect(options.map((o) => o.querySelector('.font-medium')?.textContent)).toEqual([
			'browser',
			'model',
			'compact',
			'pdf-reader',
			'commit',
		]);

		// Tab replaces the slash query without altering the previous line.
		await act(async () => {
			setEditorText(editor, 'Review this file\nUse /pdf');
			await new Promise((r) => setTimeout(r, 0));
		});
		const filteredOptions = Array.from(target.querySelectorAll('[role="option"]'));
		expect(filteredOptions).toHaveLength(1);
		expect(filteredOptions[0].textContent).toContain('pdf-reader');

		await act(async () => {
			editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true }));
			await new Promise((r) => setTimeout(r, 0));
		});

		expect(conv.draft.skills).toEqual(['pdf-reader']);
		expect(editor.querySelector('[data-inline-token="skill"][data-token-name="pdf-reader"]')).not.toBeNull();
		expect(Array.from(editor.querySelectorAll('p'), (p) => p.textContent)).toEqual([
			'Review this file',
			'Use pdf-reader ',
		]);
		expect(target.querySelector('[role="listbox"]')).toBeNull();
		expect(target.querySelector(`ul[aria-label="${t('composer.skillsForTheNextMessage')}"]`)).toBeNull();
		expect(document.activeElement).toBe(editor);

		// Tab on `/bro` places the inline `browser` token inside the editor.
		await act(async () => {
			setEditorText(editor, '/bro');
			await new Promise((r) => setTimeout(r, 0));
		});
		await act(async () => {
			editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true }));
			await new Promise((r) => setTimeout(r, 0));
		});
		await tickReact();
		expect(conv.draft.browser).toBe(true);
		expect(editor.querySelector('[data-inline-token="browser"]')).not.toBeNull();

		// Appending task text after the inline browser token and pressing Enter invokes `/browser <task>`.
		ipc.invoke.mockImplementation(async (cmd: string) => {
			if (cmd === 'slash_parse') {
				return {
					kind: 'engine',
					command: { type: 'submit', prompt: { blocks: [{ kind: 'text', text: '[Slash command /browser]' }] } },
				};
			}
			return null;
		});
		await act(async () => {
			appendTextAtEnd(editor, 'check example.com');
			await new Promise((r) => setTimeout(r, 0));
		});
		await act(async () => {
			editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
			await new Promise((r) => setTimeout(r, 20));
		});
		expect(ipc.invoke).toHaveBeenCalledWith('slash_parse', { line: '/browser check example.com' });
		expect(ipc.invoke).toHaveBeenCalledWith('session_command', {
			sessionId: conv.sessionId,
			command: expect.objectContaining({ type: 'submit' }),
			display: '/browser check example.com',
		});
	});

	it('does not trigger `/browser` on raw Enter without Tab selection, and supports ArrowDown/ArrowUp + Tab navigation', async () => {
		const conv = new Conversation(openedSession(), PROJECT_ID);
		setupApp(conv);
		const rendered = mountComposer(conv);
		mounted = rendered.mounted;
		target = rendered.target;

		const editor = target.querySelector('[role="combobox"]') as HTMLElement;
		await act(async () => {
			setEditorText(editor, '/browser hello');
			await new Promise((r) => setTimeout(r, 0));
		});
		ipc.invoke.mockClear();
		await act(async () => {
			editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
			await new Promise((r) => setTimeout(r, 20));
		});
		expect(ipc.invoke).not.toHaveBeenCalledWith('slash_parse', expect.anything());
		expect(ipc.invoke).toHaveBeenCalledWith('session_command', {
			sessionId: conv.sessionId,
			command: {
				type: 'submit',
				prompt: expect.objectContaining({ blocks: [{ kind: 'text', text: '/browser hello' }] }),
			},
			display: null,
		});

		await act(async () => {
			setEditorText(editor, '/');
			await new Promise((r) => setTimeout(r, 10));
		});
		await act(async () => {
			editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }));
			await new Promise((r) => setTimeout(r, 0));
		});
		expect(target.querySelector('[aria-selected="true"]')?.textContent).toContain('model');

		await act(async () => {
			editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp', bubbles: true }));
			await new Promise((r) => setTimeout(r, 0));
		});
		expect(target.querySelector('[aria-selected="true"]')?.textContent).toContain('browser');

		await act(async () => {
			editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true }));
			await new Promise((r) => setTimeout(r, 0));
		});
		await tickReact();
		expect(conv.draft.browser).toBe(true);
		expect(editor.querySelector('[data-inline-token="browser"]')).not.toBeNull();

	});

	it('chooses among three recent models with number keys and preserves the surrounding draft', async () => {
		setupApp(null);
		app.models.push(...['Second', 'Third'].map((name) => ({
			...app.models[0], selection: `openai/${name.toLowerCase()}`, name, provider: 'openai',
		})));
		const recent = vi.spyOn(app, 'recentModels', 'get').mockReturnValue(app.models);
		try {
			const rendered = mountComposer(null);
			mounted = rendered.mounted;
			target = rendered.target;
			const editor = target.querySelector('[role="combobox"]') as HTMLElement;
			await act(async () => { setEditorText(editor, 'Keep this /model'); });
			await act(async () => {
				editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true }));
			});
			const list = target.querySelector('[role="listbox"]');
			expect(list?.getAttribute('aria-label')).toBe(t('commands.chooseRecentModel'));
			expect(Array.from(list?.querySelectorAll('kbd') ?? [], (key) => key.textContent)).toEqual(['1', '2', '3']);
			expect(list?.querySelector('[aria-keyshortcuts="2"]')?.textContent).toContain('openai');
			await act(async () => {
				editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'é', code: 'Digit2', bubbles: true }));
			});
			expect(app.draftModel(PROJECT_ID)).toBe('openai/second');
			expect(editor.textContent).toBe('Keep this ');
			expect(target.querySelector('[role="listbox"]')).toBeNull();
		} finally {
			recent.mockRestore();
		}
	});

	it('lists available MCP servers on Tab and inserts the chosen reference in the draft', async () => {
		setupApp(null);
		slashRegistry.state = {
			status: 'ready',
			commands: [...COMMANDS, { name: 'mcp', aliases: [], args: '', description: 'MCP servers', description_fr: 'Serveurs MCP' }],
		};
		ipc.invoke.mockImplementation(async (cmd: string) => cmd === 'mcp_servers' ? {
			servers: [{ name: 'docs', active: true }, { name: 'pending', active: false }],
		} : null);
		const rendered = mountComposer(null);
		mounted = rendered.mounted;
		target = rendered.target;
		const editor = target.querySelector('[role="combobox"]') as HTMLElement;
		await act(async () => { setEditorText(editor, 'Use /mcp'); });
		await act(async () => {
			editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true }));
		});
		const list = target.querySelector('[role="listbox"]');
		expect(list?.getAttribute('aria-label')).toBe(t('commands.chooseMcp'));
		expect(list?.querySelectorAll('[role="option"]')).toHaveLength(1);
		expect(list?.textContent).toContain('docs');
		await act(async () => {
			editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
		});
		expect(editor.textContent).toBe('Use mcp:docs ');
		expect(ipc.invoke).not.toHaveBeenCalledWith('slash_parse', expect.anything());
	});

	it('opens usage settings from the keyboard', async () => {
		setupApp(null);
		slashRegistry.state = {
			status: 'ready',
			commands: [...COMMANDS, { name: 'usage', aliases: [], args: '', description: 'Usage', description_fr: 'Utilisation' }],
		};
		const rendered = mountComposer(null);
		mounted = rendered.mounted;
		target = rendered.target;
		const editor = target.querySelector('[role="combobox"]') as HTMLElement;
		await act(async () => { setEditorText(editor, '/usage'); });
		try {
			await act(async () => {
				editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
			});
			expect(ui.settingsSection).toBe('usage');
			expect(editor.textContent).toBe('');
		} finally {
			flushReact(() => ui.setSettingsOpen(false));
		}
	});

	it('renders command tokens as atomic inline nodes that delete and undo cleanly', async () => {
		setupApp(null);
		const rendered = mountComposer(null);
		mounted = rendered.mounted;
		target = rendered.target;
		const editor = target.querySelector('[role="combobox"]') as HTMLElement;

		await act(async () => { setEditorText(editor, 'Use /comp'); });
		await act(async () => {
			editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true }));
		});

		const token = editor.querySelector('[data-inline-token="command"]');
		expect(token).not.toBeNull();
		expect(token?.querySelector('svg')).not.toBeNull();
		expect(token?.closest('[contenteditable="false"]')).not.toBeNull();
		expect(app.draftFor(PROJECT_ID).segments).toEqual([
			{ kind: 'text', text: 'Use ' },
			{ kind: 'token', tokenType: 'command', name: 'compact' },
			{ kind: 'text', text: ' ' },
		]);

		// Delete trailing space (happy-dom lacks native contentEditable char deletion),
		// then delete the atomic command token with a single Backspace.
		await act(async () => {
			const instance = (editor as HTMLElement & { editor?: { state: { selection: { from: number }; tr: { delete: (from: number, to: number) => unknown } }; view: { dispatch: (tr: unknown) => void } } }).editor!;
			instance.view.dispatch(instance.state.tr.delete(instance.state.selection.from - 1, instance.state.selection.from));
			editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'Backspace', bubbles: true, cancelable: true }));
		});
		expect(editor.querySelector('[data-inline-token="command"]')).toBeNull();

		// Undo restores the command token cleanly.
		const mod = /Mac|iP(hone|[oa]d)/.test(navigator.platform) ? { metaKey: true } : { ctrlKey: true };
		await act(async () => {
			editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'z', ...mod, bubbles: true, cancelable: true }));
		});
		expect(editor.querySelector('[data-inline-token="command"][data-token-name="compact"]')).not.toBeNull();
	});

	it('fetches catalog skills without an open conversation and supports ArrowDown + Tab and click on skills', async () => {
		setupApp(null);
		const rendered = mountComposer(null);
		mounted = rendered.mounted;
		target = rendered.target;

		const editor = target.querySelector('[role="combobox"]') as HTMLElement;
		flushReact(() => setEditorText(editor, '/'));
		await act(async () => {
			await vi.waitFor(() => expect(ipc.invoke).toHaveBeenCalledWith('skills_catalog', {
				projectId: PROJECT_ID,
				query: '',
				page: 0,
				reload: false,
			}));
		});
		await tickReact();

		const options = Array.from(target.querySelectorAll('[role="option"]'));
		expect(options.map((o) => o.querySelector('.font-medium')?.textContent)).toEqual([
			'browser',
			'model',
			'compact',
			'pdf-reader',
			'commit',
		]);

		for (let i = 0; i < 3; i++) {
			await act(async () => {
				editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }));
				await new Promise((r) => setTimeout(r, 0));
			});
		}
		await act(async () => {
			editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true }));
			await new Promise((r) => setTimeout(r, 0));
		});
		await tickReact();

		expect(app.draftFor(PROJECT_ID).skills).toEqual(['pdf-reader']);
		expect(editor.querySelector('[data-inline-token="skill"][data-token-name="pdf-reader"]')).not.toBeNull();
		expect(document.activeElement).toBe(editor);

		await act(async () => {
			appendTextAtEnd(editor, '/com');
			await new Promise((r) => setTimeout(r, 20));
		});
		const commitOpt = Array.from(target.querySelectorAll<HTMLElement>('[role="option"]')).find((el) =>
			el.textContent?.includes('commit'),
		);
		expect(commitOpt).toBeDefined();

		await act(async () => {
			commitOpt?.click();
			await new Promise((r) => setTimeout(r, 0));
		});
		await tickReact();

		expect(app.draftFor(PROJECT_ID).skills).toEqual(['pdf-reader', 'commit']);
		expect(editor.querySelector('[data-inline-token="skill"][data-token-name="commit"]')).not.toBeNull();
		expect(document.activeElement).toBe(editor);
	});
});

// @vitest-environment happy-dom
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { flushReact, mountReact, type MountedComponent } from './react-test-utils';
import ToolRow, { type ToolRowProps } from '../../src/lib/features/conversation/timeline/ToolRow';
import { setLanguage } from '../../src/lib/i18n/i18n';
import { Conversation, type EditFile, type ToolItem } from '../../src/lib/state/conversation';
import { EnvelopeFeed, PROJECT_ID, T0, openedSession } from './fixtures';

const RUN = 'run-present';

let target: HTMLDivElement;
let mounted: MountedComponent<ToolRowProps> | null = null;

beforeEach(() => {
	setLanguage('fr');
	target = document.createElement('div');
	document.body.appendChild(target);
});

afterEach(() => {
	mounted?.unmount();
	mounted = null;
	target.remove();
});

function renderTool(
	name: string,
	input: unknown,
	opts?: { output?: string; status?: 'running' | 'ok' | 'error'; editFiles?: EditFile[] },
): string {
	const conv = new Conversation(openedSession(), PROJECT_ID);
	const feed = new EnvelopeFeed({ runId: RUN });
	conv.apply(feed.next({ type: 'run_started', prompt: 'test', attachments: [], model: 'm' }, { at: T0 }));
	conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-1', name, input }));
	if (opts?.editFiles) {
		conv.items.push({
			kind: 'edit',
			id: 'ed-1',
			runId: RUN,
			toolCallId: 'tc-1',
			tool: name,
			files: opts.editFiles,
		});
	}
	if (opts?.status !== 'running') {
		conv.apply(
			feed.next({
				type: 'tool_finished',
				tool_call_id: 'tc-1',
				name,
				is_error: opts?.status === 'error',
				duration_ms: 12,
				output: opts?.output ?? '',
			}),
		);
	}
	const item = conv.items.find((i): i is ToolItem => i.kind === 'tool')!;
	mounted = mountReact(ToolRow, { target, props: { item, conversation: conv } });
	const shown = target.cloneNode(true) as HTMLElement;
	for (const el of shown.querySelectorAll('.sr-only, [data-slot="collapsible-content"]')) el.remove();
	const parts: string[] = [];
	const walker = document.createTreeWalker(shown, NodeFilter.SHOW_TEXT);
	let node: Node | null;
	while ((node = walker.nextNode())) {
		const value = (node.textContent ?? '').trim();
		if (value) parts.push(value);
	}
	return parts.join(' ');
}

describe('ToolRow minimal presentation', () => {
	it('shows Read with line range for code and no pages for PDF', () => {
		expect(renderTool('Read', { file_path: 'src/ToolRow.tsx', offset: 10, limit: 21 })).toBe('A lu ToolRow.tsx #L10-30');
		mounted?.unmount();
		expect(renderTool('Read', { file_path: 'docs/report.pdf', pages: '1-5' })).toBe('A lu report.pdf');
	});

	it('shows only result count on WebSearch without source chips', () => {
		const out = '[S1] First — https://a.test\n     snippet\n[S2] Second — https://b.test\n';
		expect(renderTool('WebSearch', { query: 'bricks mcp' }, { output: out })).toBe('A cherché bricks mcp 2 résultats');
	});

	it('shows no verb on terminal commands', () => {
		expect(renderTool('Bash', { description: 'Run unit tests', command: 'npm test' })).toBe('Run unit tests');
	});

	it('keeps CodeStats name without line counts and DocBuild without page counts', () => {
		expect(renderTool('CodeStats', { path: 'apps/bricks-desktop' })).toBe('CodeStats apps/bricks-desktop');
		mounted?.unmount();
		expect(renderTool('DocBuild', { file_path: 'docs/audit.docx' })).toBe('A généré audit.docx');
	});

	it('renders single-file edits inline without a nested EditRow', () => {
		const text = renderTool(
			'Write',
			{ file_path: 'store.go' },
			{ editFiles: [{ path: 'store.go', kind: 'create', added: 775, removed: 0 }] },
		);
		expect(text).toBe('A créé store.go + 775');
		expect(target.querySelectorAll('ul')).toHaveLength(0);
	});

	it('renders a single unified detail card with shortened cwd prompt and no Commande/Sortie labels', () => {
		const conv = new Conversation(openedSession(), PROJECT_ID);
		conv.workingDir = '/Users/maxime/dev/Bricks';
		const feed = new EnvelopeFeed({ runId: RUN });
		conv.apply(feed.next({ type: 'run_started', prompt: 'test', attachments: [], model: 'm' }, { at: T0 }));
		conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-1', name: 'Bash', input: { description: 'Clean processes', command: 'echo cleaned' } }));
		conv.apply(feed.next({ type: 'tool_finished', tool_call_id: 'tc-1', name: 'Bash', is_error: false, duration_ms: 10, output: 'cleaned' }));
		const item = conv.items.find((i): i is ToolItem => i.kind === 'tool')!;
		mounted = mountReact(ToolRow, { target, props: { item, conversation: conv } });

		flushReact(() => {
			target.querySelector<HTMLButtonElement>('button')!.click();
		});

		const card = target.querySelector('[data-slot="tool-detail-card"]')!;
		expect(card).not.toBeNull();
		expect(card.textContent).toContain('~/dev/Bricks $ ');
		expect(card.textContent).toContain('echo cleaned');
		expect(card.textContent).toContain('cleaned');
		expect(target.textContent).not.toContain('Commande');
		expect(target.textContent).not.toContain('Sortie');
		expect(card.querySelectorAll('[data-slot="code-block-content"]')).toHaveLength(2);
	});

	it('omits the output pane when a command returns no output', () => {
		const conv = new Conversation(openedSession(), PROJECT_ID);
		conv.workingDir = '/Users/maxime/dev/Bricks';
		const feed = new EnvelopeFeed({ runId: RUN });
		conv.apply(feed.next({ type: 'run_started', prompt: 'test', attachments: [], model: 'm' }, { at: T0 }));
		conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-1', name: 'Bash', input: { description: 'Make dir', command: 'mkdir -p dist' } }));
		conv.apply(feed.next({ type: 'tool_finished', tool_call_id: 'tc-1', name: 'Bash', is_error: false, duration_ms: 10, output: '' }));
		const item = conv.items.find((i): i is ToolItem => i.kind === 'tool')!;
		mounted = mountReact(ToolRow, { target, props: { item, conversation: conv } });

		flushReact(() => {
			target.querySelector<HTMLButtonElement>('button')!.click();
		});

		const card = target.querySelector('[data-slot="tool-detail-card"]')!;
		expect(card.querySelectorAll('[data-slot="code-block-content"]')).toHaveLength(1);
	});

	it('shows Browser description and browser_use task without a verb', () => {
		expect(
			renderTool('Browser', { description: 'Open login page', action: 'navigate', url: 'http://localhost:1420/login' }),
		).toBe('Open login page');
		mounted?.unmount();
		expect(
			renderTool('browser_use', { task: 'Test the login flow', url: 'http://localhost:1420/login' }),
		).toBe('Test the login flow');
	});
});

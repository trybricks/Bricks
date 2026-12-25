// Server render of two.3 views: the user message (links in plain text, `dir="auto"`,
// HTML-like text shown as text) and the run-end card (the « bilan » line built from the
// reducer's envelopes, as the engine sends them). Node environment, rendered with renderToStaticMarkup,
// like toolline-render.test.ts. Validation, Haiku V.
import { describe, expect, it } from 'vitest';
import { renderHtml } from './react-test-utils';
import UserMessage from '../../src/lib/features/conversation/timeline/UserMessage';
import ChangedFilesCard, {
	relativeFolderOf,
} from '../../src/lib/features/conversation/timeline/ChangedFilesCard';
import RunEndCard from '../../src/lib/features/conversation/timeline/RunEndCard';
import { displayedUserText } from '../../src/lib/features/browser/command-message';
import { Conversation, type RunEndItem, type UserItem } from '../../src/lib/state/conversation';
import { EnvelopeFeed, MODEL, PROJECT_ID, T0, openedSession } from './fixtures';
import type { ApprovalRequest, Termination } from '../../src/lib/ipc/engine';

/** Narrow no-break spaces from fr-FR grouping are in the product; the tests compare plain text. */
const plain = (s: string) => s.replace(/[  ]/g, ' ');

/** The markup's visible text, comments removed, entities decoded, spaces collapsed. Tags are replaced by `sep`. */
function textOf(html: string, sep = ''): string {
	const decoded = html
		.replace(/<!--[^]*?-->/g, '')
		.replace(/<[^>]+>/g, sep)
		.replace(/&lt;/g, '<')
		.replace(/&gt;/g, '>')
		.replace(/&quot;/g, '"')
		.replace(/&#(?:39|x27);/g, "'")
		.replace(/&amp;/g, '&');
	return plain(decoded.replace(/\s+/g, ' ').trim());
}

/** The anchors of the markup: decoded href and visible text. */
function anchorsOf(html: string): { href: string; text: string; attrs: string }[] {
	const decode = (s: string) => s.replace(/&amp;/g, '&').replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&#(?:39|x27);/g, "'");
	return [...html.matchAll(/<a\b([^>]*)>([\s\S]*?)<\/a>/g)].map((m) => {
		const href = /\bhref="([^"]*)"/.exec(m[1])?.[1] ?? '';
		return { href: decode(href), text: decode(m[2].replace(/<[^>]+>/g, '')), attrs: m[1] };
	});
}

function userMessage(text: string): string {
	const item: UserItem = { kind: 'user', id: 'u1', text, attachments: [] };
	return renderHtml(UserMessage, { item });
}

describe('user message formatting and links', () => {
	it('shows the browser command as an inline icon and omits the prepared engine instruction', () => {
		const item: UserItem = {
			kind: 'user',
			id: 'browser-run',
			text: 'Call the `Agent` tool immediately with `profile: "browser"` (keeping the inherited model and reasoning effort) and no specific URL or web task yet, so the Browser Steward spawns ready and asks the user what URL or web action they want.',
			commandLabel: '/browser',
			attachments: [],
		};
		const html = renderHtml(UserMessage, { item });
		expect(html).toContain('lucide-globe');
		expect(textOf(html)).toContain('browser');
		expect(html).not.toContain('Browser Steward');
		expect(displayedUserText(item)).toBe('/browser');
	});

	it('recovers the full browser task from stored runs even when the display label was shortened', () => {
		const task = 'Read **the documentation** at https://example.com';
		const text = 'Call the `Agent` tool immediately with `profile: "browser"` (keeping the inherited model and reasoning effort) to carry out this exact web task, inspect its report, and reply concisely:\n\n' + task;
		const item: UserItem = {
			kind: 'user', id: 'browser-run', text, commandLabel: '/browser Read', attachments: [],
		};
		const html = renderHtml(UserMessage, { item });
		expect(html).toContain('<strong>the documentation</strong>');
		expect(html).not.toContain('inherited model');
		expect(anchorsOf(html)[0]?.href).toBe('https://example.com');
		expect(displayedUserText(item)).toBe('/browser ' + task);
		expect(displayedUserText({ text })).toBe('/browser ' + task);
		expect(displayedUserText({ text: 'Quoted: ' + text })).toBe('Quoted: ' + text);
	});

	it('links an address with a query string and an ampersand, whole, and leaves the final dot out', () => {
		const html = userMessage('Voir https://exemple.fr/recherche?q=a&lang=fr&page=2.');
		expect(anchorsOf(html)).toEqual([
			expect.objectContaining({ href: 'https://exemple.fr/recherche?q=a&lang=fr&page=2', text: 'https://exemple.fr/recherche?q=a&lang=fr&page=2' })
		]);
		expect(textOf(html)).toContain('Voir https://exemple.fr/recherche?q=a&lang=fr&page=2.');
	});

	it('links a www. address with https as the target, and keeps a comma outside the link', () => {
		const html = userMessage('Le site www.exemple.fr/docs, puis la suite');
		const [link] = anchorsOf(html);
		expect(link.href).toBe('https://www.exemple.fr/docs');
		expect(link.text).toBe('www.exemple.fr/docs');
		expect(textOf(html)).toContain('www.exemple.fr/docs, puis la suite');
	});

	it('opens links without navigating: rel is set, the handler is the system opener', () => {
		const html = userMessage('https://exemple.fr');
		const [link] = anchorsOf(html);
		expect(link.attrs).toContain('rel="noopener noreferrer nofollow"');
	});

	it('does not link an address inside a code span or a fenced block', () => {
		expect(anchorsOf(userMessage('Lance `curl https://exemple.fr/api` maintenant'))).toEqual([]);
		expect(anchorsOf(userMessage('```\nhttps://exemple.fr\n```'))).toEqual([]);
	});

	it('shows HTML-like text as text: nothing is executed or rendered as an element', () => {
		const html = userMessage('<img src=x onerror="alert(1)"> <script>alert(2)</script> https://exemple.fr');
		expect(html).not.toMatch(/<img\b/i);
		expect(html).not.toMatch(/<script\b/i);
		expect(html).not.toMatch(/<[^>]*\sonerror=/i);
		expect(textOf(html)).toContain('<img src=x onerror="alert(1)"> <script>alert(2)</script>');
		expect(anchorsOf(html).map((a) => a.href)).toEqual(['https://exemple.fr']);
	});

	it('keeps text unchanged when there is no address, and keeps the bubble direction automatic', () => {
		const html = userMessage('مرحبا بالعالم and plain French: ça va ?');
		expect(html).toContain('dir="auto"');
		expect(html).toContain('text-start');
		expect(textOf(html)).toContain('مرحبا بالعالم and plain French: ça va ?');
		expect(anchorsOf(html)).toEqual([]);
	});

	it('renders supported Markdown as headings, emphasis, links and lists', () => {
		const html = userMessage('# Plan\n## Détails\n### Suite\n**Important** et *utile*\n- Choix\n3. Étape\n[Site](https://example.com)');
		expect(html).toMatch(/<h1\b[^>]*>Plan<\/h1>/);
		expect(html).toMatch(/<h2\b[^>]*>Détails<\/h2>/);
		expect(html).toMatch(/<h3\b[^>]*>Suite<\/h3>/);
		expect(html).toContain('<strong>Important</strong>');
		expect(html).toContain('<em>utile</em>');
		expect(html).toMatch(/<ul\b[^>]*><li>Choix<\/li><\/ul>/);
		expect(html).toMatch(/<ol\b[^>]*start="3"><li>Étape<\/li><\/ol>/);
		expect(anchorsOf(html)[0]).toMatchObject({ href: 'https://example.com', text: 'Site' });
		expect(anchorsOf(userMessage('[Unsafe](javascript:alert(1))'))).toEqual([]);
	});
});

// ─── Run-end card, built from the envelopes the engine sends ───────────────

/** A conversation fed with the envelopes of one run, as the engine streams them. */
function runOf(
	finish: {
		outcome: 'succeeded' | 'failed' | 'cancelled' | 'incomplete';
		error?: string;
		at: number;
		termination?: Termination;
		approvals?: ApprovalRequest[];
	},
	edits: Array<{ path: string; kind: 'create' | 'modify' | 'delete'; added: number; removed: number; binary?: boolean }>,
) {
	const feed = new EnvelopeFeed({ runId: 'run-1' });
	const conv = new Conversation(openedSession(), PROJECT_ID);
	conv.apply(
		feed.next({ type: 'run_started', prompt: 'Corrige le calcul', attachments: [], model: MODEL }, { at: T0 }),
	);
	if (edits.length > 0) {
		conv.apply(
			feed.next(
				{ type: 'edit_applied', tool_call_id: 't-1', tool: 'Edit', files: edits },
				{ at: T0 + 300 },
			),
		);
	}
	conv.apply(
		feed.next(
			{
				type: 'run_finished',
				outcome: finish.outcome,
				error: finish.error,
				text: 'Fait.',
				turns: 3,
				termination: finish.termination,
				approvals_unsatisfied: finish.approvals ?? [],
			},
			{ at: finish.at },
		),
	);
	const item = conv.items.find((i): i is RunEndItem => i.kind === 'run_end');
	if (!item) throw new Error('the run has no end item');
	return { conv, item };
}

/** The markup of the end of the run: why it stopped early, then the files it changed. */
function markup(conv: Conversation, item: RunEndItem): string {
	return (
		renderHtml(RunEndCard, { item, conversation: conv }) +
		renderHtml(ChangedFilesCard, { runIds: [item.runId], conversation: conv })
	);
}

/** The card's visible text: the spoken totals of DiffStat (sr-only) are left out. */
function visibleCard(conv: Conversation, item: RunEndItem): string {
	return textOf(markup(conv, item).replace(/<span class="sr-only">[^]*?<\/span>/g, ''), ' ');
}

const APPROVAL: ApprovalRequest = {
	approval_id: 'ap-1',
	tool_call_id: 'tc-9',
	tool: 'Bash',
	is_read_only: false,
	description: 'Lancer les tests',
	input: { command: 'npm test' },
	preview: null,
};

describe('run-end card: a finished run shows its reason, its error and the files it changed', () => {
	it('renders nothing for a run that edited no file and gave no reason: its state and time are in the work bar', () => {
		for (const outcome of ['succeeded', 'cancelled'] as const) {
			const { conv, item } = runOf({ outcome, at: T0 + 762 }, []);
			expect(visibleCard(conv, item)).toBe('');
		}
	});

	it('renders the changed-files summary collapsed by default with counts and a Review button, and no time, model or turn count', () => {
		const { conv, item } = runOf({ outcome: 'succeeded', at: T0 + 762 }, [
			{ path: 'src/calcul.ts', kind: 'modify', added: 120, removed: 24 },
		]);
		const text = visibleCard(conv, item);
		expect(text).toContain('1 fichier modifié +120 −24');
		expect(text).toContain('Examiner');
		expect(text).not.toMatch(/A travaillé|762ms|Terminé|Durée/);
		expect(text).not.toContain(MODEL);
		expect(text).not.toMatch(/\bturns?\b|\btours?\b/i);
		expect(markup(conv, item)).toContain('aria-expanded="false"');
	});

	it('relativeFolderOf strips the project path and shortens home paths instead of showing raw absolute paths', () => {
		expect(
			relativeFolderOf(
				{
					path: '/Users/dev/Bricks/apps/bricks-desktop/src/App.tsx',
					absolute: '/Users/dev/Bricks/apps/bricks-desktop/src/App.tsx',
				},
				'/Users/dev/Bricks',
			),
		).toBe('apps/bricks-desktop/src');
		expect(
			relativeFolderOf(
				{
					path: '/Users/dev/Desktop/notes/todo.md',
					absolute: '/Users/dev/Desktop/notes/todo.md',
				},
				'/Users/dev/Bricks',
			),
		).toBe('~/Desktop/notes');
		expect(
			relativeFolderOf(
				{ path: 'src/calcul.ts', absolute: '/Users/dev/Bricks/src/calcul.ts' },
				'/Users/dev/Bricks',
			),
		).toBe('src');
	});

	it('excludes sub-agent edits from the main turn summary card', () => {
		const conv = new Conversation(openedSession(), PROJECT_ID);
		const feed = new EnvelopeFeed({ runId: 'run-sub' });
		conv.apply(feed.next({ type: 'run_started', prompt: 'Go', attachments: [], model: MODEL }, { at: T0 }));
		conv.apply(
			feed.next({
				type: 'edit_applied',
				tool_call_id: 'tc-sub',
				tool: 'Write',
				files: [{ path: 'sub.ts', kind: 'create', added: 50, removed: 0, binary: false }],
				agent_id: 'agent-1',
			}),
		);
		conv.apply(feed.next({ type: 'run_finished', outcome: 'succeeded', text: 'OK', turns: 1 }, { at: T0 + 100 }));
		const item = conv.items.find((i): i is RunEndItem => i.kind === 'run_end')!;
		expect(visibleCard(conv, item)).toBe('');
	});

	it('never shows a zero beside a real count, in the total', () => {
		const { conv, item } = runOf({ outcome: 'succeeded', at: T0 + 762 }, [
			{ path: 'new.ts', kind: 'create', added: 12, removed: 0 },
			{ path: 'old.ts', kind: 'delete', added: 0, removed: 3 },
		]);
		const text = visibleCard(conv, item);
		expect(text).toContain('2 fichiers modifiés +12 −3');
		expect(text).not.toMatch(/−0|\+0\b/);
	});

	it('sums the text edits in the files group, and a binary file adds no count', () => {
		const { conv, item } = runOf({ outcome: 'succeeded', at: T0 + 900 }, [
			{ path: 'a.ts', kind: 'modify', added: 2, removed: 1 },
			{ path: 'img.png', kind: 'create', added: 0, removed: 0, binary: true },
		]);
		const text = visibleCard(conv, item);
		expect(text).toContain('2 fichiers modifiés +2 −1');
	});

	it('shows the resolved single-line error of a failed run', () => {
		const { conv: providerConv, item: providerItem } = runOf(
			{ outcome: 'failed', error: 'Provider error 400: bad request', at: T0 + 120 },
			[],
		);
		expect(visibleCard(providerConv, providerItem)).toBe('Le fournisseur a renvoyé une erreur 400.');

		const { conv: plainConv, item: plainItem } = runOf(
			{ outcome: 'failed', error: 'quota dépassé', at: T0 + 120 },
			[],
		);
		expect(visibleCard(plainConv, plainItem)).toBe('quota dépassé');
	});

	it('gives the reason of an incomplete run and the approvals it never got', () => {
		const { conv, item } = runOf(
			{ outcome: 'incomplete', at: T0 + 120, termination: { kind: 'no_progress', repeats: 3 }, approvals: [APPROVAL] },
			[],
		);
		expect(visibleCard(conv, item)).toBe('Motif : aucun progrès détecté (3 répétitions). 1 autorisation non accordée');
	});
});

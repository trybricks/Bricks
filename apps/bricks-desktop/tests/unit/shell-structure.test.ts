// The window's shell as it is built: the top bar renders history navigation, the Omnibox, and
// right-side panel controls, the reader's tabs share the width (no tab keeps its width), the
// composer places ProjectDock above the rounded card and ModelSelect below it (with no project
// strip), and the start screen shows only its logo, the one that contrasts with the theme last shown.
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { renderHtml } from './react-test-utils';
import TopBar from '../../src/lib/layout/TopBar';
import StartSplash from '../../src/lib/layout/StartSplash';
import { setTheme } from '../../src/lib/theme/theme';

const SRC = fileURLToPath(new URL('../../src/', import.meta.url));
const source = (path: string) => readFileSync(join(SRC, path), 'utf8');

/** Every source file under src/, relative to src/. */
function sourceFiles(dir = SRC): string[] {
	return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
		const path = join(dir, entry.name);
		if (entry.isDirectory()) return sourceFiles(path);
		return /\.(tsx?|jsx?|css|svelte)$/.test(entry.name) ? [path.slice(SRC.length)] : [];
	});
}

/** The visible text of a rendered view: comments and tags left out. */
function visible(html: string): string {
	return html.replace(/<!--[^]*?-->/g, '').replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ').trim();
}

/**
 * The icons of a rendered view, by name. Lucide puts `lucide-<name>` on each icon, with aliases
 * and `lucide-icon` on all of them: only names count.
 */
function icons(html: string): string[] {
	return [...html.matchAll(/<svg[^>]*class="([^"]*)"/g)].flatMap((m) =>
		m[1]
			.split(/\s+/)
			.filter((c) => c.startsWith('lucide-') && c !== 'lucide-icon')
			.map((c) => c.slice('lucide-'.length)),
	);
}

describe('TopBar: the controls reflect the unified Omnibox and right-panel architecture', () => {
	const base = {
		onToggleRight: () => {},
	};

	it('renders history navigation, the Omnibox, and no removed left panel toggle', () => {
		const html = renderHtml(TopBar, { ...base, rightPressed: false });
		const iconList = icons(html);
		expect(iconList).toContain('chevron-left');
		expect(iconList).toContain('chevron-right');
		expect(iconList).toContain('home');
		expect(iconList).toContain('plus');
		expect(iconList).toContain('search');
		expect(iconList).not.toContain('panel-left-open');
		expect(iconList).not.toContain('panel-left-close');
		expect(html).toContain('aria-label="Navigation et recherche rapide"');
	});

	it('the right panel shows « open » when hidden and « close » when shown', () => {
		const hidden = icons(renderHtml(TopBar, { ...base, rightPressed: false }));
		expect(hidden).toContain('panel-right-open');
		expect(hidden).not.toContain('panel-right-close');
		const shown = icons(renderHtml(TopBar, { ...base, rightPressed: true }));
		expect(shown).toContain('panel-right-close');
	});

	it('shows the optional maximize/minimize toggle, without old per-tool or context toggles', () => {
		const collapsed = icons(renderHtml(TopBar, { ...base, rightPressed: false }));
		expect(collapsed).not.toContain('file-text');
		expect(collapsed).not.toContain('terminal');
		expect(collapsed).not.toContain('git-compare');
		expect(collapsed).not.toContain('book-open');
		expect(collapsed).not.toContain('globe');
		expect(collapsed).not.toContain('maximize');
		expect(collapsed).not.toContain('maximize-2');

		const expandable = icons(
			renderHtml(TopBar, { onToggleRight: () => {}, rightPressed: true, onToggleSideExpand: () => {}, sideExpanded: false }),
		);
		expect(expandable).toContain('maximize');
		expect(expandable).not.toContain('maximize-2');

		const expanded = icons(
			renderHtml(TopBar, { onToggleRight: () => {}, rightPressed: true, onToggleSideExpand: () => {}, sideExpanded: true }),
		);
		expect(expanded).toContain('minimize');
		expect(expanded).not.toContain('minimize-2');
		expect(expanded).not.toContain('file-text');
		expect(expanded).toContain('panel-right-close');
	});

	it('the right-side view toggles carry their names for assistive technology, and write no visible text', () => {
		const html = renderHtml(TopBar, { ...base, rightPressed: false });
		expect(html).toContain('aria-label="Afficher le panneau latéral"');
		const groupMatch = html.match(/<div[^>]*role="group"[^>]*>([\s\S]*?)<\/div><\/header>/);
		expect(groupMatch).not.toBeNull();
		expect(visible(groupMatch![1])).toBe('');
	});

	it('renders neither the overflow menu nor the right panel toggle by default when omitted', () => {
		const html = renderHtml(TopBar, { rightPressed: false });
		const iconList = icons(html);
		expect(iconList).not.toContain('ellipsis-vertical');
		expect(iconList).not.toContain('panel-right-open');
		expect(iconList).not.toContain('panel-right-close');
	});
});

describe('AppShell: single right panel without left navigation column', () => {
	const shell = source('lib/layout/AppShell.tsx');

	it('supports overlayTopbar for Home and does not mount a left sidebar column', () => {
		expect(shell).toContain('overlayTopbar = false');
		expect(shell).toContain('id="bricks-center"');
		expect(shell).toContain('id="bricks-right"');
		expect(shell).not.toContain('id="bricks-left"');
	});
});

describe('ReaderPanel: the tabs share the width', () => {
	const panel = source('lib/features/reader/ReaderPanel.tsx');
	const tabLine = panel.split('\n').find((line) => line.includes('max-w-48'));

	it('each tab grows and shrinks between its minimum and its maximum width', () => {
		expect(tabLine).toBeDefined();
		expect(tabLine).toContain('max-w-48 min-w-12 shrink');
	});

	it('no tab keeps its width: the tab does not carry shrink-0', () => {
		expect(tabLine).not.toContain('shrink-0');
	});

	it('the close button of a tab keeps its size', () => {
		const closeLine = panel.split('\n').find((line) => line.includes('size-5'));
		expect(closeLine).toContain('shrink-0');
	});

	it('renders file chrome in UI sans while keeping the file content monospace', () => {
		const monoLines = panel
			.split('\n')
			.map((line, i) => ({ line, num: i + 1 }))
			.filter(({ line }) => line.includes('font-mono'));
		expect(monoLines).toHaveLength(1);
		expect(monoLines[0]?.line).toContain('py-1 font-mono');
		expect(monoLines[0]?.line).toContain('min-w-max');
		expect(source('lib/features/conversation/timeline/EditRow.tsx')).not.toContain('font-mono');
		expect(source('lib/features/conversation/timeline/ApprovalCard.tsx')).toContain(
			'<span className="min-w-0 break-all">{file.path}</span>',
		);
	});
});

describe('Composer: a rounded card, with ProjectDock above and ModelSelect below (no ProjectStrip)', () => {
	const composer = source('lib/features/composer/Composer.tsx');
	const shell = composer.split('\n').find((line) => line.includes('relative z-10 mx-1 mt-1 flex flex-col rounded-xl'));

	it('the project strip is gone: its file is deleted and no source imports it', () => {
		expect(existsSync(join(SRC, 'lib/features/composer/ProjectStrip.tsx'))).toBe(false);
		expect(existsSync(join(SRC, 'lib/features/composer/ProjectStrip.svelte'))).toBe(false);
		expect(composer).not.toContain('ProjectStrip');
		const importers = sourceFiles().filter((file) => readFileSync(join(SRC, file), 'utf8').includes('ProjectStrip'));
		expect(importers).toEqual([]);
	});

	it('places ProjectDock above the card and ModelSelect below it', () => {
		const dockIdx = composer.indexOf('<ProjectDock conversation={conversation} />');
		const cardIdx = composer.indexOf('relative z-10 mx-1 mt-1 flex flex-col rounded-xl');
		const modelIdx = composer.indexOf('<ModelSelect');
		expect(dockIdx).toBeGreaterThan(-1);
		expect(cardIdx).toBeGreaterThan(dockIdx);
		expect(modelIdx).toBeGreaterThan(cardIdx);
	});

	it('the card is rounded as a rectangle with soft corners, not a pill', () => {
		expect(shell).toBeDefined();
		expect(shell).toContain('rounded-xl');
		expect(shell).not.toContain('rounded-full');
	});
});

describe('StartSplash: vector logo and wordmark adapted to the active theme', () => {
	it('renders the animated SVG brick paths and wordmark', () => {
		setTheme('light');
		const html = renderHtml(StartSplash);
		expect(html).toContain('<svg');
		expect(html.match(/<path\b/g)).toHaveLength(7);
		expect(html).toContain('aria-hidden="true"');
	});

	it('is announced as the start of Bricks', () => {
		const html = renderHtml(StartSplash);
		expect(html).toContain('aria-label="Démarrage de Bricks"');
	});

	it('matches the active theme on a clean solid background without a blurred halo', () => {
		setTheme('light');
		const light = renderHtml(StartSplash);
		expect(light).toContain('data-theme="light"');
		expect(light).not.toContain('blur-[30px]');
		setTheme('dark');
		const dark = renderHtml(StartSplash);
		expect(dark).toContain('data-theme="dark"');
		expect(dark).not.toContain('blur-[30px]');
	});
});

describe('The page itself never scrolls nor drags', () => {
	const base = source('styles/base.css');

	it('pins html and body to the window: no overflow, no rubber band', () => {
		expect(base).toMatch(/html,\s*body\s*\{[^}]*height:\s*100%;[^}]*overflow:\s*clip;[^}]*overscroll-behavior:\s*none;/);
		expect(base).not.toContain('min-height: 100dvh');
	});

	it('keeps scrolling inside the panes', () => {
		expect(base).toMatch(/\.overflow-y-auto[^{]*\{[^}]*overscroll-behavior:\s*contain;/);
	});

	it('makes the window chrome unselectable and images and links undraggable, not the content', () => {
		expect(base).toMatch(/\[data-tauri-drag-region\],\s*button,[^{]*\{[^}]*user-select:\s*none;/);
		expect(base).toMatch(/img,\s*a\s*\{[^}]*-webkit-user-drag:\s*none;/);
		expect(base).not.toMatch(/^\s*(html|body|\*)\s*\{[^}]*user-select:\s*none/m);
	});
});

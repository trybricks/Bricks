// Static checks (sources read, not rendered) of the top bar and the right panel: the « Plus » menu
// sits after the panel toggles, the context panel keeps no « Plus » and no « Sous-agents » card,
// the environment rows are icons, the run-end cost line keeps its wording, and the window size is
// the one the app asks for. Same approach as removed-texts.test.ts.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { bound, call } from './french-keys';

const src = (path: string) => readFileSync(new URL(`../../src/${path}`, import.meta.url), 'utf8');

const TOPBAR = 'lib/layout/TopBar.tsx';
const APP = 'App.tsx';
const PLUS = 'lib/features/context/PlusMenu.tsx';
const CONTEXT_PANEL = 'lib/features/context/ContextPanel.tsx';
const ENVIRONMENT = 'lib/features/context/ProjectEnvironment.tsx';
const RUN_END = 'lib/features/conversation/timeline/RunEndCard.tsx';

describe('top bar: the « Plus » menu sits to the left of side panel toggles', () => {
	it('renders trailing (PlusMenu), then right panel inside the « Affichage » group', () => {
		const topbar = src(TOPBAR);
		const group = topbar.indexOf(bound('aria-label', 'Affichage'));
		const trailing = topbar.indexOf('{trailing}');
		const rightToggle = topbar.indexOf('{onToggleRight && (');
		expect(group).toBeGreaterThan(-1);
		expect(trailing).toBeGreaterThan(group);
		expect(rightToggle).toBeGreaterThan(trailing);
	});

	it('App passes PlusMenu and side panel toggle only on the session route', () => {
		const app = src(APP);
		expect(app).toContain("const showSessionControls = route === 'session'");
		expect(app).toContain('onToggleRight={showSessionControls ? handleToggleRight : undefined}');
		expect(app).toContain('trailing={showSessionControls ? <PlusMenu /> : null}');
		expect(app).toContain('right={showSessionControls ? <RightSidebar /> : undefined}');
		expect(app).toContain("import PlusMenu from '$lib/features/context/PlusMenu'");
		expect(app).not.toContain("if (router.route !== 'session') {\n      void router.openNewSession()");
	});
});

describe('the « Plus » menu and the context panel', () => {
	it('PlusMenu is the labelled trigger of the ADK access groups, disabled without a conversation', () => {
		const plus = src(PLUS);
		expect(plus).toContain('ADK_ACCESS_GROUPS');
		// An icon button: its name is the « Plus » label, also its tooltip.
		expect(plus).toContain("aria-label={t('context.more')}");
		expect(plus).toContain("title={t('context.more')}");
		expect(plus).toMatch(/<EllipsisVerticalIcon aria-hidden="true" \/>/);
		expect(plus).toContain('disabled={!enabled}');
	});

	it('the context panel has no « Plus » menu and no « Sous-agents » card', () => {
		const panel = src(CONTEXT_PANEL);
		expect(panel).not.toContain('PlusMenu');
		expect(panel).not.toMatch(/>\s*Plus\s*</);
		expect(panel).not.toContain('Sous-agents');
		expect(panel).not.toContain("'agent_instances'");
	});
});

describe('project overview card: Review, Git branch, and ⋮ actions menu', () => {
	const env = src(ENVIRONMENT);

	it('titles the card Aperçu and exposes Review and Git rows without project name, path, or dirty counts', () => {
		expect(env).toContain("title={t('context.overview')}");
		expect(env).toContain("t('common.changes')");
		expect(env).toContain("app.setRightView('changes')");
		expect(env).toContain('GitBranchIcon');
		expect(env).not.toContain('FolderKanbanIcon');
		expect(env).not.toContain('context.unstaged');
		expect(env).not.toContain('context.untracked');
	});

	it('places a ⋮ menu in the header with copy path and reveal in Finder/Explorer actions', () => {
		expect(env).toContain('EllipsisVerticalIcon');
		expect(env).toContain("t('context.copyTheFolderPath')");
		expect(env).toContain('fileManagerRevealTitle');
	});
});

describe('run-end card: no cost line', () => {
	it('the summary of a response shows no cost (it stays in the Consommation view)', () => {
		const card = src(RUN_END);
		expect(card).not.toContain('Coût de la réponse');
		expect(card).not.toContain('formatRunCost');
	});
});

describe('window size', () => {
	it('opens at 1440 by 900 and stops at 800 by 560', () => {
		const conf = JSON.parse(readFileSync(new URL('../../src-tauri/tauri.conf.json', import.meta.url), 'utf8'));
		const [window] = conf.app.windows;
		expect(window).toMatchObject({ width: 1440, height: 900, minWidth: 800, minHeight: 560 });
	});
});

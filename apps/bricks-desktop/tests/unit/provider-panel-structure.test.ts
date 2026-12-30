// Static checks of the provider settings (sources read, not rendered): the settings are a routed
// page with a compact icon rail, the « Usage » section sits in the final group after « Models »,
// the App mounts that page via `route === 'settings'`, the models section is built from the provider
// nav, the detail and the template picker (no more grouped list), the provider forms ask for no
// identifier, and the provider logo follows the resolved theme.
import { existsSync, readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const src = (path: string) => readFileSync(new URL(`../../src/${path}`, import.meta.url), 'utf8');
const exists = (path: string) => existsSync(new URL(`../../src/${path}`, import.meta.url));

const PAGE = 'lib/features/settings/SettingsPage.tsx';
const APP = 'App.tsx';
const PROVIDER_FORM = 'lib/features/settings/ProviderFormDialog.tsx';
const MODEL_FORM = 'lib/features/settings/ModelFormDialog.tsx';
const USAGE = 'lib/features/settings/UsageSettings.tsx';
const MODELS = 'lib/features/settings/ModelSettings.tsx';
const GROUP = 'lib/features/settings/ProviderGroup.tsx';
const GROUP_SVELTE = 'lib/features/settings/ProviderGroup.svelte';
const LOGO = 'lib/features/settings/ProviderLogo.tsx';

describe('the settings page: a compact icon rail with grouped sections', () => {
	const page = src(PAGE);

	it('renders a labelled navigation rail of section icon buttons with active state', () => {
		expect(page).toContain("aria-label={t('settings.railLabel')}");
		expect(page).toContain("aria-current={active ? 'page' : undefined}");
		expect(page).toContain('SECTIONS.map');
	});

	it('closes settings on Escape when no nested popup is active', () => {
		expect(page).toContain("if (event.key !== 'Escape' || event.defaultPrevented) return");
		expect(page).toContain('void router.closeSettings()');
	});

	it('renders the active section under its title, from its content component', () => {
		expect(page).toContain('<h1');
		expect(page).toContain('const CurrentContent = current.content');
		expect(page).toContain('<CurrentContent key={current.id} />');
	});
});

describe('the settings page: a usage section after models', () => {
	const page = src(PAGE);
	const sectionsStart = page.indexOf('const SECTIONS: Section[] = [');
	const sectionsBlock = page.slice(sectionsStart, page.indexOf('\n]', sectionsStart) + 2);

	it('declares the usage section with its label, the ChartColumn icon and the UsageSettings content', () => {
		expect(page).toContain(
			"{ id: 'usage', get label() { return t('common.usage') }, icon: ChartColumnIcon, content: UsageSettings, groupBreakBefore: true }"
		);
		expect(page).toMatch(/import\s*\{[^}]*\bChartColumnIcon\b[^}]*\}\s*from 'lucide-react'/);
		expect(page).toContain("import UsageSettings from './UsageSettings'");
	});

	it('separates basics, agent, and data groups via groupBreakBefore', () => {
		expect(sectionsBlock.indexOf("id: 'profiles'")).toBeLessThan(sectionsBlock.indexOf("id: 'usage'"));
		expect(sectionsBlock).toContain("id: 'profiles', get label() { return t('settings.profiles') }, icon: UsersIcon, content: AgentProfilesSettings, groupBreakBefore: true");
		expect(sectionsBlock).toContain("id: 'usage', get label() { return t('common.usage') }, icon: ChartColumnIcon, content: UsageSettings, groupBreakBefore: true");
	});

	it('lists it after the models section', () => {
		expect(sectionsBlock.indexOf("id: 'models'")).toBeGreaterThan(-1);
		expect(sectionsBlock.indexOf("id: 'usage'")).toBeGreaterThan(sectionsBlock.indexOf("id: 'models'"));
	});
});

describe('the App: the settings page replaces the dialog', () => {
	const app = src(APP);

	it('imports the settings page', () => {
		expect(app).toContain("import SettingsPage from '$lib/features/settings/SettingsPage'");
	});

	it('mounts it as a center route when route === settings', () => {
		expect(app).toContain("route === 'settings' ? (");
		expect(app).toContain('<SettingsPage />');
	});

	it('hides the right sidebar outside session routes', () => {
		expect(app).toContain("const showSessionControls = route === 'session'");
		expect(app).toContain('right={showSessionControls ? <RightSidebar /> : undefined}');
	});

	it('no longer mentions the settings dialog', () => {
		expect(app).not.toContain('SettingsDialog');
	});
});

describe('the provider and model forms: no identifier field', () => {
	it.each([PROVIDER_FORM, MODEL_FORM])('%s neither shows the identifier label nor validates an identifier', (file) => {
		const form = src(file);
		expect(form).not.toContain('common.identifier');
		expect(form).not.toContain('validateNewId');
	});
});

describe('the usage settings', () => {
	it('imports the Separator of the UI kit for the figures row and the legend', () => {
		expect(src(USAGE)).toContain("import { Separator } from '$lib/components/ui/separator'");
	});
});

describe('the models section', () => {
	const models = src(MODELS);

	it('is built from vertical provider groups, the flat model row, and the template picker sheet', () => {
		expect(models).toContain("import ProviderDetail from './ProviderDetail'");
		expect(models).toContain("import ProviderTemplatePicker from './ProviderTemplatePicker'");
		expect(models).toContain("import ModelRow");
		expect(models).toContain('<ProviderDetail');
		expect(models).toContain('<ProviderTemplatePicker');
		expect(models).toContain('<Sheet');
		expect(models).not.toContain('ProviderNav');
	});

	it('no longer imports the grouped provider list', () => {
		expect(models).not.toContain('ProviderGroup');
	});
});

describe('the grouped provider list', () => {
	it('is gone: there is no ProviderGroup', () => {
		expect(exists(GROUP)).toBe(false);
		expect(exists(GROUP_SVELTE)).toBe(false);
	});
});

describe('the provider logo', () => {
	const logo = src(LOGO);

	it('imports the light and the dark OpenCode marks from the provider icons', () => {
		expect(logo).toMatch(/from '\.\.\/\.\.\/\.\.\/assets\/provider-icons\/opencode-light\.svg'/);
		expect(logo).toMatch(/from '\.\.\/\.\.\/\.\.\/assets\/provider-icons\/opencode-dark\.svg'/);
		expect(exists('assets/provider-icons/opencode-light.svg')).toBe(true);
		expect(exists('assets/provider-icons/opencode-dark.svg')).toBe(true);
	});

	it('switches the mark on the resolved theme', () => {
		expect(logo).toContain("import { useTheme } from '$lib/theme/theme'");
		expect(logo).toContain("resolved === 'dark'");
	});
});

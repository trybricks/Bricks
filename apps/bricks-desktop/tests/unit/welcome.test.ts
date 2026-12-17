// The welcome screen of a new conversation: its interactive dot-grid backdrop, its four
// suggestions (they fill the draft, never send, and a replaced draft can be given back), and
// where it is shown.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { renderHtml } from './react-test-utils';
import { maskAtPoint, toRgb } from '../../src/lib/features/conversation/welcome/DotGrid';
import { welcomeBackdropMask } from '../../src/lib/features/conversation/welcome/WelcomeField';
import { STARTERS, prefillDraft, starterText } from '../../src/lib/features/conversation/welcome/starters';
import WelcomeView from '../../src/lib/features/conversation/welcome/WelcomeView';
import { setLanguage } from '../../src/lib/i18n/i18n';

const source = (path: string) => readFileSync(fileURLToPath(new URL(`../../src/${path}`, import.meta.url)), 'utf8');

describe('the dot grid backdrop', () => {
	it('parses 3-digit and 6-digit hex colours to normalised RGB triplets', () => {
		expect(toRgb('#3a3446')).toEqual([0x3a / 255, 0x34 / 255, 0x46 / 255]);
		expect(toRgb('fff')).toEqual([1, 1, 1]);
		expect(toRgb('#0f0')).toEqual([0, 1, 0]);
		expect(toRgb('not-a-color')).toEqual([1, 1, 1]);
	});

	it('clears protected hero/cards zones and shapes an organic hollow around the centre', () => {
		const zones = [{ left: 200, top: 100, right: 600, bottom: 350, radius: 20 }];
		const belowY = 360;
		expect(maskAtPoint(400, 220, zones, belowY, 32)).toBe(0);
		expect(maskAtPoint(50, 400, zones, belowY, 32)).toBe(0);
		expect(maskAtPoint(50, 200, zones, belowY, 32)).toBe(1);
		const edge = maskAtPoint(184, 220, zones, belowY, 32);
		expect(edge).toBeGreaterThan(0);
		expect(edge).toBeLessThan(1);

		expect(welcomeBackdropMask(550, 342, 1100, 760)).toBe(0);
		expect(welcomeBackdropMask(550, 720, 1100, 760)).toBe(0);
		expect(welcomeBackdropMask(550, 20, 1100, 760)).toBe(0);
		const sideSamples = [
			welcomeBackdropMask(40, 120, 1100, 760),
			welcomeBackdropMask(40, 340, 1100, 760),
			welcomeBackdropMask(1050, 380, 1100, 760),
		];
		expect(Math.max(...sideSamples)).toBeGreaterThan(0.2);
	});
});

describe('the suggestions', () => {
	it('are four, each with a label and a text in English and in French', () => {
		expect(STARTERS).toHaveLength(4);
		for (const language of ['en', 'fr'] as const) {
			setLanguage(language);
			for (const starter of STARTERS) expect(starterText(starter).trim()).not.toBe('');
		}
		setLanguage('fr');
	});

	it('fill an empty draft and report nothing to give back', () => {
		const draft = { text: '' };
		expect(prefillDraft(draft, 'Analyse ce code')).toBeNull();
		expect(draft.text).toBe('Analyse ce code');
	});

	it('give back the draft they replace', () => {
		const draft = { text: 'mon brouillon' };
		expect(prefillDraft(draft, 'Écris des tests pour ')).toBe('mon brouillon');
		expect(draft.text).toBe('Écris des tests pour ');
		expect(prefillDraft({ text: '   ' }, 'x')).toBeNull();
	});
});

describe('the welcome view', () => {
	it('shows the name, the line and four buttons in a named group, and a decorative dot grid', () => {
		setLanguage('fr');
		const html = renderHtml(WelcomeView, { onPick: () => {} });
		expect(html).toContain('Bricks');
		expect(html).toContain('Bienvenue sur Bricks.');
		expect(html).toContain('aria-label="Suggestions"');
		expect(html.match(/<button/g)).toHaveLength(4);
		expect(html).toContain('dot-grid');
		expect(html).toMatch(/<canvas[^>]*aria-hidden="true"/);
		expect(html).toContain('alt=""');
	});

	it('SessionPage shows the provider setup prompt when no provider is configured', () => {
		const sessionPage = source('lib/features/conversation/SessionPage.tsx');
		expect(sessionPage).toContain('!hasProviders');
		expect(sessionPage).toContain("t('app.noProviderConfigured')");
		expect(sessionPage).toContain("router.openSettings('models')");
	});
});

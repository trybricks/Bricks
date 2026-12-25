import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import {
	fileManagerRevealLabel,
	fileManagerRevealTitle,
	isWindowsPlatform,
	FileManagerButton,
} from '../../src/lib/features/file-icons/FileManagerButton';
import { renderHtml } from './react-test-utils';

const src = (path: string) => readFileSync(new URL(`../../src/${path}`, import.meta.url), 'utf8');

describe('FileManagerButton: native Finder / File Explorer reveal icon and labels', () => {
	it('detects Windows platforms and selects OS-specific labels', () => {
		expect(isWindowsPlatform('windows')).toBe(true);
		expect(isWindowsPlatform('macos')).toBe(false);
		expect(fileManagerRevealTitle('macos')).toBe('Afficher dans le Finder');
		expect(fileManagerRevealTitle('windows')).toBe('Afficher dans l’Explorateur de fichiers');
		expect(fileManagerRevealLabel('calcul.ts', 'macos')).toBe('Afficher calcul.ts dans le Finder');
		expect(fileManagerRevealLabel('calcul.ts', 'windows')).toBe('Afficher calcul.ts dans l’Explorateur de fichiers');
	});

	it('renders a bordered ZCode-style square button with accessible Finder label and fallback icon in SSR', () => {
		const html = renderHtml(FileManagerButton, { targetName: 'MEMORY.md' });
		expect(html).toContain('aria-label="Afficher MEMORY.md dans le Finder"');
		expect(html).toContain('title="Afficher dans le Finder"');
		expect(html).toContain('rounded-lg');
		expect(html).toContain('data-slot="file-manager-icon-fallback"');
	});

	it('replaces ExternalLinkIcon in ChangedFilesCard and wires FileManagerButton across reveal views', () => {
		const card = src('lib/features/conversation/timeline/ChangedFilesCard.tsx');
		expect(card).toContain('FileManagerButton');
		expect(card).not.toContain('ExternalLinkIcon');

		for (const file of [
			'lib/features/catalog/AgentProfilesView.tsx',
			'lib/features/catalog/SkillsView.tsx',
			'lib/features/settings/SkillsSettings.tsx',
			'lib/features/settings/ApplicationSettings.tsx',
			'lib/features/reader/ReaderPanel.tsx',
		]) {
			expect(src(file), file).toContain('FileManagerButton');
		}
		expect(src('lib/features/context/ProjectEnvironment.tsx')).toContain('fileManagerRevealTitle');
	});
});

describe('AppShell right divider: hidden on Context view, shown on side_panel views', () => {
	it('passes rightDivider={rightView !== "context"} from App to AppShell', () => {
		expect(src('App.tsx')).toContain("rightDivider={rightView !== 'context'}");
		const shell = src('lib/layout/AppShell.tsx');
		expect(shell).toContain('rightDivider = true');
		expect(shell).toContain("? 'w-px bg-border-subtle transition-colors hover:bg-border-strong'");
		expect(shell).toContain(": 'w-px bg-transparent'");
	});
});

// Unit tests for the right panel's « Plus » menu data (adkAccess.ts): every
// existing inspector view is offered once, under a label of the dialog title.
import { describe, expect, it } from 'vitest';
import { ADK_ACCESS_GROUPS, adkAccessViews } from '../../src/lib/features/context/adkAccess';
import { formatUsageK } from '../../src/lib/features/context/PlusMenu';

describe('formatUsageK', () => {
	it('rounds token counts to whole-integer k units', () => {
		expect(formatUsageK(0)).toBe('0k');
		expect(formatUsageK(499)).toBe('0k');
		expect(formatUsageK(500)).toBe('1k');
		expect(formatUsageK(1499)).toBe('1k');
		expect(formatUsageK(26000)).toBe('26k');
		expect(formatUsageK(26499)).toBe('26k');
		expect(formatUsageK(26500)).toBe('27k');
		expect(formatUsageK(50000)).toBe('50k');
	});
});

describe('adkAccess: right panel menu', () => {
	it('offers the streamlined ADK inspectors, each exactly once', () => {
		const views = adkAccessViews();
		expect(new Set(views).size).toBe(views.length);
		expect([...views].sort()).toEqual(
			[
				'context',
				'cost',
				'jobs',
				'mcp',
				'memory',
				'session',
				'tools'
			].sort()
		);
	});

	it('no longer offers removed views (code search, config, agent profiles, agent instances)', () => {
		const views = adkAccessViews() as string[];
		expect(views).not.toContain('agent_instances');
		expect(views).not.toContain('search');
		expect(views).not.toContain('config');
		expect(views).not.toContain('agents');
	});

	it('keeps group headings and item labels non-empty and free of duplicated labels', () => {
		const labels: string[] = [];
		for (const group of ADK_ACCESS_GROUPS) {
			expect(group.label.trim()).not.toBe('');
			expect(group.items.length).toBeGreaterThan(0);
			for (const item of group.items) {
				expect(item.label.trim()).not.toBe('');
				labels.push(item.label);
			}
		}
		expect(new Set(labels).size).toBe(labels.length);
	});

	it('uses expected labels including renamed MCP', () => {
		const label = (view: string) =>
			ADK_ACCESS_GROUPS.flatMap((g) => g.items).find((i) => i.view === view)?.label;
		expect(label('session')).toBe('Session');
		expect(label('mcp')).toBe('MCP');
		expect(label('agent_instances')).toBeUndefined();
		expect(label('agents')).toBeUndefined();
		expect(label('config')).toBeUndefined();
		expect(label('search')).toBeUndefined();
		expect(label('jobs')).toBe('Tâches de fond');
	});
});

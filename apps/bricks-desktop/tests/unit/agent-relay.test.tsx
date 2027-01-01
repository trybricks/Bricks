// @vitest-environment happy-dom
// AgentRelay: hub-and-spoke sub-agents graph rendering, selection, shimmer on running status,
// and direct open on agent name click.
import { describe, expect, it, vi } from 'vitest';
import { AgentRelay, type RelayAgent } from '../../src/lib/components/react-bits/AgentRelay';
import { flushReact, mountReact, renderHtml } from './react-test-utils';

const sampleAgents: RelayAgent[] = [
	{
		id: 'scout',
		name: 'Scout',
		status: 'Running',
		running: true,
		color: 'var(--info)',
	},
	{
		id: 'studio',
		name: 'Studio',
		status: 'Finished',
		running: false,
		color: 'var(--success)',
		hasUnappliedChanges: true,
	},
];

describe('AgentRelay', () => {
	it('returns nothing when no agents are provided', () => {
		expect(renderHtml(AgentRelay, { agents: [] })).toBe('');
	});

	it('renders shimmer only on running agents and unapplied dot when flagged', () => {
		const html = renderHtml(AgentRelay, {
			agents: sampleAgents,
			value: 'scout',
			label: 'Main',
			onOpen: () => {},
			unappliedLabel: 'Unapplied changes',
		});
		expect(html).toContain('Main');
		expect(html).toContain('Scout');
		expect(html).toContain('Studio');
		expect(html.match(/class="[^"]*\bshimmer\b[^"]*"/g)).toHaveLength(1);
		expect(html).toContain('aria-label="Unapplied changes"');
		expect(html).toContain('bg-warning');
	});

	it('selects an agent on row click and opens it directly on name click', () => {
		const onChange = vi.fn();
		const onOpen = vi.fn();
		const container = document.createElement('div');
		document.body.appendChild(container);
		const mounted = mountReact(AgentRelay, {
			target: container,
			props: {
				agents: sampleAgents,
				onChange,
				onOpen,
				duration: 0,
			},
		});

		try {
			const rows = container.querySelectorAll<HTMLElement>('[role="radio"]');
			expect(rows).toHaveLength(2);
			expect(rows[0]?.getAttribute('aria-checked')).toBe('true');

			flushReact(() => {
				rows[1]?.click();
			});
			expect(onChange).toHaveBeenCalledWith('studio');
			expect(onOpen).not.toHaveBeenCalled();

			const nameButtons = container.querySelectorAll<HTMLButtonElement>('[data-agent-open]');
			flushReact(() => {
				nameButtons[0]?.click();
			});
			expect(onOpen).toHaveBeenCalledWith('scout');
		} finally {
			mounted.unmount();
			container.remove();
		}
	});
});

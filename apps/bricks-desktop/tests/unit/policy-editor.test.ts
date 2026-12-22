// @vitest-environment happy-dom
// The policy editor and the mode menu of the conversation, rendered: one click changes the
// mode, the rules appear under Choose only, and every known tool has its line.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import PolicyEditor from '../../src/lib/features/permissions/PolicyEditor';
import { unchosenPolicy, withMode, withTool } from '../../src/lib/features/permissions/policy';
import type { SessionPolicy } from '../../src/lib/ipc/engine';
import { flushReact, mountReact, type MountedComponent } from './react-test-utils';

const TOOLS = [
	{ name: 'Bash', group: 'execute' as const },
	{ name: 'Read', group: 'read' as const }
];

let target: HTMLDivElement;
let component: MountedComponent<object> | null = null;

beforeEach(() => {
	target = document.createElement('div');
	document.body.appendChild(target);
});

afterEach(() => {
	component?.unmount();
	component = null;
	target.remove();
});

function mount(policy: SessionPolicy) {
	const onchange = vi.fn<(policy: SessionPolicy) => void>();
	component = mountReact(PolicyEditor, { target, props: { policy, tools: TOOLS, onchange } });
	return onchange;
}

function click(label: string, within: Element = target) {
	const button = [...within.querySelectorAll('button')].find((b) => (b.getAttribute('aria-label') ?? b.textContent?.trim()) === label);
	if (!button) throw new Error(`no button ${label}`);
	flushReact(() => button.click());
}

const line = (name: string) => {
	const found = [...target.querySelectorAll('li')].find((li) => li.textContent?.startsWith(name));
	if (!found) throw new Error(`no line ${name}`);
	return found;
};

describe('PolicyEditor', () => {
	it('chooses a mode in one click, and does nothing for the one in force', () => {
		const onchange = mount(withMode(unchosenPolicy(), 'ask'));
		click('Ask');
		expect(onchange).not.toHaveBeenCalled();
		click('Run(recommandé)');
		expect(onchange).toHaveBeenCalledExactlyOnceWith(withMode(unchosenPolicy(), 'run'));
	});

	it('shows the modes alone: no sentence, and no rule outside Choose', () => {
		mount(withMode(unchosenPolicy(), 'run'));
		expect(target.textContent).toBe('AskRun(recommandé)Choose');
		expect(target.querySelector('li')).toBeNull();
	});

	it('edits a group and a tool under Choose, and gives a tool back to its group', () => {
		const policy = withTool(withMode(unchosenPolicy(), 'choose'), 'Bash', 'cannot');
		const onchange = mount(policy);
		click('Can', line('Web et navigateur'));
		expect(onchange.mock.lastCall![0].rules.web).toBe('can');

		const perTool = [...target.querySelectorAll('button')].find((b) => b.textContent?.startsWith('Par outil'));
		flushReact(() => perTool!.click());
		// The effect of the group is shown, without a rule to remove.
		const inForce = (name: string) => line(name).querySelector('[data-state="on"]')?.getAttribute('aria-label');
		expect(line('Read').textContent).toBe('Read');
		expect(inForce('Read')).toBe('Can');
		expect(inForce('Bash')).toBe('Cannot');
		click('Can', line('Read'));
		expect(onchange.mock.lastCall![0].rules.tools).toEqual({ bash: 'cannot', read: 'can' });
		click('Request', line('Read'));
		expect(onchange.mock.lastCall![0].rules.tools).toEqual({ bash: 'cannot', read: 'request' });

		const reset = line('Bash').querySelector<HTMLButtonElement>('button[aria-label="Retirer la règle de Bash"]');
		flushReact(() => reset!.click());
		expect(onchange.mock.lastCall![0].rules.tools).toEqual({});
	});
});

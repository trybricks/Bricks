// The permission policy helpers the settings and the policy editor use (pure functions, no
// engine): the modes, effects and groups, the unchosen policy, and the edits that keep the
// rules of a policy and never change the policy they are given.
import { describe, expect, it } from 'vitest';
import {
	EFFECT_OPTIONS,
	GROUP_ROWS,
	MODE_OPTIONS,
	defaultRules,
	isPermissionMode,
	isRuleEffect,
	modeLabel,
	toolRows,
	unchosenPolicy,
	withGroup,
	withMode,
	withTool
} from '../../src/lib/features/permissions/policy';
import type { SessionPolicy } from '../../src/lib/ipc/engine';

const choose: SessionPolicy = {
	mode: 'choose',
	rules: { read: 'can', write: 'cannot', execute: 'request', web: 'cannot', tools: { bash: 'can' } },
	chosen: true
};

describe('labels and options', () => {
	it('offers the three modes and the three effects in order, by their own names', () => {
		expect(MODE_OPTIONS.map((o) => [o.value, o.label])).toEqual([
			['ask', 'Ask'],
			['run', 'Run'],
			['choose', 'Choose']
		]);
		expect(EFFECT_OPTIONS.map((o) => [o.value, o.label])).toEqual([
			['can', 'Can'],
			['cannot', 'Cannot'],
			['request', 'Request']
		]);
	});

	it('edits the four groups of the Choose mode', () => {
		expect(GROUP_ROWS.map((r) => r.key)).toEqual(['read', 'write', 'execute', 'web']);
	});

	it('labels a policy by its mode, or as not chosen', () => {
		expect(modeLabel(unchosenPolicy())).toBe('Non choisi');
		expect(modeLabel({ ...choose, mode: 'run' })).toBe('Run');
		expect(modeLabel(choose)).toBe('Choose');
	});

	it('accepts only known modes and effects, not the former ones', () => {
		expect(isPermissionMode('choose')).toBe(true);
		expect(isPermissionMode('execute')).toBe(false);
		expect(isRuleEffect('cannot')).toBe(true);
		expect(isRuleEffect('deny')).toBe(false);
		expect(isRuleEffect('')).toBe(false);
	});
});

describe('the policy a session starts from', () => {
	it('is not chosen, and behaves as Ask', () => {
		expect(unchosenPolicy()).toEqual({ mode: 'ask', rules: defaultRules(), chosen: false });
		expect(defaultRules()).toEqual({
			read: 'can',
			write: 'request',
			execute: 'request',
			web: 'request',
			tools: {}
		});
	});
});

describe('edits return a new policy and keep the rules', () => {
	it('choosing a mode keeps the rules for a later return', () => {
		const run = withMode(choose, 'run');
		expect(run).toEqual({ mode: 'run', rules: choose.rules, chosen: true });
		expect(withMode(run, 'choose')).toEqual(choose);
	});

	it('setting a group chooses the Choose mode and changes only that group', () => {
		const changed = withGroup(unchosenPolicy(), 'web', 'can');
		expect(changed).toEqual({ mode: 'choose', rules: { ...defaultRules(), web: 'can' }, chosen: true });
	});

	it('a tool rule is set under its lowercase name, and removed with null', () => {
		const set = withTool(choose, 'Edit', 'cannot');
		expect(set.rules.tools).toEqual({ bash: 'can', edit: 'cannot' });
		expect(withTool(set, 'Bash', null).rules.tools).toEqual({ edit: 'cannot' });
	});

	it('never changes the policy it is given', () => {
		const before = JSON.stringify(choose);
		withGroup(choose, 'write', 'can');
		withTool(choose, 'Write', 'can');
		withTool(choose, 'Bash', null);
		withMode(choose, 'ask');
		expect(JSON.stringify(choose)).toBe(before);
	});
});

describe('tool rows', () => {
	it('list every known tool with its own rule or the one of its group, by name', () => {
		const rows = toolRows(choose, [
			{ name: 'Write', group: 'write' },
			{ name: 'Bash', group: 'execute' },
			{ name: 'Browser', group: 'web' }
		]);
		expect(rows).toEqual([
			{ name: 'Bash', own: 'can', inherited: 'request' },
			{ name: 'Browser', own: null, inherited: 'cannot' },
			{ name: 'Write', own: null, inherited: 'cannot' }
		]);
	});

	it('keep a rule whose tool is not known here, so it can be removed', () => {
		const policy = withTool(choose, 'mcp__docs__search', 'cannot');
		expect(toolRows(policy, [{ name: 'Bash', group: 'execute' }])).toEqual([
			{ name: 'Bash', own: 'can', inherited: 'request' },
			{ name: 'mcp__docs__search', own: 'cannot', inherited: null }
		]);
	});
});

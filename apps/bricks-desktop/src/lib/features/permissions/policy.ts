// The permission policy as the interface shows and edits it (pure functions).
// The engine decides; these helpers only build the policy a person chose.
// The mode and effect names are the product's own terms, the same in every language.

import {
	CheckIcon,
	HandIcon,
	ScaleIcon,
	SlidersHorizontalIcon,
	XIcon,
	ZapIcon,
	type LucideIcon
} from 'lucide-react';
import { t, localeTag } from '$lib/i18n/i18n'
import type {
	ChooseRules,
	PermissionMode,
	RuleEffect,
	SessionPolicy,
	ToolGroup
} from '$lib/ipc/engine';

export interface ModeOption {
	value: PermissionMode;
	label: string;
	/** What the mode means, for the menu of the conversation. */
	detail: string;
	icon: LucideIcon;
	recommended?: boolean;
}

export const MODE_OPTIONS: readonly ModeOption[] = [
	{ value: 'ask', label: 'Ask', icon: HandIcon, get detail() { return t('permissions.askDetail') } },
	{ value: 'run', label: 'Run', icon: ZapIcon, recommended: true, get detail() { return t('permissions.runDetail') } },
	{ value: 'choose', label: 'Choose', icon: SlidersHorizontalIcon, get detail() { return t('permissions.chooseDetail') } }
];

export const EFFECT_OPTIONS: ReadonlyArray<{ value: RuleEffect; label: string; icon: LucideIcon }> = [
	{ value: 'can', label: 'Can', icon: CheckIcon },
	{ value: 'cannot', label: 'Cannot', icon: XIcon },
	{ value: 'request', label: 'Request', icon: ScaleIcon }
];

/** The groups of the Choose mode, in the order shown. */
export const GROUP_ROWS: ReadonlyArray<{ key: ToolGroup; label: string }> = [
	{ key: 'read', get label() { return t('permissions.readAndSearch') } },
	{ key: 'write', get label() { return t('permissions.writeFiles') } },
	{ key: 'execute', get label() { return t('permissions.commandsAndSubAgents') } },
	{ key: 'web', get label() { return t('permissions.webAndBrowser') } }
];

/** A tool a rule can name, with the group it follows without one. */
export interface PolicyTool {
	name: string;
	group: ToolGroup;
}

/** A line of the per-tool rules. */
export interface ToolRow {
	name: string;
	/** Its own rule, if it has one. */
	own: RuleEffect | null;
	/** What its group says (`null`: a tool not known here, whose group is not either). */
	inherited: RuleEffect | null;
}

/** The rules a policy starts from. */
export function defaultRules(): ChooseRules {
	return { read: 'can', write: 'request', execute: 'request', web: 'request', tools: {} };
}

/** Nothing chosen yet: behaves as Ask. */
export function unchosenPolicy(): SessionPolicy {
	return { mode: 'ask', rules: defaultRules(), chosen: false };
}

export function isPermissionMode(value: unknown): value is PermissionMode {
	return MODE_OPTIONS.some((o) => o.value === value);
}

export function isRuleEffect(value: unknown): value is RuleEffect {
	return EFFECT_OPTIONS.some((o) => o.value === value);
}

export function modeLabel(policy: SessionPolicy): string {
	if (!policy.chosen) return t('permissions.notChosen');
	return MODE_OPTIONS.find((o) => o.value === policy.mode)?.label ?? policy.mode;
}

export function effectLabel(effect: RuleEffect): string {
	return EFFECT_OPTIONS.find((o) => o.value === effect)?.label ?? effect;
}

export function groupLabel(group: ToolGroup): string {
	return GROUP_ROWS.find((row) => row.key === group)?.label ?? group;
}

/** The policy with `mode` chosen; the rules are kept for a later return to Choose. */
export function withMode(policy: SessionPolicy, mode: PermissionMode): SessionPolicy {
	return { mode, rules: cloneRules(policy.rules), chosen: true };
}

/** The Choose policy with one group set to `effect`. */
export function withGroup(policy: SessionPolicy, group: ToolGroup, effect: RuleEffect): SessionPolicy {
	return { mode: 'choose', rules: { ...cloneRules(policy.rules), [group]: effect }, chosen: true };
}

/** The Choose policy with a rule of its own for `tool` (`null`: back to its group's). */
export function withTool(policy: SessionPolicy, tool: string, effect: RuleEffect | null): SessionPolicy {
	const rules = cloneRules(policy.rules);
	const name = tool.toLowerCase();
	if (effect === null) delete rules.tools[name];
	else rules.tools[name] = effect;
	return { mode: 'choose', rules, chosen: true };
}

/** Every tool with its rule: the known ones, and those only a rule names (an MCP server not
 *  connected now), sorted by name. */
export function toolRows(policy: SessionPolicy, tools: readonly PolicyTool[]): ToolRow[] {
	const known = new Set(tools.map((tool) => tool.name.toLowerCase()));
	const rows: ToolRow[] = tools.map((tool) => ({
		name: tool.name,
		own: policy.rules.tools[tool.name.toLowerCase()] ?? null,
		inherited: policy.rules[tool.group]
	}));
	for (const [name, own] of Object.entries(policy.rules.tools)) {
		if (!known.has(name)) rows.push({ name, own, inherited: null });
	}
	return rows.sort((a, b) => a.name.localeCompare(b.name, localeTag()));
}

function cloneRules(rules: ChooseRules): ChooseRules {
	return { ...rules, tools: { ...rules.tools } };
}

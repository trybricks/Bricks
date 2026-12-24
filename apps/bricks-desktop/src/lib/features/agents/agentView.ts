// Sub-agent presentation: state mapping and labels.
// Pure helpers, no component state.

import { t, numberFormat, dateTimeFormat } from '$lib/i18n/i18n';
import type { Termination } from '$lib/ipc/engine';
import type { AgentInfo } from '$lib/state/conversation';

/** What a sub-agent at rest is, in a word: paused, or how its last turn went wrong. Nothing while it works. */
export function restLabel(agent: Pick<AgentInfo, 'state' | 'lastOutcome'>): string | null {
	if (agent.state === 'running') return null;
	if (agent.state === 'killed') return t('agents.killed');
	switch (agent.lastOutcome) {
		case 'failed':
			return t('common.failed');
		case 'incomplete':
			return t('agents.incomplete');
		case 'interrupted':
			return t('agents.interrupted');
		default:
			return t('agents.paused');
	}
}

export { formatDuration } from '../conversation/format';

const TIME = dateTimeFormat({
	hour: '2-digit',
	minute: '2-digit',
	second: '2-digit'
});

export function formatTime(ms: number): string {
	return TIME.format(new Date(ms));
}

const COUNT = numberFormat();
const USD = numberFormat({
	style: 'currency',
	currency: 'USD',
	maximumFractionDigits: 4
});

export function formatUsd(amount: number): string {
	return USD.format(amount);
}

export function formatCount(n: number): string {
	return COUNT.format(n);
}

export function terminationLabel(end: Termination | undefined): string | null {
	if (!end) return null;
	switch (end.kind) {
		case 'completed':
			return t('agents.finishedNormally');
		case 'output_truncated':
			return t('agents.outputTruncatedContinuation', { count: String(end.continuations) });
		case 'no_progress':
			return t('agents.noProgressRepetition', { count: String(end.repeats) });
		default:
			// A kind of an earlier version: interrupted, never a success.
			return t('common.interruptedEndOldSession');
	}
}

/** Git porcelain letter of a changed file. */
export function changeStatusLabel(code: string): string {
	switch (code) {
		case 'A':
			return t('common.added');
		case 'M':
			return t('common.modified');
		case 'D':
			return t('common.deleted');
		case 'R':
			return t('common.renamed');
		case 'C':
			return t('common.copied');
		default:
			return code;
	}
}

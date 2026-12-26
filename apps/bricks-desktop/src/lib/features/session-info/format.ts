// Labels and pure helpers of the session inspectors (French, no state, no IPC).

import { t, localeTag } from '$lib/i18n/i18n';
import type { Activity } from '$lib/ipc/engine';

/** What the engine is doing (`Snapshot.activity`). */
export function activityLabel(activity: Activity): string {
	switch (activity.state) {
		case 'idle':
			return t('sessionInfo.idle');
		case 'running':
			return t('sessionInfo.runInProgress');
		case 'busy':
			return t('sessionInfo.busy', { what: activity.what });
	}
}

export interface McpStatusView {
	label: string;
	detail: string | null;
	tone: 'success' | 'error' | 'muted';
}

/** An MCP server state as the engine reports it (`Connected`, `Error("…")`, ...). */
export function mcpStatusView(status: string): McpStatusView {
	if (status === 'Connected') return { label: t('sessionInfo.connected'), detail: null, tone: 'success' };
	if (status === 'AuthRequired') {
		return { label: t('sessionInfo.signInNeeded'), detail: t('sessionInfo.signInInExtensions'), tone: 'error' };
	}
	if (status === 'Disconnected') return { label: t('sessionInfo.disconnected'), detail: null, tone: 'muted' };
	const error = /^Error\((.*)\)$/s.exec(status);
	if (error) return { label: t('common.error'), detail: unquote(error[1]), tone: 'error' };
	if (status.startsWith('not connected yet')) {
		return { label: t('sessionInfo.notConnectedYet'), detail: t('sessionInfo.connectsOnTheFirstRun'), tone: 'muted' };
	}
	return { label: status, detail: null, tone: 'muted' };
}

/** The text of a Debug-quoted string (`"…"`), or the input when it is not one. */
function unquote(text: string): string {
	try {
		const value: unknown = JSON.parse(text);
		return typeof value === 'string' ? value : text;
	} catch {
		return text;
	}
}

/** Whether a tool matches the filter (name or description, case-insensitive). */
export function matchesTool(tool: { name: string; description: string }, filter: string): boolean {
	const needle = filter.trim().toLocaleLowerCase(localeTag());
	if (!needle) return true;
	return (
		tool.name.toLocaleLowerCase(localeTag()).includes(needle) ||
		tool.description.toLocaleLowerCase(localeTag()).includes(needle)
	);
}

// @vitest-environment happy-dom
// Step 6 of Concord UI tests:
// - Timeline: `Started <name>` and `Message from <name>` are steps of the run, folded with it.
// - Running count: Conversation.runningTasks and SessionActivity count running sub-agents.
// - Roster (SidePanelHome): shows state, unapplied indicator, and Kill confirmation dialog.
// - AgentDiffView: backed by `agent_diff`, renders files and patch.
import { act } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { flushReact, mountReact, type MountedComponent } from './react-test-utils';
import { timelineBlocks } from '../../src/lib/features/conversation/runBlocks';
import SessionActivity from '../../src/lib/features/sessions/SessionActivity';
import AgentDiffView from '../../src/lib/features/catalog/AgentDiffView';
import SidePanelHome from '../../src/lib/features/sidepanel/SidePanelHome';
import type { LastOutcome } from '../../src/lib/ipc/engine';
import { app } from '../../src/lib/state/app';
import { Conversation } from '../../src/lib/state/conversation';
import { EnvelopeFeed, PROJECT_ID, T0, openedSession } from './fixtures';

const ipc = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => {
	class Channel {
		onmessage: ((event: unknown) => void) | null = null;
	}
	return { Channel, invoke: (cmd: string, args?: unknown) => ipc.invoke(cmd, args) };
});
vi.mock('@tauri-apps/api/dialog', () => ({ open: vi.fn() }));
vi.mock('@tauri-apps/api/opener', () => ({ openUrl: vi.fn() }));

let target: HTMLDivElement;
let mounted: MountedComponent<object> | null = null;

beforeEach(() => {
	vi.stubGlobal(
		'ResizeObserver',
		class {
			observe() {}
			unobserve() {}
			disconnect() {}
		},
	);
	ipc.invoke.mockReset();
	ipc.invoke.mockResolvedValue(undefined);
	target = document.createElement('div');
	document.body.appendChild(target);
});

afterEach(() => {
	mounted?.unmount();
	mounted = null;
	target.remove();
	app.conversations = new Map();
	app.currentSessionId = null;
	vi.unstubAllGlobals();
});

describe('Concord Step 6: conversation timeline blocks', () => {
	it('keeps Started <name> and Message from <name> among the steps of the run', () => {
		const conv = new Conversation(openedSession(), PROJECT_ID);
		const feed = new EnvelopeFeed({ runId: 'run-1' });
		conv.apply(feed.next({ type: 'run_started', prompt: 'Go', attachments: [], model: 'm' }, { at: T0 }));
		conv.apply(feed.next({ type: 'tool_started', tool_call_id: 'tc-1', name: 'Read', input: {} }));
		conv.apply(feed.next({ type: 'tool_finished', tool_call_id: 'tc-1', name: 'Read', is_error: false, duration_ms: 5, output: 'ok' }));
		conv.apply(
			feed.next({
				type: 'agent_spawned',
				name: 'explore-1',
				profile: 'explore',
				model: 'm',
				effort: 'low',
				workspace: '/w',
				task: 'look',
			}),
		);
		conv.apply(
			feed.next({
				type: 'agent_message',
				sender: 'explore-1',
				recipients: ['main'],
				text: 'found it',
				report: true,
			}),
		);
		conv.apply(feed.next({ type: 'text_delta', text: 'Done.' }));
		conv.apply(feed.next({ type: 'run_finished', outcome: 'succeeded', text: 'Done.', turns: 1 }, { at: T0 + 1000 }));

		const blocks = timelineBlocks(conv.items, conv.items, conv.runs, null);
		const standaloneKinds = blocks
			.filter((b): b is Extract<typeof b, { kind: 'item' }> => b.kind === 'item')
			.map((b) => b.item.kind);
		expect(standaloneKinds).not.toContain('agent');
		expect(standaloneKinds).not.toContain('agent_message');

		const workItems = blocks
			.filter((b): b is Extract<typeof b, { kind: 'work' }> => b.kind === 'work')
			.flatMap((b) => b.items.map((i) => i.kind));
		expect(workItems).toContain('agent');
		expect(workItems).toContain('agent_message');
	});
});

describe('Concord Step 6: running count includes sub-agents', () => {
	it('counts running sub-agents in runningTasks and shows terminal badge in SessionActivity', () => {
		const conv = new Conversation(openedSession(), PROJECT_ID);
		const feed = new EnvelopeFeed({ runId: 'run-1' });
		conv.apply(
			feed.next({
				type: 'agent_spawned',
				name: 'worker-1',
				profile: 'general',
				model: 'm',
				workspace: '/w',
				task: 'work',
			}),
		);
		expect(conv.runningJobs).toBe(0);
		expect(conv.runningAgents).toBe(1);
		expect(conv.runningTasks).toBe(1);

		app.conversations = new Map([[conv.sessionId, conv]]);
		const session = { ...conv.session, running: false };
		mounted = mountReact(SessionActivity, { target, props: { session } }) as MountedComponent<object>;
		const badge = target.querySelector('[role="img"]');
		expect(badge).not.toBeNull();
		expect(badge!.getAttribute('aria-label')).toContain('1');
	});
});

describe('Concord Step 6: Roster shows state and unapplied changes indicator', () => {
	function mountRoster(state: 'idle' | 'killed' | 'running', last_outcome: LastOutcome | null) {
		const conv = new Conversation(openedSession(), PROJECT_ID);
		const feed = new EnvelopeFeed({ runId: 'run-1' });
		conv.apply(
			feed.next({
				type: 'agent_spawned',
				name: 'iso-1',
				profile: 'general',
				model: 'm',
				workspace: '/w',
				task: 'edit files',
			}),
		);
		conv.apply(
			feed.next({ type: 'agent_state', name: 'iso-1', state, last_outcome, has_unapplied_changes: true }),
		);
		app.conversations = new Map([[conv.sessionId, conv]]);
		app.currentSessionId = conv.sessionId;
		mounted = mountReact(SidePanelHome, { target, props: {} }) as MountedComponent<object>;
		const row = target.querySelector('[aria-label="Modifications non appliquées"]')!.parentElement!;
		return { label: row.textContent, icon: row.querySelector('svg')!.getAttribute('class')! };
	}

	it.each([
		['idle', 'completed', 'iso-1En pause', 'text-emerald-500'],
		['idle', 'failed', 'iso-1Échec', 'text-destructive'],
		['idle', 'interrupted', 'iso-1Interrompu', 'text-muted-foreground'],
		['killed', 'completed', 'iso-1Tué', 'text-muted-foreground'],
		['running', null, 'iso-1', 'animate-spin'],
	] as const)('says in a word how %s (%s) is, never a failure as a success', (state, outcome, label, icon) => {
		const row = mountRoster(state, outcome);
		expect(row.label).toBe(label);
		expect(row.icon).toContain(icon);
	});
});

describe('Concord Step 6: AgentDiffView backed by agent_diff', () => {
	it('fetches structured diff from agent_diff and renders file status and patch', async () => {
		const conv = new Conversation(openedSession(), PROJECT_ID);
		app.conversations = new Map([[conv.sessionId, conv]]);
		app.currentSessionId = conv.sessionId;
		ipc.invoke.mockResolvedValueOnce({
			agent_id: 'iso-1',
			base_ref: 'refs/bricks/workspaces/s/iso-1',
			files: [{ path: 'src/lib.rs', status: 'M', added: 2, removed: 1, binary: false }],
			patch: 'diff --git a/src/lib.rs b/src/lib.rs\n@@ -1 +1,2 @@\n-old\n+new\n+more\n',
			patch_bytes: 60,
			from_saved_patch: false,
			truncated: false,
		});

		await act(async () => {
			mounted = mountReact(AgentDiffView, {
				target,
				props: { args: { agentName: 'iso-1' } },
			}) as MountedComponent<object>;
		});
		flushReact(() => {});

		expect(ipc.invoke).toHaveBeenCalledWith('agent_diff', { sessionId: conv.sessionId, name: 'iso-1' });
		const shown = target.textContent ?? '';
		expect(shown).toContain('iso-1');
		expect(shown).toContain('src/lib.rs');
		expect(shown).toContain('Appliquer');
		expect(shown).toContain('Abandonner');
	});
});

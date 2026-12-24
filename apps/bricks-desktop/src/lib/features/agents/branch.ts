// A sub-agent's read-only branch: its work replayed as a conversation of its own
// (its mission, its steps and tool calls, its answer), so it reads exactly like
// the main conversation with the same components. Built from the steps the
// parent conversation keeps for it (`AgentInfo.log`); nothing is sent from it.
import { t } from '$lib/i18n/i18n'
import type { Envelope, Snapshot, Usage } from '$lib/ipc/engine'
import { Conversation, type AgentInfo, type AgentStep } from '$lib/state/conversation'
import { SCHEMA_VERSION } from '$lib/ipc/engine'

/** The run of one execution of a sub-agent, in its branch. */
export function branchRunId(agentId: string, execution: number): string {
  return `${agentId}:${execution}`
}

/** The name a sub-agent goes by: its identity name, else its profile. */
export function agentName(agent: Pick<AgentInfo, 'spawn'>): string {
  const label = agent.spawn.agent_id?.trim()
  return label ? label : t('common.agent', { profile: agent.spawn.profile })
}

/** The branch of `agent`, as it stands now. */
export function agentBranch(parent: Conversation, agent: AgentInfo): Conversation {
  const zero: Usage = {
    input_tokens: 0,
    output_tokens: 0,
    input_token_details: {
      no_cache_tokens: 0,
      cache_read_tokens: 0,
      cache_write_tokens: 0,
    },
    output_token_details: {
      text_tokens: 0,
      reasoning_tokens: 0,
    },
  }
  const snapshot = {
    session_id: parent.sessionId,
    title: agentName(agent),
    working_dir: agent.spawn.workspace,
    model: agent.spawn.model.applied,
    reasoning: null,
    effective_reasoning: null,
    activity: { state: 'idle' },
    maintenance_running: false,
    interactive: false,
    context: parent.context,
    usage: zero,
    pending_approvals: [],
    memory_space: null,
    permission_policy: parent.permissions?.policy,
    permission_revision: parent.permissions?.revision ?? 0,
  } as unknown as Snapshot
  const branch = new Conversation(
    {
      session: { ...parent.session, title: agentName(agent), running: false },
      snapshot,
      history: [],
      recent_events: [],
      last_seq: 0,
      run_labels: [],
      run_records: [],
    },
    parent.projectId,
  )
  branch.readOnly = true
  branch.ownAgentId = agent.id
  applyAgentSteps(branch, agent, 0)
  return branch
}

/** Cursor tracking what has been applied from `agent.log` into a branch. */
export interface BranchCursor {
  applied: number
  steps: readonly AgentStep[]
  tailStep: AgentStep | null
  tailTextLen: number
}

function stepDeltaTextLength(step: AgentStep | null): number {
  if (!step) return 0
  if (step.event.type === 'text_delta' || step.event.type === 'thinking_delta') {
    return step.event.text.length
  }
  return 0
}

/** Captures a cursor matching the current state of `agent.log`. */
export function createBranchCursor(agent: AgentInfo): BranchCursor {
  const tailStep = agent.log.at(-1) ?? null
  return {
    applied: agent.log.length,
    steps: [...agent.log],
    tailStep,
    tailTextLen: stepDeltaTextLength(tailStep),
  }
}

/** Length of the unchanged prefix between previously applied steps and `next`. */
export function commonLogPrefix(prev: readonly AgentStep[], next: readonly AgentStep[]): number {
  const limit = Math.min(prev.length, next.length)
  let i = 0
  while (i < limit && prev[i] === next[i]) i += 1
  return i
}

/** Replays the agent's steps from `from` into its branch. */
export function applyAgentSteps(branch: Conversation, agent: AgentInfo, from: number): void {
  for (let i = from; i < agent.log.length; i++) {
    const step = agent.log[i]
    branch.apply({
      ...step.event,
      schema: SCHEMA_VERSION,
      session_id: branch.sessionId,
      run_id: branchRunId(agent.id, step.execution),
      seq: Math.max(i + 1, branch.lastSeq + 1),
      at: step.at,
    } as Envelope)
  }
}

/**
 * Synchronizes `branch` when `agent.log` mutated in place (concatenated tail delta
 * or truncated by a `stream_retry`). Returns `false` if the log was rewritten
 * without a `stream_retry` event and needs a full rebuild.
 */
export function syncAgentLogChange(
  branch: Conversation,
  agent: AgentInfo,
  cursor: BranchCursor,
  common: number,
): boolean {
  if (common === cursor.applied - 1 && cursor.tailStep !== null && agent.log.length >= cursor.applied) {
    const prev = cursor.tailStep
    const curr = agent.log[common]
    if (
      curr.execution === prev.execution &&
      curr.event.type === prev.event.type &&
      (curr.event.type === 'text_delta' || curr.event.type === 'thinking_delta') &&
      (prev.event.type === 'text_delta' || prev.event.type === 'thinking_delta') &&
      curr.event.text.length >= cursor.tailTextLen &&
      curr.event.text.startsWith(prev.event.text)
    ) {
      const slice = curr.event.text.slice(cursor.tailTextLen)
      if (slice.length > 0) {
        branch.apply({
          type: curr.event.type,
          text: slice,
          schema: SCHEMA_VERSION,
          session_id: branch.sessionId,
          run_id: branchRunId(agent.id, curr.execution),
          seq: branch.lastSeq + 1,
          at: curr.at,
        } as Envelope)
      }
      if (agent.log.length > cursor.applied) {
        applyAgentSteps(branch, agent, cursor.applied)
      }
      return true
    }
  }
  if (common < cursor.applied && agent.log[common]?.event.type === 'stream_retry') {
    applyAgentSteps(branch, agent, common)
    return true
  }
  return false
}

// The responses of a conversation: what the person copies with « Copier », and where
// that button goes. A response is the items of one run (or, for a stored history
// without run ids, the items after one user message). A run that a finished job opens
// continues the response before it: one button, after the last answer. Pure: unit-tested
// (tests/unit/responses.test.ts).
import type { RunRecord } from '$lib/ipc/client'
import { openedRun, type RunInfo, type TimelineItem } from '$lib/state/conversation'

export interface ResponseGroup {
  /** Stable within a conversation: the run id, else the user item's id. */
  key: string
  /** The user message that asked for it (`null` when the history does not hold it). */
  userItemId: string | null
  runId: string | null
  /** Every run of the response: the one the message started, then those that continued it. */
  runIds: string[]
  /** The assistant items of the response, in order. */
  assistantItemIds: string[]
  /**
   * The item the copy button follows: the run's end summary when the history holds
   * one, else the last item of the response. `null` when empty.
   */
  anchorItemId: string | null
  /** Whether the run ended (or the stored history, which only holds ended runs). */
  complete: boolean
  /** Timestamp (ms) when the run finished, when known. */
  finishedAt: number | null
  copyText: string
}

interface Open {
  userItemId: string | null
  runId: string | null
  /** Opened by a finished job, not by a message. */
  continues: boolean
  items: TimelineItem[]
  assistants: string[]
  ended: boolean
  endItemId: string | null
}

/**
 * The response groups of a conversation, in order. Built from every item (not the
 * visible ones). A group starts at a user item, or at an item of another run.
 */
export function responseGroups(
  items: readonly TimelineItem[],
  runs: ReadonlyMap<string, RunInfo>,
  runRecords: readonly RunRecord[] = [],
): ResponseGroup[] {
  const records = new Map(runRecords.map((r) => [r.run_id, r]))
  const groups: ResponseGroup[] = []
  const state: { open: Open | null } = { open: null }

  const close = () => {
    if (state.open) {
      const group = finish(state.open, groups.length, runs, records)
      const before = state.open.continues ? groups.pop() : undefined
      groups.push(before ? joined(before, group) : group)
    }
    state.open = null
  }

  for (const item of items) {
    if (item.kind === 'user') {
      close()
      state.open = { userItemId: item.id, runId: item.runId ?? null, continues: false, items: [], assistants: [], ended: false, endItemId: null }
      continue
    }
    if (item.kind === 'run_end') {
      if (state.open?.runId === item.runId) {
        state.open.ended = true
        state.open.endItemId = item.id
      }
      continue
    }
    const continues = openedRun(item) !== undefined
    if (continues) close()
    const current = state.open
    if (item.runId && current?.runId && current.runId !== item.runId) close()
    if (!state.open) state.open = { userItemId: null, runId: item.runId ?? null, continues, items: [], assistants: [], ended: false, endItemId: null }
    const group = state.open
    if (item.runId && !group.runId) group.runId = item.runId
    group.items.push(item)
    if (item.kind === 'assistant' && item.text.trim()) group.assistants.push(item.text.trim())
  }
  close()
  return groups
}

/** A response and the run that continued it, as one: it ends with the latter. */
function joined(before: ResponseGroup, after: ResponseGroup): ResponseGroup {
  return {
    ...before,
    runIds: [...before.runIds, ...after.runIds],
    assistantItemIds: [...before.assistantItemIds, ...after.assistantItemIds],
    anchorItemId: after.anchorItemId,
    complete: after.complete,
    finishedAt: after.finishedAt,
    copyText: [before.copyText, after.copyText].filter((text) => text.trim() !== '').join('\n\n'),
  }
}

function finish(
  open: Open,
  index: number,
  runs: ReadonlyMap<string, RunInfo>,
  records: ReadonlyMap<string, RunRecord>,
): ResponseGroup {
  const run = open.runId ? runs.get(open.runId) : undefined
  const record = open.runId ? records.get(open.runId) : undefined
  const complete =
    open.runId === null || open.ended || run?.finishedAt !== undefined || record !== undefined
  const copyText = record ? record.assistant_text : open.assistants.join('\n\n')
  const last = open.items.at(-1)
  return {
    key: open.runId ?? (open.userItemId ? `user:${open.userItemId}` : `group:${index}`),
    userItemId: open.userItemId,
    runId: open.runId,
    runIds: open.runId ? [open.runId] : [],
    assistantItemIds: open.items.filter((i) => i.kind === 'assistant').map((i) => i.id),
    anchorItemId: open.endItemId ?? last?.id ?? null,
    complete,
    finishedAt: run?.finishedAt ?? record?.finished_at ?? null,
    copyText,
  }
}

/** Whether the « Copier » button is offered for a response: complete and not empty. */
export function isCopyable(group: ResponseGroup): boolean {
  return group.complete && group.copyText.trim() !== ''
}

/** The copyable response that ends at an item, if any. */
export function responseByAnchor(groups: readonly ResponseGroup[], itemId: string): ResponseGroup | undefined {
  return groups.find((g) => g.anchorItemId === itemId && isCopyable(g))
}

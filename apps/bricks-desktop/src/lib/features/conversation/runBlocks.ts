// The timeline as the person reads it: each run's steps (reasoning, tools,
// sub-agents and their messages, finished jobs, intermediate messages) are gathered in one work block under the
// message that started the run; once the run has ended, its last message with
// text is the answer and follows the block, then the run's end summary. Items
// without a run (an older history) stay as they are. Pure: unit-tested
// (tests/unit/run-blocks.test.ts).
import type { PlanState } from '$lib/ipc/engine'
import { openedRun, type AssistantItem, type RunInfo, type TimelineItem } from '$lib/state/conversation'
import type { ResponseGroup } from './responses'

export interface WorkBlock {
  kind: 'work'
  key: string
  runId: string
  /** 0-based index when a run is split into multiple segments by mid-run steering. */
  segmentIndex?: number
  /** True when the run contains steered user messages (more than one segment). */
  segmented?: boolean
  /** True only for the last segment while its run is actively working. */
  active?: boolean
  /** Segment start timestamp (ms) when known; falls back to the run's `startedAt`. */
  startedAt?: number | null
  /** Segment end timestamp (ms) when known; falls back to the run's `finishedAt`. */
  finishedAt?: number | null
  /** The steps of the run, in order; never a segment answer, the user message or the end. */
  items: TimelineItem[]
  /** The answer's own reasoning, shown with the steps while the answer is apart. */
  answerReasoning: AssistantItem | null
}

export type TimelineBlock =
  | { kind: 'item'; key: string; item: TimelineItem; /** The run's answer: its text only. */ answer?: boolean }
  | WorkBlock

export interface TurnWindow {
  visible: readonly TimelineItem[]
  hiddenTurns: number
  totalTurns: number
  startIndex: number
}

/**
 * Slice `items` to the last `maxTurns` user turns, always starting at a turn/run
 * boundary so a run's `WorkBlock` is never split in half.
 */
export function turnWindow(items: readonly TimelineItem[], maxTurns: number): TurnWindow {
  const userIndices: number[] = []
  for (let i = 0; i < items.length; i++) {
    if (items[i].kind === 'user') userIndices.push(i)
  }
  const totalTurns = userIndices.length
  if (totalTurns === 0 || maxTurns >= totalTurns) {
    return { visible: items, hiddenTurns: 0, totalTurns, startIndex: 0 }
  }
  const keep = Math.max(1, maxTurns)
  let startIndex = userIndices[totalTurns - keep]
  const startRunId = items[startIndex]?.runId
  if (startRunId) {
    while (startIndex > 0 && items[startIndex - 1]?.runId === startRunId) {
      startIndex--
    }
  }
  let hiddenTurns = 0
  for (const idx of userIndices) {
    if (idx < startIndex) hiddenTurns++
    else break
  }
  return {
    visible: startIndex > 0 ? items.slice(startIndex) : items,
    hiddenTurns,
    totalTurns,
    startIndex,
  }
}

/**
 * Number of trailing turns needed to bring the user message with `id === itemId`
 * into the visible window, or `null` when no matching user item exists.
 */
export function turnsRequiredForKey(items: readonly TimelineItem[], itemId: string): number | null {
  const userIds: string[] = []
  for (const item of items) {
    if (item.kind === 'user') userIds.push(item.id)
  }
  const pos = userIds.indexOf(itemId)
  return pos === -1 ? null : userIds.length - pos
}

/** The last message with text of an ended run: its answer. `null` while it runs. */
export function answerOf(
  items: readonly TimelineItem[],
  runId: string,
  running: boolean,
): AssistantItem | null {
  if (running) return null
  for (let i = items.length - 1; i >= 0; i--) {
    const item = items[i]
    if (item.kind === 'assistant' && item.runId === runId && item.text.trim()) return item
  }
  return null
}

/**
 * The blocks of `visible` (a window of `all`). The answer is found in `all`, so a
 * window that starts inside a run still knows it. `runningRunId` is the run at work.
 */
export function timelineBlocks(
  visible: readonly TimelineItem[],
  all: readonly TimelineItem[],
  runs: ReadonlyMap<string, RunInfo>,
  runningRunId: string | null,
): TimelineBlock[] {
  // Runs of the window that have ended: their answers, found in one pass from the end.
  const wanted = new Set<string>()
  for (const item of visible) {
    if (item.runId && item.runId !== runningRunId && runs.has(item.runId)) wanted.add(item.runId)
  }
  const answers = new Map<string, AssistantItem>()
  for (let i = all.length - 1; i >= 0 && answers.size < wanted.size; i--) {
    const item = all[i]
    if (item.kind !== 'assistant' || !item.runId || !wanted.has(item.runId) || answers.has(item.runId)) continue
    if (item.text.trim()) answers.set(item.runId, item)
  }

  const isStandalone = (item: TimelineItem) =>
    item.kind === 'run_end' ||
    // On the page of a sub-agent, what `main` writes is the request, not a step.
    (item.kind === 'agent_message' && item.sender === 'main') ||
    (item.kind === 'notice' && item.separator === true) ||
    isExtensionProposal(item)

  // The steps of each run in the window, segmented around user items (initial or steered)
  // so steps performed after mid-run steering stay below the steered bubble, pre-steer
  // answers remain visible instead of folding into the work block, and each segment tracks
  // its own elapsed time bounds.
  interface RunSegment {
    items: TimelineItem[]
    answer: AssistantItem | null
    startedAt: number | null
    finishedAt: number | null
    hasAnswer: boolean
  }
  const segmentsByRun = new Map<string, RunSegment[]>()
  const currentSegmentIndex = new Map<string, number>()

  for (const item of visible) {
    const runId = item.runId
    if (!runId || !runs.has(runId)) continue
    let list = segmentsByRun.get(runId)
    if (!list) {
      const start = item.kind === 'user' && item.at !== undefined ? item.at : (runs.get(runId)?.startedAt ?? null)
      list = [{ items: [], answer: null, startedAt: start, finishedAt: null, hasAnswer: false }]
      segmentsByRun.set(runId, list)
      currentSegmentIndex.set(runId, 0)
    } else if (item.kind === 'user') {
      const prev = list[list.length - 1]
      if (item.at !== undefined && prev.finishedAt === null) {
        prev.finishedAt = item.at
      }
      list.push({ items: [], answer: null, startedAt: item.at ?? null, finishedAt: null, hasAnswer: false })
      currentSegmentIndex.set(runId, list.length - 1)
    }
    if (item.kind === 'user' || isStandalone(item)) continue
    const seg = list[currentSegmentIndex.get(runId)!]
    seg.items.push(item)
  }

  // Finalize segment end timestamps and pull out each completed segment's last text answer.
  const segmentAnswers = new Set<AssistantItem>()
  for (const [runId, list] of segmentsByRun) {
    const run = runs.get(runId)
    const lastSeg = list[list.length - 1]
    if (lastSeg && runId !== runningRunId && lastSeg.finishedAt === null && run?.finishedAt !== undefined) {
      lastSeg.finishedAt = run.finishedAt
    }
    for (let i = 0; i < list.length; i++) {
      const seg = list[i]
      const isLast = i === list.length - 1
      if (isLast && runId === runningRunId) continue
      // For the final segment of an ended run, respect the full-history `answers` lookup
      // (covers windows that end before the final answer).
      let segAnswer: AssistantItem | null = null
      if (isLast) {
        const candidate = answers.get(runId) ?? null
        if (candidate && seg.items.includes(candidate)) segAnswer = candidate
      } else {
        for (let j = seg.items.length - 1; j >= 0; j--) {
          const cand = seg.items[j]
          if (cand.kind === 'assistant' && cand.text.trim()) {
            segAnswer = cand
            break
          }
        }
      }
      if (segAnswer) {
        seg.answer = segAnswer
        seg.hasAnswer = true
        seg.items = seg.items.filter((it) => it !== segAnswer)
        segmentAnswers.add(segAnswer)
      }
    }
  }

  const blocks: TimelineBlock[] = []
  const segmentCursor = new Map<string, number>()
  const pushWork = (runId: string, forceInitial: boolean) => {
    const segIdx = segmentCursor.get(runId) ?? 0
    const list = segmentsByRun.get(runId) ?? []
    if (segIdx >= list.length) return
    segmentCursor.set(runId, segIdx + 1)
    const seg = list[segIdx]
    const segmented = list.length > 1
    const final = seg.answer
    const reasoning =
      seg.hasAnswer && final && final.thinking.trim() && visible.includes(final) ? final : null
    const isLatestActive = runId === runningRunId && segIdx === list.length - 1
    if (!isLatestActive && seg.items.length === 0 && reasoning === null) {
      // A run that only answered has no line. One that was stopped or failed still says so.
      const outcome = runs.get(runId)?.outcome ?? 'succeeded'
      if (outcome === 'succeeded' || !forceInitial || segmented) return
    }
    const key = segIdx === 0 ? `work-${runId}` : `work-${runId}-${segIdx}`
    blocks.push({
      kind: 'work',
      key,
      runId,
      segmentIndex: segIdx,
      segmented,
      active: isLatestActive,
      startedAt: seg.startedAt,
      finishedAt: seg.finishedAt,
      items: seg.items,
      answerReasoning: reasoning,
    })
  }

  for (const item of visible) {
    const runId = item.runId
    // A run the timeline knows nothing about keeps its items as they are.
    if (!runId || !runs.has(runId)) {
      blocks.push({ kind: 'item', key: item.id, item })
      continue
    }
    if (item.kind === 'user' || (openedRun(item) !== undefined && isStandalone(item))) {
      blocks.push({ kind: 'item', key: item.id, item })
      const segIdx = segmentCursor.get(runId) ?? 0
      pushWork(runId, segIdx === 0)
      continue
    }
    if (!segmentCursor.has(runId)) {
      pushWork(runId, true)
    }
    if (isStandalone(item)) blocks.push({ kind: 'item', key: item.id, item })
    else if (item.kind === 'assistant' && segmentAnswers.has(item)) {
      blocks.push({ kind: 'item', key: item.id, item, answer: true })
    }
  }
  return blocks
}

/** An `Extensions` proposal card: always shown directly outside folded work blocks. */
export function isExtensionProposal(item: TimelineItem): boolean {
  if (item.kind !== 'tool' || item.name !== 'Extensions' || item.status === 'error') {
    return false
  }
  const input = item.input
  return (
    typeof input === 'object' &&
    input !== null &&
    (input as Record<string, unknown>).action === 'propose' &&
    typeof (input as Record<string, unknown>).reference === 'string'
  )
}

/** Items that ask the person something: shown even when the steps are folded. */
export function needsAttention(item: TimelineItem): boolean {
  return (item.kind === 'approval' && !item.refusedBy) || (item.kind === 'question' && !item.outcome)
}

/** A call that updated the plan. A refused one keeps its own line. */
export function isPlanCall(item: TimelineItem): boolean {
  return item.kind === 'tool' && item.name === 'TodoWrite' && item.status !== 'error'
}

/** A call that updated the live focus line. A refused one keeps its own line. */
export function isFocusCall(item: TimelineItem): boolean {
  return item.kind === 'tool' && item.name === 'UpdateFocus' && item.status !== 'error'
}

/** A deferred-tool schema lookup (`describe`). Errored lookups keep their line. */
export function isDeferredDescribeCall(item: TimelineItem): boolean {
  if (item.kind !== 'tool' || item.name !== 'DeferredTools' || item.status === 'error') {
    return false
  }
  return (
    typeof item.input === 'object' &&
    item.input !== null &&
    (item.input as Record<string, unknown>).action === 'describe'
  )
}

/** Where the plan shows. */
export interface PlanPlace {
  /** `card`: among the steps at work. `line`: folded beside the line of the first work. */
  as: 'card' | 'line'
  /** The work block that shows it. */
  blockKey: string
  /** The runs of its response: the plan stands for their calls, which have no line of their own. */
  runIds: readonly string[]
}

/**
 * The plan belongs to the response that updated it last. While that response is at work it is a
 * card in the current run, if this run updated it or has steps left to do; otherwise it folds
 * beside the first work line of the response.
 */
export function planPlace(
  plan: PlanState | null,
  blocks: readonly TimelineBlock[],
  items: readonly TimelineItem[],
  responses: readonly ResponseGroup[],
  runningRunId: string | null,
): PlanPlace | null {
  if (!plan || plan.todos.length === 0) return null
  const lastCall = items.findLast((item) => isPlanCall(item) && item.runId !== undefined)
  const response = lastCall && responses.find((r) => r.runIds.includes(lastCall.runId!))
  if (!response) return null
  const works = blocks.filter(
    (block): block is WorkBlock => block.kind === 'work' && response.runIds.includes(block.runId),
  )
  const live = works.find((block) => block.active)
  const unfinished = plan.todos.some((s) => s.status === 'pending' || s.status === 'in_progress')
  if (live && (unfinished || lastCall.runId === runningRunId)) {
    return { as: 'card', blockKey: live.key, runIds: response.runIds }
  }
  const first = works[0]
  return first ? { as: 'line', blockKey: first.key, runIds: response.runIds } : null
}

// Pure grouper turning consecutive compatible tool calls (and interleaved
// thinking-only assistant items) into activity groups. Never drops or mutates
// input timeline items and never computes or exposes durations. No React or i18n imports.

import type { AssistantItem, EditItem, TimelineItem, ToolItem } from '$lib/state/conversation'
import { basename, parseTestCounts, type TestCounts } from '../format'
import { classifyTool, type ToolClassification } from './classifyTool'
import { toolLineState } from './toolLine'

export type GroupableCategory = 'exploration' | 'edit' | 'computer' | 'verify'

export type ActivityStep =
  | {
      kind: 'tool'
      item: ToolItem
      classification: ToolClassification
      edits: EditItem[]
    }
  | {
      kind: 'reasoning'
      item: AssistantItem
    }

export interface ActivityEditSummary {
  fileCount: number
  operationCount: number
  additions: number | null
  deletions: number | null
  hasBinary: boolean
  files: string[]
}

export interface ActivitySummary {
  state: 'running' | 'ok' | 'error' | 'interrupted'
  toolCount: number
  readCount: number
  searchCount: number
  listCount: number
  fetchCount: number
  inspectCount: number
  verifyCount: number
  computerCount: number
  browserCount: number
  editSummary: ActivityEditSummary | null
  testCounts: TestCounts | null
  hasImages: boolean
  failedCount: number
  interruptedCount: number
}

export interface ActivityGroup {
  kind: 'activity'
  key: string
  category: GroupableCategory
  steps: ActivityStep[]
  toolItems: ToolItem[]
  edits: EditItem[]
  summary: ActivitySummary
}

export type GroupedTimelineEntry =
  | { kind: 'single'; key: string; item: TimelineItem }
  | ActivityGroup

export interface GroupActivitiesOptions {
  ownAgentId?: string | null
  interrupted?: boolean
}

// Same image detection rules as ToolRow.tsx.
const READ_IMAGE = /^(?:[^\n]*\[Read\][^\n]*\n)?Image .+: image\/(?:png|jpeg|gif|webp)/
const MCP_IMAGE = /\[image image\/(?:png|jpeg|gif|webp), \d+ bytes\]/

function isGroupableCategory(category: ToolClassification['category']): category is GroupableCategory {
  return (
    category === 'exploration' ||
    category === 'edit' ||
    category === 'computer' ||
    category === 'verify'
  )
}

function isThinkingOnly(item: TimelineItem): item is AssistantItem {
  if (item.kind !== 'assistant') return false
  if (item.text.trim().length > 0) return false
  return item.thinking.trim().length > 0 || item.streaming
}

function toolHasImage(item: ToolItem): boolean {
  return (
    item.status === 'ok' &&
    (item.name === 'ViewImage' ||
      (item.name === 'Read' && READ_IMAGE.test(item.output ?? '')) ||
      (item.name.startsWith('mcp__') && MCP_IMAGE.test(item.output ?? '')))
  )
}

function editLookupKey(runId: string | undefined, toolCallId: string): string {
  return `${runId === undefined ? '\u0001UNDEF' : runId}\u0000${toolCallId}`
}

function computeEditSummary(
  toolSteps: Extract<ActivityStep, { kind: 'tool' }>[],
  edits: EditItem[],
): ActivityEditSummary {
  const allFiles = edits.flatMap((edit) => edit.files)
  if (allFiles.length === 0) {
    const uniqueTargets = new Set<string>()
    for (const step of toolSteps) {
      if (step.classification.target) {
        uniqueTargets.add(step.classification.target)
      }
    }
    const files = [...uniqueTargets]
    return {
      fileCount: files.length,
      operationCount: edits.length > 0 ? edits.length : toolSteps.length,
      additions: null,
      deletions: null,
      hasBinary: false,
      files,
    }
  }

  const seenFiles = new Map<string, string>()
  let hasBinary = false
  for (const file of allFiles) {
    if (file.binary === true) hasBinary = true
    const key = file.absolute ?? file.path
    if (!seenFiles.has(key)) {
      seenFiles.set(key, basename(file.path))
    }
  }
  const countable = allFiles.every((file) => !file.binary)
  return {
    fileCount: seenFiles.size,
    operationCount: Math.max(edits.length, toolSteps.length),
    additions: countable ? allFiles.reduce((sum, file) => sum + file.added, 0) : null,
    deletions: countable ? allFiles.reduce((sum, file) => sum + file.removed, 0) : null,
    hasBinary,
    files: [...seenFiles.values()],
  }
}

function aggregateTestCounts(toolItems: ToolItem[]): TestCounts | null {
  const parsed: TestCounts[] = []
  for (const item of toolItems) {
    if (!item.output) continue
    const counts = parseTestCounts(item.output)
    if (counts) parsed.push(counts)
  }
  if (parsed.length === 0) return null
  const firstFramework = parsed[0].framework
  if (parsed.every((p) => p.framework === firstFramework)) {
    return {
      framework: firstFramework,
      passed: parsed.reduce((sum, p) => sum + p.passed, 0),
      failed: parsed.reduce((sum, p) => sum + p.failed, 0),
    }
  }
  return parsed[parsed.length - 1]
}

function buildGroup(
  category: GroupableCategory,
  steps: ActivityStep[],
  interrupted: boolean,
): ActivityGroup {
  const toolSteps = steps.filter(
    (step): step is Extract<ActivityStep, { kind: 'tool' }> => step.kind === 'tool',
  )
  const toolItems = toolSteps.map((step) => step.item)
  const edits = toolSteps.flatMap((step) => step.edits)

  let readCount = 0
  let searchCount = 0
  let listCount = 0
  let fetchCount = 0
  let inspectCount = 0
  let verifyCount = 0
  let computerCount = 0
  let browserCount = 0

  for (const step of toolSteps) {
    switch (step.classification.action) {
      case 'read':
        readCount += 1
        break
      case 'search':
        searchCount += 1
        break
      case 'list':
        listCount += 1
        break
      case 'fetch':
        fetchCount += 1
        break
      case 'inspect':
        inspectCount += 1
        break
      case 'verify':
        verifyCount += 1
        break
      case 'computer':
        computerCount += 1
        break
      case 'browser':
        browserCount += 1
        break
      default:
        break
    }
  }

  const states = toolItems.map((item) => toolLineState(item, interrupted))
  const failedCount = states.filter((s) => s === 'failed').length
  const interruptedCount = states.filter((s) => s === 'interrupted').length
  const state: ActivitySummary['state'] = states.includes('running')
    ? 'running'
    : failedCount > 0
      ? 'error'
      : interruptedCount > 0
        ? 'interrupted'
        : 'ok'

  const firstTool = toolItems[0]
  const key = `activity-${category}-${firstTool.toolCallId || firstTool.id}`

  return {
    kind: 'activity',
    key,
    category,
    steps,
    toolItems,
    edits,
    summary: {
      state,
      toolCount: toolItems.length,
      readCount,
      searchCount,
      listCount,
      fetchCount,
      inspectCount,
      verifyCount,
      computerCount,
      browserCount,
      editSummary: category === 'edit' ? computeEditSummary(toolSteps, edits) : null,
      testCounts: category === 'verify' ? aggregateTestCounts(toolItems) : null,
      hasImages: toolItems.some(toolHasImage),
      failedCount,
      interruptedCount,
    },
  }
}

/**
 * Groups consecutive compatible tool calls into `ActivityGroup` entries while
 * keeping non-groupable items, single tools, unlinked/foreign edits, and trailing
 * thinking-only items as `single` entries in original chronological order.
 */
export function groupActivities(
  items: readonly TimelineItem[],
  options?: GroupActivitiesOptions,
): GroupedTimelineEntry[] {
  const ownAgentId = options?.ownAgentId ?? null
  const interrupted = options?.interrupted ?? false

  // Index tools by (runId, toolCallId) so linked EditItems mirror TimelineEntry.tsx.
  const toolKeys = new Set<string>()
  for (const item of items) {
    if (item.kind === 'tool') {
      toolKeys.add(editLookupKey(item.runId, item.toolCallId))
    }
  }

  const editsByTool = new Map<string, EditItem[]>()
  const linkedEditIds = new Set<string>()
  for (const item of items) {
    if (item.kind !== 'edit') continue
    if ((item.agentId ?? null) !== ownAgentId) continue
    const key = editLookupKey(item.runId, item.toolCallId)
    if (!toolKeys.has(key)) continue
    linkedEditIds.add(item.id)
    const bucket = editsByTool.get(key)
    if (bucket) {
      bucket.push(item)
    } else {
      editsByTool.set(key, [item])
    }
  }

  const output: GroupedTimelineEntry[] = []
  let activeCategory: GroupableCategory | null = null
  let activeSteps: ActivityStep[] = []
  let activeToolCount = 0
  let pendingReasoning: AssistantItem[] = []

  const emitSingle = (item: TimelineItem) => {
    output.push({ kind: 'single', key: item.id, item })
  }

  const flushGroupAndPending = () => {
    if (activeCategory !== null) {
      if (activeToolCount >= 2) {
        output.push(buildGroup(activeCategory, activeSteps, interrupted))
      } else {
        for (const step of activeSteps) {
          emitSingle(step.item)
        }
      }
      activeCategory = null
      activeSteps = []
      activeToolCount = 0
    }
    if (pendingReasoning.length > 0) {
      for (const reasoning of pendingReasoning) {
        emitSingle(reasoning)
      }
      pendingReasoning = []
    }
  }

  for (const item of items) {
    // Linked EditItems are attached to their ToolItem step and suppressed as standalone entries.
    if (item.kind === 'edit' && linkedEditIds.has(item.id)) {
      continue
    }

    // Bridge thinking-only AssistantItems only while inside an open group.
    if (isThinkingOnly(item)) {
      if (activeCategory !== null) {
        pendingReasoning.push(item)
      } else {
        emitSingle(item)
      }
      continue
    }

    if (item.kind === 'tool') {
      const classification = classifyTool(item.name, item.input)
      if (isGroupableCategory(classification.category) && classification.groupable) {
        const edits = editsByTool.get(editLookupKey(item.runId, item.toolCallId)) ?? []
        const step: ActivityStep = {
          kind: 'tool',
          item,
          classification,
          edits,
        }
        if (activeCategory === classification.category) {
          for (const reasoning of pendingReasoning) {
            activeSteps.push({ kind: 'reasoning', item: reasoning })
          }
          pendingReasoning = []
          activeSteps.push(step)
          activeToolCount += 1
        } else {
          flushGroupAndPending()
          activeCategory = classification.category
          activeSteps = [step]
          activeToolCount = 1
        }
        continue
      }
    }

    // Any non-bridgeable item flushes the current group and pending reasoning first.
    flushGroupAndPending()
    emitSingle(item)
  }

  flushGroupAndPending()
  return output
}

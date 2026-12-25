// The steps of one run. While it works they are simply there, the live one shimmering, with no
// bar and no clock. Once it has ended they fold under one quiet line that says how long it worked
// (or how it ended, when it did not succeed): the answer follows it. What asks the person something
// stays shown folded. The plan is a card among the live steps, then a counter beside that line.
import { memo, useMemo, useState } from 'react'
import { t, useLanguage } from '$lib/i18n/i18n'
import { CollapsibleContent } from '$lib/components/ui/collapsible'
import * as Trace from '$lib/components/ui/trace'
import { cn } from '$lib/utils'
import {
  useConversation,
  type AssistantItem,
  type Conversation,
  type TimelineItem,
} from '$lib/state/conversation'
import type { RunOutcome } from '$lib/ipc/engine'
import { OUTCOME_LABEL, formatElapsed } from '../format'
import { isPlanCall, needsAttention } from '../runBlocks'
import ActivityGroup from './ActivityGroup'
import AssistantMessage from './AssistantMessage'
import { groupActivities, type GroupedTimelineEntry } from './groupActivities'
import PlanCard from './PlanCard'
import TimelineEntry from './TimelineEntry'
import { toolLineState } from './toolLine'
import WorkPlanPopover from './WorkPlanPopover'

export interface WorkBlockProps {
  conversation: Conversation
  runId: string
  items: TimelineItem[]
  answerReasoning?: AssistantItem | null
  /** The plan, when this block shows it: a card among its steps, or beside its line. */
  plan?: 'card' | 'line' | null
  /** The plan stands for the calls that updated it: they have no line. */
  hidePlanCalls?: boolean
  /** True only for the latest segment when its run is actively working. */
  active?: boolean
  /** True when the run was segmented by mid-run steering messages. */
  segmented?: boolean
  /** Start timestamp (ms) of this segment; falls back to the run's `startedAt`. */
  startedAt?: number | null
  /** End timestamp (ms) of this segment; falls back to the run's `finishedAt`. */
  finishedAt?: number | null
}

const TONE: Record<RunOutcome, string> = {
  succeeded: '',
  incomplete: 'text-warning',
  failed: 'text-destructive',
  cancelled: '',
}

/** Whether the last step already shows that the run is at work, or waits for the person. */
function showsLife(items: readonly TimelineItem[]): boolean {
  if (items.some(needsAttention)) return true
  const last = items.at(-1)
  if (last?.kind === 'tool') return toolLineState(last, false) === 'running'
  return last?.kind === 'assistant' && last.streaming && (last.text + last.thinking).trim() !== ''
}

function WorkBlockComponent({
  conversation,
  runId,
  items,
  answerReasoning = null,
  plan: planAs = null,
  hidePlanCalls = false,
  active,
  segmented = false,
  startedAt = null,
  finishedAt = null,
}: WorkBlockProps) {
  useLanguage()
  const liveConversation =
    conversation && typeof conversation.subscribe === 'function' ? conversation : null
  const subscribedRunning = useConversation(liveConversation, (c) => c.runningRunId === runId)
  const subscribedOutcome = useConversation(
    liveConversation,
    (c) => c.runs.get(runId)?.outcome ?? null,
  )
  const subscribedWorked = useConversation(
    liveConversation,
    (c) => c.runs.get(runId)?.workedMs ?? null,
  )
  const subscribedPlan = useConversation(liveConversation, (c) => (planAs ? (c.plan ?? null) : null))
  const subscribedOwnAgentId = useConversation(liveConversation, (c) => c.ownAgentId ?? null)

  const runRunning = liveConversation
    ? (subscribedRunning ?? false)
    : conversation?.runningRunId === runId
  const running = active === undefined ? runRunning : active
  const outcome: RunOutcome | null = liveConversation
    ? (subscribedOutcome ?? null)
    : (conversation?.runs?.get(runId)?.outcome ?? null)
  const plan = planAs
    ? liveConversation
      ? (subscribedPlan ?? null)
      : (conversation?.plan ?? null)
    : null
  const effectiveOwnAgentId = liveConversation
    ? (subscribedOwnAgentId ?? null)
    : (conversation?.ownAgentId ?? null)

  const runWorkedMs = liveConversation
    ? (subscribedWorked ?? null)
    : (conversation?.runs?.get(runId)?.workedMs ?? null)
  const segmentWorkedMs =
    startedAt !== null && finishedAt !== null && finishedAt >= startedAt
      ? finishedAt - startedAt
      : null
  const workedMs = segmented ? segmentWorkedMs : runWorkedMs

  const steps = useMemo(
    () => (hidePlanCalls ? items.filter((item) => !isPlanCall(item)) : items),
    [items, hidePlanCalls],
  )
  const hasSteps = steps.length > 0 || answerReasoning !== null
  const attention = items.filter(needsAttention)
  /** The steps before the card of the plan (it stands where the run first wrote it), and after it. */
  const [before, after] = useMemo(() => {
    const options = { ownAgentId: effectiveOwnAgentId, interrupted: outcome === 'cancelled' }
    const firstCall = planAs === 'card' ? items.findIndex(isPlanCall) : -1
    const head = firstCall < 0 ? [] : items.slice(0, firstCall)
    return [groupActivities(head, options), groupActivities(steps.slice(head.length), options)]
  }, [items, steps, planAs, effectiveOwnAgentId, outcome])

  // Folded once the run has ended, until the person opens it.
  const [unfolded, setUnfolded] = useState(false)
  const open = running || unfolded

  const ended = outcome ?? 'succeeded'
  const endLabel =
    workedMs === null
      ? OUTCOME_LABEL[ended]
      : ended === 'succeeded'
        ? t('conversation.workedFor', { duration: formatElapsed(workedMs) })
        : t('conversation.endedAfter', { outcome: OUTCOME_LABEL[ended], duration: formatElapsed(workedMs) })

  const line = (
    <Trace.Line>
      <Trace.Title className={cn(outcome && TONE[outcome])}>{endLabel}</Trace.Title>
    </Trace.Line>
  )

  const renderEntry = (entry: GroupedTimelineEntry) =>
    entry.kind === 'activity' ? (
      <ActivityGroup key={entry.key} group={entry} conversation={conversation} />
    ) : entry.item.kind === 'assistant' && entry.item.text.trim() ? (
      <div key={entry.key} data-step-text className="my-1.5 [[data-step-text]+&]:mt-0">
        <TimelineEntry item={entry.item} conversation={conversation} />
      </div>
    ) : (
      <TimelineEntry key={entry.key} item={entry.item} conversation={conversation} />
    )

  return (
    <Trace.Collapsible open={open} onOpenChange={setUnfolded} className="gap-1.5">
      {!running && (
        <div className="flex min-w-0 items-center gap-3">
          {hasSteps ? <Trace.CollapsibleTrigger>{line}</Trace.CollapsibleTrigger> : line}
          {plan && planAs === 'line' && <WorkPlanPopover plan={plan} />}
        </div>
      )}

      {!open &&
        attention.map((item) => (
          <TimelineEntry key={item.id} item={item} conversation={conversation} />
        ))}

      <CollapsibleContent
        className={cn('flex min-w-0 flex-col gap-1.5', !running && 'ml-[calc(--spacing(2)-1px)] border-l pl-4')}
      >
        {before.map(renderEntry)}
        {plan && planAs === 'card' && <PlanCard plan={plan} />}
        {after.map(renderEntry)}
        {answerReasoning && (
          <AssistantMessage item={answerReasoning} conversation={conversation} part="reasoning" />
        )}
        {running && !showsLife(steps) && (
          <Trace.Line status="running">
            <Trace.Title>{t('conversation.thinking')}</Trace.Title>
          </Trace.Line>
        )}
      </CollapsibleContent>
    </Trace.Collapsible>
  )
}

function sameItems(a: readonly TimelineItem[], b: readonly TimelineItem[]): boolean {
  if (a === b) return true
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false
  }
  return true
}

function areWorkBlockPropsEqual(prev: WorkBlockProps, next: WorkBlockProps): boolean {
  return (
    prev.conversation === next.conversation &&
    prev.runId === next.runId &&
    prev.answerReasoning === next.answerReasoning &&
    prev.plan === next.plan &&
    prev.hidePlanCalls === next.hidePlanCalls &&
    prev.active === next.active &&
    Boolean(prev.segmented) === Boolean(next.segmented) &&
    prev.startedAt === next.startedAt &&
    prev.finishedAt === next.finishedAt &&
    sameItems(prev.items, next.items)
  )
}

export const WorkBlock = memo(WorkBlockComponent, areWorkBlockPropsEqual)

export default WorkBlock

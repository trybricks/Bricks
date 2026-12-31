// The steps of one run. While it works they are simply there, the live one shimmering, with no
// bar and no clock. Once it has ended they fold under one quiet line that says how long it worked
// (or how it ended, when it did not succeed): the answer follows it. Accepted `UpdateFocus` calls
// become collapsible phase headers wrapping the steps that follow them; without any, steps stay
// flat and the idle bottom line says `Working` / `Travaille`.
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
import { OUTCOME_LABEL, formatElapsed, isRecord } from '../format'
import { isDeferredDescribeCall, isFocusCall, isPlanCall, needsAttention } from '../runBlocks'
import AssistantMessage from './AssistantMessage'
import PlanCard from './PlanCard'
import RunningTasks from './RunningTasks'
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

interface FocusSection {
  key: string
  focus: string | null
  items: TimelineItem[]
}

function focusTextOf(item: TimelineItem): string | null {
  if (!isFocusCall(item) || item.kind !== 'tool' || !isRecord(item.input)) return null
  const raw = item.input.focus
  if (typeof raw !== 'string') return null
  const normalized = raw.split(/\s+/).filter(Boolean).join(' ')
  return normalized || null
}

function splitFocusSections(
  items: readonly TimelineItem[],
  hidePlanCalls: boolean,
): FocusSection[] {
  const sections: FocusSection[] = []
  let current: FocusSection | null = null

  for (const item of items) {
    if (isFocusCall(item)) {
      const label = focusTextOf(item)
      if (label) {
        current = { key: `focus-${item.id}`, focus: label, items: [] }
        sections.push(current)
      }
      continue
    }
    if (hidePlanCalls && isPlanCall(item)) continue
    if (!current) {
      current = { key: `lead-${item.id}`, focus: null, items: [] }
      sections.push(current)
    }
    current.items.push(item)
  }

  return sections
}

/** Whether the last step already shows that the run is at work, or waits for the person. */
function showsLife(items: readonly TimelineItem[]): boolean {
  if (items.some(needsAttention)) return true
  const last = items.at(-1)
  if (last?.kind === 'tool') return toolLineState(last, false) === 'running'
  return last?.kind === 'assistant' && last.streaming && (last.text + last.thinking).trim() !== ''
}

function FocusSectionBlock({
  section,
  active,
  defaultOpen,
  conversation,
  renderEntry,
}: {
  section: FocusSection
  active: boolean
  defaultOpen: boolean
  conversation: Conversation
  renderEntry: (item: TimelineItem) => React.ReactNode
}) {
  const [override, setOverride] = useState<{ forDefault: boolean; open: boolean } | null>(null)
  const open = override && override.forDefault === defaultOpen ? override.open : defaultOpen
  const attention = section.items.filter(needsAttention)

  if (!section.focus) {
    return <>{section.items.map(renderEntry)}</>
  }

  return (
    <Trace.Collapsible
      open={open}
      onOpenChange={(next) => setOverride({ forDefault: defaultOpen, open: next })}
      data-slot="focus-section"
      data-active={active ? 'true' : 'false'}
      className="gap-1"
    >
      <Trace.CollapsibleTrigger>
        <Trace.Line status={active ? 'running' : undefined}>
          <Trace.Title>{section.focus}</Trace.Title>
        </Trace.Line>
      </Trace.CollapsibleTrigger>
      {!open &&
        attention.map((item) => (
          <TimelineEntry key={item.id} item={item} conversation={conversation} />
        ))}
      {section.items.length > 0 && (
        <CollapsibleContent className="flex min-w-0 flex-col gap-1.5 pl-4">
          {section.items.map(renderEntry)}
        </CollapsibleContent>
      )}
    </Trace.Collapsible>
  )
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
  const subscribedRunningTasks = useConversation(liveConversation, (c) => c.runningTasks)
  const subscribedPlan = useConversation(liveConversation, (c) => (planAs ? (c.plan ?? null) : null))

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
  const runningTasks = liveConversation
    ? (subscribedRunningTasks ?? 0)
    : (conversation?.runningTasks ?? 0)

  const runWorkedMs = liveConversation
    ? (subscribedWorked ?? null)
    : (conversation?.runs?.get(runId)?.workedMs ?? null)
  const segmentWorkedMs =
    startedAt !== null && finishedAt !== null && finishedAt >= startedAt
      ? finishedAt - startedAt
      : null
  const workedMs = segmented ? segmentWorkedMs : runWorkedMs

  const visibleSteps = useMemo(
    () =>
      items.filter(
        (item) =>
          !isFocusCall(item) &&
          !isDeferredDescribeCall(item) &&
          !(hidePlanCalls && isPlanCall(item)),
      ),
    [items, hidePlanCalls],
  )
  const hasSteps =
    visibleSteps.length > 0 ||
    answerReasoning !== null ||
    items.some((item) => focusTextOf(item) !== null)
  const attention = items.filter(needsAttention)

  const [beforeSections, afterSections] = useMemo(() => {
    const firstCall = planAs === 'card' ? items.findIndex(isPlanCall) : -1
    const head = firstCall < 0 ? [] : items.slice(0, firstCall)
    const tail = firstCall < 0 ? items : items.slice(firstCall)
    return [splitFocusSections(head, hidePlanCalls), splitFocusSections(tail, hidePlanCalls)]
  }, [items, hidePlanCalls, planAs])

  const lastFocusKey = useMemo(() => {
    const all = [...beforeSections, ...afterSections]
    for (let i = all.length - 1; i >= 0; i -= 1) {
      if (all[i].focus !== null) return all[i].key
    }
    return null
  }, [beforeSections, afterSections])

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

  const renderEntry = (item: TimelineItem) =>
    item.kind === 'assistant' && item.text.trim() ? (
      <div key={item.id} data-step-text className="my-1.5 [[data-step-text]+&]:mt-0">
        <TimelineEntry item={item} conversation={conversation} />
      </div>
    ) : (
      <TimelineEntry key={item.id} item={item} conversation={conversation} />
    )

  const renderSection = (section: FocusSection) => {
    const isLastFocus = section.key === lastFocusKey
    return (
      <FocusSectionBlock
        key={section.key}
        section={section}
        active={running && isLastFocus}
        defaultOpen={isLastFocus}
        conversation={conversation}
        renderEntry={renderEntry}
      />
    )
  }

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
        className={cn('flex min-w-0 flex-col gap-1.5', !running && 'pl-4')}
      >
        {beforeSections.map(renderSection)}
        {plan && planAs === 'card' && <PlanCard plan={plan} />}
        {afterSections.map(renderSection)}
        {answerReasoning && (
          <AssistantMessage item={answerReasoning} conversation={conversation} part="reasoning" />
        )}
        {running &&
          !showsLife(visibleSteps) &&
          (runningTasks > 0 ? (
            <RunningTasks conversation={conversation} />
          ) : (
            <Trace.Line status="running" data-slot="run-focus">
              <Trace.Title>{t('conversation.working')}</Trace.Title>
            </Trace.Line>
          ))}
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

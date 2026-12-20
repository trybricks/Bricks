// Renders a group of consecutive compatible tool calls (and interleaved
// thinking-only items) as one collapsible Trace row. Durations are intentionally
// never shown on activity group headers.
import { useState } from 'react'
import { CheckCheckIcon, GlobeIcon, MonitorIcon, PenLineIcon, SearchIcon } from 'lucide-react'
import { Dotm3x3_20 } from '$lib/components/ui/dotm-3x3-20'
import * as Trace from '$lib/components/ui/trace'
import { t, useLanguage } from '$lib/i18n/i18n'
import DiffStat from '$lib/layout/DiffStat'
import type { Conversation } from '$lib/state/conversation'
import type { ActivityGroup as ActivityGroupData, ActivitySummary } from './groupActivities'
import AssistantMessage from './AssistantMessage'
import ToolRow from './ToolRow'

export interface ActivityGroupProps {
  group: ActivityGroupData
  conversation: Conversation
}

function groupIcon(group: ActivityGroupData) {
  switch (group.category) {
    case 'exploration':
      return SearchIcon
    case 'edit':
      return PenLineIcon
    case 'computer':
      return group.summary.computerCount === 0 && group.summary.browserCount > 0
        ? GlobeIcon
        : MonitorIcon
    case 'verify':
      return CheckCheckIcon
  }
}

function groupTitle(group: ActivityGroupData): string {
  const { summary } = group
  switch (group.category) {
    case 'exploration':
      return t('conversation.activityExploration')
    case 'edit':
      return summary.editSummary && summary.editSummary.fileCount > 0
        ? t('conversation.activityEditedFiles', { count: summary.editSummary.fileCount })
        : t('conversation.activityEdited')
    case 'computer':
      return summary.computerCount === 0 && summary.browserCount > 0
        ? t('conversation.activityBrowserUse')
        : t('conversation.activityComputerUse')
    case 'verify':
      return t('conversation.activityVerification')
  }
}

function testSummary(passed: number, failed: number): string | null {
  const parts: string[] = []
  if (passed > 0) parts.push(t('conversation.activityTestsPassed', { count: passed }))
  if (failed > 0) parts.push(t('conversation.activityTestsFailed', { count: failed }))
  return parts.length > 0 ? parts.join(', ') : null
}

function groupDescription(group: ActivityGroupData): string | null {
  const { summary } = group
  switch (group.category) {
    case 'exploration':
      return t('conversation.activityOperations', { count: summary.toolCount })
    case 'edit': {
      const editSummary = summary.editSummary
      if (editSummary && editSummary.fileCount > 0) {
        if (editSummary.additions !== null && editSummary.deletions !== null) return null
        if (editSummary.hasBinary) return t('common.binary')
        if (editSummary.operationCount > 0) {
          return t('conversation.activityOperations', { count: editSummary.operationCount })
        }
        return null
      }
      return t('conversation.activityOperations', {
        count: editSummary?.operationCount ?? summary.toolCount,
      })
    }
    case 'computer':
      return t('conversation.activityInteractions', { count: summary.toolCount })
    case 'verify': {
      if (summary.testCounts) {
        const formatted = testSummary(summary.testCounts.passed, summary.testCounts.failed)
        if (formatted) return formatted
      }
      return t('conversation.activityCommands', { count: summary.toolCount })
    }
  }
}

export function ActivityGroup({ group, conversation }: ActivityGroupProps) {
  useLanguage()
  const { summary } = group
  const defaultOpen = summary.state === 'running' || summary.state === 'error'
  // Open while running or in error, folded when ok; a manual toggle sticks until the state changes.
  const [override, setOverride] = useState<{ forState: ActivitySummary['state']; open: boolean } | null>(
    null,
  )
  const open = override && override.forState === summary.state ? override.open : defaultOpen

  const Icon = groupIcon(group)
  const title = groupTitle(group)
  const description = groupDescription(group)
  const editSummary = group.category === 'edit' ? summary.editSummary : null
  const showDiffStat =
    editSummary !== null && editSummary.additions !== null && editSummary.deletions !== null
  const status =
    summary.state === 'running' ? 'running' : summary.state === 'error' ? 'error' : undefined
  const hasTestFailureSummary =
    group.category === 'verify' && summary.testCounts !== null && summary.testCounts.failed > 0
  const showCommandFailureCount = group.category === 'verify' && summary.testCounts !== null

  return (
    <Trace.Root data-slot="activity-group" data-category={group.category} data-state={summary.state}>
      <Trace.Collapsible
        open={open}
        onOpenChange={(next) => setOverride({ forState: summary.state, open: next })}
      >
        <Trace.CollapsibleTrigger>
          <Trace.Line status={status}>
            <Trace.Icon>
              <Icon />
            </Trace.Icon>
            <Trace.Title>{title}</Trace.Title>
            {showDiffStat && (
              <DiffStat additions={editSummary.additions!} deletions={editSummary.deletions!} />
            )}
            {description && <Trace.Description>{description}</Trace.Description>}
            {summary.state === 'running' && (
              <Dotm3x3_20 dotSize={2.5} cellPadding={1} ariaLabel="" className="shrink-0 text-info" />
            )}
            {summary.state === 'error' && !hasTestFailureSummary && (
              <Trace.Description>
                {t(
                  showCommandFailureCount
                    ? 'conversation.activityCommandsFailed'
                    : 'conversation.activityFailed',
                  { count: summary.failedCount },
                )}
              </Trace.Description>
            )}
            {summary.state === 'interrupted' && (
              <Trace.Description>{t('common.interrupted')}</Trace.Description>
            )}
          </Trace.Line>
        </Trace.CollapsibleTrigger>
        <Trace.CollapsibleContent className="flex min-w-0 flex-col gap-1 pl-4">
          {group.steps.map((step) =>
            step.kind === 'tool' ? (
              <ToolRow key={step.item.id} item={step.item} conversation={conversation} compact />
            ) : (
              <AssistantMessage
                key={step.item.id}
                item={step.item}
                conversation={conversation}
                part="reasoning"
              />
            ),
          )}
        </Trace.CollapsibleContent>
      </Trace.Collapsible>
    </Trace.Root>
  )
}

export default ActivityGroup

// End of a response, under its answer: why a run stopped early. The error of the last run
// also shows in the banner above the composer.
import { CircleAlertIcon, TriangleAlertIcon } from 'lucide-react'
import { t, useLanguage } from '$lib/i18n/i18n'
import { Marker, MarkerContent, MarkerIcon } from '$lib/components/ui/marker'
import { useConversation, type Conversation, type RunEndItem, type RunInfo } from '$lib/state/conversation'
import { resolveChatError } from '../chat-error'
import { runEndSummary } from '../runend'

export interface RunEndCardProps {
  item: RunEndItem
  conversation: Conversation
}

export function RunEndCard({ item, conversation }: RunEndCardProps) {
  useLanguage()
  const liveConversation =
    conversation && typeof conversation.subscribe === 'function' ? conversation : null
  const subscribedRun = useConversation(liveConversation, (c) => c.runs.get(item.runId))
  const run: RunInfo | undefined = liveConversation
    ? subscribedRun
    : conversation?.runs?.get(item.runId)

  const summary = runEndSummary(run)
  const unsatisfied = run?.approvalsUnsatisfied.length ?? 0
  const reason = summary.outcome === 'incomplete' ? summary.reason : null
  const errorMessage = summary.error ? resolveChatError(summary.error).message : null

  if (!errorMessage && !reason && unsatisfied === 0) return null

  return (
    <div className="flex flex-col gap-2">
      {errorMessage && (
        <Marker tone="error" role="alert">
          <MarkerIcon>
            <CircleAlertIcon aria-hidden="true" />
          </MarkerIcon>
          <MarkerContent>{errorMessage}</MarkerContent>
        </Marker>
      )}
      {reason && (
        <Marker tone="warning">
          <MarkerIcon>
            <TriangleAlertIcon aria-hidden="true" />
          </MarkerIcon>
          <MarkerContent>{t('conversation.reason', { reason })}</MarkerContent>
        </Marker>
      )}
      {unsatisfied > 0 && (
        <Marker tone="warning">
          <MarkerIcon>
            <TriangleAlertIcon aria-hidden="true" />
          </MarkerIcon>
          <MarkerContent>{t('conversation.approvalsNotGranted', { count: unsatisfied })}</MarkerContent>
        </Marker>
      )}
    </div>
  )
}

export default RunEndCard

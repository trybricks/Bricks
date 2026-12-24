// What a conversation of a list is doing: the model works, or only background
// jobs still run. Nothing when it is at rest.
import { TerminalIcon } from 'lucide-react'
import { t, useLanguage } from '$lib/i18n/i18n'
import StatusDot from '$lib/layout/StatusDot'
import { useApp } from '$lib/state/app'
import { useConversation } from '$lib/state/conversation'
import type { SessionItem } from '$lib/ipc/client'

export function SessionActivity({ session }: { session: SessionItem }) {
  useLanguage()
  const conversation = useApp((s) => s.conversations.get(session.id)) ?? null
  const working = useConversation(conversation, (c) => c.running) ?? false
  const jobs = useConversation(conversation, (c) => c.runningTasks) ?? 0
  if (session.running || working) {
    const label = t('sessions.runningInBackground')
    return <StatusDot status="running" label={label} title={label} className="shrink-0" />
  }
  if (jobs === 0) return null
  const label = t('conversation.jobsRunning', { count: jobs })
  return (
    <span role="img" aria-label={label} title={label} className="inline-flex shrink-0 text-muted-foreground">
      <TerminalIcon className="size-3.5" aria-hidden="true" />
    </span>
  )
}

export default SessionActivity

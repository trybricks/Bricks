// What still runs while the model rests: one shimmering line under the last answer. Pointing at it
// (or focusing it) lists the sub-agents, which open their page, and the background jobs.
import { TerminalIcon } from 'lucide-react'
import { BotIcon } from '$lib/components/icons'
import { HoverCard, HoverCardContent, HoverCardTrigger } from '$lib/components/ui/hover-card'
import * as Trace from '$lib/components/ui/trace'
import { t, useLanguage } from '$lib/i18n/i18n'
import { useConversation, type Conversation } from '$lib/state/conversation'
import { ui } from '$lib/state/ui'
import { runningLabel } from '../format'

export function RunningTasks({ conversation }: { conversation: Conversation }) {
  useLanguage()
  useConversation(conversation)
  const agents = conversation.runningAgentList
  const jobs = conversation.runningJobList
  if (agents.length + jobs.length === 0) return null

  return (
    <HoverCard openDelay={100} closeDelay={100}>
      <HoverCardTrigger asChild>
        <button
          type="button"
          data-slot="running-tasks"
          className="w-fit max-w-full cursor-default rounded-md outline-none focus-visible:ring-3 focus-visible:ring-ring/50"
        >
          <Trace.Line status="running">
            <Trace.Title>{runningLabel(agents.length, jobs.length)}</Trace.Title>
          </Trace.Line>
        </button>
      </HoverCardTrigger>
      <HoverCardContent
        side="top"
        align="start"
        sideOffset={8}
        className="flex max-h-80 w-80 flex-col gap-3 overflow-y-auto rounded-xl p-3 text-sm"
      >
        {agents.length > 0 && (
          <div className="flex flex-col gap-2">
            <span className="text-xs text-muted-foreground">{t('conversation.runningAgentsTitle')}</span>
            {agents.map((agent) => (
              <button
                key={agent.id}
                type="button"
                className="flex min-w-0 cursor-pointer items-center gap-2 rounded-md text-left outline-none hover:text-muted-foreground focus-visible:ring-3 focus-visible:ring-ring/50"
                onClick={() => ui.openAgent(agent.id)}
              >
                <BotIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                <span className="truncate">{agent.spawn.agent_id?.trim() || agent.id}</span>
              </button>
            ))}
          </div>
        )}
        {jobs.length > 0 && (
          <div className="flex flex-col gap-2">
            <span className="text-xs text-muted-foreground">{t('conversation.runningJobsTitle')}</span>
            {jobs.map((job) => (
              <span key={job.jobId} className="flex min-w-0 items-center gap-2">
                <TerminalIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                <span className="truncate" title={job.command}>
                  {job.label}
                </span>
              </span>
            ))}
          </div>
        )}
      </HoverCardContent>
    </HoverCard>
  )
}

export default RunningTasks

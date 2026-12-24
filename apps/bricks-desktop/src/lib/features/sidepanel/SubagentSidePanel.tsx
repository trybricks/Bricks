// Sub-agent live timeline view inside the right-hand side panel.
import { ArrowLeftIcon } from 'lucide-react'
import { Button } from '$lib/components/ui/button'
import AgentBranch from '$lib/features/agents/AgentBranch'
import { t, useLanguage } from '$lib/i18n/i18n'
import EmptyState from '$lib/layout/EmptyState'
import { useApp } from '$lib/state/app'
import { useConversation } from '$lib/state/conversation'

export interface SubagentSidePanelProps {
  onHome?: () => void
}

export function SubagentSidePanel({ onHome }: SubagentSidePanelProps) {
  useLanguage()
  const current = useApp((s) => s.current)
  const activeSubagentId = useApp((s) => s.activeSubagentId)
  const agent = useConversation(current, (c) =>
    activeSubagentId ? c.agents.get(activeSubagentId) ?? null : null,
  )

  const title =
    agent?.spawn.agent_id?.trim() ||
    agent?.spawn.profile?.trim() ||
    agent?.spawn.task?.trim() ||
    t('common.agent2')

  return (
    <section aria-label={t('sidePanel.subagents')} className="flex h-full min-h-0 flex-col bg-background">
      <div className="flex h-9 shrink-0 items-center gap-2 border-b border-border px-1.5">
        {onHome && (
          <Button
            type="button"
            variant="ghost"
            size="icon-xs"
            aria-label={t('sidePanel.backHome')}
            title={t('sidePanel.backHome')}
            onClick={onHome}
          >
            <ArrowLeftIcon aria-hidden="true" />
          </Button>
        )}
        <span className="min-w-0 flex-1 truncate text-ui font-medium" title={title}>
          {title}
        </span>
      </div>

      <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
        {current && agent ? (
          <AgentBranch key={agent.id} conversation={current} agent={agent} />
        ) : (
          <div className="grid h-full place-items-center p-4">
            <EmptyState title={t('sidePanel.noSubagents')} />
          </div>
        )}
      </div>
    </section>
  )
}

export default SubagentSidePanel

// Sub-agents relay graph and live branch timeline inside the right-hand side panel.
import { useState } from 'react'
import { ArrowLeftIcon } from 'lucide-react'
import { AgentRelay, type RelayAgent } from '$lib/components/react-bits/AgentRelay'
import { Badge } from '$lib/components/ui/badge'
import { Button } from '$lib/components/ui/button'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import AgentBranch from '$lib/features/agents/AgentBranch'
import { restLabel } from '$lib/features/agents/agentView'
import {
  agentDisplayName,
  graphAgentColor,
  renderGraphAgentIcon,
  renderGraphMainIcon,
} from '$lib/features/agents/graphIcons'
import { t, useLanguage } from '$lib/i18n/i18n'
import EmptyState from '$lib/layout/EmptyState'
import { app, useApp } from '$lib/state/app'
import { useConversation } from '$lib/state/conversation'

export interface SubagentSidePanelProps {
  onHome?: () => void
}

export function SubagentSidePanel({ onHome }: SubagentSidePanelProps) {
  useLanguage()
  const current = useApp((s) => s.current)
  const activeSubagentId = useApp((s) => s.activeSubagentId)
  const graphMainIcon = useApp((s) => s.prefs.graph_main_icon)
  const graphAgentIcon = useApp((s) => s.prefs.graph_agent_icon)
  const conv = useConversation(current)
  const [selection, setSelection] = useState<{ sessionId: string | null; id: string } | null>(null)

  const sessionId = current?.sessionId ?? null
  const selectedId =
    selection && selection.sessionId === sessionId && conv?.agents.has(selection.id)
      ? selection.id
      : null

  const activeAgent = activeSubagentId ? conv?.agents.get(activeSubagentId) ?? null : null
  // Computed directly because Conversation mutates its `agents` Map in place.
  const agents = conv ? Array.from(conv.agents.values()).reverse() : []

  const relayAgents: RelayAgent[] = agents.map((agent) => {
    const name = agentDisplayName(agent)
    const running = agent.state === 'running'
    const status = running ? t('common.running') : (restLabel(agent) ?? t('common.finished'))
    return {
      id: agent.id,
      name,
      status,
      running,
      color: graphAgentColor(agent),
      icon: renderGraphAgentIcon(graphAgentIcon, agent, name),
      hasUnappliedChanges: agent.hasUnappliedChanges,
    }
  })

  const hubIcon = renderGraphMainIcon(graphMainIcon, 24)

  if (current && activeAgent) {
    const title = agentDisplayName(activeAgent)
    return (
      <section aria-label={t('sidePanel.subagents')} className="flex h-full min-h-0 flex-col bg-background">
        <div className="flex h-9 shrink-0 items-center gap-2 border-b border-border px-1.5">
          <Button
            type="button"
            variant="ghost"
            size="icon-xs"
            aria-label={t('sidePanel.backToGraph')}
            title={t('sidePanel.backToGraph')}
            onClick={() => app.openSubagentGraph()}
          >
            <ArrowLeftIcon aria-hidden="true" />
          </Button>
          <span className="min-w-0 flex-1 truncate text-ui font-medium" title={title}>
            {title}
          </span>
        </div>

        <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
          <AgentBranch key={activeAgent.id} conversation={current} agent={activeAgent} />
        </div>
      </section>
    )
  }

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
        <span className="min-w-0 truncate text-ui font-medium">{t('sidePanel.subagents')}</span>
        {agents.length > 0 && (
          <Badge variant="secondary" className="h-5 px-1.5 text-[11px] tabular-nums">
            {agents.length}
          </Badge>
        )}
      </div>

      <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
        {relayAgents.length === 0 ? (
          <div className="grid h-full place-items-center p-4">
            <EmptyState title={t('sidePanel.noSubagents')} />
          </div>
        ) : (
          <ScrollArea className="min-h-0 flex-1">
            <div className="flex min-h-full items-center justify-center px-5 py-10">
              <AgentRelay
                agents={relayAgents}
                value={selectedId}
                onChange={(id) => setSelection({ sessionId, id })}
                onOpen={(id) => {
                  setSelection({ sessionId, id })
                  app.openSubagentPanel(id)
                }}
                hubIcon={hubIcon}
                label={t('sidePanel.mainAgent')}
                ariaLabel={t('sidePanel.subagents')}
                openLabel={(name) => t('sidePanel.openAgent', { name })}
                unappliedLabel={t('agents.unappliedChanges')}
              />
            </div>
          </ScrollArea>
        )}
      </div>
    </section>
  )
}

export default SubagentSidePanel

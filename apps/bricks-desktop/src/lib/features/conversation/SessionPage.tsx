// Active session view: renders the conversation timeline (or an active sub-agent branch),
// permission prompt, and floating composer within the centered conversation column.
import { FolderIcon, MessageSquareIcon } from 'lucide-react'
import { Button } from '$lib/components/ui/button'
import AgentBranch from '$lib/features/agents/AgentBranch'
import Composer from '$lib/features/composer/Composer'
import ConversationView from '$lib/features/conversation/ConversationView'
import PermissionChoice from '$lib/features/permissions/PermissionChoice'
import { t, useLanguage } from '$lib/i18n/i18n'
import EmptyState from '$lib/layout/EmptyState'
import { useApp } from '$lib/state/app'
import { useConversation } from '$lib/state/conversation'
import { router } from '$lib/state/router'
import { useUi } from '$lib/state/ui'
import { cn } from '$lib/utils'

export function SessionPage() {
  useLanguage()
  const current = useApp((s) => s.current)
  const hasProviders = useApp((s) => s.hasProviders)
  const currentProject = useApp((s) => s.currentProject)
  const currentAgentId = useUi((s) => s.agentId)
  const branchAgent =
    useConversation(current, (c) => (currentAgentId ? (c.agents.get(currentAgentId) ?? null) : null)) ?? null

  const projectLabel = currentProject
    ? currentProject.chats
      ? t('sessionInfo.noProject')
      : currentProject.name
    : null
  const ProjectIcon = currentProject?.chats ? MessageSquareIcon : FolderIcon

  return (
    <div className="flex h-full min-h-0 flex-col bg-background">
      {current && branchAgent && (
        <div className="flex h-full min-h-0 flex-col">
          <AgentBranch key={branchAgent.id} conversation={current} agent={branchAgent} />
        </div>
      )}

      {/* Kept mounted under a branch: the conversation, its scroll and its draft wait for the way back. */}
      <div className={cn('flex h-full min-h-0 flex-col', branchAgent && 'hidden')}>
        <div className="min-h-0 flex-1">
          {current ? (
            <ConversationView key={current.sessionId} conversation={current} />
          ) : !hasProviders ? (
            <div className="grid h-full place-items-center p-6">
              <EmptyState
                title={t('app.noProviderConfigured')}
                action={
                  <Button variant="ghost" size="sm" onClick={() => router.openSettings('models')}>
                    {t('app.openSettings')}
                  </Button>
                }
              />
            </div>
          ) : (
            <div className="mx-auto flex h-full w-full max-w-[var(--conversation-max-width)] flex-col items-center justify-center px-6 text-center">
              <div className="flex flex-col items-center gap-2.5 select-none">
                <span className="flex size-10 items-center justify-center rounded-2xl border border-border/70 bg-card/80 text-muted-foreground shadow-xs">
                  <ProjectIcon className="size-4" aria-hidden="true" />
                </span>
                <p className="text-sm font-medium text-foreground/90">{t('router.newSession')}</p>
                <p className="text-xs text-muted-foreground">
                  {projectLabel
                    ? t('conversation.newConversationIn', { project: projectLabel })
                    : t('app.chooseAProjectToStartA')}
                </p>
              </div>
            </div>
          )}
        </div>

        <PermissionChoice conversation={current} />
        <Composer conversation={current} />
      </div>
    </div>
  )
}

export default SessionPage

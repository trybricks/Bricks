// Right panel « Modifications »: live Git status bar integrated natively above the
// tabs (Conversation turn/session review, project history, and Git status & commits).
import { useEffect, useState } from 'react'
import { ArrowLeftIcon, GitBranchIcon } from 'lucide-react'
import { RefreshCWIcon, useIconHover, type RefreshCWIconHandle } from '$lib/components/icons'
import { Badge } from '$lib/components/ui/badge'
import { Button } from '$lib/components/ui/button'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import { Tabs, TabsContent, TabsList, TabsTrigger } from '$lib/components/ui/tabs'
import { t, useLanguage } from '$lib/i18n/i18n'
import { useApp } from '$lib/state/app'
import ConversationChanges from './ConversationChanges'
import GitChanges from './GitChanges'
import { useGitState } from './git'
import HistoryChanges from './HistoryChanges'

export interface ChangesPanelProps {
  onHome?: () => void
}

export function ChangesPanel({ onHome }: ChangesPanelProps = {}) {
  useLanguage()
  const projectId = useApp((s) => s.currentProjectId)
  const changesFocus = useApp((s) => s.changesFocus)
  const git = useGitState(projectId)
  const refreshHover = useIconHover<RefreshCWIconHandle>()
  const [tab, setTab] = useState('conversation')

  // Opening Review from a turn summary card jumps directly to the conversation review tab.
  useEffect(() => {
    if (changesFocus) {
      setTab('conversation')
    }
  }, [changesFocus?.seq])

  // Keep the native Git summary fresh whenever the panel opens or switches project.
  useEffect(() => {
    if (!git) return
    if (!git.status && !git.statusLoading) {
      void git.refresh()
    }
  }, [git])

  const isRepo = git?.status?.is_repo ?? false
  const dirtyCount = git?.status?.entries.length ?? 0
  const ahead = git?.status?.ahead ?? 0
  const behind = git?.status?.behind ?? 0

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex items-center gap-1.5 px-3 pt-1.5 pb-1.5">
        {onHome && (
          <Button
            variant="ghost"
            size="icon-xs"
            onClick={onHome}
            aria-label={t('sidePanel.backHome')}
            title={t('sidePanel.backHome')}
            className="text-muted-foreground hover:text-foreground"
          >
            <ArrowLeftIcon className="size-3.5" aria-hidden="true" />
          </Button>
        )}
        <h2 className="text-xs font-medium text-muted-foreground">{t('common.changes')}</h2>
        {isRepo && git?.status && (
          <div className="ml-auto flex min-w-0 items-center gap-1">
            <button
              type="button"
              onClick={() => setTab('git')}
              className="flex max-w-40 min-w-0 items-center gap-1 rounded-md px-1.5 py-0.5 text-xs text-muted-foreground outline-none transition-colors hover:bg-element-hover hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
              title={git.status.branch ?? t('changes.noBranchYet')}
            >
              <GitBranchIcon className="size-3 shrink-0" aria-hidden="true" />
              <span className="truncate font-mono">
                {git.status.detached ? git.status.head ?? 'HEAD' : git.status.branch ?? t('changes.noBranchYet')}
              </span>
              {dirtyCount > 0 && (
                <Badge variant="secondary" className="h-4 px-1 text-[10px] tabular-nums">
                  {dirtyCount}
                </Badge>
              )}
              {ahead > 0 && (
                <span className="shrink-0 tabular-nums text-foreground">↑{ahead}</span>
              )}
              {behind > 0 && (
                <span className="shrink-0 tabular-nums text-foreground">↓{behind}</span>
              )}
            </button>
            <Button
              variant="ghost"
              size="icon-xs"
              aria-label={t('common.refresh')}
              title={t('common.refresh')}
              disabled={git.statusLoading}
              onMouseEnter={refreshHover.onMouseEnter}
              onMouseLeave={refreshHover.onMouseLeave}
              onClick={() => void git.refresh()}
            >
              <RefreshCWIcon
                ref={refreshHover.ref}
                className={git.statusLoading ? 'size-3 animate-spin' : 'size-3'}
                aria-hidden="true"
              />
            </Button>
          </div>
        )}
      </div>
      <Tabs value={tab} onValueChange={setTab} className="flex min-h-0 flex-1 flex-col gap-0">
        <TabsList className="mx-3 grid w-[calc(100%-1.5rem)] grid-cols-3">
          <TabsTrigger value="conversation" className="min-w-0 truncate text-xs">
            {t('common.conversation')}
          </TabsTrigger>
          {/* The visible label is short for the 280 px panel; the full name stays
              accessible and still contains the visible word (WCAG 2.5.3). */}
          <TabsTrigger
            value="historique"
            className="min-w-0 truncate text-xs"
            aria-label={t('changes.projectHistory')}
            title={t('changes.projectHistory')}
          >
            {t('changes.history')}
          </TabsTrigger>
          <TabsTrigger value="git" className="min-w-0 truncate text-xs">
            Git
          </TabsTrigger>
        </TabsList>
        <TabsContent value="conversation" className="min-h-0 flex-1 outline-none">
          <ScrollArea className="h-full">
            <div className="px-3 pt-3 pb-3">
              <ConversationChanges />
            </div>
          </ScrollArea>
        </TabsContent>
        <TabsContent value="historique" className="min-h-0 flex-1 outline-none">
          <ScrollArea className="h-full">
            <div className="px-3 pt-3 pb-3">
              <HistoryChanges />
            </div>
          </ScrollArea>
        </TabsContent>
        <TabsContent value="git" className="min-h-0 flex-1 outline-none">
          <ScrollArea className="h-full">
            <div className="px-3 pt-3 pb-3">
              <GitChanges />
            </div>
          </ScrollArea>
        </TabsContent>
      </Tabs>
    </div>
  )
}

export default ChangesPanel

// Global top-bar tab strip for the right side panel: combines embedded browser tabs
// and open tool tabs (Review, Open File, Terminal, Side Question, Subagent) with a `+`
// launcher button that opens SidePanelHome.

import { useEffect, useRef, useState } from 'react'
import {
  BotIcon,
  FileDiffIcon,
  FileTextIcon,
  GlobeIcon,
  MessageSquarePlusIcon,
  PlusIcon,
  SquareTerminalIcon,
  XIcon,
} from 'lucide-react'
import { Button } from '$lib/components/ui/button'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import { Spinner } from '$lib/components/ui/spinner'
import { Tooltip, TooltipContent, TooltipTrigger } from '$lib/components/ui/tooltip'
import { t, useLanguage } from '$lib/i18n/i18n'
import type { BrowserTabInfo } from '$lib/ipc/client'
import { app, useApp, type RightView } from '$lib/state/app'
import { browser, useBrowser } from '$lib/state/browser'
import { useReader } from '$lib/state/reader'
import { agentDisplayName } from '$lib/features/agents/graphIcons'
import { useConversation } from '$lib/state/conversation'
import { terminals, useTerminals } from '$lib/features/terminal/terminals'
import { cn } from '$lib/utils'

type ToolSideView = Exclude<RightView, 'home' | 'context' | 'browser'>

function browserTabLabel(tab: BrowserTabInfo): string {
  const title = tab.title.trim()
  if (title) return title
  const rawUrl = tab.url.trim()
  if (rawUrl) {
    try {
      const parsed = new URL(rawUrl)
      if (parsed.hostname) return parsed.hostname
    } catch {
      // Keep raw URL fallback.
    }
    return rawUrl
  }
  return t('browser.newTab')
}

function toolViewMeta(view: ToolSideView, readerFile: string | null, subagentName: string | null) {
  switch (view) {
    case 'changes':
      return { icon: FileDiffIcon, label: t('common.changes') }
    case 'reader': {
      const name = readerFile ? readerFile.split(/[\\/]/).pop() || readerFile : t('sidePanel.openFile')
      return { icon: FileTextIcon, label: name }
    }
    case 'terminal':
      return { icon: SquareTerminalIcon, label: t('sidePanel.terminal') }
    case 'side-question':
      return { icon: MessageSquarePlusIcon, label: t('sidePanel.sideQuestion') }
    case 'subagent':
      return { icon: BotIcon, label: subagentName || t('sidePanel.subagents') }
  }
}

export interface SidePanelTabBarProps {
  onNewTab: () => void
}

export function SidePanelTabBar({ onNewTab }: SidePanelTabBarProps) {
  useLanguage()
  const rightView = useApp((s) => s.rightView)
  const openSideViews = useApp((s) => s.openSideViews)
  const currentProjectId = useApp((s) => s.currentProjectId)
  const readerProjectId = useApp((s) => (s.currentProject && !s.currentProject.chats ? s.currentProject.id : null))
  const currentSessionId = useApp((s) => s.currentSessionId)
  const current = useApp((s) => s.current)
  const activeSubagentId = useApp((s) => s.activeSubagentId)
  const subagentName = useConversation(current, (c) => {
    if (!activeSubagentId) return null
    const agent = c.agents.get(activeSubagentId)
    return agent ? agentDisplayName(agent) : null
  })
  const browserState = useBrowser((s) => s.state)
  const activeBrowserTab = useBrowser((s) => s.activeTab)
  const readerPath = useReader(
    (s) => s.activeFor({ sessionId: currentSessionId, projectId: readerProjectId })?.title ?? null,
  )
  const terminalStore = useTerminals()
  const terminalList = currentProjectId ? terminalStore.list(currentProjectId) : []
  const activeTerminalId = currentProjectId ? terminalStore.activeId(currentProjectId) : null
  const closingTabsRef = useRef<Set<string>>(new Set())
  const [closingTabs, setClosingTabs] = useState<ReadonlySet<string>>(() => new Set())
  const mountedRef = useRef(true)

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
    }
  }, [])

  const handleCloseTerminalTab = (terminalId: string) => {
    if (!currentProjectId) return
    const remaining = terminalList.filter((s) => s.id !== terminalId)
    terminals.close(currentProjectId, terminalId)
    if (remaining.length === 0) {
      app.closeSideView('terminal')
    }
  }

  const handleCloseBrowserTab = async (tabId: string) => {
    if (closingTabsRef.current.has(tabId)) return
    closingTabsRef.current.add(tabId)
    setClosingTabs(new Set(closingTabsRef.current))
    try {
      await browser.closeTab(tabId)
      if (browser.state.tabs.length === 0 && app.rightView === 'browser') {
        if (app.openSideViews.length > 0) {
          app.setRightView(app.openSideViews[app.openSideViews.length - 1])
        } else {
          app.setRightView('home')
        }
      }
    } finally {
      closingTabsRef.current.delete(tabId)
      if (mountedRef.current) {
        setClosingTabs(new Set(closingTabsRef.current))
      }
    }
  }

  return (
    <div
      data-tauri-drag-region="deep"
      className="flex min-w-0 flex-1 items-center gap-1 overflow-hidden"
    >
      <ScrollArea
        className="min-w-0 flex-1"
        orientation="horizontal"
        viewportProps={{ 'data-tauri-drag-region': 'deep' }}
      >
        <div
          data-tauri-drag-region="deep"
          className="flex items-center gap-1"
          role="tablist"
          aria-label={t('browser.tabs')}
        >
          {browserState.tabs.map((tab) => {
            const selected = rightView === 'browser' && tab.id === activeBrowserTab?.id
            const label = browserTabLabel(tab)
            return (
              <div
                key={`browser:${tab.id}`}
                className={cn(
                  'group flex max-w-44 min-w-20 shrink items-center rounded-lg border border-transparent text-ui transition-colors',
                  selected
                    ? 'border-border/80 bg-card text-foreground shadow-2xs'
                    : 'text-muted-foreground hover:bg-element-hover hover:text-foreground',
                )}
              >
                <Button
                  type="button"
                  variant="ghost"
                  size="xs"
                  role="tab"
                  disabled={closingTabs.has(tab.id)}
                  aria-selected={selected}
                  title={tab.url || label}
                  className="h-7 min-w-0 flex-1 justify-start gap-1.5 rounded-full pr-1 pl-2.5 text-xs font-normal hover:bg-transparent focus-visible:-outline-offset-2"
                  onClick={() => {
                    app.setRightView('browser')
                    void browser.activateTab(tab.id)
                  }}
                >
                  {tab.loading ? (
                    <Spinner className="size-3.5" aria-label={t('browser.loading')} />
                  ) : (
                    <GlobeIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                  )}
                  <span className="min-w-0 flex-1 truncate text-left">{label}</span>
                  {tab.controlled_by_agent && (
                    <BotIcon className="size-3 shrink-0 text-primary" aria-hidden="true" />
                  )}
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-xs"
                  disabled={closingTabs.has(tab.id)}
                  aria-label={t('browser.closeTab', { title: label })}
                  title={t('common.close')}
                  className="mr-1 size-5 shrink-0 rounded-full text-muted-foreground hover:bg-background hover:text-foreground focus-visible:-outline-offset-2"
                  onClick={() => void handleCloseBrowserTab(tab.id)}
                >
                  <XIcon className="size-3" aria-hidden="true" />
                </Button>
              </div>
            )
          })}

          {openSideViews.flatMap((view) => {
            if (view === 'terminal' && currentProjectId && terminalList.length > 0) {
              return terminalList.map((session, index) => {
                const selected = rightView === 'terminal' && session.id === activeTerminalId
                const label = t('terminal.terminal', { value: index + 1 })
                return (
                  <div
                    key={`terminal:${session.id}`}
                    className={cn(
                      'group flex max-w-44 min-w-20 shrink items-center rounded-lg border border-transparent text-ui transition-colors',
                      selected
                        ? 'border-border/80 bg-card text-foreground shadow-2xs'
                        : 'text-muted-foreground hover:bg-element-hover hover:text-foreground',
                    )}
                  >
                    <Button
                      type="button"
                      variant="ghost"
                      size="xs"
                      role="tab"
                      aria-selected={selected}
                      title={label}
                      className="h-7 min-w-0 flex-1 justify-start gap-1.5 rounded-full pr-1 pl-2.5 text-xs font-normal hover:bg-transparent focus-visible:-outline-offset-2"
                      onClick={() => {
                        terminals.activate(currentProjectId, session.id)
                        app.setRightView('terminal')
                      }}
                    >
                      <SquareTerminalIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                      <span className="min-w-0 flex-1 truncate text-left">{label}</span>
                    </Button>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-xs"
                      aria-label={t('browser.closeTab', { title: label })}
                      title={t('common.close')}
                      className="mr-1 size-5 shrink-0 rounded-full text-muted-foreground hover:bg-background hover:text-foreground focus-visible:-outline-offset-2"
                      onClick={() => handleCloseTerminalTab(session.id)}
                    >
                      <XIcon className="size-3" aria-hidden="true" />
                    </Button>
                  </div>
                )
              })
            }

            const selected = rightView === view
            const { icon: Icon, label } = toolViewMeta(view, readerPath, subagentName ?? null)
            return [
              <div
                key={`view:${view}`}
                className={cn(
                  'group flex max-w-44 min-w-20 shrink items-center rounded-lg border border-transparent text-ui transition-colors',
                  selected
                    ? 'border-border/80 bg-card text-foreground shadow-2xs'
                    : 'text-muted-foreground hover:bg-element-hover hover:text-foreground',
                )}
              >
                <Button
                  type="button"
                  variant="ghost"
                  size="xs"
                  role="tab"
                  aria-selected={selected}
                  title={label}
                  className="h-7 min-w-0 flex-1 justify-start gap-1.5 rounded-full pr-1 pl-2.5 text-xs font-normal hover:bg-transparent focus-visible:-outline-offset-2"
                  onClick={() => app.setRightView(view)}
                >
                  <Icon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                  <span className="min-w-0 flex-1 truncate text-left">{label}</span>
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-xs"
                  aria-label={t('browser.closeTab', { title: label })}
                  title={t('common.close')}
                  className="mr-1 size-5 shrink-0 rounded-full text-muted-foreground hover:bg-background hover:text-foreground focus-visible:-outline-offset-2"
                  onClick={() => app.closeSideView(view)}
                >
                  <XIcon className="size-3" aria-hidden="true" />
                </Button>
              </div>,
            ]
          })}

          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                type="button"
                variant={rightView === 'home' ? 'secondary' : 'ghost'}
                size="icon-xs"
                aria-label={t('browser.newTab')}
                className="shrink-0 rounded-full text-muted-foreground hover:text-foreground"
                onClick={onNewTab}
              >
                <PlusIcon aria-hidden="true" />
              </Button>
            </TooltipTrigger>
            <TooltipContent side="bottom" sideOffset={6}>
              {t('browser.newTab')}
            </TooltipContent>
          </Tooltip>
          <div data-tauri-drag-region="deep" className="min-w-4 flex-1 self-stretch" aria-hidden="true" />
        </div>
      </ScrollArea>
    </div>
  )
}

export default SidePanelTabBar

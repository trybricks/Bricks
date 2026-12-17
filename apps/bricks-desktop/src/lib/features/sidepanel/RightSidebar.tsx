// Right-hand agentic sidebar: pairs a compact 7-view header rail and dynamic
// open-tab strip (SidePanelTabBar) with the active tool, browser, sub-agent,
// diff/changes, reader, terminal, or context panel.
import {
  BotIcon,
  FileDiffIcon,
  FileTextIcon,
  GaugeIcon,
  GlobeIcon,
  LayoutGridIcon,
  MaximizeIcon,
  MinimizeIcon,
  PanelRightCloseIcon,
  SquareTerminalIcon,
} from 'lucide-react'
import { Button } from '$lib/components/ui/button'
import { Tooltip, TooltipContent, TooltipTrigger } from '$lib/components/ui/tooltip'
import BrowserPanel from '$lib/features/browser/BrowserPanel'
import ChangesPanel from '$lib/features/changes/ChangesPanel'
import ContextPanel from '$lib/features/context/ContextPanel'
import ReaderPanel from '$lib/features/reader/ReaderPanel'
import TerminalPanel from '$lib/features/terminal/TerminalPanel'
import { terminals } from '$lib/features/terminal/terminals'
import { t, useLanguage } from '$lib/i18n/i18n'
import { app, useApp, type RightView } from '$lib/state/app'
import { browser, useBrowser } from '$lib/state/browser'
import { useConversation } from '$lib/state/conversation'
import { ui, useUi } from '$lib/state/ui'
import { cn } from '$lib/utils'
import SidePanelHome from './SidePanelHome'
import SidePanelTabBar from './SidePanelTabBar'
import SideQuestionPanel from './SideQuestionPanel'
import SubagentSidePanel from './SubagentSidePanel'

export interface RightSidebarProps {
  expanded?: boolean
  onToggleExpand?: () => void
  onClose?: () => void
  className?: string
}

type SidebarTabId = 'home' | 'browser' | 'subagent' | 'changes' | 'reader' | 'terminal' | 'context'

export function RightSidebar({
  expanded: expandedProp,
  onToggleExpand,
  onClose,
  className,
}: RightSidebarProps) {
  useLanguage()
  const rightView = useApp((s) => s.rightView)
  const current = useApp((s) => s.current)
  const openSideViews = useApp((s) => s.openSideViews)
  const browserTabs = useBrowser((s) => s.state.tabs)
  const storeExpanded = useUi((s) => s.rightExpanded)
  const pendingApprovalsCount = useConversation(current, (c) => c.pendingApprovals.length) ?? 0
  const agentCount = useConversation(current, (c) => c.agents.size) ?? 0

  const expanded = expandedProp ?? storeExpanded
  const hasOpenTabs = browserTabs.length > 0 || openSideViews.length > 0
  const browserAgentActive = browserTabs.some((tab) => tab.controlled_by_agent)

  const goSideHome = () => {
    ui.setRightExpanded(false)
    app.setRightView('home')
  }

  const handleToggleExpand = () => {
    if (onToggleExpand) {
      onToggleExpand()
      return
    }
    ui.toggleSideExpand()
  }

  const handleClose = () => {
    if (onClose) {
      onClose()
      return
    }
    ui.hideRightPanel()
  }

  const activateTab = (tab: SidebarTabId) => {
    switch (tab) {
      case 'home':
        goSideHome()
        return
      case 'browser':
        if (browser.state.tabs.length === 0) {
          void app.openSidePanelBrowser()
        } else {
          app.setRightView('browser')
        }
        return
      case 'subagent': {
        if (app.activeSubagentId) {
          app.setRightView('subagent')
          return
        }
        if (app.activeSideQuestionId) {
          app.setRightView('side-question')
          return
        }
        const latestAgent = current ? Array.from(current.agents.values()).at(-1) : undefined
        if (latestAgent) {
          app.openSubagentPanel(latestAgent.id)
          return
        }
        const latestSideQuestion = app.sideQuestionsForCurrent()[0]
        if (latestSideQuestion) {
          void app.openSideQuestion(latestSideQuestion.id)
          return
        }
        app.setRightView('subagent')
        return
      }
      case 'changes':
        app.setRightView('changes')
        return
      case 'reader':
        app.setRightView('reader')
        return
      case 'terminal':
        if (app.currentProjectId) {
          terminals.seed(app.currentProjectId, app.current?.sessionId ?? null)
        }
        app.setRightView('terminal')
        return
      case 'context':
        app.setRightView('context')
        return
    }
  }

  const isTabActive = (tab: SidebarTabId): boolean => {
    if (tab === 'subagent') {
      return rightView === 'subagent' || rightView === 'side-question'
    }
    return rightView === tab
  }

  const quickTabs: {
    id: SidebarTabId
    label: string
    icon: typeof LayoutGridIcon
    attention?: boolean
  }[] = [
    { id: 'home', label: t('sidePanel.tabHome'), icon: LayoutGridIcon },
    { id: 'browser', label: t('sidePanel.tabBrowser'), icon: GlobeIcon, attention: browserAgentActive },
    { id: 'subagent', label: t('sidePanel.tabSubagents'), icon: BotIcon, attention: agentCount > 0 },
    { id: 'changes', label: t('sidePanel.tabChanges'), icon: FileDiffIcon },
    { id: 'reader', label: t('sidePanel.tabReader'), icon: FileTextIcon },
    { id: 'terminal', label: t('sidePanel.tabTerminal'), icon: SquareTerminalIcon },
    {
      id: 'context',
      label: t('sidePanel.tabContext'),
      icon: GaugeIcon,
      attention: pendingApprovalsCount > 0,
    },
  ]

  const activeBody = (() => {
    switch (rightView as RightView) {
      case 'context':
        return <ContextPanel />
      case 'changes':
        return <ChangesPanel onHome={goSideHome} />
      case 'reader':
        return <ReaderPanel conversation={current} onHome={goSideHome} />
      case 'terminal':
        return <TerminalPanel onHide={handleClose} onHome={goSideHome} />
      case 'browser':
        return <BrowserPanel onHome={goSideHome} />
      case 'side-question':
        return <SideQuestionPanel onHome={goSideHome} />
      case 'subagent':
        return <SubagentSidePanel onHome={goSideHome} />
      case 'home':
      default:
        return <SidePanelHome />
    }
  })()

  return (
    <aside
      aria-label={t('layout.rightPanel')}
      className={cn('flex h-full min-h-0 flex-col bg-sidebar/70', className)}
    >
      <header className="shrink-0 border-b border-border bg-card/60">
        <div className="flex h-10 items-center justify-between gap-1 px-2">
          <nav
            aria-label={t('layout.rightPanel')}
            className="flex min-w-0 items-center gap-0.5 overflow-x-auto"
          >
            {quickTabs.map((tab) => {
              const Icon = tab.icon
              const active = isTabActive(tab.id)
              return (
                <Tooltip key={tab.id}>
                  <TooltipTrigger asChild>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-compact"
                      aria-label={tab.label}
                      aria-pressed={active}
                      className={cn(
                        'relative rounded-lg border border-transparent text-muted-foreground hover:bg-element-hover hover:text-foreground',
                        active && 'border-border/80 bg-element-selected text-foreground shadow-2xs',
                      )}
                      onClick={() => activateTab(tab.id)}
                    >
                      <Icon className="size-3.5" aria-hidden="true" />
                      {tab.attention && !active && (
                        <span
                          className="absolute top-1 right-1 size-1.5 rounded-full bg-brand"
                          aria-hidden="true"
                        />
                      )}
                    </Button>
                  </TooltipTrigger>
                  <TooltipContent side="bottom" sideOffset={6}>
                    {tab.label}
                  </TooltipContent>
                </Tooltip>
              )
            })}
          </nav>

          <div className="flex shrink-0 items-center gap-0.5">
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-compact"
                  aria-label={expanded ? t('layout.restoreSidePanel') : t('layout.expandSidePanel')}
                  className="rounded-lg text-muted-foreground hover:bg-element-hover hover:text-foreground"
                  onClick={handleToggleExpand}
                >
                  {expanded ? (
                    <MinimizeIcon className="size-3.5" aria-hidden="true" />
                  ) : (
                    <MaximizeIcon className="size-3.5" aria-hidden="true" />
                  )}
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom" sideOffset={6}>
                {expanded ? t('layout.restoreSidePanel') : t('layout.expandSidePanel')}
              </TooltipContent>
            </Tooltip>

            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-compact"
                  aria-label={t('layout.hideTheRightPanel')}
                  className="rounded-lg text-muted-foreground hover:bg-element-hover hover:text-foreground"
                  onClick={handleClose}
                >
                  <PanelRightCloseIcon className="size-3.5" aria-hidden="true" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom" sideOffset={6}>
                {t('layout.hideTheRightPanel')}
              </TooltipContent>
            </Tooltip>
          </div>
        </div>

        {hasOpenTabs && (
          <div className="flex items-center border-t border-border/60 bg-background/40 px-2 py-1">
            <SidePanelTabBar onNewTab={goSideHome} />
          </div>
        )}
      </header>

      <div className="min-h-0 flex-1 overflow-hidden">{activeBody}</div>
    </aside>
  )
}

export default RightSidebar

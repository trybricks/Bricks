import type { ReactNode } from 'react'
import { t, useLanguage } from '$lib/i18n/i18n'
import {
  ArrowDownCircleIcon,
  ChevronLeftIcon,
  ChevronRightIcon,
  FileTextIcon,
  LoaderCircleIcon,
  MaximizeIcon,
  MinimizeIcon,
  PanelRightCloseIcon,
  PanelRightOpenIcon,
  RotateCcwIcon,
} from 'lucide-react'
import { Button } from '$lib/components/ui/button'
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '$lib/components/ui/tooltip'
import Omnibox from '$lib/features/omnibox/Omnibox'
import PlusMenu from '$lib/features/context/PlusMenu'
import { hasActionableUpdate, updateTooltipLabel } from '$lib/features/updates/updates'
import { useApp } from '$lib/state/app'
import { useConversation } from '$lib/state/conversation'
import { router, useRouter } from '$lib/state/router'
import { ui, useUi } from '$lib/state/ui'
import PanelToggle from './PanelToggle'
import WindowControls from './WindowControls'
import { TOP_BAR } from './constants'
import type { IconComponent } from './types'
import { cn } from '$lib/utils'

export interface TopBarProps {
  /** @deprecated Legacy center title slot; replaced by Omnibox. Kept optional for Wave 1 compat. */
  title?: ReactNode
  /** @deprecated Legacy search dialog slot; replaced by Omnibox. Kept optional for Wave 1 compat. */
  search?: ReactNode
  /** History navigation. Defaults to `router.back()` / `router.forward()` via `useRouter()`. */
  onBack?: () => void
  onForward?: () => void
  canGoBack?: boolean
  canGoForward?: boolean
  /** Right slot: extra actions, rendered before the right-side controls. */
  actions?: ReactNode
  /** Overflow menu rendered at the left of the right-side control group (defaults to `<PlusMenu />`). */
  trailing?: ReactNode
  /** Optional global side-panel tab strip (kept optional for Wave 1 compat). */
  rightTabs?: ReactNode
  /** @deprecated Live inline pixel width of the right pane (kept optional for Wave 1 compat). */
  rightPaneWidth?: number
  /** @deprecated Left panel was removed; kept optional for Wave 1 compat. */
  leftPressed?: boolean
  /** @deprecated Left panel was removed; kept optional for Wave 1 compat. */
  onToggleLeft?: () => void
  /** Optional context toggle (kept optional for Wave 1 compat). */
  contextPressed?: boolean
  onToggleContext?: () => void
  /** Expanded fullscreen state for the active side panel view. Shown only when onToggleSideExpand is set. */
  sideExpanded?: boolean
  onToggleSideExpand?: () => void
  /** Visibility of the right side panel. Shown only when onToggleRight is set. */
  rightPressed?: boolean
  onToggleRight?: () => void
  /** Leaves room on the left for the macOS window buttons drawn over the bar. */
  systemButtons?: boolean
  /** Custom window controls (minimize, maximize, close) rendered at the far right on Windows. */
  windowControls?: ReactNode
  className?: string
}

function HistoryArrow({
  label,
  icon: Icon,
  enabled,
  onClick,
}: {
  label: string
  icon: IconComponent
  enabled: boolean
  onClick?: () => void
}) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          className="rounded-full text-muted-foreground hover:text-foreground"
          aria-label={label}
          disabled={!enabled}
          onClick={onClick}
        >
          <Icon className="size-4" aria-hidden="true" />
        </Button>
      </TooltipTrigger>
      <TooltipContent side="bottom" sideOffset={6}>
        {label}
      </TooltipContent>
    </Tooltip>
  )
}

export function TopBar({
  onBack,
  onForward,
  canGoBack,
  canGoForward,
  actions,
  trailing = <PlusMenu />,
  rightTabs,
  contextPressed = false,
  onToggleContext,
  sideExpanded = false,
  onToggleSideExpand,
  rightPressed = false,
  onToggleRight,
  systemButtons = false,
  windowControls,
  className,
}: TopBarProps) {
  useLanguage()
  const routerStore = useRouter()
  const platform = useApp((s) => s.info?.platform)
  const updateStatus = useApp((s) => s.updateStatus)
  const current = useApp((s) => s.current)
  const rightAttention = useUi((s) => s.rightAttention)
  const agentId = useUi((s) => s.agentId)
  const inAgentBranch = useConversation(current, (c) => (agentId ? c.agents.has(agentId) : false)) ?? false
  const showUpdate = hasActionableUpdate(updateStatus)
  const updateLabel = showUpdate ? updateTooltipLabel(updateStatus) : ''
  const UpdateIcon =
    updateStatus.phase === 'downloading'
      ? LoaderCircleIcon
      : updateStatus.phase === 'ready'
        ? RotateCcwIcon
        : ArrowDownCircleIcon

  const resolvedCanGoBack = canGoBack ?? routerStore.canGoBack
  const resolvedCanGoForward = canGoForward ?? routerStore.canGoForward
  const handleBack = onBack ?? (() => void router.back())
  const handleForward = onForward ?? (() => void router.forward())
  const resolvedWindowControls =
    windowControls ?? (platform === 'windows' ? <WindowControls divider={false} /> : undefined)

  return (
    <header
      data-tauri-drag-region
      className={cn(
        'relative z-20 flex shrink-0 items-center gap-2 bg-transparent pr-2 pl-3',
        className,
      )}
      style={{
        height: `${TOP_BAR.height}px`,
        paddingLeft: systemButtons ? `${TOP_BAR.macSystemButtons}px` : undefined,
      }}
    >
      <div data-tauri-drag-region className="flex shrink-0 items-center gap-0.5">
        <TooltipProvider delayDuration={400}>
          <HistoryArrow
            label={t('common.previous')}
            icon={ChevronLeftIcon}
            enabled={resolvedCanGoBack}
            onClick={handleBack}
          />
          <HistoryArrow
            label={t('common.next')}
            icon={ChevronRightIcon}
            enabled={resolvedCanGoForward}
            onClick={handleForward}
          />
        </TooltipProvider>
      </div>

      <div data-tauri-drag-region className="flex min-w-0 flex-1 items-center justify-center px-2">
        <div className="flex w-full min-w-0 items-center justify-center gap-1.5">
          {showUpdate && (
            <TooltipProvider delayDuration={400}>
              <Tooltip>
                <TooltipTrigger asChild>
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-xs"
                    className="shrink-0 rounded-full text-muted-foreground hover:text-foreground"
                    aria-label={updateLabel}
                    onClick={() => ui.setUpdateDialogOpen(true)}
                  >
                    <UpdateIcon
                      className={cn('size-3.5', updateStatus.phase === 'downloading' && 'animate-spin')}
                      aria-hidden="true"
                    />
                  </Button>
                </TooltipTrigger>
                <TooltipContent side="bottom" sideOffset={6}>
                  {updateLabel}
                </TooltipContent>
              </Tooltip>
            </TooltipProvider>
          )}
          <Omnibox
            className={cn(
              'w-full transition-[max-width] duration-200 ease-out',
              inAgentBranch ? 'max-w-[min(720px,100%)]' : 'max-w-[460px]',
            )}
          />
        </div>
      </div>

      {/* Right controls: PlusMenu, optional side controls, right sidebar toggle, and Windows window controls. */}
      <div
        data-tauri-drag-region
        role="group"
        aria-label={t('layout.view')}
        className="flex shrink-0 items-center gap-1"
      >
        {actions}
        {trailing}
        {rightTabs && <div className="hidden min-w-0 max-w-64 shrink items-center lg:flex">{rightTabs}</div>}
        {onToggleContext && (
          <PanelToggle
            ariaLabel={contextPressed ? t('layout.hideContext') : t('layout.showContext')}
            tooltipShow={t('layout.showContext')}
            tooltipHide={t('layout.hideContext')}
            pressed={contextPressed}
            icon={FileTextIcon}
            onclick={onToggleContext}
          />
        )}
        {onToggleSideExpand && (
          <PanelToggle
            ariaLabel={sideExpanded ? t('layout.restoreSidePanel') : t('layout.expandSidePanel')}
            tooltipShow={t('layout.expandSidePanel')}
            tooltipHide={t('layout.restoreSidePanel')}
            pressed={sideExpanded}
            icon={sideExpanded ? MinimizeIcon : MaximizeIcon}
            onclick={onToggleSideExpand}
          />
        )}
        {onToggleRight && (
          <div className="relative inline-flex shrink-0">
            <PanelToggle
              ariaLabel={rightPressed ? t('layout.hideSidePanel') : t('layout.showSidePanel')}
              tooltipShow={t('layout.showSidePanel')}
              tooltipHide={t('layout.hideSidePanel')}
              pressed={rightPressed}
              icon={rightPressed ? PanelRightCloseIcon : PanelRightOpenIcon}
              onclick={onToggleRight}
            />
            {rightAttention && !rightPressed && (
              <span
                role="status"
                aria-label={t('sidePanel.attentionBadge')}
                className="pointer-events-none absolute top-1 right-1 size-1.5 rounded-full bg-primary ring-2 ring-background"
              />
            )}
          </div>
        )}
        {resolvedWindowControls}
      </div>
    </header>
  )
}

export default TopBar

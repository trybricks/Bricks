// Bottom pane: interactive shells on a real PTY, one set per project.
// The sessions live in terminals.ts (store and session rules in
// terminal-store / terminal-session); this component only shows the active
// one.
import { useEffect, useRef } from 'react'
import '@xterm/xterm/css/xterm.css'
import { ArrowLeftIcon, PlusIcon, XIcon } from 'lucide-react'
import { AnimateIcon } from '@animate-ui/react/icons'
import { RotateCw } from '$lib/components/animate-ui/icons/rotate-cw'
import { t, useLanguage } from '$lib/i18n/i18n'
import { Button } from '$lib/components/ui/button'
import EmptyState from '$lib/layout/EmptyState'
import { useApp } from '$lib/state/app'
import { useTheme } from '$lib/theme/theme'
import { terminals, useTerminals } from './terminals'

export interface TerminalPanelProps {
  /** Hides the pane (its sessions keep running). */
  onHide?: () => void
  /** Returns to the side panel home view. */
  onHome?: () => void
}

export function TerminalPanel({ onHide, onHome }: TerminalPanelProps) {
  useLanguage()
  const { resolved: resolvedTheme } = useTheme()
  const projectId = useApp((s) => s.currentProjectId)
  const currentSessionId = useApp((s) => s.current?.sessionId ?? null)
  const terminalStore = useTerminals()

  const containerRef = useRef<HTMLDivElement | null>(null)
  const sessionIdRef = useRef<string | null>(currentSessionId)
  sessionIdRef.current = currentSessionId

  const list = projectId ? terminalStore.list(projectId) : []
  const activeId = projectId ? terminalStore.activeId(projectId) : null
  const active = list.find((s) => s.id === activeId) ?? null
  const activeName = active ? t('terminal.terminal', { value: list.indexOf(active) + 1 }) : t('common.terminal')

  // The first terminal of a project opens by itself, once per application run.
  useEffect(() => {
    if (!projectId) return
    terminals.seed(projectId, sessionIdRef.current)
  }, [projectId])

  // Show the active terminal here, start its shell if needed, and keep its
  // size in step with the pane. The cleanup runs before the next terminal is
  // attached (tab switch, project switch) and when the pane closes: it takes
  // this terminal out of the container, without disposing it.
  useEffect(() => {
    const element = containerRef.current
    if (!active || !element) return
    active.attach(element)
    if (active.status === 'idle') active.start()
    active.focus()
    const observer = new ResizeObserver(() => active.requestRefit())
    observer.observe(element)
    return () => {
      observer.disconnect()
      active.detach()
    }
  }, [active])

  // Terminal colours follow the theme. Read after the `.dark` class is set.
  useEffect(() => {
    void resolvedTheme
    terminals.refreshTheme()
  }, [resolvedTheme])

  function create() {
    if (projectId) terminals.create(projectId, sessionIdRef.current)
  }

  return (
    <div className="flex h-full min-h-0 flex-col bg-code-bg">
      <div className="flex h-9 shrink-0 items-center gap-1.5 border-b border-border bg-background px-2">
        {onHome && (
          <Button
            variant="ghost"
            size="icon-sm"
            aria-label={t('sidePanel.backHome')}
            title={t('sidePanel.backHome')}
            onClick={onHome}
          >
            <ArrowLeftIcon className="size-3.5" aria-hidden="true" />
          </Button>
        )}
        <p
          className="min-w-0 flex-1 truncate font-mono text-xs text-muted-foreground"
          title={active?.cwd || activeName}
        >
          {active?.cwd || activeName}
        </p>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={t('terminal.newTerminal')}
          title={t('terminal.newTerminal')}
          disabled={!projectId}
          onClick={create}
        >
          <PlusIcon aria-hidden="true" />
        </Button>
        {onHide && (
          <Button
            variant="ghost"
            size="icon-sm"
            aria-label={t('common.hideTheTerminal')}
            title={t('common.hideTheTerminal')}
            onClick={onHide}
          >
            <XIcon aria-hidden="true" />
          </Button>
        )}
      </div>

      <div className="relative min-h-0 flex-1">
        <div ref={containerRef} role="group" aria-label={activeName} className="absolute inset-0 px-2 py-1" />

        {!active ? (
          <div className="absolute inset-0 flex items-center justify-center bg-code-bg">
            <EmptyState
              title={projectId ? t('terminal.noTerminalOpen') : t('common.noOpenProject')}
              description={projectId ? t('terminal.openATerminalInTheProject') : t('terminal.chooseAProjectToOpenA')}
              action={
                projectId ? (
                  <Button variant="outline" size="sm" onClick={create}>
                    {t('terminal.newTerminal')}
                  </Button>
                ) : undefined
              }
            />
          </div>
        ) : active.status === 'exited' ? (
          <div
            role="status"
            className="absolute inset-x-0 bottom-0 flex items-center justify-between gap-2 border-t border-border bg-card px-3 py-2 text-xs text-card-foreground"
          >
            <span>
              {t('terminal.processFinished', {
                value: active.exitCode !== null ? t('terminal.code', { exitCode: active.exitCode }) : '',
              })}
            </span>
            <AnimateIcon animateOnTap completeOnStop initialOnAnimateEnd asChild>
              <Button variant="outline" size="sm" onClick={() => active.restart()}>
                <RotateCw size={14} aria-hidden="true" data-icon="inline-start" />
                {t('terminal.restart')}
              </Button>
            </AnimateIcon>
          </div>
        ) : active.status === 'error' ? (
          <div
            role="alert"
            className="absolute inset-x-0 bottom-0 flex items-center justify-between gap-2 border-t border-border bg-card px-3 py-2 text-xs text-destructive"
          >
            <span className="min-w-0 truncate">{t('terminal.couldNotStartTheTerminal', { error: active.error })}</span>
            <Button variant="outline" size="sm" onClick={() => active.restart()}>
              {t('common.retry')}
            </Button>
          </div>
        ) : null}
      </div>
    </div>
  )
}

export default TerminalPanel

// MCP servers of the session (`/mcp`): name and state as the engine reports
// them. Read-only: no installation or management here.
import { useEffect, useRef, useState } from 'react'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import { t, useLanguage } from '$lib/i18n/i18n'
import { errorMessage, sessionMcp, type McpServerInfo } from '$lib/ipc/client'
import EmptyState from '$lib/layout/EmptyState'
import { useApp } from '$lib/state/app'
import { useConversation } from '$lib/state/conversation'
import type { InspectorState } from '$lib/state/ui'
import { cn } from '$lib/utils'
import { mcpStatusView } from './format'

// Opened without options: the view shows the conversation on screen.
export function McpView({ args: _args }: { args: InspectorState['args'] }) {
  useLanguage()
  const conv = useApp((s) => s.current)
  useConversation(conv)

  const sessionId = conv?.sessionId ?? null
  const running = conv?.running ?? false

  const [servers, setServers] = useState<McpServerInfo[] | null>(null)
  const [loadError, setLoadError] = useState<string | null>(null)

  /** Only the newest read may write the view (a slower earlier one is dropped). */
  const loadTokenRef = useRef(0)

  // Read on open, and again when a run starts or ends: servers connect at the
  // first run of the session.
  useEffect(() => {
    if (!sessionId) {
      loadTokenRef.current += 1
      setServers(null)
      setLoadError(null)
      return
    }
    const token = ++loadTokenRef.current
    void sessionMcp(sessionId).then(
      (next) => {
        if (token !== loadTokenRef.current) return
        setServers(next)
        setLoadError(null)
      },
      (e: unknown) => {
        if (token !== loadTokenRef.current) return
        setLoadError(errorMessage(e))
      },
    )
    return () => {
      loadTokenRef.current += 1
    }
  }, [sessionId, running])

  if (!conv || !sessionId) {
    return (
      <div className="p-6">
        <EmptyState title={t('common.noOpenConversation2')} />
      </div>
    )
  }

  if (loadError) {
    return (
      <p role="alert" className="px-5 py-4 text-ui text-destructive">
        {t('sessionInfo.couldNotReadTheMcpServers', { loadError })}
      </p>
    )
  }

  if (servers === null) {
    return (
      <p className="px-5 py-4 text-ui text-muted-foreground" aria-live="polite">
        {t('sessionInfo.loadingMcpServers')}
      </p>
    )
  }

  if (servers.length === 0) {
    return (
      <div className="p-6">
        <EmptyState title={t('sessionInfo.noMcpServerForThisProject')} />
      </div>
    )
  }

  return (
    <ScrollArea className="min-h-0 flex-1" viewportClass="max-h-[calc(85vh-3.5rem)]">
      <ul className="divide-y divide-border-subtle">
        {servers.map((server, i) => {
          const view = mcpStatusView(server.status)
          return (
            <li
              key={`${server.name}:${i}`}
              className="flex min-w-0 flex-col gap-1 px-5 py-3 transition-colors hover:bg-element-hover sm:flex-row sm:items-center sm:justify-between sm:gap-4"
            >
              <span className="min-w-0 font-mono text-compact font-medium break-all text-foreground">
                {server.name}
              </span>
              <span className="flex min-w-0 flex-wrap items-center gap-2 text-caption sm:justify-end">
                {view.detail && (
                  <>
                    <span className="min-w-0 break-words text-muted-foreground">{view.detail}</span>
                    <span className="h-2.5 w-px bg-border-strong" aria-hidden="true" />
                  </>
                )}
                <span
                  className={cn(
                    view.tone === 'error'
                      ? 'font-medium text-destructive'
                      : view.tone === 'success'
                        ? 'font-medium text-foreground'
                        : 'text-muted-foreground',
                  )}
                >
                  {view.label}
                </span>
              </span>
            </li>
          )
        })}
      </ul>
    </ScrollArea>
  )
}

export default McpView

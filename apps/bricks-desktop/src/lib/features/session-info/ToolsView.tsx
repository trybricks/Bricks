// Tools of the session (`/tools`): name, description, group and the
// decision of the session's permission policy.
import { useEffect, useRef, useState } from 'react'
import { SearchIcon } from 'lucide-react'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import { t, useLanguage } from '$lib/i18n/i18n'
import { Input } from '$lib/components/ui/input'
import { errorMessage, sessionTools, type SessionToolInfo } from '$lib/ipc/client'
import EmptyState from '$lib/layout/EmptyState'
import { useApp } from '$lib/state/app'
import { useConversation } from '$lib/state/conversation'
import type { InspectorState } from '$lib/state/ui'
import { cn } from '$lib/utils'
import { effectLabel, groupLabel } from '$lib/features/permissions/policy'
import { matchesTool } from './format'

// Opened without options: the view shows the conversation on screen.
export function ToolsView({ args: _args }: { args: InspectorState['args'] }) {
  useLanguage()
  const conv = useApp((s) => s.current)
  useConversation(conv)

  const sessionId = conv?.sessionId ?? null
  const running = conv?.running ?? false
  const permissionsRevision = conv?.permissions?.revision ?? null

  const [tools, setTools] = useState<SessionToolInfo[] | null>(null)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [filter, setFilter] = useState('')

  /** Only the newest read may write the view (a slower earlier one is dropped). */
  const loadTokenRef = useRef(0)

  // Read on open, and again when a run ends or the policy changes.
  useEffect(() => {
    if (!sessionId) {
      loadTokenRef.current += 1
      setTools(null)
      setLoadError(null)
      return
    }
    const token = ++loadTokenRef.current
    void sessionTools(sessionId).then(
      (next) => {
        if (token !== loadTokenRef.current) return
        setTools(next)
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
  }, [sessionId, running, permissionsRevision])

  const visible = tools ? tools.filter((tool) => matchesTool(tool, filter)) : []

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
        {t('sessionInfo.couldNotReadTheTools', { loadError })}
      </p>
    )
  }

  if (tools === null) {
    return (
      <p className="px-5 py-4 text-ui text-muted-foreground" aria-live="polite">
        {t('sessionInfo.loadingTools')}
      </p>
    )
  }

  if (tools.length === 0) {
    return (
      <div className="p-6">
        <EmptyState title={t('sessionInfo.noToolAvailable')} />
      </div>
    )
  }

  const countLabel =
    visible.length === tools.length
      ? t('sessionInfo.toolCount', { count: tools.length })
      : t('sessionInfo.ofTools', { visible: visible.length, count: tools.length })

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="relative flex items-center border-b border-border-subtle pr-4 transition-colors focus-within:bg-muted/20 focus-within:ring-1 focus-within:ring-inset focus-within:ring-ring/40">
        <SearchIcon
          className="pointer-events-none absolute top-1/2 left-4 size-3.5 -translate-y-1/2 text-muted-foreground"
          aria-hidden="true"
        />
        <Input
          type="search"
          value={filter}
          onChange={(e) => setFilter(e.currentTarget.value)}
          placeholder={t('sessionInfo.filterByNameOrDescription')}
          aria-label={t('sessionInfo.filterTools')}
          autoComplete="off"
          spellCheck={false}
          className="h-10 flex-1 rounded-none border-0 bg-transparent pl-10 pr-3 text-ui shadow-none focus-visible:ring-0 dark:bg-transparent"
        />
        <span className="shrink-0 text-caption tabular-nums text-muted-foreground" aria-live="polite">
          {countLabel}
        </span>
      </div>

      {visible.length === 0 ? (
        <p className="px-5 py-6 text-ui text-muted-foreground">
          {t('sessionInfo.noToolMatches', { filter: filter.trim() })}
        </p>
      ) : (
        <ScrollArea className="min-h-0 flex-1" viewportClass="max-h-[calc(85vh-6.25rem)]">
          <ul className="divide-y divide-border-subtle">
            {visible.map((tool, i) => (
              <li
                key={`${tool.name}:${i}`}
                className="flex min-w-0 items-start justify-between gap-4 px-5 py-2.5 transition-colors hover:bg-element-hover"
              >
                <div className="min-w-0 flex-1">
                  <div className="font-mono text-compact font-medium break-all text-foreground">
                    {tool.name}
                  </div>
                  {tool.description && (
                    <p className="mt-0.5 text-xs text-pretty text-muted-foreground">{tool.description}</p>
                  )}
                </div>
                <div className="flex shrink-0 items-center gap-2 pt-0.5 text-caption text-muted-foreground">
                  <span>{groupLabel(tool.group)}</span>
                  <span className="h-2.5 w-px bg-border-strong" aria-hidden="true" />
                  <span
                    title={tool.reason}
                    className={cn(
                      tool.decision === 'can'
                        ? 'font-medium text-foreground'
                        : tool.decision === 'cannot'
                          ? 'font-medium text-destructive'
                          : undefined,
                    )}
                  >
                    {effectLabel(tool.decision)}
                  </span>
                </div>
              </li>
            ))}
          </ul>
        </ScrollArea>
      )}
    </div>
  )
}

export default ToolsView

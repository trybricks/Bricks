// Resume picker (`/resume`, `/sessions`): the conversations of the current
// project, and a search across every project. Choosing one reopens it in its
// own project, through the desktop registry.
import { Fragment, useEffect, useId, useMemo, useRef, useState, type KeyboardEvent } from 'react'
import { t, useLanguage } from '$lib/i18n/i18n'
import { SearchIcon } from 'lucide-react'
import { Input } from '$lib/components/ui/input'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import { cn } from '$lib/utils'
import { errorMessage, type SessionItem, type SessionSearchHit } from '$lib/ipc/client'
import EmptyState from '$lib/layout/EmptyState'
import {
  displayTitle,
  highlightParts,
  relativeDate,
  shortPath,
  type TextPart,
} from '$lib/features/navigation/format'
import { useApp } from '$lib/state/app'
import { useUi, type InspectorState } from '$lib/state/ui'

const SEARCH_DELAY_MS = 250

// Opened without options: the picker always lists the current project.
export function SessionsView({ args: _args }: { args: InspectorState['args'] }) {
  useLanguage()
  const app = useApp()
  const ui = useUi()

  const [draft, setDraft] = useState('')
  /** The trimmed text the last search is about (empty: the project's list). */
  const [query, setQuery] = useState('')
  const [hits, setHits] = useState<SessionSearchHit[]>([])
  const [searching, setSearching] = useState(false)
  const [searchError, setSearchError] = useState<string | null>(null)
  /** Id of the conversation being reopened, while the desktop answers. */
  const [resumingId, setResumingId] = useState<string | null>(null)
  /** Refusal of the desktop to reopen a conversation (kept in the view). */
  const [refusal, setRefusal] = useState<string | null>(null)
  const [activeIndex, setActiveIndex] = useState(0)
  const listId = useId()
  const listRef = useRef<HTMLUListElement>(null)

  const currentId = app.current?.sessionId ?? null
  const projectSessions = app.sessions

  useEffect(() => {
    void app.refreshSessions()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  // Search waits for a short pause in typing; an older answer never replaces a newer one.
  useEffect(() => {
    const text = draft.trim()
    const timer = setTimeout(() => setQuery(text), SEARCH_DELAY_MS)
    return () => clearTimeout(timer)
  }, [draft])

  useEffect(() => {
    const text = query
    if (!text) {
      setHits([])
      setSearching(false)
      setSearchError(null)
      return
    }
    let stale = false
    setSearching(true)
    setSearchError(null)
    app.search(text, true).then(
      (found) => {
        if (stale) return
        setHits(found)
        setSearching(false)
      },
      (e: unknown) => {
        if (stale) return
        setHits([])
        setSearchError(errorMessage(e))
        setSearching(false)
      },
    )
    return () => {
      stale = true
    }
  }, [query, app])

  function projectName(projectId: string | null): string {
    if (!projectId) return t('sessionInfo.noProject')
    return app.projects.find((p) => p.id === projectId)?.name ?? t('common.unknownProject')
  }

  /** The title as text parts; a search hit marks the words it matched. */
  function titleParts(item: SessionItem, hit: SessionSearchHit | null): TextPart[] {
    const title = displayTitle(item.title)
    return hit ? highlightParts(title, query) : [{ text: title, match: false }]
  }

  /** Metadata segments left of the timestamp (no middots). */
  function metaParts(item: SessionItem, hit: SessionSearchHit | null): string[] {
    const parts: string[] = []
    if (hit) parts.push(projectName(item.project_id))
    parts.push(t('sessionInfo.messageCount', { count: item.message_count }))
    if (item.model) parts.push(item.model)
    parts.push(item.working_dir ? shortPath(item.working_dir) : t('common.unknownFolder'))
    return parts
  }

  async function resume(sessionId: string) {
    if (resumingId) return
    setResumingId(sessionId)
    setRefusal(null)
    const message = await app.resumeSession(sessionId)
    setResumingId(null)
    if (message) {
      setRefusal(message)
      return
    }
    ui.close()
  }

  /** Items of the list: the search hits, or the project's conversations. */
  const rows = useMemo(
    () =>
      query
        ? hits.map((hit) => ({ item: hit.session, hit }))
        : projectSessions.map((item) => ({ item, hit: null as SessionSearchHit | null })),
    [query, hits, projectSessions],
  )

  useEffect(() => {
    setActiveIndex(0)
  }, [query, rows.length])

  useEffect(() => {
    listRef.current
      ?.querySelector<HTMLElement>(`[data-index="${activeIndex}"]`)
      ?.scrollIntoView({ block: 'nearest' })
  }, [activeIndex])

  function onSearchKeyDown(e: KeyboardEvent<HTMLInputElement>) {
    if (rows.length === 0) return
    if (e.key === 'ArrowDown') {
      e.preventDefault()
      setActiveIndex((i) => (i + 1) % rows.length)
    } else if (e.key === 'ArrowUp') {
      e.preventDefault()
      setActiveIndex((i) => (i - 1 + rows.length) % rows.length)
    } else if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
      const target = rows[activeIndex]
      if (!target) return
      e.preventDefault()
      void resume(target.item.id)
    }
  }

  const activeItemId = rows[activeIndex] ? `${listId}-item-${activeIndex}` : undefined

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="relative border-b border-border-subtle">
        <SearchIcon
          className="pointer-events-none absolute top-1/2 left-4 size-3.5 -translate-y-1/2 text-muted-foreground"
          aria-hidden="true"
        />
        <Input
          type="search"
          value={draft}
          onChange={(e) => setDraft(e.currentTarget.value)}
          onKeyDown={onSearchKeyDown}
          placeholder={t('sessionInfo.titleOrMessageText')}
          aria-label={t('sessionInfo.searchAConversationAcrossAllProjects')}
          role="combobox"
          aria-expanded={rows.length > 0}
          aria-controls={rows.length > 0 ? listId : undefined}
          aria-activedescendant={activeItemId}
          autoFocus
          autoComplete="off"
          spellCheck={false}
          className="h-10 rounded-none border-0 bg-transparent pl-10 pr-4 text-ui shadow-none focus-visible:ring-0 dark:bg-transparent"
        />
      </div>

      <ScrollArea className="min-h-0 flex-1" viewportClass="max-h-[calc(85vh-6.25rem)]">
        <div className="flex flex-col gap-2 p-1.5">
          {refusal && (
            <p role="alert" className="px-2.5 pt-1 text-ui text-destructive">
              {refusal}
            </p>
          )}

          {query && searchError ? (
            <p role="alert" className="px-2.5 pt-1 text-ui text-destructive">
              {t('common.searchFailed', { failure: searchError })}
            </p>
          ) : query && searching && hits.length === 0 ? (
            <p className="px-2.5 py-2 text-ui text-muted-foreground" aria-live="polite">
              {t('common.searching')}
            </p>
          ) : null}

          {rows.length > 0 ? (
            <ul id={listId} ref={listRef} role="listbox" className="flex flex-col gap-0.5">
              {rows.map((row, index) => {
                const item = row.item
                const isCurrent = item.id === currentId
                const isHighlighted = index === activeIndex
                const parts = metaParts(item, row.hit)
                return (
                  <li key={item.id} role="none">
                    <button
                      id={`${listId}-item-${index}`}
                      data-index={index}
                      type="button"
                      role="option"
                      aria-selected={isHighlighted}
                      className={cn(
                        'flex w-full min-w-0 flex-col gap-1 rounded-lg px-2.5 py-2 text-left transition-colors outline-none hover:bg-element-hover focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-60',
                        isHighlighted && isCurrent
                          ? 'bg-element-active'
                          : isHighlighted
                            ? 'bg-element-hover'
                            : isCurrent
                              ? 'bg-element-selected'
                              : undefined,
                      )}
                      aria-current={isCurrent ? 'true' : undefined}
                      disabled={resumingId !== null}
                      onMouseEnter={() => setActiveIndex(index)}
                      onClick={() => void resume(item.id)}
                    >
                      <span className="flex min-w-0 items-center gap-2">
                        <span className="min-w-0 flex-1 truncate text-ui font-medium text-foreground">
                          {titleParts(item, row.hit).map((part, i) =>
                            part.match ? (
                              <mark key={i} className="rounded-xs bg-element-active px-0.5 text-foreground">
                                {part.text}
                              </mark>
                            ) : (
                              part.text
                            ),
                          )}
                        </span>
                        {isCurrent ? (
                          <span className="shrink-0 text-caption font-medium text-foreground">
                            {t('sessionInfo.current')}
                          </span>
                        ) : item.open ? (
                          <span className="shrink-0 text-caption text-muted-foreground">
                            {t('sessionInfo.open')}
                          </span>
                        ) : null}
                        {item.running && (
                          <span className="shrink-0 text-caption text-muted-foreground">
                            {t('common.running')}
                          </span>
                        )}
                      </span>
                      {row.hit?.snippet && (
                        <span className="line-clamp-2 text-xs text-muted-foreground">
                          {highlightParts(row.hit.snippet, query).map((part, i) =>
                            part.match ? (
                              <mark key={i} className="rounded-xs bg-element-active px-0.5 text-foreground">
                                {part.text}
                              </mark>
                            ) : (
                              part.text
                            ),
                          )}
                        </span>
                      )}
                      <span className="flex min-w-0 items-center justify-between gap-3 text-caption text-muted-foreground">
                        <span className="flex min-w-0 items-center gap-2">
                          {parts.map((part, idx) => (
                            <Fragment key={`${item.id}-meta-${idx}`}>
                              {idx > 0 && <span className="h-2.5 w-px shrink-0 bg-border-strong" aria-hidden="true" />}
                              <span className="truncate">{part}</span>
                            </Fragment>
                          ))}
                        </span>
                        <span className="shrink-0 tabular-nums">{relativeDate(item.updated_at)}</span>
                      </span>
                    </button>
                  </li>
                )
              })}
            </ul>
          ) : query ? (
            !searching && !searchError ? (
              <div className="py-6">
                <EmptyState title={t('sessionInfo.noConversationFound')} />
              </div>
            ) : null
          ) : !app.currentProject ? (
            <div className="py-6">
              <EmptyState title={t('sessionInfo.noProjectSelected')} />
            </div>
          ) : (
            <div className="py-6">
              <EmptyState title={t('sessionInfo.noConversationInThisProject')} />
            </div>
          )}
        </div>
      </ScrollArea>
    </div>
  )
}

export default SessionsView

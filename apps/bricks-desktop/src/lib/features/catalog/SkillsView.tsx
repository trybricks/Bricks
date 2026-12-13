import { useEffect, useRef, useState, type SyntheticEvent } from 'react'
import { revealItemInDir } from '@tauri-apps/api/opener'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import { t, useLanguage } from '$lib/i18n/i18n'
import { SearchIcon } from 'lucide-react'
import { RefreshCWIcon, useIconHover, type RefreshCWIconHandle } from '$lib/components/icons'
import FileManagerButton from '$lib/features/file-icons/FileManagerButton'
import { Button } from '$lib/components/ui/button'
import { Input } from '$lib/components/ui/input'
import { app, useApp } from '$lib/state/app'
import { useConversation } from '$lib/state/conversation'
import type { InspectorState } from '$lib/state/ui'
import Pager from './Pager'
import { ENGINE_PAGE_SIZE, pageCount, scopeLabel, skillStateView } from './labels'
import { skillsSlot, useEngineRequest, type SkillsAnswer } from './request'

// Opened without options: the view always lists the session's skills.
export function SkillsView({ args: _args }: { args: InspectorState['args'] }) {
  useLanguage()
  const conv = useApp((s) => s.current)
  useConversation(conv)

  const request = useEngineRequest()
  const [trusting, setTrusting] = useState(false)
  const [trustRefusal, setTrustRefusal] = useState<string | null>(null)
  const reloadHover = useIconHover<RefreshCWIconHandle>()

  /** Text of the search box, and the query of the last search sent. */
  const [draft, setDraft] = useState('')
  const [query, setQuery] = useState('')

  /** Keep the previous listing visible while a search/page refresh is in flight to avoid flicker. */
  const answer = request.answered<SkillsAnswer>()
  const lastListingRef = useRef<{ sessionId: string; listing: SkillsAnswer['listing'] } | null>(null)
  if (conv && answer) {
    lastListingRef.current = { sessionId: conv.sessionId, listing: answer.listing }
  }
  const listing =
    answer?.listing ??
    (conv && lastListingRef.current?.sessionId === conv.sessionId ? lastListingRef.current.listing : null)

  /** Project skills are trusted by default; only show a prompt if pending or explicitly denied. */
  const decision = conv?.skillsTrust ? 'pending' : (conv?.skillsListing?.listing.project_decision ?? null)
  const showTrustPrompt = decision === 'pending' || decision === 'denied'
  const trustRequest = conv?.skillsTrust ?? null

  function list(page: number, text: string) {
    void request.send({ type: 'list_skills', query: text, page }, skillsSlot)
  }

  function onSearch(event: SyntheticEvent) {
    event.preventDefault()
    const next = draft.trim()
    setQuery(next)
    list(0, next)
  }

  function reload() {
    setDraft('')
    setQuery('')
    void request.send({ type: 'reload_skills' }, skillsSlot)
  }

  async function decide(allow: boolean) {
    if (!conv || trusting) return
    setTrusting(true)
    setTrustRefusal(null)
    const refusal = await app.command(conv.sessionId, { type: 'trust_project_skills', allow })
    setTrusting(false)
    if (refusal) {
      setTrustRefusal(refusal)
      return
    }
    const next = draft.trim()
    setQuery(next)
    list(0, next)
  }

  const sessionId = conv?.sessionId ?? null
  useEffect(() => {
    if (!sessionId) return
    list(0, '')
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sessionId])

  useEffect(() => {
    const next = draft.trim()
    if (request.pending || next === query) return
    const timer = setTimeout(() => {
      setQuery(next)
      list(0, next)
    }, 200)
    return () => clearTimeout(timer)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [draft, query, request.pending])

  return (
    <div className="flex min-h-0 flex-1 flex-col text-ui">
      {!conv ? (
        <p className="px-5 py-4 text-muted-foreground">{t('common.noOpenConversation')}</p>
      ) : (
        <>
          {showTrustPrompt && (
            <section
              aria-label={t('common.projectSkills')}
              className="flex flex-col gap-2 border-b border-border-subtle bg-surface px-5 py-3"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <p className="text-xs text-pretty text-muted-foreground">
                  {decision === 'pending'
                    ? t('catalog.waitingForYourDecisionForThis')
                    : t('catalog.refusedForThisSession')}
                </p>
                <Button size="compact" disabled={trusting} onClick={() => void decide(true)}>
                  {t('catalog.allowProjectSkillsForThisSession')}
                </Button>
              </div>
              {trustRequest && (
                <ul className="flex flex-col gap-0.5 text-caption text-muted-foreground">
                  {trustRequest.sources.map((source, i) => (
                    <li key={i} title={source.path} className="flex flex-wrap items-center gap-2">
                      <span className="font-mono">{scopeLabel(source.source)}</span>
                      <span className="h-2.5 w-px bg-border-strong" aria-hidden="true" />
                      <span>{t('common.skillCount', { count: source.skills })}</span>
                    </li>
                  ))}
                </ul>
              )}
              {trustRefusal && (
                <p role="alert" className="text-xs text-pretty text-destructive">
                  {t('catalog.commandRefused', { refusal: trustRefusal })}
                </p>
              )}
            </section>
          )}

          <form role="search" className="relative flex shrink-0 items-center gap-2 border-b border-border-subtle pr-2 transition-colors has-[input:focus-visible]:bg-muted/20 has-[input:focus-visible]:ring-1 has-[input:focus-visible]:ring-inset has-[input:focus-visible]:ring-ring/40" onSubmit={onSearch}>
            <SearchIcon
              className="pointer-events-none absolute top-1/2 left-4 size-3.5 -translate-y-1/2 text-muted-foreground"
              aria-hidden="true"
            />
            <Input
              type="search"
              value={draft}
              onChange={(e) => setDraft(e.currentTarget.value)}
              placeholder={t('common.searchForASkill')}
              aria-label={t('common.searchForASkill')}
              autoComplete="off"
              spellCheck={false}
              className="h-10 flex-1 rounded-none border-0 bg-transparent pl-10 pr-2 text-ui shadow-none focus-visible:ring-0 dark:bg-transparent"
            />
            <span role="status" aria-live="polite" className="shrink-0 text-caption tabular-nums text-muted-foreground">
              {request.pending
                ? t('common.loading')
                : listing
                  ? t('common.skillCount', { count: listing.total })
                  : null}
            </span>
            <Button
              type="button"
              variant="ghost"
              size="icon-compact"
              disabled={request.pending}
              aria-label={t('common.reload')}
              title={t('common.reload')}
              onMouseEnter={reloadHover.onMouseEnter}
              onMouseLeave={reloadHover.onMouseLeave}
              onClick={reload}
            >
              <RefreshCWIcon ref={reloadHover.ref} aria-hidden="true" />
            </Button>
          </form>

          {request.refusal && (
            <p role="alert" className="border-b border-border-subtle px-5 py-2 text-xs text-pretty text-destructive">
              {t('catalog.commandRefused', { refusal: request.refusal })}
            </p>
          )}

          {listing && listing.diagnostics && listing.diagnostics.length > 0 && (
            <section
              aria-label={t('catalog.skillDiagnostics')}
              className="flex flex-col gap-1 border-b border-border-subtle bg-surface px-5 py-2.5 text-xs text-pretty"
            >
              <h3 className="font-medium text-foreground">{t('catalog.diagnostics')}</h3>
              <ul className="flex list-disc flex-col gap-0.5 pl-4 text-muted-foreground">
                {listing.diagnostics.map((diagnostic, i) => (
                  <li key={i} className="break-all">
                    {diagnostic}
                  </li>
                ))}
              </ul>
            </section>
          )}

          {listing && (
            <>
              {listing.entries.length === 0 ? (
                <p className="px-5 py-6 text-ui text-muted-foreground">
                  {query ? t('common.noSkillMatches', { query }) : t('catalog.noSkillsAvailable')}
                </p>
              ) : (
                <>
                  {/* A named, focusable scroll container: keyboard users must be able to scroll
                    it (WCAG 2.1.1). */}
                  <ScrollArea
                    className="min-h-0 flex-1"
                    viewportClass="max-h-[calc(85vh-9rem)] outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring"
                    viewportProps={{ role: 'region', 'aria-label': t('common.skills'), tabIndex: 0 }}
                  >
                    <ul className="divide-y divide-border-subtle">
                      {listing.entries.map((entry, i) => {
                        const view = entry.state !== 'available' ? skillStateView(entry.state) : null
                        const revealPath =
                          entry.path && !entry.path.startsWith('builtin:') ? entry.path : null
                        const showDetails =
                          entry.state !== 'available' &&
                          entry.state !== 'active' &&
                          entry.details &&
                          entry.details.length > 0
                        const toneClass =
                          entry.state === 'active'
                            ? 'font-medium text-foreground'
                            : entry.state === 'invalid' ||
                                entry.state === 'incompatible' ||
                                entry.state === 'refused'
                              ? 'font-medium text-destructive'
                              : 'text-muted-foreground'
                        return (
                          <li
                            key={`${entry.source}:${entry.name}:${entry.path ?? i}`}
                            className="flex min-w-0 items-start justify-between gap-3 px-5 py-3 transition-colors hover:bg-element-hover"
                          >
                            <div className="flex min-w-0 flex-1 flex-col gap-1">
                              <div className="flex min-w-0 items-baseline justify-between gap-3">
                                <span className="min-w-0 truncate font-mono text-compact font-medium text-foreground">
                                  {entry.name}
                                </span>
                                <span className="flex shrink-0 items-center gap-2 text-caption text-muted-foreground">
                                  <span>{scopeLabel(entry.source)}</span>
                                  {view && (
                                    <>
                                      <span className="h-2.5 w-px bg-border-strong" aria-hidden="true" />
                                      <span className={toneClass}>{view.label}</span>
                                    </>
                                  )}
                                </span>
                              </div>
                              {entry.description && (
                                <p className="text-xs text-pretty text-muted-foreground">{entry.description}</p>
                              )}
                              {showDetails && (
                                <ul className="flex list-disc flex-col gap-0.5 pl-4 text-xs text-pretty text-muted-foreground">
                                  {entry.details!.map((detail, j) => (
                                    <li key={j} className="break-all">
                                      {detail}
                                    </li>
                                  ))}
                                </ul>
                              )}
                            </div>
                            {revealPath && (
                              <FileManagerButton
                                className="shrink-0"
                                targetName={entry.name}
                                onClick={() => void revealItemInDir(revealPath).catch(() => {})}
                              />
                            )}
                          </li>
                        )
                      })}
                    </ul>
                  </ScrollArea>

                  {pageCount(listing.total, ENGINE_PAGE_SIZE) > 1 && (
                    <div className="border-t border-border-subtle px-5 py-2.5">
                      <Pager
                        page={listing.page}
                        pages={pageCount(listing.total, ENGINE_PAGE_SIZE)}
                        disabled={request.pending}
                        onchange={(page) => list(page, query)}
                      />
                    </div>
                  )}
                </>
              )}
            </>
          )}
        </>
      )}
    </div>
  )
}

export default SkillsView

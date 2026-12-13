import { useEffect, useRef, useState, type SyntheticEvent } from 'react'
import { revealItemInDir } from '@tauri-apps/api/opener'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import { t, useLanguage } from '$lib/i18n/i18n'
import { SearchIcon } from 'lucide-react'
import { RefreshCWIcon, useIconHover, type RefreshCWIconHandle } from '$lib/components/icons'
import FileManagerButton from '$lib/features/file-icons/FileManagerButton'
import { Button } from '$lib/components/ui/button'
import { Input } from '$lib/components/ui/input'
import { useApp } from '$lib/state/app'
import type { InspectorState } from '$lib/state/ui'
import Pager from './Pager'
import { ENGINE_PAGE_SIZE, pageCount, scopeLabel } from './labels'
import { profilesSlot, useEngineRequest, type ProfilesAnswer } from './request'

// Opened without options: the view always lists the engine's profiles.
export function AgentProfilesView({
  args: _args,
  embedded = false,
}: {
  args: InspectorState['args']
  embedded?: boolean
}) {
  useLanguage()
  const conv = useApp((s) => s.current)
  const request = useEngineRequest()
  const reloadHover = useIconHover<RefreshCWIconHandle>()

  /** Text of the search box, and the query of the last search sent. */
  const [draft, setDraft] = useState('')
  const [query, setQuery] = useState('')

  /** Keep the previous page visible while a search/page refresh is in flight to avoid flicker. */
  const answer = request.answered<ProfilesAnswer>()
  const lastProfilesRef = useRef<{ sessionId: string; profiles: ProfilesAnswer } | null>(null)
  if (conv && answer) {
    lastProfilesRef.current = { sessionId: conv.sessionId, profiles: answer }
  }
  const profiles =
    answer ??
    (conv && lastProfilesRef.current?.sessionId === conv.sessionId ? lastProfilesRef.current.profiles : null)

  function list(page: number, text: string) {
    void request.send({ type: 'list_agent_profiles', query: text, page }, profilesSlot)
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
    void request.send({ type: 'reload_agent_profiles' }, profilesSlot)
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

  const listItems = profiles ? (
    <ul className="divide-y divide-border-subtle">
      {profiles.profiles.map((profile, i) => {
        const canReveal = Boolean(profile.source) && !profile.source.startsWith('builtin:')
        return (
          <li
            key={`${profile.scope}:${profile.name}:${profile.source ?? i}`}
            className="flex min-w-0 items-start justify-between gap-3 px-5 py-3 transition-colors hover:bg-element-hover"
          >
            <div className="flex min-w-0 flex-1 flex-col gap-1">
              <div className="flex min-w-0 items-baseline justify-between gap-3">
                <span className="min-w-0 truncate font-mono text-compact font-medium text-foreground">
                  {profile.name}
                </span>
                <span className="flex shrink-0 items-center gap-2 text-caption text-muted-foreground">
                  <span>{scopeLabel(profile.scope)}</span>
                  {!profile.valid && (
                    <>
                      <span className="h-2.5 w-px bg-border-strong" aria-hidden="true" />
                      <span className="font-medium text-destructive">{t('common.invalid')}</span>
                    </>
                  )}
                </span>
              </div>
              {profile.description && (
                <p className="text-xs text-pretty text-muted-foreground">{profile.description}</p>
              )}
              {profile.error && <p className="text-xs text-pretty text-destructive">{profile.error}</p>}
              {profile.shadows && profile.shadows.length > 0 && (
                <p className="text-caption text-muted-foreground">
                  {t('catalog.hiddenBy')}{' '}
                  <span className="font-mono break-all">{profile.shadows.join(', ')}</span>
                </p>
              )}
            </div>
            {canReveal && (
              <FileManagerButton
                className="shrink-0"
                targetName={profile.name}
                onClick={() => void revealItemInDir(profile.source).catch(() => {})}
              />
            )}
          </li>
        )
      })}
    </ul>
  ) : null

  return (
    <div className="flex min-h-0 flex-1 flex-col text-ui">
      {!conv ? (
        <p className="px-5 py-4 text-muted-foreground">{t('common.noOpenConversation')}</p>
      ) : (
        <>
          <form
            role="search"
            className="relative flex shrink-0 items-center gap-2 border-b border-border-subtle pr-2 transition-colors has-[input:focus-visible]:bg-muted/20 has-[input:focus-visible]:ring-1 has-[input:focus-visible]:ring-inset has-[input:focus-visible]:ring-ring/40"
            onSubmit={onSearch}
          >
            <SearchIcon
              className="pointer-events-none absolute top-1/2 left-4 size-3.5 -translate-y-1/2 text-muted-foreground"
              aria-hidden="true"
            />
            <Input
              type="search"
              value={draft}
              onChange={(e) => setDraft(e.currentTarget.value)}
              placeholder={t('catalog.searchForAProfile')}
              aria-label={t('catalog.searchForAProfile')}
              autoComplete="off"
              spellCheck={false}
              className="h-10 flex-1 rounded-none border-0 bg-transparent pl-10 pr-2 text-ui shadow-none focus-visible:ring-0 dark:bg-transparent"
            />
            <span role="status" aria-live="polite" className="shrink-0 text-caption tabular-nums text-muted-foreground">
              {request.pending
                ? t('common.loading')
                : profiles
                  ? t('catalog.profileCount', { count: profiles.total })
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

          {profiles && profiles.diagnostics && profiles.diagnostics.length > 0 && (
            <section
              aria-label={t('catalog.profileDiagnostics')}
              className="flex flex-col gap-1 border-b border-border-subtle bg-surface px-5 py-2.5 text-xs text-pretty"
            >
              <h3 className="font-medium text-foreground">{t('catalog.diagnostics')}</h3>
              <ul className="flex list-disc flex-col gap-0.5 pl-4 text-muted-foreground">
                {profiles.diagnostics.map((diagnostic, i) => (
                  <li key={i}>
                    <span className="font-mono break-all">{diagnostic.source}</span> : {diagnostic.message}
                  </li>
                ))}
              </ul>
            </section>
          )}

          {profiles && (
            profiles.profiles.length === 0 ? (
              <p className="px-5 py-6 text-ui text-muted-foreground">
                {query ? t('catalog.noProfileMatches', { query }) : t('catalog.noAgentProfileDefined')}
              </p>
            ) : (
              <>
                {embedded ? (
                  listItems
                ) : (
                  /* A named, focusable scroll container: keyboard users must be able to scroll
                    it (WCAG 2.1.1). */
                  <ScrollArea
                    className="min-h-0 flex-1"
                    viewportClass="max-h-[calc(85vh-9rem)] outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring"
                    viewportProps={{ role: 'region', 'aria-label': t('common.agentProfiles'), tabIndex: 0 }}
                  >
                    {listItems}
                  </ScrollArea>
                )}

                {pageCount(profiles.total, ENGINE_PAGE_SIZE) > 1 && (
                  <div className="border-t border-border-subtle px-5 py-2.5">
                    <Pager
                      page={profiles.page}
                      pages={pageCount(profiles.total, ENGINE_PAGE_SIZE)}
                      disabled={request.pending}
                      onchange={(page) => list(page, query)}
                    />
                  </div>
                )}
              </>
            )
          )}
        </>
      )}
    </div>
  )
}

export default AgentProfilesView

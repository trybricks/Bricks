// « Skills » of the settings: the built-in skill and the skills installed in Bricks' store, with
// the three actions on the store — write a new one, import a folder, remove an installed one.
// Every change goes through the engine's store (validated, published at once, nothing restarted);
// open conversations see it at their next request.
import { useCallback, useEffect, useId, useRef, useState, type FormEvent } from 'react'
import { open as openDialog } from '@tauri-apps/api/dialog'
import { revealItemInDir } from '@tauri-apps/api/opener'
import {
  ChevronLeftIcon,
  ChevronRightIcon,
  FolderInputIcon,
  PlusIcon,
  SearchIcon,
  Trash2Icon,
  TriangleAlertIcon,
} from 'lucide-react'
import { RefreshCWIcon, useIconHover, type RefreshCWIconHandle } from '$lib/components/icons'
import FileManagerButton from '$lib/features/file-icons/FileManagerButton'
import { Alert, AlertDescription } from '$lib/components/ui/alert'
import { Button } from '$lib/components/ui/button'
import { ButtonGroup } from '$lib/components/ui/button-group'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '$lib/components/ui/dialog'
import { Field, FieldError, FieldLabel } from '$lib/components/ui/field'
import { Input } from '$lib/components/ui/input'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import { Textarea } from '$lib/components/ui/textarea'
import { t, useLanguage } from '$lib/i18n/i18n'
import {
  errorMessage,
  skillsCatalog,
  skillsCreate,
  skillsImport,
  skillsRemove,
  type SkillChange,
  type SkillsCatalog,
} from '$lib/ipc/client'
import {
  clampPage,
  isInstalledSkill,
  pageCount,
  skillCountLabel,
  skillSourceLabel,
  skillStateLabel,
} from './skills'

export function SkillsSettings() {
  useLanguage()
  const uid = useId()

  const [query, setQuery] = useState('')
  /** The search the listing uses: trimmed, and applied a moment after typing. */
  const [applied, setApplied] = useState('')
  const [page, setPage] = useState(0)
  const [catalog, setCatalog] = useState<SkillsCatalog | null>(null)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)

  /** Only the latest request may write: an older answer that arrives late is dropped. */
  const latestRef = useRef(0)
  const searchTimerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)

  /** One change at a time: the buttons wait for the answer. */
  const [busy, setBusy] = useState(false)
  /** The last refusal of an import or a removal (the form shows its own under its fields). */
  const [problem, setProblem] = useState<string | null>(null)
  /** What the last change did, read by screen readers and shown next to the count. */
  const [done, setDone] = useState<string | null>(null)

  const [adding, setAdding] = useState(false)
  const [name, setName] = useState('')
  const [description, setDescription] = useState('')
  const [instructions, setInstructions] = useState('')
  /** The refused field and why; the entered text stays. */
  const [formError, setFormError] = useState<{ field: string; message: string } | null>(null)

  const [confirming, setConfirming] = useState<string | null>(null)
  const reloadHover = useIconHover<RefreshCWIconHandle>()
  const retryHover = useIconHover<RefreshCWIconHandle>()

  const fetchCatalog = useCallback(
    async (request: { query: string; page: number }, reloadFlag: boolean) => {
      const token = ++latestRef.current
      setLoading(true)
      try {
        const next = await skillsCatalog(null, request.query, request.page, reloadFlag)
        if (token !== latestRef.current) return
        if (next.listing.entries.length === 0 && request.page > 0) {
          // The listing shrank under this page (after a removal, say): show its last page instead.
          setPage(clampPage(request.page, next.listing.total))
          return
        }
        setCatalog(next)
        setError(null)
      } catch (e) {
        if (token !== latestRef.current) return
        // No stale listing under an error: the page says what failed and nothing else.
        setCatalog(null)
        setError(errorMessage(e))
      } finally {
        if (token === latestRef.current) setLoading(false)
      }
    },
    [],
  )

  // Lists again when the applied search or the page changes.
  useEffect(() => {
    void fetchCatalog({ query: applied, page }, false)
  }, [applied, page, fetchCatalog])

  useEffect(() => {
    return () => clearTimeout(searchTimerRef.current)
  }, [])

  function onSearchInput(text: string) {
    setQuery(text)
    clearTimeout(searchTimerRef.current)
    searchTimerRef.current = setTimeout(() => {
      setApplied(text.trim())
      setPage(0)
    }, 250)
  }

  function reload() {
    void fetchCatalog({ query: applied, page }, true)
  }

  async function change(
    run: () => Promise<SkillChange>,
    success: (name: string) => string,
  ): Promise<SkillChange | null> {
    setBusy(true)
    setProblem(null)
    setDone(null)
    try {
      const result = await run()
      if (result.name) {
        setDone(success(result.name))
        await fetchCatalog({ query: applied, page }, false)
      }
      return result
    } catch (e) {
      setProblem(errorMessage(e))
      return null
    } finally {
      setBusy(false)
    }
  }

  function startAdding() {
    setAdding(true)
    setConfirming(null)
    setProblem(null)
  }

  function cancelAdding() {
    setAdding(false)
    setFormError(null)
  }

  async function submitNew(event: FormEvent) {
    event.preventDefault()
    setFormError(null)
    const result = await change(
      () => skillsCreate(name.trim(), description, instructions),
      (n) => t('settings.added', { n }),
    )
    if (!result) return
    if (result.problem) {
      setFormError({ field: result.problem.field, message: result.problem.message })
      return
    }
    setAdding(false)
    setName('')
    setDescription('')
    setInstructions('')
  }

  async function importFolder() {
    const picked = await openDialog({
      directory: true,
      multiple: false,
      title: t('settings.skillFolderToImport'),
    })
    if (!picked || Array.isArray(picked)) return
    const result = await change(
      () => skillsImport(picked),
      (n) => t('settings.imported', { n }),
    )
    if (result?.problem) setProblem(result.problem.message)
  }

  async function remove(skill: string) {
    setConfirming(null)
    const result = await change(
      () => skillsRemove(skill),
      (n) => t('settings.deleted', { n }),
    )
    if (result?.problem) setProblem(result.problem.message)
  }

  function fieldError(field: string): string | null {
    return formError?.field === field ? formError.message : null
  }

  function renderFieldMessage(field: string) {
    const message = fieldError(field)
    if (!message) return null
    return (
      <FieldError id={`${uid}-${field}-error`} className="text-pretty">
        {message}
      </FieldError>
    )
  }

  /** Errors about the document as a whole are shown under the form, not under one field. */
  const otherFormError =
    formError && !['name', 'description', 'instructions'].includes(formError.field)
      ? formError.message
      : null

  const listing = catalog?.listing ?? null
  const total = listing?.total ?? 0
  const pages = pageCount(total)
  const entries = listing?.entries ?? []
  const diagnostics = listing?.diagnostics ?? []

  return (
    <div className="flex flex-col gap-6">
      <div className="flex flex-wrap items-center justify-between gap-3 px-1">
        <div className="flex items-center gap-2 text-ui text-muted-foreground tabular-nums" aria-live="polite">
          <span>
            {catalog ? skillCountLabel(total) : t('settings.readingSkills')}
            {applied ? t('settings.for', { applied }) : ''}
          </span>
          {done && (
            <>
              <span className="h-2.5 w-px bg-border-strong" aria-hidden="true" />
              <span className="text-foreground">{done}</span>
            </>
          )}
        </div>
        <ButtonGroup aria-label={t('common.skills')} className="shrink-0">
          <Button variant="outline" size="compact" onClick={startAdding} disabled={busy || adding}>
            <PlusIcon aria-hidden="true" data-icon="inline-start" />
            {t('common.add')}
          </Button>
          <Button variant="outline" size="compact" onClick={() => void importFolder()} disabled={busy}>
            <FolderInputIcon aria-hidden="true" data-icon="inline-start" />
            {t('settings.import')}
          </Button>
          <Button
            variant="outline"
            size="compact"
            onMouseEnter={reloadHover.onMouseEnter}
            onMouseLeave={reloadHover.onMouseLeave}
            onClick={reload}
            disabled={loading}
          >
            <RefreshCWIcon
              ref={reloadHover.ref}
              className={loading ? 'animate-spin' : undefined}
              data-icon="inline-start"
              aria-hidden="true"
            />
            {t('common.reload')}
          </Button>
        </ButtonGroup>
      </div>

      {adding && (
        <Dialog
          open
          onOpenChange={(open) => {
            if (!open && !busy) cancelAdding()
          }}
        >
          <DialogContent
            showCloseButton={!busy}
            className="flex max-h-[85vh] flex-col gap-0 overflow-hidden p-0 sm:max-w-lg"
          >
            <DialogHeader className="shrink-0 border-b border-border-subtle/70 px-5 py-3.5 pr-12">
              <DialogTitle>{t('settings.newSkill')}</DialogTitle>
              <DialogDescription className="sr-only">{t('settings.newSkill')}</DialogDescription>
            </DialogHeader>
            <form
              className="flex min-h-0 flex-1 flex-col"
              aria-label={t('settings.newSkill')}
              onSubmit={(e) => void submitNew(e)}
            >
              <ScrollArea className="min-h-0 flex-1" viewportClass="max-h-[calc(85vh-7.5rem)]">
                <div className="flex flex-col gap-4 px-5 py-4">
                <Field data-invalid={fieldError('name') ? 'true' : undefined}>
                  <FieldLabel htmlFor={`${uid}-name`} className="text-caption text-muted-foreground">
                    {t('settings.name')}
                  </FieldLabel>
                  <Input
                    id={`${uid}-name`}
                    value={name}
                    onChange={(e) => setName(e.target.value)}
                    className="h-8 border-border-subtle bg-surface font-mono text-compact"
                    placeholder="release-notes"
                    autoComplete="off"
                    spellCheck={false}
                    required
                    aria-invalid={fieldError('name') ? true : undefined}
                    aria-describedby={fieldError('name') ? `${uid}-name-error` : undefined}
                  />
                  {renderFieldMessage('name')}
                </Field>
                <Field data-invalid={fieldError('description') ? 'true' : undefined}>
                  <FieldLabel htmlFor={`${uid}-description`} className="text-caption text-muted-foreground">
                    {t('settings.description')}
                  </FieldLabel>
                  <Input
                    id={`${uid}-description`}
                    value={description}
                    onChange={(e) => setDescription(e.target.value)}
                    className="h-8 border-border-subtle bg-surface text-ui"
                    placeholder={t('settings.whatTheSkillDoesAndWhen')}
                    autoComplete="off"
                    required
                    aria-invalid={fieldError('description') ? true : undefined}
                    aria-describedby={fieldError('description') ? `${uid}-description-error` : undefined}
                  />
                  {renderFieldMessage('description')}
                </Field>
                <Field data-invalid={fieldError('instructions') ? 'true' : undefined}>
                  <FieldLabel htmlFor={`${uid}-instructions`} className="text-caption text-muted-foreground">
                    {t('settings.instructions')}
                  </FieldLabel>
                  <Textarea
                    id={`${uid}-instructions`}
                    value={instructions}
                    onChange={(e) => setInstructions(e.target.value)}
                    rows={8}
                    className="border-border-subtle bg-surface font-mono text-code"
                    placeholder={t('settings.instructionsPlaceholder')}
                    spellCheck={false}
                    required
                    aria-invalid={fieldError('instructions') ? true : undefined}
                    aria-describedby={fieldError('instructions') ? `${uid}-instructions-error` : undefined}
                  />
                  {renderFieldMessage('instructions')}
                </Field>
                {otherFormError && (
                  <p role="alert" className="flex items-start gap-2 text-xs text-pretty text-destructive">
                    <TriangleAlertIcon className="mt-0.5 size-3.5 shrink-0" aria-hidden="true" />
                    {otherFormError}
                  </p>
                )}
                </div>
              </ScrollArea>
              <DialogFooter className="shrink-0 border-t border-border-subtle/70 px-5 py-3">
                <Button type="button" variant="outline" size="compact" onClick={cancelAdding} disabled={busy}>
                  {t('common.cancel')}
                </Button>
                <Button type="submit" size="compact" disabled={busy}>
                  {t('common.add')}
                </Button>
              </DialogFooter>
            </form>
          </DialogContent>
        </Dialog>
      )}

      {problem && (
        <Alert variant="destructive" className="rounded-2xl">
          <TriangleAlertIcon aria-hidden="true" />
          <AlertDescription className="flex w-full items-center justify-between gap-3">
            <span>{problem}</span>
            <Button variant="ghost" size="compact" onClick={() => setProblem(null)}>
              {t('common.close')}
            </Button>
          </AlertDescription>
        </Alert>
      )}

      {error ? (
        <Alert variant="destructive" className="rounded-2xl">
          <TriangleAlertIcon aria-hidden="true" />
          <AlertDescription className="flex flex-col items-start gap-3">
            <p>{t('settings.couldNotReadTheSkills', { error })}</p>
            <Button
              variant="outline"
              size="compact"
              onMouseEnter={retryHover.onMouseEnter}
              onMouseLeave={retryHover.onMouseLeave}
              onClick={reload}
              disabled={loading}
            >
              <RefreshCWIcon ref={retryHover.ref} data-icon="inline-start" aria-hidden="true" />
              {t('common.retry')}
            </Button>
          </AlertDescription>
        </Alert>
      ) : !catalog ? null : (
        <>
          <div className="overflow-hidden rounded-2xl border border-border bg-card/75 text-foreground shadow-xs">
            <div className="relative flex items-center border-b border-border-subtle/70 pr-3 transition-colors has-[input:focus-visible]:bg-muted/20 has-[input:focus-visible]:ring-1 has-[input:focus-visible]:ring-inset has-[input:focus-visible]:ring-ring/40">
              <SearchIcon
                className="pointer-events-none absolute top-1/2 left-4 size-3.5 -translate-y-1/2 text-muted-foreground"
                aria-hidden="true"
              />
              <Input
                id={`${uid}-search`}
                type="search"
                value={query}
                onChange={(event) => onSearchInput(event.currentTarget.value)}
                placeholder={t('common.searchForASkill')}
                aria-label={t('common.searchForASkill')}
                autoComplete="off"
                spellCheck={false}
                className="h-10 flex-1 rounded-none border-0 bg-transparent pl-10 pr-2 text-ui shadow-none focus-visible:ring-0 dark:bg-transparent"
              />
              {pages > 1 && (
                <nav aria-label={t('settings.skillPages')} className="flex shrink-0 items-center gap-1">
                  <Button
                    variant="ghost"
                    size="icon-compact"
                    aria-label={t('common.previous')}
                    disabled={loading || page === 0}
                    onClick={() => setPage((p) => p - 1)}
                  >
                    <ChevronLeftIcon aria-hidden="true" />
                  </Button>
                  <span className="px-1 text-caption text-muted-foreground tabular-nums">
                    {t('common.pageOf', { value: page + 1, pages })}
                  </span>
                  <Button
                    variant="ghost"
                    size="icon-compact"
                    aria-label={t('common.next')}
                    disabled={loading || page + 1 >= pages}
                    onClick={() => setPage((p) => p + 1)}
                  >
                    <ChevronRightIcon aria-hidden="true" />
                  </Button>
                </nav>
              )}
            </div>

            {entries.length === 0 ? (
              <p className="px-4 py-8 text-center text-ui text-muted-foreground">
                {applied ? t('common.noSkillMatches', { query: applied }) : t('settings.noSkills')}
              </p>
            ) : (
              <ul
                className="flex flex-col divide-y divide-border-subtle/70"
                aria-label={t('common.skills')}
                aria-busy={loading}
              >
                {entries.map((entry) => {
                  const stateLabel = entry.state !== 'available' ? skillStateLabel(entry.state) : null
                  const details =
                    entry.state !== 'available' && entry.state !== 'active' ? (entry.details ?? []) : []
                  const installed = isInstalledSkill(entry.source)
                  const revealPath =
                    entry.path && !entry.path.startsWith('builtin:') ? entry.path : null
                  const stateToneClass =
                    entry.state === 'active'
                      ? 'font-medium text-foreground'
                      : entry.state === 'invalid' ||
                          entry.state === 'incompatible' ||
                          entry.state === 'refused'
                        ? 'font-medium text-destructive'
                        : 'text-muted-foreground'
                  return (
                    <li
                      key={`${entry.source}:${entry.name}`}
                      className="flex min-w-0 items-start justify-between gap-3 px-4 py-3 transition-colors hover:bg-element-hover/50"
                    >
                      <div className="flex min-w-0 flex-1 flex-col gap-1">
                        <div className="flex min-w-0 items-baseline justify-between gap-3">
                          <span className="min-w-0 truncate font-mono text-compact font-medium text-foreground">
                            {entry.name}
                          </span>
                          <span className="flex shrink-0 items-center gap-2 text-caption text-muted-foreground">
                            <span>{skillSourceLabel(entry.source)}</span>
                            {stateLabel && (
                              <>
                                <span className="h-2.5 w-px bg-border-strong" aria-hidden="true" />
                                <span className={stateToneClass}>{stateLabel}</span>
                              </>
                            )}
                          </span>
                        </div>
                        {entry.description && (
                          <p className="text-xs text-pretty text-muted-foreground">
                            {entry.description}
                          </p>
                        )}
                        {details.length > 0 && (
                          <ul className="flex list-disc flex-col gap-0.5 pl-4 text-xs text-muted-foreground">
                            {details.map((detail, i) => (
                              <li key={i} className="break-words">
                                {detail}
                              </li>
                            ))}
                          </ul>
                        )}
                      </div>
                      {(revealPath || installed) && (
                        <div className="flex shrink-0 items-center gap-1">
                          {revealPath && (
                            <FileManagerButton
                              targetName={entry.name}
                              onClick={() => void revealItemInDir(revealPath).catch(() => {})}
                            />
                          )}
                          {installed && (
                            confirming === entry.name ? (
                              <div className="flex items-center gap-1">
                                <Button
                                  variant="destructive"
                                  size="compact"
                                  onClick={() => void remove(entry.name)}
                                  disabled={busy}
                                >
                                  {t('common.delete')}
                                </Button>
                                <Button
                                  variant="ghost"
                                  size="compact"
                                  onClick={() => setConfirming(null)}
                                  disabled={busy}
                                >
                                  {t('common.cancel')}
                                </Button>
                              </div>
                            ) : (
                              <Button
                                variant="ghost"
                                size="icon-compact"
                                aria-label={t('settings.delete', { name: entry.name })}
                                title={t('common.delete')}
                                onClick={() => setConfirming(entry.name)}
                                disabled={busy}
                              >
                                <Trash2Icon aria-hidden="true" />
                              </Button>
                            )
                          )}
                        </div>
                      )}
                    </li>
                  )
                })}
              </ul>
            )}
          </div>

          {diagnostics.length > 0 && (
            <details className="rounded-2xl border border-border bg-card/75 px-4 py-3 text-ui shadow-xs">
              <summary className="cursor-pointer text-caption font-medium text-muted-foreground hover:text-foreground">
                {t('settings.diagnostics', { value: diagnostics.length })}
              </summary>
              <ul className="mt-2.5 flex list-disc flex-col gap-1 border-t border-border-subtle/70 pt-2.5 pl-5 text-xs text-muted-foreground">
                {diagnostics.map((line, i) => (
                  <li key={i} className="break-words">
                    {line}
                  </li>
                ))}
              </ul>
            </details>
          )}
        </>
      )}
    </div>
  )
}

export default SkillsSettings

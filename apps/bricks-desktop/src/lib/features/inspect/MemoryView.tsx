// The long-term memory (`/memory`, `/memory global`, the settings): editable Markdown
// editor for the project's or the global `MEMORY.md` file. Reading, editing, and
// clearing work whether memory recall is enabled or not.
import { useEffect, useRef, useState } from 'react'
import { RefreshCwIcon, SaveIcon, Trash2Icon, TriangleAlertIcon } from 'lucide-react'
import { Alert, AlertDescription } from '$lib/components/ui/alert'
import { Button } from '$lib/components/ui/button'
import { ButtonGroup } from '$lib/components/ui/button-group'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import { Skeleton } from '$lib/components/ui/skeleton'
import { Tabs, TabsList, TabsTrigger } from '$lib/components/ui/tabs'
import { Textarea } from '$lib/components/ui/textarea'
import { formatBytes } from '$lib/features/conversation/format'
import { localeTag, t, useLanguage } from '$lib/i18n/i18n'
import * as ipc from '$lib/ipc/client'
import type { MemoryDocument, MemoryScope } from '$lib/ipc/client'
import { useApp } from '$lib/state/app'
import type { InspectorState } from '$lib/state/ui'

export function MemoryView({ args }: { args: InspectorState['args'] }) {
  useLanguage()
  const app = useApp()

  /** The open project, when it has a memory (not the conversations of no project). */
  const project = app.currentProject && !app.currentProject.chats ? app.currentProject : null
  const projectId = project?.id ?? null

  const defaultScope: MemoryScope = args.scope === 'global' || !project ? 'global' : 'project'
  const scopeKey = `${String(args.scope ?? '')}:${projectId ?? ''}`
  const [scopeState, setScopeState] = useState<{ key: string; value: MemoryScope }>({
    key: scopeKey,
    value: defaultScope,
  })
  const scope: MemoryScope = scopeState.key === scopeKey ? scopeState.value : defaultScope

  const [doc, setDoc] = useState<MemoryDocument | null>(null)
  const [draft, setDraft] = useState('')
  const [loadError, setLoadError] = useState<string | null>(null)
  const [actionError, setActionError] = useState<string | null>(null)
  const [reloading, setReloading] = useState(false)
  const [saving, setSaving] = useState(false)
  const [clearing, setClearing] = useState(false)
  const [confirmClear, setConfirmClear] = useState(false)

  // Race-safe loader: an older in-flight read or mutation never overwrites a newer one.
  const requestRef = useRef(0)
  const mountedRef = useRef(true)

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
    }
  }, [])

  useEffect(() => {
    const id = ++requestRef.current
    let cancelled = false
    setDoc(null)
    setDraft('')
    setLoadError(null)
    setActionError(null)
    setConfirmClear(false)
    setReloading(false)
    setSaving(false)
    setClearing(false)

    void (async () => {
      try {
        const result = await ipc.memoryRead(scope, scope === 'project' ? projectId : null)
        if (cancelled || !mountedRef.current || id !== requestRef.current) return
        setDoc(result)
        setDraft(result.content)
        setLoadError(null)
      } catch (e) {
        if (cancelled || !mountedRef.current || id !== requestRef.current) return
        setLoadError(ipc.errorMessage(e))
      }
    })()

    return () => {
      cancelled = true
    }
  }, [scope, projectId])

  const busy = reloading || saving || clearing
  const dirty = doc !== null && draft !== doc.content

  function chooseScope(next: MemoryScope) {
    setScopeState({ key: scopeKey, value: next })
  }

  async function reload() {
    if (busy) return
    const id = ++requestRef.current
    const targetScope = scope
    const targetProjectId = targetScope === 'project' ? projectId : null
    setReloading(true)
    setActionError(null)
    setConfirmClear(false)
    try {
      const result = await ipc.memoryRead(targetScope, targetProjectId)
      if (!mountedRef.current || id !== requestRef.current) return
      setDoc(result)
      setDraft(result.content)
      setLoadError(null)
    } catch (e) {
      if (!mountedRef.current || id !== requestRef.current) return
      const message = ipc.errorMessage(e)
      if (doc === null) setLoadError(message)
      else setActionError(message)
    } finally {
      if (mountedRef.current) setReloading(false)
    }
  }

  async function save() {
    if (busy || !dirty) return
    const id = ++requestRef.current
    const targetScope = scope
    const targetProjectId = targetScope === 'project' ? projectId : null
    setSaving(true)
    setActionError(null)
    setConfirmClear(false)
    try {
      const saved = await ipc.memorySave(targetScope, targetProjectId, draft)
      if (!mountedRef.current || id !== requestRef.current) return
      setDoc(saved)
      setDraft(saved.content)
    } catch (e) {
      if (!mountedRef.current || id !== requestRef.current) return
      setActionError(ipc.errorMessage(e))
    } finally {
      if (mountedRef.current) setSaving(false)
    }
  }

  async function clearMemory() {
    if (busy) return
    const id = ++requestRef.current
    const targetScope = scope
    const targetProjectId = targetScope === 'project' ? projectId : null
    setClearing(true)
    setActionError(null)
    try {
      await ipc.memoryDelete(targetScope, targetProjectId)
      if (!mountedRef.current || id !== requestRef.current) return
      setConfirmClear(false)
      setDoc((prev) => ({
        content: '',
        bytes: 0,
        lines: 0,
        updated_at: null,
        path: prev?.path ?? '',
      }))
      setDraft('')
    } catch (e) {
      if (!mountedRef.current || id !== requestRef.current) return
      setActionError(ipc.errorMessage(e))
    } finally {
      if (mountedRef.current) setClearing(false)
    }
  }

  function when(at: number): string {
    return new Date(at).toLocaleString(localeTag(), { dateStyle: 'medium', timeStyle: 'short' })
  }

  const byteLabel = doc ? (doc.bytes > 0 ? formatBytes(doc.bytes) : `0 ${t('conversation.byte')}`) : ''

  return (
    <div
      className="flex min-h-0 min-w-0 flex-1 flex-col"
      onKeyDown={(e) => {
        if (
          (e.metaKey || e.ctrlKey) &&
          !e.altKey &&
          !e.nativeEvent.isComposing &&
          e.key.toLowerCase() === 's'
        ) {
          e.preventDefault()
          if (dirty && !busy) void save()
        }
      }}
    >
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border-subtle px-5 py-2.5">
        <Tabs value={scope} onValueChange={(v) => chooseScope(v as MemoryScope)}>
          <TabsList
            aria-label={t('inspect.memoryShown')}
            className="h-7 [&_[data-slot=tabs-trigger]]:h-6 [&_[data-slot=tabs-trigger]]:px-2.5 [&_[data-slot=tabs-trigger]]:text-caption"
          >
            <TabsTrigger value="project" disabled={!project}>
              {t('common.project')}
            </TabsTrigger>
            <TabsTrigger value="global">{t('inspect.global')}</TabsTrigger>
          </TabsList>
        </Tabs>

        <div className="flex flex-wrap items-center gap-2">
          <Button
            variant="default"
            size="compact"
            disabled={!dirty || busy}
            onClick={() => void save()}
          >
            <SaveIcon aria-hidden="true" />
            {t('common.save')}
          </Button>

          {confirmClear ? (
            <ButtonGroup>
              <Button
                variant="destructive"
                size="compact"
                disabled={busy}
                onClick={() => void clearMemory()}
              >
                <Trash2Icon aria-hidden="true" />
                {t('common.delete')}
              </Button>
              <Button
                variant="outline"
                size="compact"
                disabled={busy}
                onClick={() => setConfirmClear(false)}
              >
                {t('common.cancel')}
              </Button>
            </ButtonGroup>
          ) : (
            <ButtonGroup>
              <Button
                variant="outline"
                size="compact"
                disabled={busy}
                onClick={() => void reload()}
              >
                <RefreshCwIcon aria-hidden="true" />
                {t('common.reload')}
              </Button>
              <Button
                variant="outline"
                size="compact"
                className="text-destructive"
                disabled={busy || !doc || doc.lines === 0}
                onClick={() => {
                  setActionError(null)
                  setConfirmClear(true)
                }}
              >
                <Trash2Icon aria-hidden="true" />
                {t('inspect.clearMemory')}
              </Button>
            </ButtonGroup>
          )}
        </div>
      </div>

      <ScrollArea className="min-h-0 flex-1" viewportClass="max-h-[calc(85vh-7rem)]">
        {loadError !== null ? (
        <div className="px-5 py-4">
          <Alert variant="destructive">
            <TriangleAlertIcon aria-hidden="true" />
            <AlertDescription>{loadError}</AlertDescription>
          </Alert>
        </div>
      ) : doc === null ? (
        <div className="flex flex-col gap-2 px-5 py-4">
          <Skeleton className="h-5 w-64" />
          <Skeleton className="h-64 w-full" />
        </div>
      ) : (
        <>
          <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1 border-b border-border-subtle px-5 py-2 text-caption text-muted-foreground">
            <span className="min-w-0 truncate" title={doc.path}>
              {doc.path}
            </span>
            <div className="flex shrink-0 flex-wrap items-center gap-2 tabular-nums">
              <span>{t('webPreview.lines', { count: doc.lines })}</span>
              <span className="h-2.5 w-px bg-border-strong" aria-hidden="true" />
              <span>{byteLabel}</span>
              {doc.updated_at !== null && (
                <>
                  <span className="h-2.5 w-px bg-border-strong" aria-hidden="true" />
                  <time dateTime={new Date(doc.updated_at).toISOString()}>{when(doc.updated_at)}</time>
                </>
              )}
              {dirty && (
                <>
                  <span className="h-2.5 w-px bg-border-strong" aria-hidden="true" />
                  <span className="font-medium text-foreground">{t('inspect.unsavedChanges')}</span>
                </>
              )}
            </div>
          </div>

          <div className="flex flex-col gap-3 px-5 py-4">
            {actionError !== null && (
              <Alert variant="destructive">
                <TriangleAlertIcon aria-hidden="true" />
                <AlertDescription>{actionError}</AlertDescription>
              </Alert>
            )}

            {doc.lines === 0 && (
              <p className="text-caption text-muted-foreground">{t('inspect.emptyMemoryHint')}</p>
            )}

            <Textarea
              aria-label={t('inspect.memoryContent')}
              value={draft}
              onChange={(e) => setDraft(e.currentTarget.value)}
              placeholder={t('inspect.memoryPlaceholder')}
              rows={14}
              spellCheck={false}
              disabled={busy}
              className="min-h-64 max-h-[50vh] resize-y border-border-subtle bg-surface font-mono text-code leading-relaxed"
            />
          </div>
        </>
      )}
      </ScrollArea>
    </div>
  )
}

export default MemoryView

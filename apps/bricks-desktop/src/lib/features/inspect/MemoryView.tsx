// The global long-term memory (`/memory`, settings): monochrome Markdown editor
// for `MEMORY.md` with silent auto-save, Write/Preview toggle, silent copy and
// native Finder/Explorer reveal. Independent from the recall switch.
import { useCallback, useEffect, useRef, useState } from 'react'
import {
  EllipsisVerticalIcon,
  LinkIcon,
  Trash2Icon,
  TriangleAlertIcon,
} from 'lucide-react'
import { RotateCw } from '$lib/components/animate-ui/icons/rotate-cw'
import { revealItemInDir } from '@tauri-apps/api/opener'
import { Alert, AlertDescription } from '$lib/components/ui/alert'
import { Button } from '$lib/components/ui/button'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '$lib/components/ui/dropdown-menu'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import { Skeleton } from '$lib/components/ui/skeleton'
import { Textarea } from '$lib/components/ui/textarea'
import { ToggleGroup, ToggleGroupItem } from '$lib/components/ui/toggle-group'
import MarkdownView from '$lib/features/conversation/markdown/MarkdownView'
import {
  FileManagerIcon,
  fileManagerRevealTitle,
} from '$lib/features/file-icons/FileManagerButton'
import { localeTag, t, useLanguage } from '$lib/i18n/i18n'
import * as ipc from '$lib/ipc/client'
import type { MemoryDocument } from '$lib/ipc/client'

type EditorMode = 'write' | 'preview'

const AUTOSAVE_DELAY_MS = 400

export function MemoryView() {
  useLanguage()

  const [doc, setDoc] = useState<MemoryDocument | null>(null)
  const [draft, setDraft] = useState('')
  const [mode, setMode] = useState<EditorMode>('write')
  const [loadError, setLoadError] = useState<string | null>(null)
  const [actionError, setActionError] = useState<string | null>(null)
  const [reloading, setReloading] = useState(false)
  const [clearing, setClearing] = useState(false)
  const [confirmClear, setConfirmClear] = useState(false)

  // Race-safe loader and silent debounced auto-save.
  const requestRef = useRef(0)
  const mountedRef = useRef(true)
  const docRef = useRef<MemoryDocument | null>(null)
  const draftRef = useRef('')
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null)

  docRef.current = doc
  draftRef.current = draft

  const clearTimer = useCallback(() => {
    if (timerRef.current !== null) {
      clearTimeout(timerRef.current)
      timerRef.current = null
    }
  }, [])

  const persist = useCallback(async (nextDraft: string) => {
    const currentDoc = docRef.current
    if (!currentDoc || nextDraft === currentDoc.content) return
    const id = ++requestRef.current
    try {
      const saved = await ipc.memorySave(nextDraft)
      if (!mountedRef.current || id !== requestRef.current) return
      setDoc(saved)
      setActionError(null)
    } catch (e) {
      if (!mountedRef.current || id !== requestRef.current) return
      setActionError(ipc.errorMessage(e))
    }
  }, [])

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      if (timerRef.current !== null) {
        clearTimeout(timerRef.current)
        timerRef.current = null
        const currentDoc = docRef.current
        const latest = draftRef.current
        if (currentDoc && latest !== currentDoc.content) {
          void ipc.memorySave(latest).catch(() => {})
        }
      }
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
    setClearing(false)

    void (async () => {
      try {
        const result = await ipc.memoryRead()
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
  }, [])

  function handleDraftChange(next: string) {
    setDraft(next)
    setActionError(null)
    clearTimer()
    timerRef.current = setTimeout(() => {
      timerRef.current = null
      void persist(next)
    }, AUTOSAVE_DELAY_MS)
  }

  async function reload() {
    if (reloading || clearing) return
    clearTimer()
    const id = ++requestRef.current
    setReloading(true)
    setActionError(null)
    setConfirmClear(false)
    try {
      const result = await ipc.memoryRead()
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

  async function clearMemory() {
    if (reloading || clearing) return
    clearTimer()
    const id = ++requestRef.current
    setClearing(true)
    setActionError(null)
    try {
      await ipc.memoryDelete()
      if (!mountedRef.current || id !== requestRef.current) return
      setConfirmClear(false)
      setDoc((prev) => ({
        content: '',
        bytes: 0,
        lines: 0,
        updated_at: Date.now(),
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

  function copyPath() {
    if (!doc?.path) return
    void navigator.clipboard?.writeText(doc.path).catch(() => {})
  }

  function reveal() {
    if (!doc?.path) return
    void revealItemInDir(doc.path).catch(() => {})
  }

  function when(at: number): string {
    return new Date(at).toLocaleString(localeTag(), {
      month: 'short',
      day: 'numeric',
      hour: 'numeric',
      minute: '2-digit',
    })
  }

  const busy = reloading || clearing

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
          clearTimer()
          void persist(draftRef.current)
        }
      }}
    >
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border-subtle px-5 py-2.5 pr-12">
        <span className="text-[14px] leading-5 font-semibold tracking-[-0.01em] text-foreground">
          {t('common.memory')}
        </span>

        <div className="flex items-center gap-1.5">
          <ToggleGroup
            type="single"
            size="sm"
            variant="outline"
            value={mode}
            onValueChange={(value) => {
              if (value === 'write' || value === 'preview') setMode(value)
            }}
          >
            <ToggleGroupItem value="write">{t('inspect.write')}</ToggleGroupItem>
            <ToggleGroupItem value="preview">{t('inspect.preview')}</ToggleGroupItem>
          </ToggleGroup>

          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                aria-label={t('context.more')}
                title={t('context.more')}
                disabled={busy}
              >
                <EllipsisVerticalIcon aria-hidden="true" />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="min-w-44">
              <DropdownMenuItem disabled={!doc?.path} onSelect={reveal}>
                <FileManagerIcon compact />
                <span>{fileManagerRevealTitle()}</span>
              </DropdownMenuItem>
              <DropdownMenuItem disabled={!doc?.path} onSelect={copyPath}>
                <LinkIcon aria-hidden="true" />
                <span>{t('reader.copyPath')}</span>
              </DropdownMenuItem>
              <DropdownMenuItem disabled={busy} onSelect={() => void reload()}>
                <RotateCw size={14} aria-hidden="true" />
                <span>{t('common.reload')}</span>
              </DropdownMenuItem>
              <DropdownMenuSeparator />
              <DropdownMenuItem
                disabled={busy || !doc || draft.length === 0}
                onSelect={() => {
                  setActionError(null)
                  setConfirmClear(true)
                }}
              >
                <Trash2Icon aria-hidden="true" />
                <span>{t('inspect.clearMemory')}</span>
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
      </div>

      {confirmClear && (
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border-subtle bg-surface px-5 py-2 text-xs">
          <span className="text-foreground">{t('inspect.clearMemory')}?</span>
          <div className="flex items-center gap-1.5">
            <Button
              type="button"
              variant="outline"
              size="compact"
              disabled={busy}
              onClick={() => setConfirmClear(false)}
            >
              {t('common.cancel')}
            </Button>
            <Button
              type="button"
              variant="default"
              size="compact"
              disabled={busy}
              onClick={() => void clearMemory()}
            >
              {t('inspect.clearMemory')}
            </Button>
          </div>
        </div>
      )}

      <ScrollArea className="min-h-0 flex-1" viewportClass="max-h-[calc(85vh-6.5rem)]">
        {loadError !== null ? (
          <div className="px-5 py-4">
            <Alert>
              <TriangleAlertIcon aria-hidden="true" />
              <AlertDescription>{loadError}</AlertDescription>
            </Alert>
          </div>
        ) : doc === null ? (
          <div className="flex flex-col gap-2 px-5 py-4">
            <Skeleton className="h-64 w-full" />
          </div>
        ) : (
          <div className="flex flex-col">
            {actionError !== null && (
              <div className="px-5 pt-4">
                <Alert>
                  <TriangleAlertIcon aria-hidden="true" />
                  <AlertDescription>{actionError}</AlertDescription>
                </Alert>
              </div>
            )}

            {mode === 'write' ? (
              <Textarea
                aria-label={t('inspect.memoryContent')}
                value={draft}
                onChange={(e) => handleDraftChange(e.currentTarget.value)}
                placeholder={t('inspect.memoryPlaceholder')}
                rows={14}
                spellCheck={false}
                disabled={busy}
                className="min-h-72 max-h-[55vh] resize-none rounded-none border-0 bg-transparent px-5 py-4 font-mono text-code leading-relaxed shadow-none focus-visible:ring-0"
              />
            ) : (
              <div className="min-h-72 px-5 py-4">
                {draft.trim() ? (
                  <MarkdownView source={draft} idPrefix="memory-preview" />
                ) : (
                  <p className="text-sm text-muted-foreground">{t('settings.memoryEmpty')}</p>
                )}
              </div>
            )}
          </div>
        )}
      </ScrollArea>

      {doc && doc.updated_at !== null && (
        <div className="flex items-center justify-end border-t border-border-subtle px-5 py-2 text-xs text-muted-foreground tabular-nums">
          <time dateTime={new Date(doc.updated_at).toISOString()}>{when(doc.updated_at)}</time>
        </div>
      )}
    </div>
  )
}

export default MemoryView

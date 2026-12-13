// Integrated browser panel for the right column: navigation toolbar (omnibox,
// screenshot-to-attachments camera button, downloads menu, open-external),
// agent-control banner, and native child webview viewport.
// Browser tabs live in the global top-bar SidePanelTabBar.

import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent } from 'react'
import {
  ArrowLeftIcon,
  ArrowRightIcon,
  BotIcon,
  CameraIcon,
  CheckCircle2Icon,
  DownloadIcon,
  ExternalLinkIcon,
  FolderOpenIcon,
  GlobeIcon,
  HandIcon,
  PauseIcon,
  PlayIcon,
  PlusIcon,
  RotateCwIcon,
  Trash2Icon,
  XCircleIcon,
} from 'lucide-react'
import { toast } from 'sonner'
import { t, useLanguage } from '$lib/i18n/i18n'
import { Alert, AlertDescription, AlertTitle } from '$lib/components/ui/alert'
import { Badge } from '$lib/components/ui/badge'
import { Button } from '$lib/components/ui/button'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '$lib/components/ui/dropdown-menu'
import { Input } from '$lib/components/ui/input'
import { Separator } from '$lib/components/ui/separator'
import { Spinner } from '$lib/components/ui/spinner'
import { Tooltip, TooltipContent, TooltipTrigger } from '$lib/components/ui/tooltip'
import EmptyState from '$lib/layout/EmptyState'
import { app } from '$lib/state/app'
import { browser, useBrowser } from '$lib/state/browser'
import BrowserViewport from './BrowserViewport'
import { resolveOmniboxInput } from './omnibox'

const DEFAULT_BROWSER_URL = 'https://www.google.com'

export interface BrowserPanelProps {
  onHome?: () => void
}

function screenshotFilename(url?: string): string {
  let host = 'browser'
  if (url) {
    try {
      const parsed = new URL(url)
      if (parsed.hostname) host = parsed.hostname.replace(/[^a-z0-9.-]/gi, '-')
    } catch {
      // Keep default prefix.
    }
  }
  const stamp = new Date().toISOString().replace(/[:.]/g, '-').slice(0, 19)
  return `${host}-${stamp}.png`
}

export function BrowserPanel({ onHome: _onHome }: BrowserPanelProps = {}) {
  useLanguage()
  const state = useBrowser((s) => s.state)
  const activeTab = useBrowser((s) => s.activeTab)
  const error = useBrowser((s) => s.error)

  const [draftUrl, setDraftUrl] = useState(activeTab?.url ?? '')
  const [capturing, setCapturing] = useState(false)
  const inputRef = useRef<HTMLInputElement | null>(null)
  const editingUrlRef = useRef(false)
  const lastTabIdRef = useRef<string | null>(activeTab?.id ?? null)
  const autoOpenedRef = useRef(false)

  useEffect(() => {
    if (browser.isCreatingTab) return
    let cancelled = false
    void browser.refresh().then((next) => {
      if (cancelled || autoOpenedRef.current || browser.isCreatingTab) return
      if (next && next.tabs.length === 0) {
        autoOpenedRef.current = true
        void browser.createTab(DEFAULT_BROWSER_URL)
      }
    })
    return () => {
      cancelled = true
    }
  }, [])

  useEffect(() => {
    const nextId = activeTab?.id ?? null
    const nextUrl = activeTab?.url ?? ''
    if (nextId !== lastTabIdRef.current || !editingUrlRef.current) {
      lastTabIdRef.current = nextId
      setDraftUrl(nextUrl)
    }
  }, [activeTab?.id, activeTab?.url])

  const hasTabs = state.tabs.length > 0
  const handoffReason =
    state.handoff_reason && state.handoff_reason.trim().length > 0 ? state.handoff_reason : null
  const showAgentBanner = Boolean(activeTab?.controlled_by_agent || state.agent_paused || handoffReason)
  const downloads = state.downloads ?? []
  const hasActiveDownloads = downloads.some((d) => d.status === 'downloading')

  const handleSubmitUrl = (e: FormEvent) => {
    e.preventDefault()
    const target = resolveOmniboxInput(draftUrl)
    if (!target) return
    editingUrlRef.current = false
    inputRef.current?.blur()
    void browser.navigate(target, activeTab?.id ?? null)
  }

  const handleUrlKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'Escape') {
      e.preventDefault()
      editingUrlRef.current = false
      setDraftUrl(activeTab?.url ?? '')
      inputRef.current?.blur()
    }
  }

  const handleCaptureScreenshot = async () => {
    if (!activeTab || capturing) return
    setCapturing(true)
    try {
      const dataBase64 = await browser.captureScreenshot(activeTab.id)
      if (!dataBase64) return
      app.attachImageToComposer(screenshotFilename(activeTab.url), dataBase64)
      toast.success(t('browser.screenshotAttached'))
    } finally {
      setCapturing(false)
    }
  }

  return (
    <section aria-label={t('common.browser')} className="flex h-full min-h-0 flex-col bg-background">
      {/* Navigation bar */}
      {hasTabs && (
        <>
          <div className="flex shrink-0 items-center gap-1 px-1.5 py-1">
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-xs"
                  aria-label={t('browser.back')}
                  disabled={!activeTab?.can_go_back}
                  onClick={() => void browser.back(activeTab?.id ?? null)}
                >
                  <ArrowLeftIcon aria-hidden="true" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom" sideOffset={6}>
                {t('browser.back')}
              </TooltipContent>
            </Tooltip>

            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-xs"
                  aria-label={t('browser.forward')}
                  disabled={!activeTab?.can_go_forward}
                  onClick={() => void browser.forward(activeTab?.id ?? null)}
                >
                  <ArrowRightIcon aria-hidden="true" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom" sideOffset={6}>
                {t('browser.forward')}
              </TooltipContent>
            </Tooltip>

            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-xs"
                  aria-label={t('browser.reload')}
                  onClick={() => void browser.reload(activeTab?.id ?? null)}
                >
                  <RotateCwIcon aria-hidden="true" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom" sideOffset={6}>
                {t('browser.reload')}
              </TooltipContent>
            </Tooltip>

            <form className="min-w-0 flex-1" onSubmit={handleSubmitUrl}>
              <Input
                ref={inputRef}
                type="text"
                value={draftUrl}
                onChange={(e) => setDraftUrl(e.target.value)}
                onFocus={(e) => {
                  editingUrlRef.current = true
                  e.currentTarget.select()
                }}
                onBlur={() => {
                  editingUrlRef.current = false
                }}
                onKeyDown={handleUrlKeyDown}
                placeholder={t('browser.urlPlaceholder')}
                aria-label={t('browser.addressBar')}
                className="h-7 rounded-full bg-muted/50 px-3 text-xs"
              />
            </form>

            {/* Capture current tab screenshot and attach to Bricks composer */}
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-xs"
                  aria-label={t('browser.captureScreenshot')}
                  disabled={!activeTab || capturing}
                  onClick={() => void handleCaptureScreenshot()}
                >
                  {capturing ? (
                    <Spinner className="size-3.5" aria-hidden="true" />
                  ) : (
                    <CameraIcon aria-hidden="true" />
                  )}
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom" sideOffset={6}>
                {t('browser.captureScreenshot')}
              </TooltipContent>
            </Tooltip>

            {/* Downloads menu */}
            <DropdownMenu>
              <Tooltip>
                <TooltipTrigger asChild>
                  <DropdownMenuTrigger asChild>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-xs"
                      aria-label={t('browser.downloads')}
                      className="relative"
                    >
                      {hasActiveDownloads ? (
                        <Spinner className="size-3.5" aria-hidden="true" />
                      ) : (
                        <DownloadIcon aria-hidden="true" />
                      )}
                      {downloads.length > 0 && !hasActiveDownloads && (
                        <span
                          aria-hidden="true"
                          className="absolute top-1 right-1 size-1.5 rounded-full bg-primary"
                        />
                      )}
                    </Button>
                  </DropdownMenuTrigger>
                </TooltipTrigger>
                <TooltipContent side="bottom" sideOffset={6}>
                  {t('browser.downloads')}
                </TooltipContent>
              </Tooltip>
              <DropdownMenuContent align="end" className="w-64">
                <DropdownMenuLabel className="flex items-center justify-between text-xs">
                  <span>{t('browser.downloads')}</span>
                  {downloads.some((d) => d.status !== 'downloading') && (
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-xs"
                      aria-label={t('browser.clearDownloads')}
                      title={t('browser.clearDownloads')}
                      className="size-5 text-muted-foreground hover:text-foreground"
                      onClick={(e) => {
                        e.preventDefault()
                        void browser.clearDownloads()
                      }}
                    >
                      <Trash2Icon className="size-3" aria-hidden="true" />
                    </Button>
                  )}
                </DropdownMenuLabel>
                <DropdownMenuSeparator />
                {downloads.length === 0 ? (
                  <p className="px-2 py-3 text-center text-xs text-muted-foreground">
                    {t('browser.noDownloads')}
                  </p>
                ) : (
                  downloads.slice(0, 12).map((dl) => (
                    <DropdownMenuItem
                      key={dl.id}
                      disabled={dl.status !== 'completed' || !dl.path}
                      onSelect={() => {
                        if (dl.status === 'completed' && dl.path) void browser.revealDownload(dl.path)
                      }}
                      className="flex items-center gap-2 text-xs"
                    >
                      {dl.status === 'downloading' ? (
                        <Spinner className="size-3.5 shrink-0" aria-hidden="true" />
                      ) : dl.status === 'completed' ? (
                        <CheckCircle2Icon className="size-3.5 shrink-0 text-emerald-500" aria-hidden="true" />
                      ) : (
                        <XCircleIcon className="size-3.5 shrink-0 text-destructive" aria-hidden="true" />
                      )}
                      <span className="min-w-0 flex-1 truncate" title={dl.path ?? dl.filename}>
                        {dl.filename}
                      </span>
                      {dl.path && dl.status === 'completed' && (
                        <FolderOpenIcon
                          className="size-3 shrink-0 text-muted-foreground"
                          aria-label={t('browser.revealInFolder')}
                        />
                      )}
                    </DropdownMenuItem>
                  ))
                )}
              </DropdownMenuContent>
            </DropdownMenu>

            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-xs"
                  aria-label={t('browser.openExternal')}
                  disabled={!activeTab?.url}
                  onClick={() => void browser.openExternal(activeTab?.id ?? null)}
                >
                  <ExternalLinkIcon aria-hidden="true" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom" sideOffset={6}>
                {t('browser.openExternal')}
              </TooltipContent>
            </Tooltip>
          </div>
          <Separator />
        </>
      )}

      {/* Agent-control banner (without raw agent ID) */}
      {showAgentBanner && (
        <>
          {handoffReason ? (
            <div className="shrink-0 bg-muted/20 px-2.5 py-2">
              <Alert variant="warning" className="px-3 py-2.5">
                <HandIcon aria-hidden="true" />
                <AlertTitle className="line-clamp-none flex min-w-0 flex-wrap items-center justify-between gap-2">
                  <Badge variant="outline" className="border-warning/40 text-foreground">
                    {t('browser.handoffRequested')}
                  </Badge>
                  <Button
                    type="button"
                    variant="default"
                    size="xs"
                    onClick={() => void browser.resumeAgent()}
                  >
                    <PlayIcon aria-hidden="true" />
                    {t('browser.resumeAgent')}
                  </Button>
                </AlertTitle>
                <AlertDescription className="mt-1 min-w-0 text-xs text-foreground">
                  <p className="w-full min-w-0 wrap-break-word">{handoffReason}</p>
                </AlertDescription>
              </Alert>
            </div>
          ) : (
            <div className="flex shrink-0 items-center justify-between gap-2 bg-muted/40 px-2.5 py-1.5">
              <Badge variant={state.agent_paused ? 'secondary' : 'default'}>
                <BotIcon aria-hidden="true" />
                <span>{state.agent_paused ? t('browser.agentPaused') : t('browser.controlledByAgent')}</span>
              </Badge>
              {state.agent_paused ? (
                <Button
                  type="button"
                  variant="outline"
                  size="xs"
                  onClick={() => void browser.resumeAgent()}
                >
                  <PlayIcon aria-hidden="true" />
                  {t('browser.resumeAgent')}
                </Button>
              ) : (
                <Button
                  type="button"
                  variant="outline"
                  size="xs"
                  onClick={() => void browser.pauseAgent()}
                >
                  <PauseIcon aria-hidden="true" />
                  {t('browser.pauseAgent')}
                </Button>
              )}
            </div>
          )}
          <Separator />
        </>
      )}

      {error && (
        <p className="shrink-0 border-b border-border/50 px-2.5 py-1 text-xs text-destructive" role="alert">
          {error}
        </p>
      )}

      <BrowserViewport active={hasTabs}>
        {!hasTabs && (
          <div className="grid h-full place-items-center p-4">
            <EmptyState
              icon={GlobeIcon}
              title={t('browser.emptyTitle')}
              description={t('browser.emptyDescription')}
              action={
                <Button type="button" size="sm" onClick={() => void browser.createTab()}>
                  <PlusIcon aria-hidden="true" />
                  {t('browser.newTab')}
                </Button>
              }
            />
          </div>
        )}
      </BrowserViewport>
    </section>
  )
}

export default BrowserPanel

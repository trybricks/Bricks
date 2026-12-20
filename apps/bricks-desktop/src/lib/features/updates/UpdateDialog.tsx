import { useState } from 'react'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import { toast } from 'sonner'
import {
  CalendarIcon,
  CheckCircle2Icon,
  RotateCcwIcon,
  TriangleAlertIcon,
} from 'lucide-react'
import darkTile from '../../../assets/brand/app-dark.png'
import lightTile from '../../../assets/brand/app-light.png'
import { useTheme } from '$lib/theme/theme'
import { DownloadIcon, useIconHover, type DownloadIconHandle } from '$lib/components/icons'
import { Alert, AlertDescription } from '$lib/components/ui/alert'
import { Button } from '$lib/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '$lib/components/ui/dialog'
import { Progress } from '$lib/components/ui/progress'
import { Spinner } from '$lib/components/ui/spinner'
import { t, useLanguage } from '$lib/i18n/i18n'
import { errorMessage } from '$lib/ipc/client'
import { app, useApp } from '$lib/state/app'
import { downloadPercent, formatDownloadProgress, formatPubDate, metadataOf } from './updates'

export interface UpdateDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
}

export function UpdateDialog({ open, onOpenChange }: UpdateDialogProps) {
  useLanguage()
  const { resolved: resolvedTheme } = useTheme()
  const logoSrc = resolvedTheme === 'dark' ? lightTile : darkTile
  const status = useApp((s) => s.updateStatus)
  const hasActiveRuns = useApp((s) => s.hasActiveRuns)
  const infoVersion = useApp((s) => s.info?.version ?? '')
  const [busy, setBusy] = useState(false)
  const [actionError, setActionError] = useState<string | null>(null)
  const downloadHover = useIconHover<DownloadIconHandle>()

  const meta = metadataOf(status)
  const pubDate = formatPubDate(meta?.pub_date)
  const percent =
    status.phase === 'downloading'
      ? downloadPercent(status.downloaded_bytes, status.total_bytes)
      : null
  const progressText =
    status.phase === 'downloading'
      ? formatDownloadProgress(status.downloaded_bytes, status.total_bytes)
      : ''

  async function handleCheck() {
    if (busy) return
    setBusy(true)
    setActionError(null)
    try {
      await app.checkForUpdates()
    } catch (e) {
      setActionError(errorMessage(e))
    } finally {
      setBusy(false)
    }
  }

  async function handleDownload() {
    if (busy) return
    setBusy(true)
    setActionError(null)
    try {
      await app.downloadUpdate()
    } catch (e) {
      const msg = errorMessage(e)
      setActionError(msg)
      toast.error(t('updates.checkFailed', { message: msg }))
    } finally {
      setBusy(false)
    }
  }

  async function handleCancel() {
    if (busy) return
    setBusy(true)
    setActionError(null)
    try {
      await app.cancelUpdateDownload()
    } catch (e) {
      setActionError(errorMessage(e))
    } finally {
      setBusy(false)
    }
  }

  async function handleIgnore() {
    if (busy || !meta) return
    setBusy(true)
    setActionError(null)
    try {
      await app.ignoreUpdate(meta.version)
      onOpenChange(false)
    } catch (e) {
      const msg = errorMessage(e)
      setActionError(msg)
      toast.error(msg)
    } finally {
      setBusy(false)
    }
  }

  async function handleInstall() {
    if (busy) return
    setBusy(true)
    setActionError(null)
    try {
      await app.installUpdate()
    } catch (e) {
      const msg = errorMessage(e)
      setActionError(msg)
      toast.error(msg)
      setBusy(false)
    }
  }

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next && busy && status.phase === 'ready') return
        if (!next) setActionError(null)
        onOpenChange(next)
      }}
    >
      <DialogContent className="flex max-h-[85vh] flex-col gap-0 overflow-hidden p-0 sm:max-w-md">
        {status.phase === 'downloading' && meta ? (
          <>
            <DialogHeader className="shrink-0 border-b border-border-subtle px-5 py-4 pr-12">
              <div className="flex items-center gap-3.5 text-left">
                <img
                  src={logoSrc}
                  alt=""
                  width={40}
                  height={40}
                  draggable={false}
                  className="size-10 shrink-0 rounded-xl select-none"
                />
                <div className="min-w-0">
                  <DialogTitle>{t('updates.downloadingTitle', { version: meta.version })}</DialogTitle>
                  <DialogDescription className="text-xs">
                    {t('updates.versionTransition', {
                      current: meta.current_version,
                      next: meta.version,
                    })}
                  </DialogDescription>
                </div>
              </div>
            </DialogHeader>
            <div className="flex flex-col gap-2.5 px-5 py-4">
              <Progress
                value={percent ?? 100}
                max={100}
                className={percent == null ? 'animate-pulse' : undefined}
              />
              <p className="text-xs text-muted-foreground tabular-nums">
                {t('updates.downloadProgress', { version: meta.version, progress: progressText })}
              </p>
            </div>
            <DialogFooter className="shrink-0 border-t border-border-subtle px-5 py-3">
              <Button variant="outline" size="compact" disabled={busy} onClick={() => void handleCancel()}>
                {t('updates.cancelDownload')}
              </Button>
              <Button size="compact" onClick={() => onOpenChange(false)}>
                {t('updates.background')}
              </Button>
            </DialogFooter>
          </>
        ) : status.phase === 'ready' && meta ? (
          <>
            <DialogHeader className="shrink-0 border-b border-border-subtle px-5 py-4 pr-12">
              <div className="flex items-center gap-3.5 text-left">
                <img
                  src={logoSrc}
                  alt=""
                  width={40}
                  height={40}
                  draggable={false}
                  className="size-10 shrink-0 rounded-xl select-none"
                />
                <div className="min-w-0">
                  <DialogTitle>{t('updates.readyTitle', { version: meta.version })}</DialogTitle>
                  <DialogDescription className="text-xs">
                    {t('updates.versionTransition', {
                      current: meta.current_version,
                      next: meta.version,
                    })}
                  </DialogDescription>
                </div>
              </div>
            </DialogHeader>
            <div className="flex flex-col gap-3 px-5 py-4">
              <p className="text-ui text-foreground">{t('updates.readyPrompt', { version: meta.version })}</p>
              {hasActiveRuns && (
                <Alert variant="destructive">
                  <TriangleAlertIcon aria-hidden="true" />
                  <AlertDescription>{t('updates.activeAgentWarning')}</AlertDescription>
                </Alert>
              )}
              {actionError && (
                <Alert variant="destructive">
                  <TriangleAlertIcon aria-hidden="true" />
                  <AlertDescription>{actionError}</AlertDescription>
                </Alert>
              )}
            </div>
            <DialogFooter className="shrink-0 border-t border-border-subtle px-5 py-3">
              <Button variant="outline" size="compact" disabled={busy} onClick={() => onOpenChange(false)}>
                {t('updates.later')}
              </Button>
              <Button size="compact" disabled={busy} onClick={() => void handleInstall()}>
                {busy ? (
                  <Spinner data-icon="inline-start" />
                ) : (
                  <RotateCcwIcon aria-hidden="true" data-icon="inline-start" />
                )}
                {t('updates.restartToUpdate')}
              </Button>
            </DialogFooter>
          </>
        ) : meta ? (
          <>
            <DialogHeader className="shrink-0 border-b border-border-subtle px-5 py-4 pr-12">
              <div className="flex items-center gap-3.5 text-left">
                <img
                  src={logoSrc}
                  alt=""
                  width={40}
                  height={40}
                  draggable={false}
                  className="size-10 shrink-0 rounded-xl select-none"
                />
                <div className="min-w-0">
                  <DialogTitle>{t('updates.newVersionTitle', { version: meta.version })}</DialogTitle>
                  <DialogDescription className="text-xs">
                    {t('updates.versionTransition', {
                      current: meta.current_version,
                      next: meta.version,
                    })}
                  </DialogDescription>
                </div>
              </div>
            </DialogHeader>
            <div className="flex min-h-0 flex-1 flex-col gap-3 px-5 py-4">
              {pubDate && (
                <p className="flex items-center gap-1.5 text-caption text-muted-foreground">
                  <CalendarIcon className="size-3.5 shrink-0" aria-hidden="true" />
                  <span>{t('updates.publishedOn', { date: pubDate })}</span>
                </p>
              )}
              <ScrollArea className="rounded-xl border border-border-subtle bg-surface" viewportClass="max-h-60">
                <div className="p-3.5 text-ui whitespace-pre-wrap text-foreground">
                  {meta.notes?.trim() || t('updates.noReleaseNotes')}
                </div>
              </ScrollArea>
              {status.phase === 'error' ? (
                <Alert variant="destructive">
                  <TriangleAlertIcon aria-hidden="true" />
                  <AlertDescription>{t('updates.checkFailed', { message: status.message })}</AlertDescription>
                </Alert>
              ) : actionError ? (
                <Alert variant="destructive">
                  <TriangleAlertIcon aria-hidden="true" />
                  <AlertDescription>{actionError}</AlertDescription>
                </Alert>
              ) : null}
            </div>
            <DialogFooter className="shrink-0 border-t border-border-subtle px-5 py-3 sm:justify-between">
              <Button variant="ghost" size="compact" disabled={busy} onClick={() => void handleIgnore()}>
                {t('updates.ignoreVersion')}
              </Button>
              <div className="flex items-center gap-2">
                <Button variant="outline" size="compact" disabled={busy} onClick={() => onOpenChange(false)}>
                  {t('updates.later')}
                </Button>
                <Button
                  size="compact"
                  disabled={busy}
                  onMouseEnter={downloadHover.onMouseEnter}
                  onMouseLeave={downloadHover.onMouseLeave}
                  onClick={() => void handleDownload()}
                >
                  {busy ? (
                    <Spinner data-icon="inline-start" />
                  ) : (
                    <DownloadIcon ref={downloadHover.ref} aria-hidden="true" data-icon="inline-start" />
                  )}
                  {status.phase === 'error' ? t('updates.retry') : t('updates.download')}
                </Button>
              </div>
            </DialogFooter>
          </>
        ) : status.phase === 'checking' ? (
          <>
            <DialogHeader className="shrink-0 border-b border-border-subtle px-5 py-4 pr-12">
              <div className="flex items-center gap-3.5 text-left">
                <img
                  src={logoSrc}
                  alt=""
                  width={40}
                  height={40}
                  draggable={false}
                  className="size-10 shrink-0 rounded-xl select-none"
                />
                <div className="min-w-0">
                  <DialogTitle>{t('updates.title')}</DialogTitle>
                  <DialogDescription className="text-xs">{t('updates.checkingHint')}</DialogDescription>
                </div>
              </div>
            </DialogHeader>
            <div className="flex items-center gap-2.5 px-5 py-4 text-ui text-muted-foreground">
              <Spinner />
              <span>{t('updates.checking')}</span>
            </div>
            <DialogFooter className="shrink-0 border-t border-border-subtle px-5 py-3">
              <Button variant="outline" size="compact" onClick={() => onOpenChange(false)}>
                {t('common.close')}
              </Button>
            </DialogFooter>
          </>
        ) : status.phase === 'error' ? (
          <>
            <DialogHeader className="shrink-0 border-b border-border-subtle px-5 py-4 pr-12">
              <div className="flex items-center gap-3.5 text-left">
                <img
                  src={logoSrc}
                  alt=""
                  width={40}
                  height={40}
                  draggable={false}
                  className="size-10 shrink-0 rounded-xl select-none"
                />
                <div className="min-w-0">
                  <DialogTitle>{t('updates.title')}</DialogTitle>
                  <DialogDescription className="sr-only">{t('updates.title')}</DialogDescription>
                </div>
              </div>
            </DialogHeader>
            <div className="px-5 py-4">
              <Alert variant="destructive">
                <TriangleAlertIcon aria-hidden="true" />
                <AlertDescription>{t('updates.checkFailed', { message: status.message })}</AlertDescription>
              </Alert>
            </div>
            <DialogFooter className="shrink-0 border-t border-border-subtle px-5 py-3">
              <Button variant="outline" size="compact" onClick={() => onOpenChange(false)}>
                {t('common.close')}
              </Button>
              <Button size="compact" disabled={busy} onClick={() => void handleCheck()}>
                {t('updates.retry')}
              </Button>
            </DialogFooter>
          </>
        ) : (
          <>
            <DialogHeader className="shrink-0 border-b border-border-subtle px-5 py-4 pr-12">
              <div className="flex items-center gap-3.5 text-left">
                <img
                  src={logoSrc}
                  alt=""
                  width={40}
                  height={40}
                  draggable={false}
                  className="size-10 shrink-0 rounded-xl select-none"
                />
                <div className="min-w-0">
                  <DialogTitle>{t('updates.title')}</DialogTitle>
                  <DialogDescription className="text-xs">{t('updates.currentVersionHint', { version: infoVersion })}</DialogDescription>
                </div>
              </div>
            </DialogHeader>
            <div className="flex items-center gap-2 px-5 py-4 text-ui text-foreground">
              <CheckCircle2Icon aria-hidden="true" className="size-4 text-muted-foreground" />
              <span>{t('updates.upToDate')}</span>
            </div>
            <DialogFooter className="shrink-0 border-t border-border-subtle px-5 py-3">
              <Button variant="outline" size="compact" onClick={() => onOpenChange(false)}>
                {t('common.close')}
              </Button>
              <Button size="compact" disabled={busy} onClick={() => void handleCheck()}>
                {t('updates.checkForUpdates')}
              </Button>
            </DialogFooter>
          </>
        )}
      </DialogContent>
    </Dialog>
  )
}

export default UpdateDialog

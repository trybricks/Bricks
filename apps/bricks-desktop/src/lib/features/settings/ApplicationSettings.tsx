import { useCallback, useEffect, useRef, useState } from 'react'
import { revealItemInDir } from '@tauri-apps/api/opener'
import { toast } from 'sonner'
import { Button } from '$lib/components/ui/button'
import { Spinner } from '$lib/components/ui/spinner'
import { formatBytes } from '$lib/features/conversation/format'
import FileManagerButton from '$lib/features/file-icons/FileManagerButton'
import { hasActionableUpdate, updateTooltipLabel } from '$lib/features/updates/updates'
import { t, useLanguage } from '$lib/i18n/i18n'
import * as ipc from '$lib/ipc/client'
import type { PythonStatusInfo } from '$lib/ipc/client'
import { app, useApp } from '$lib/state/app'
import { ui } from '$lib/state/ui'
import CopyValue from './CopyValue'
import DeleteDialog from './DeleteDialog'
import SettingsGroup from './SettingsGroup'
import { platformLabel, versionLabel } from './format'
import type { WriteOutcome } from './models'

const PYTHON_POLL_INTERVAL_MS = 500

export function pythonDescription(status: PythonStatusInfo): string {
  if (!status.available && status.state !== 'ready') {
    return t('settings.pythonUnavailable')
  }
  switch (status.state) {
    case 'absent':
      return t('settings.pythonAbsent')
    case 'installing':
      return t('settings.pythonDownloading', { version: status.version })
    case 'ready':
      return t('settings.pythonInstalled', { version: status.version })
    case 'failed':
      return status.reason
        ? t('settings.pythonFailedWithReason', { reason: status.reason })
        : t('settings.pythonFailed')
  }
}

export function PythonSettingsGroup() {
  useLanguage()
  const [status, setStatus] = useState<PythonStatusInfo | null>(null)
  const [startingInstall, setStartingInstall] = useState(false)
  const [clearingCache, setClearingCache] = useState(false)
  const [confirmRemove, setConfirmRemove] = useState(false)
  const mountedRef = useRef(true)

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
    }
  }, [])

  const refresh = useCallback(async () => {
    try {
      const next = await ipc.pythonStatus()
      if (mountedRef.current) setStatus(next)
    } catch {
      // Keep the previous status if a background poll fails.
    }
  }, [])

  useEffect(() => {
    void refresh()
  }, [refresh])

  useEffect(() => {
    if (status?.state !== 'installing') return
    const timer = window.setInterval(() => {
      void refresh()
    }, PYTHON_POLL_INTERVAL_MS)
    return () => window.clearInterval(timer)
  }, [status?.state, refresh])

  async function onInstall() {
    if (startingInstall) return
    setStartingInstall(true)
    try {
      const next = await ipc.pythonInstall()
      if (mountedRef.current) setStatus(next)
    } catch (e) {
      toast.error(ipc.errorMessage(e))
    } finally {
      if (mountedRef.current) setStartingInstall(false)
    }
  }

  async function onConfirmRemove(): Promise<WriteOutcome> {
    try {
      const next = await ipc.pythonRemove()
      if (mountedRef.current) setStatus(next)
      return { ok: true }
    } catch (e) {
      const message = ipc.errorMessage(e)
      toast.error(message)
      return { ok: false, message, conflict: false }
    }
  }

  async function onClearCache() {
    if (clearingCache) return
    setClearingCache(true)
    try {
      const next = await ipc.pythonClearCache()
      if (mountedRef.current) setStatus(next)
    } catch (e) {
      toast.error(ipc.errorMessage(e))
    } finally {
      if (mountedRef.current) setClearingCache(false)
    }
  }

  const cacheBytes = status?.cache_bytes ?? 0
  const cacheLabel = cacheBytes > 0 ? formatBytes(cacheBytes) : t('settings.pythonEmpty')
  const isInstalling = status?.state === 'installing' || startingInstall
  const canClearCache = Boolean(status?.available && cacheBytes > 0 && !isInstalling)

  return (
    <>
      <SettingsGroup title={t('settings.python')}>
        <div className="flex items-center justify-between gap-4 px-4 py-3">
          <div className="flex min-w-0 flex-1 flex-col gap-0.5">
            <span className="text-ui font-medium text-foreground">{t('settings.pythonName')}</span>
            <span className="text-ui break-words text-muted-foreground">
              {status
                ? startingInstall
                  ? t('settings.pythonDownloading', { version: status.version })
                  : pythonDescription(status)
                : ''}
            </span>
          </div>
          {isInstalling ? (
            <Spinner className="shrink-0 text-muted-foreground" aria-label={status ? t('settings.pythonDownloading', { version: status.version }) : t('settings.python')} />
          ) : status?.state === 'ready' ? (
            <Button
              variant="outline"
              size="compact"
              className="shrink-0"
              onClick={() => setConfirmRemove(true)}
            >
              {t('settings.pythonRemove')}
            </Button>
          ) : status?.available && status.state === 'absent' ? (
            <Button
              variant="outline"
              size="compact"
              className="shrink-0"
              onClick={() => void onInstall()}
            >
              {t('settings.pythonInstall')}
            </Button>
          ) : status?.available && status.state === 'failed' ? (
            <Button
              variant="outline"
              size="compact"
              className="shrink-0"
              onClick={() => void onInstall()}
            >
              {t('settings.pythonTryAgain')}
            </Button>
          ) : null}
        </div>

        <div className="flex items-center justify-between gap-4 px-4 py-3">
          <div className="flex min-w-0 flex-1 flex-col gap-0.5">
            <span className="text-ui font-medium text-foreground">{t('settings.pythonPackageCache')}</span>
            <span className="text-ui text-muted-foreground tabular-nums">{status ? cacheLabel : ''}</span>
          </div>
          {canClearCache && (
            <Button
              variant="outline"
              size="compact"
              className="shrink-0"
              disabled={clearingCache}
              onClick={() => void onClearCache()}
            >
              {clearingCache && <Spinner data-icon="inline-start" />}
              {t('inspect.clearMemory')}
            </Button>
          )}
        </div>
      </SettingsGroup>

      {confirmRemove && status && (
        <DeleteDialog
          title={t('settings.pythonRemoveConfirmTitle')}
          description={t('settings.pythonRemoveConfirmDescription', { version: status.version })}
          onConfirm={onConfirmRemove}
          onClose={() => setConfirmRemove(false)}
        />
      )}
    </>
  )
}

export function ApplicationSettings() {
  useLanguage()
  const info = useApp((s) => s.info)
  const updateStatus = useApp((s) => s.updateStatus)
  const checking = updateStatus.phase === 'checking'
  const actionable = hasActionableUpdate(updateStatus)
  const statusLine = updateTooltipLabel(updateStatus)

  async function onUpdateAction() {
    if (actionable) {
      ui.setUpdateDialogOpen(true)
      return
    }
    const next = await app.checkForUpdates()
    if (next.phase === 'available' || next.phase === 'ready') {
      ui.setUpdateDialogOpen(true)
    } else if (next.phase === 'up_to_date') {
      toast.success(t('updates.upToDate'))
    } else if (next.phase === 'error') {
      toast.error(t('updates.checkFailed', { message: next.message }))
    }
  }

  return (
    <div className="flex flex-col gap-6">
      {!info ? (
        <p className="rounded-2xl border border-border bg-card/75 px-4 py-3.5 text-ui text-muted-foreground shadow-xs">
          {t('settings.informationUnavailable')}
        </p>
      ) : (
        <>
          <SettingsGroup title="Bricks">
            <dl className="divide-y divide-border-subtle/70 text-ui">
              <div className="flex items-baseline justify-between gap-4 px-4 py-3">
                <dt className="text-muted-foreground">{t('settings.name')}</dt>
                <dd className="font-medium text-foreground">Bricks</dd>
              </div>
              <div className="flex items-baseline justify-between gap-4 px-4 py-3">
                <dt className="text-muted-foreground">{t('settings.version')}</dt>
                <dd className="font-medium text-foreground tabular-nums" title={info.version}>
                  {versionLabel(info.version)}
                </dd>
              </div>
              <div className="flex items-baseline justify-between gap-4 px-4 py-3">
                <dt className="text-muted-foreground">{t('settings.platform')}</dt>
                <dd className="font-medium text-foreground">{platformLabel(info.platform)}</dd>
              </div>
            </dl>
            <div className="flex items-center justify-between gap-4 px-4 py-3">
              <span className="min-w-0 truncate text-ui text-muted-foreground">{statusLine}</span>
              <Button
                variant="outline"
                size="compact"
                className="shrink-0"
                disabled={checking}
                onClick={() => void onUpdateAction()}
              >
                {checking ? (
                  <>
                    <Spinner data-icon="inline-start" />
                    {t('updates.checking')}
                  </>
                ) : updateStatus.phase === 'ready' ? (
                  t('updates.restartToUpdate')
                ) : updateStatus.phase === 'available' || updateStatus.phase === 'downloading' ? (
                  t('updates.viewUpdate')
                ) : (
                  t('updates.checkForUpdates')
                )}
              </Button>
            </div>
          </SettingsGroup>

          <SettingsGroup title={t('settings.folders')}>
            <div className="flex flex-col gap-2 px-4 py-3.5">
              <span className="text-ui font-medium text-foreground" id="settings-bricks-home-label">
                {t('settings.bricksFolder')}
              </span>
              <div className="flex min-w-0 items-center gap-2" role="group" aria-labelledby="settings-bricks-home-label">
                <div className="min-w-0 flex-1">
                  <CopyValue label={t('settings.bricksFolder')} value={info.bricks_home} />
                </div>
                <FileManagerButton
                  targetName={t('settings.bricksFolder')}
                  onClick={() => void revealItemInDir(info.bricks_home).catch(() => {})}
                />
              </div>
            </div>
            <div className="flex flex-col gap-2 px-4 py-3.5">
              <span className="text-ui font-medium text-foreground" id="settings-sessions-label">
                {t('settings.conversationsFolder')}
              </span>
              <div className="flex min-w-0 items-center gap-2" role="group" aria-labelledby="settings-sessions-label">
                <div className="min-w-0 flex-1">
                  <CopyValue label={t('settings.conversationsFolder')} value={info.sessions_dir} />
                </div>
                <FileManagerButton
                  targetName={t('settings.conversationsFolder')}
                  onClick={() => void revealItemInDir(info.sessions_dir).catch(() => {})}
                />
              </div>
            </div>
          </SettingsGroup>
        </>
      )}

      <PythonSettingsGroup />
    </div>
  )
}

export default ApplicationSettings
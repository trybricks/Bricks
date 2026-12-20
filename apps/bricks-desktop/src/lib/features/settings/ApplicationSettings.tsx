import { revealItemInDir } from '@tauri-apps/api/opener'
import { toast } from 'sonner'
import { Button } from '$lib/components/ui/button'
import { Spinner } from '$lib/components/ui/spinner'
import FileManagerButton from '$lib/features/file-icons/FileManagerButton'
import { hasActionableUpdate, updateTooltipLabel } from '$lib/features/updates/updates'
import { t, useLanguage } from '$lib/i18n/i18n'
import { app, useApp } from '$lib/state/app'
import { ui } from '$lib/state/ui'
import CopyValue from './CopyValue'
import SettingsGroup from './SettingsGroup'
import { platformLabel, versionLabel } from './format'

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
    </div>
  )
}

export default ApplicationSettings

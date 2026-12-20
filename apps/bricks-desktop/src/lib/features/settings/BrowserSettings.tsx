import { useEffect, useId, useState } from 'react'
import { FolderOpenIcon, RotateCcwIcon } from 'lucide-react'
import { Button } from '$lib/components/ui/button'
import { Input } from '$lib/components/ui/input'
import { Select, SelectContent, SelectItem, SelectTrigger } from '$lib/components/ui/select'
import { Switch } from '$lib/components/ui/switch'
import { t, useLanguage } from '$lib/i18n/i18n'
import {
  browserDefaultDownloadDir,
  browserPickDownloadDir,
  type BrowserLinkTarget,
} from '$lib/ipc/client'
import { app, useApp } from '$lib/state/app'
import SettingsGroup from './SettingsGroup'

export function BrowserSettings() {
  useLanguage()
  const linkLabelId = useId()
  const downloadLabelId = useId()
  const browserPrefs = useApp((s) => s.prefs.browser)
  const [defaultDir, setDefaultDir] = useState('')
  const [picking, setPicking] = useState(false)

  useEffect(() => {
    let cancelled = false
    void browserDefaultDownloadDir()
      .then((dir) => {
        if (!cancelled) setDefaultDir(dir)
      })
      .catch(() => {})
    return () => {
      cancelled = true
    }
  }, [])

  function update(patch: Partial<typeof browserPrefs>) {
    app.setPrefs({
      browser: {
        ...app.prefs.browser,
        ...patch,
      },
    })
  }

  function chooseLinkTarget(value: string) {
    if (value !== 'bricks_browser' && value !== 'system_browser') return
    update({ open_links_in: value as BrowserLinkTarget })
  }

  async function pickDownloadFolder() {
    setPicking(true)
    try {
      const picked = await browserPickDownloadDir()
      if (picked) update({ download_location: picked })
    } finally {
      setPicking(false)
    }
  }

  const linkOptions: { value: BrowserLinkTarget; label: string }[] = [
    { value: 'bricks_browser', label: t('settings.browserBricksBrowser') },
    { value: 'system_browser', label: t('settings.browserSystemBrowser') },
  ]

  const displayedDownloadDir = browserPrefs.download_location || defaultDir || t('settings.browserDownloadDefault')

  return (
    <div className="flex flex-col gap-6">
      <SettingsGroup title={t('settings.browser')} description={t('settings.browserDescription')}>
        <div className="flex items-center justify-between gap-4 px-4 py-3">
          <div className="flex flex-col gap-0.5">
            <span id={linkLabelId} className="text-ui font-medium text-foreground">
              {t('settings.browserOpenLinksIn')}
            </span>
            <p className="text-xs text-muted-foreground">{t('settings.browserOpenLinksInHint')}</p>
          </div>
          <Select value={browserPrefs.open_links_in} onValueChange={chooseLinkTarget}>
            <SelectTrigger aria-labelledby={linkLabelId} className="w-48 shrink-0 rounded-xl">
              {linkOptions.find((opt) => opt.value === browserPrefs.open_links_in)?.label}
            </SelectTrigger>
            <SelectContent>
              {linkOptions.map((opt) => (
                <SelectItem key={opt.value} value={opt.value}>
                  {opt.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>

        <div className="flex flex-col gap-2 px-4 py-3.5">
          <div className="flex flex-col gap-0.5">
            <label htmlFor={downloadLabelId} className="text-ui font-medium text-foreground">
              {t('settings.browserDownloadLocation')}
            </label>
            <p className="text-xs text-muted-foreground">{t('settings.browserDownloadLocationHint')}</p>
          </div>
          <div className="flex items-center gap-2">
            <Input
              id={downloadLabelId}
              readOnly
              value={displayedDownloadDir}
              className="h-8 min-w-0 flex-1 rounded-xl border-border-subtle bg-background/50 font-mono text-xs text-muted-foreground"
            />
            <Button
              type="button"
              variant="outline"
              size="compact"
              disabled={picking}
              onClick={() => void pickDownloadFolder()}
            >
              <FolderOpenIcon aria-hidden="true" />
              {t('settings.browserDownloadBrowse')}
            </Button>
            {browserPrefs.download_location && (
              <Button
                type="button"
                variant="ghost"
                size="compact"
                onClick={() => update({ download_location: '' })}
              >
                <RotateCcwIcon aria-hidden="true" />
                {t('settings.browserDownloadReset')}
              </Button>
            )}
          </div>
        </div>

        <label className="flex cursor-pointer items-center justify-between gap-4 px-4 py-3 transition-colors hover:bg-element-hover/40">
          <span className="flex flex-col gap-0.5">
            <span className="text-ui font-medium text-foreground">
              {t('settings.browserKeepHistory')}
            </span>
            <span className="text-xs text-muted-foreground">{t('settings.browserKeepHistoryHint')}</span>
          </span>
          <Switch
            checked={browserPrefs.keep_history}
            onCheckedChange={(on) => update({ keep_history: on })}
          />
        </label>
      </SettingsGroup>
    </div>
  )
}

export default BrowserSettings

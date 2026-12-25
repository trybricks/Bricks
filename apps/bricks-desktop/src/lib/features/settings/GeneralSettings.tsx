// The permission policy new conversations start from (`~/.bricks/permissions.json`).
// Open conversations keep theirs.
import { useEffect, useId, useState } from 'react'
import { Select, SelectContent, SelectItem, SelectTrigger } from '$lib/components/ui/select'
import { Switch } from '$lib/components/ui/switch'
import PolicyEditor from '$lib/features/permissions/PolicyEditor'
import { unchosenPolicy, withMode, type PolicyTool } from '$lib/features/permissions/policy'
import { LANGUAGES, isLanguage, setLanguage, t, useLanguage } from '$lib/i18n/i18n'
import {
  type CompressionLevel,
  errorMessage,
  knownTools,
  permissionsDefaultGet,
  permissionsDefaultSet,
} from '$lib/ipc/client'
import type { SessionPolicy } from '$lib/ipc/engine'
import { app, useApp } from '$lib/state/app'
import AskTimerSettings from './AskTimerSettings'
import DiagramSettings from './DiagramSettings'
import SettingsGroup from './SettingsGroup'

const COMPRESSION_LEVELS: readonly CompressionLevel[] = ['off', 'minimal', 'aggressive']

function isCompressionLevel(value: string): value is CompressionLevel {
  return (COMPRESSION_LEVELS as readonly string[]).includes(value)
}

export function GeneralSettings() {
  useLanguage()
  const languageLabelId = useId()
  const compressionLabelId = useId()
  const language = useApp((s) => s.prefs.language)
  const compressionLevel = useApp((s) => s.prefs.compression_level) ?? 'minimal'
  const keepAwake = useApp((s) => s.prefs.keep_awake)

  const [policy, setPolicy] = useState<SessionPolicy | null>(null)
  const [tools, setTools] = useState<PolicyTool[]>([])
  const [loadError, setLoadError] = useState<string | null>(null)
  const [saveError, setSaveError] = useState<string | null>(null)
  const [saving, setSaving] = useState(false)

  function chooseLanguage(value: string) {
    if (!isLanguage(value)) return
    setLanguage(value)
    app.setPrefs({ language: value })
  }

  function chooseCompression(value: string) {
    if (!isCompressionLevel(value)) return
    app.setPrefs({ compression_level: value })
  }

  const compressionOptions: { value: CompressionLevel; label: string; description: string }[] = [
    {
      value: 'off',
      label: t('settings.compressionOff'),
      description: t('settings.compressionOffDescription'),
    },
    {
      value: 'minimal',
      label: t('settings.compressionMinimal'),
      description: t('settings.compressionMinimalDescription'),
    },
    {
      value: 'aggressive',
      label: t('settings.compressionAggressive'),
      description: t('settings.compressionAggressiveDescription'),
    },
  ]

  useEffect(() => {
    let cancelled = false
    void permissionsDefaultGet()
      .then((read) => {
        if (cancelled) return
        setPolicy(read.policy ?? (read.error ? unchosenPolicy() : withMode(unchosenPolicy(), 'run')))
        setLoadError(read.error)
      })
      .catch((e) => {
        if (cancelled) return
        setPolicy(unchosenPolicy())
        setLoadError(errorMessage(e))
      })
    void knownTools()
      .then((known) => {
        if (!cancelled) setTools(known)
      })
      .catch((e) => {
        if (!cancelled) setLoadError(errorMessage(e))
      })
    return () => {
      cancelled = true
    }
  }, [])

  /** Saves the new default; the editor shows it only once it is saved. */
  async function save(next: SessionPolicy) {
    setSaving(true)
    setSaveError(null)
    try {
      await permissionsDefaultSet(next)
      setPolicy(next)
      setLoadError(null)
    } catch (e) {
      setSaveError(errorMessage(e))
    } finally {
      setSaving(false)
    }
  }

  return (
    <div className="flex flex-col gap-6">
      <SettingsGroup title={t('settings.general')}>
        <div className="flex items-center justify-between gap-4 px-4 py-3">
          <span id={languageLabelId} className="text-ui font-medium text-foreground">
            {t('settings.language')}
          </span>
          <Select value={language} onValueChange={chooseLanguage}>
            <SelectTrigger aria-labelledby={languageLabelId} className="w-44 shrink-0 rounded-xl">
              {LANGUAGES.find((l) => l.value === language)?.label}
            </SelectTrigger>
            <SelectContent>
              {LANGUAGES.map(({ value, label }) => (
                <SelectItem key={value} value={value}>
                  {label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>

        <div className="flex items-start justify-between gap-4 px-4 py-3">
          <div className="flex flex-col gap-0.5">
            <span id={compressionLabelId} className="text-ui font-medium text-foreground">
              {t('settings.compressionLevel')}
            </span>
            <p className="text-xs text-muted-foreground">{t('settings.compressionLevelHint')}</p>
          </div>
          <Select value={compressionLevel} onValueChange={chooseCompression}>
            <SelectTrigger aria-labelledby={compressionLabelId} className="w-48 shrink-0 rounded-xl">
              {compressionOptions.find((opt) => opt.value === compressionLevel)?.label}
            </SelectTrigger>
            <SelectContent className="max-w-80">
              {compressionOptions.map((opt) => (
                <SelectItem key={opt.value} value={opt.value} textValue={opt.label}>
                  <span className="flex flex-col items-start gap-0.5">
                    <span className="font-medium">{opt.label}</span>
                    <span className="text-xs whitespace-normal text-muted-foreground">
                      {opt.description}
                    </span>
                  </span>
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>

        <label className="flex cursor-pointer items-center justify-between gap-4 px-4 py-3 text-ui font-medium text-foreground transition-colors hover:bg-element-hover/40">
          {t('common.keepTheComputerAwake')}
          <Switch checked={keepAwake} onCheckedChange={(on) => app.setPrefs({ keep_awake: on })} />
        </label>
      </SettingsGroup>

      <SettingsGroup title={t('settings.permissionsForNewConversations')}>
        <div className="flex flex-col gap-3 px-4 py-3.5">
          {policy && <PolicyEditor policy={policy} tools={tools} disabled={saving} onchange={(next) => void save(next)} />}
          {loadError && (
            <p
              role="alert"
              className="rounded-xl border border-destructive/30 bg-destructive/10 px-3.5 py-2.5 text-ui text-pretty text-destructive"
            >
              {t('settings.couldNotRead', { loadError })}
            </p>
          )}
          {saveError && (
            <p
              role="alert"
              className="rounded-xl border border-destructive/30 bg-destructive/10 px-3.5 py-2.5 text-ui text-pretty text-destructive"
            >
              {t('settings.theSettingWasntSaved', { saveError })}
            </p>
          )}
        </div>
      </SettingsGroup>

      <DiagramSettings />
      <AskTimerSettings />
    </div>
  )
}

export default GeneralSettings

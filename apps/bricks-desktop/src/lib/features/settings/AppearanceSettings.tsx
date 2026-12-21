// « Apparence » of the settings: the light, dark or system mode, and the app's icon. The
// colours are the theme's own (neutral surfaces, one brand blue for links).
import type { ComponentType } from 'react'
import { MonitorIcon, MoonIcon, SunIcon, SunMoonIcon } from 'lucide-react'
import { t, useLanguage } from '$lib/i18n/i18n'
import type { AppIcon } from '$lib/ipc/client'
import { app, useApp } from '$lib/state/app'
import { setTheme, useTheme, type ThemeMode } from '$lib/theme/theme'
import SettingsGroup from './SettingsGroup'

type IconComponent = ComponentType<{ className?: string; 'aria-hidden'?: boolean | 'true' | 'false' }>

const OPTIONS: {
  value: ThemeMode
  label: string
  icon: IconComponent
}[] = [
  { value: 'light', get label() { return t('settings.light') }, icon: SunIcon },
  { value: 'dark', get label() { return t('settings.dark') }, icon: MoonIcon },
  { value: 'system', get label() { return t('settings.system') }, icon: MonitorIcon },
]

/** The icon: always light, always dark, or the one of the mode on screen. */
const ICON_OPTIONS: {
  value: AppIcon
  label: string
  icon: IconComponent
}[] = [
  { value: 'light', get label() { return t('settings.light2') }, icon: SunIcon },
  { value: 'dark', get label() { return t('settings.dark') }, icon: MoonIcon },
  { value: 'aligned', get label() { return t('settings.aligned') }, icon: SunMoonIcon },
]

export function AppearanceSettings() {
  useLanguage()
  useTheme()
  const current = useApp((s) => s.prefs.theme)
  const appIcon = useApp((s) => s.prefs.app_icon)

  /** Applies the mode at once and saves it with the other preferences. */
  function choose(next: ThemeMode) {
    setTheme(next)
    app.setPrefs({ theme: next })
  }

  return (
    <div className="flex flex-col gap-6">
      <SettingsGroup title={t('settings.theme')}>
        <fieldset className="flex flex-col gap-0 p-0">
          <legend className="sr-only">{t('settings.theme')}</legend>
          <div className="grid gap-2.5 px-4 py-3.5 sm:grid-cols-3">
            {OPTIONS.map((option) => {
              const Icon = option.icon
              return (
                <label
                  key={option.value}
                  className="flex cursor-pointer items-center gap-2.5 rounded-xl border border-border-subtle bg-background/40 px-3.5 py-2.5 text-ui font-medium text-muted-foreground transition-colors hover:border-border hover:bg-element-hover hover:text-foreground has-[:checked]:border-border-strong has-[:checked]:bg-element-selected has-[:checked]:text-foreground has-[:checked]:shadow-2xs has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-ring"
                >
                  <input
                    type="radio"
                    name="theme-mode"
                    value={option.value}
                    className="sr-only"
                    checked={current === option.value}
                    onChange={() => choose(option.value)}
                  />
                  <Icon className="size-4 shrink-0" aria-hidden="true" />
                  {option.label}
                </label>
              )
            })}
          </div>
        </fieldset>
      </SettingsGroup>

      <SettingsGroup title={t('settings.appIcon')}>
        <fieldset className="flex flex-col gap-0 p-0">
          <legend className="sr-only">{t('settings.appIcon')}</legend>
          <div className="grid gap-2.5 px-4 py-3.5 sm:grid-cols-3">
            {ICON_OPTIONS.map((option) => {
              const Icon = option.icon
              return (
                <label
                  key={option.value}
                  className="flex cursor-pointer items-center gap-2.5 rounded-xl border border-border-subtle bg-background/40 px-3.5 py-2.5 text-ui font-medium text-muted-foreground transition-colors hover:border-border hover:bg-element-hover hover:text-foreground has-[:checked]:border-border-strong has-[:checked]:bg-element-selected has-[:checked]:text-foreground has-[:checked]:shadow-2xs has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-ring"
                >
                  <input
                    type="radio"
                    name="app-icon"
                    value={option.value}
                    className="sr-only"
                    checked={appIcon === option.value}
                    onChange={() => app.setPrefs({ app_icon: option.value })}
                  />
                  <Icon className="size-4 shrink-0" aria-hidden="true" />
                  {option.label}
                </label>
              )
            })}
          </div>
        </fieldset>
      </SettingsGroup>
    </div>
  )
}

export default AppearanceSettings

// Appearance settings: theme mode, app icon, and sub-agents graph icons with live preview.
import { useState, type ComponentType } from 'react'
import {
  CheckCircle2Icon,
  MonitorIcon,
  MoonIcon,
  SunIcon,
  SunMoonIcon,
} from 'lucide-react'
import { AgentRelay, type RelayAgent } from '$lib/components/react-bits/AgentRelay'
import {
  renderGraphAgentIcon,
  renderGraphMainIcon,
} from '$lib/features/agents/graphIcons'
import { t, useLanguage } from '$lib/i18n/i18n'
import type { AppIcon, GraphAgentIcon, GraphMainIcon } from '$lib/ipc/client'
import { app, useApp } from '$lib/state/app'
import { setTheme, useTheme, type ThemeMode } from '$lib/theme/theme'
import SettingsGroup from './SettingsGroup'

type IconComponent = ComponentType<{ className?: string; 'aria-hidden'?: boolean | 'true' | 'false' }>

const RADIO_CARD =
  'flex cursor-pointer items-center gap-2.5 rounded-xl border border-border-subtle bg-background/40 px-3.5 py-2.5 text-ui font-medium text-muted-foreground transition-colors hover:border-border hover:bg-element-hover hover:text-foreground has-[:checked]:border-border-strong has-[:checked]:bg-element-selected has-[:checked]:text-foreground has-[:checked]:shadow-2xs has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-ring'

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

const GRAPH_MAIN_OPTIONS: {
  value: GraphMainIcon
  label: string
}[] = [
  { value: 'brain', get label() { return t('settings.graphMainIconBrain') } },
  { value: 'bricks', get label() { return t('settings.graphMainIconBricks') } },
  { value: 'workflow', get label() { return t('settings.graphMainIconWorkflow') } },
]

const GRAPH_AGENT_OPTIONS: {
  value: GraphAgentIcon
  label: string
}[] = [
  { value: 'state', get label() { return t('settings.graphAgentIconState') } },
  { value: 'initial', get label() { return t('settings.graphAgentIconInitial') } },
]

const PREVIEW_AGENTS = [
  { id: 'scout', name: 'Scout', state: 'running' as const, lastOutcome: null, color: 'var(--info)' },
  { id: 'studio', name: 'Studio', state: 'idle' as const, lastOutcome: 'completed' as const, color: 'var(--success)' },
]

function AgentOptionIcon({ value }: { value: GraphAgentIcon }) {
  if (value === 'initial') {
    return (
      <span
        aria-hidden="true"
        className="grid size-4 shrink-0 place-items-center rounded border border-current text-[10px] leading-none font-semibold"
      >
        A
      </span>
    )
  }
  return <CheckCircle2Icon className="size-4 shrink-0" aria-hidden="true" />
}

export function AppearanceSettings() {
  useLanguage()
  useTheme()
  const current = useApp((s) => s.prefs.theme)
  const appIcon = useApp((s) => s.prefs.app_icon)
  const graphMainIcon = useApp((s) => s.prefs.graph_main_icon)
  const graphAgentIcon = useApp((s) => s.prefs.graph_agent_icon)
  const [previewSelected, setPreviewSelected] = useState<string>('scout')

  /** Applies the mode at once and saves it with the other preferences. */
  function choose(next: ThemeMode) {
    setTheme(next)
    app.setPrefs({ theme: next })
  }

  const previewAgents: RelayAgent[] = PREVIEW_AGENTS.map((agent) => {
    const running = agent.state === 'running'
    return {
      id: agent.id,
      name: agent.name,
      status: running ? t('common.running') : t('common.finished'),
      running,
      color: agent.color,
      icon: renderGraphAgentIcon(graphAgentIcon, agent, agent.name),
    }
  })

  return (
    <div className="flex flex-col gap-6">
      <SettingsGroup title={t('settings.theme')}>
        <fieldset className="flex flex-col gap-0 p-0">
          <legend className="sr-only">{t('settings.theme')}</legend>
          <div className="grid gap-2.5 px-4 py-3.5 sm:grid-cols-3">
            {OPTIONS.map((option) => {
              const Icon = option.icon
              return (
                <label key={option.value} className={RADIO_CARD}>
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
                <label key={option.value} className={RADIO_CARD}>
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

      <SettingsGroup title={t('settings.subagentsGraph')}>
        <div className="flex items-center justify-center bg-background/50 px-5 pt-6 pb-8">
          <AgentRelay
            agents={previewAgents}
            value={previewSelected}
            onChange={setPreviewSelected}
            hubIcon={renderGraphMainIcon(graphMainIcon, 24)}
            label={t('sidePanel.mainAgent')}
            ariaLabel={t('settings.subagentsGraph')}
            className="max-w-[380px]"
          />
        </div>

        <fieldset className="flex flex-col gap-2 px-4 py-3.5">
          <legend className="sr-only">{t('settings.graphMainIcon')}</legend>
          <span className="text-xs font-medium text-foreground">{t('settings.graphMainIcon')}</span>
          <div className="grid gap-2.5 sm:grid-cols-3">
            {GRAPH_MAIN_OPTIONS.map((option) => (
              <label key={option.value} className={RADIO_CARD}>
                <input
                  type="radio"
                  name="graph-main-icon"
                  value={option.value}
                  className="sr-only"
                  checked={graphMainIcon === option.value}
                  onChange={() => app.setPrefs({ graph_main_icon: option.value })}
                />
                {renderGraphMainIcon(option.value, 16)}
                {option.label}
              </label>
            ))}
          </div>
        </fieldset>

        <fieldset className="flex flex-col gap-2 px-4 py-3.5">
          <legend className="sr-only">{t('settings.graphAgentIcon')}</legend>
          <span className="text-xs font-medium text-foreground">{t('settings.graphAgentIcon')}</span>
          <div className="grid gap-2.5 sm:grid-cols-2">
            {GRAPH_AGENT_OPTIONS.map((option) => (
              <label key={option.value} className={RADIO_CARD}>
                <input
                  type="radio"
                  name="graph-agent-icon"
                  value={option.value}
                  className="sr-only"
                  checked={graphAgentIcon === option.value}
                  onChange={() => app.setPrefs({ graph_agent_icon: option.value })}
                />
                <AgentOptionIcon value={option.value} />
                {option.label}
              </label>
            ))}
          </div>
        </fieldset>
      </SettingsGroup>
    </div>
  )
}

export default AppearanceSettings

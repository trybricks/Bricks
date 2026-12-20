// Settings of Bricks: a compact icon rail on the left for the 11 categories, and a
// rounded scrollable content panel on the right inside the AppShell route frame.
import { Fragment, useEffect, useRef, useState, type ComponentType } from 'react'
import {
  AppWindowIcon,
  BinocularsIcon,
  BrainIcon,
  ChartColumnIcon,
  CpuIcon,
  GlobeIcon,
  PaletteIcon,
  PlugIcon,
  SlidersHorizontalIcon,
  SparklesIcon,
  UsersIcon,
} from 'lucide-react'
import { Button } from '$lib/components/ui/button'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import {
  Tooltip,
  TooltipContent,
  TooltipProvider,
  TooltipTrigger,
} from '$lib/components/ui/tooltip'
import { t, useLanguage } from '$lib/i18n/i18n'
import { router } from '$lib/state/router'
import { ui, useUi } from '$lib/state/ui'
import { cn } from '$lib/utils'
import AgentProfilesSettings from './AgentProfilesSettings'
import AppearanceSettings from './AppearanceSettings'
import ApplicationSettings from './ApplicationSettings'
import BrowserSettings from './BrowserSettings'
import ExtensionsSettings from './ExtensionsSettings'
import GeneralSettings from './GeneralSettings'
import MemorySettings from './MemorySettings'
import ModelSettings from './ModelSettings'
import SkillsSettings from './SkillsSettings'
import UsageSettings from './UsageSettings'
import WebSearchSettings from './WebSearchSettings'

type SectionId =
  | 'general'
  | 'appearance'
  | 'models'
  | 'browser'
  | 'webSearch'
  | 'application'
  | 'profiles'
  | 'memory'
  | 'skills'
  | 'extensions'
  | 'usage'

interface Section {
  id: SectionId
  label: string
  icon: ComponentType<{ className?: string }>
  content: ComponentType
  groupBreakBefore?: boolean
}

const SECTIONS: Section[] = [
  { id: 'general', get label() { return t('settings.general') }, icon: SlidersHorizontalIcon, content: GeneralSettings },
  { id: 'appearance', get label() { return t('settings.appearance') }, icon: PaletteIcon, content: AppearanceSettings },
  { id: 'models', get label() { return t('settings.models') }, icon: CpuIcon, content: ModelSettings },
  { id: 'browser', get label() { return t('settings.browser') }, icon: GlobeIcon, content: BrowserSettings },
  { id: 'webSearch', get label() { return t('settings.webSearch') }, icon: BinocularsIcon, content: WebSearchSettings },
  { id: 'application', get label() { return t('settings.application') }, icon: AppWindowIcon, content: ApplicationSettings },
  { id: 'profiles', get label() { return t('settings.profiles') }, icon: UsersIcon, content: AgentProfilesSettings, groupBreakBefore: true },
  { id: 'memory', get label() { return t('common.memory') }, icon: BrainIcon, content: MemorySettings },
  { id: 'skills', get label() { return t('common.skills') }, icon: SparklesIcon, content: SkillsSettings },
  { id: 'extensions', get label() { return t('settings.extensions') }, icon: PlugIcon, content: ExtensionsSettings },
  { id: 'usage', get label() { return t('common.usage') }, icon: ChartColumnIcon, content: UsageSettings, groupBreakBefore: true },
]

export interface SettingsPageProps {
  /** Kept for compatibility with callers passing the window button offset prop. */
  systemButtons?: boolean
}

export function SettingsPage({ systemButtons: _systemButtons = false }: SettingsPageProps) {
  useLanguage()
  const settingsSection = useUi((s) => s.settingsSection)
  const railRef = useRef<HTMLElement | null>(null)

  const [section, setSection] = useState<SectionId>(() => {
    const wanted = SECTIONS.find((s) => s.id === ui.settingsSection)?.id
    return wanted ?? 'general'
  })

  useEffect(() => {
    if (!settingsSection) return
    const wanted = SECTIONS.find((s) => s.id === settingsSection)?.id
    if (wanted) setSection(wanted)
    ui.clearSettingsSection()
  }, [settingsSection])

  useEffect(() => {
    railRef.current?.querySelector<HTMLElement>('[aria-current="page"]')?.focus()
  }, [])

  /** Escape closes settings; a dialog, menu or list open over the page keeps its own. */
  useEffect(() => {
    function onKeydown(event: KeyboardEvent) {
      if (event.key !== 'Escape' || event.defaultPrevented) return
      const target = event.target instanceof Element ? event.target : null
      if (target?.closest('[role="dialog"], [role="alertdialog"], [role="menu"], [role="listbox"]')) {
        return
      }
      void router.closeSettings()
    }
    window.addEventListener('keydown', onKeydown)
    return () => window.removeEventListener('keydown', onKeydown)
  }, [])

  const current = SECTIONS.find((s) => s.id === section) ?? SECTIONS[0]
  const CurrentContent = current.content

  return (
    <div
      className="flex h-full min-h-0 w-full gap-4 px-4 pt-2 pb-4"
      role="region"
      aria-label={t('common.bricksSettings')}
    >
      <TooltipProvider delayDuration={300}>
        <nav
          ref={railRef}
          aria-label={t('settings.railLabel')}
          className="flex h-full min-h-0 w-[68px] shrink-0 flex-col overflow-hidden rounded-2xl border border-border bg-card/60 shadow-sm"
        >
          <ScrollArea className="min-h-0 flex-1 overflow-hidden">
            <div className="flex flex-col items-center gap-1.5 px-2 py-3">
              {SECTIONS.map((item) => {
                const Icon = item.icon
                const active = section === item.id
                return (
                  <Fragment key={item.id}>
                    {item.groupBreakBefore && (
                      <div className="my-1 h-px w-7 shrink-0 bg-border" aria-hidden="true" />
                    )}
                    <Tooltip>
                      <TooltipTrigger asChild>
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon"
                          aria-label={item.label}
                          aria-current={active ? 'page' : undefined}
                          onClick={() => setSection(item.id)}
                          className={cn(
                            'size-10 rounded-xl transition-colors',
                            active
                              ? 'bg-primary text-primary-foreground shadow-xs hover:bg-primary/90 hover:text-primary-foreground dark:hover:bg-primary/90'
                              : 'text-muted-foreground hover:bg-element-hover hover:text-foreground',
                          )}
                        >
                          <Icon className="size-[18px]" aria-hidden="true" />
                        </Button>
                      </TooltipTrigger>
                      <TooltipContent side="right" sideOffset={8}>
                        {item.label}
                      </TooltipContent>
                    </Tooltip>
                  </Fragment>
                )
              })}
            </div>
          </ScrollArea>
        </nav>
      </TooltipProvider>

      <section className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-2xl border border-border bg-card/60 shadow-sm">
        <ScrollArea className="min-h-0 flex-1 overflow-hidden">
          <div className="mx-auto flex w-full max-w-4xl flex-col gap-6 px-8 py-7 pb-14">
            <h1 className="text-2xl font-semibold tracking-tight text-foreground">
              {current.label}
            </h1>
            <CurrentContent key={current.id} />
          </div>
        </ScrollArea>
      </section>
    </div>
  )
}

export default SettingsPage

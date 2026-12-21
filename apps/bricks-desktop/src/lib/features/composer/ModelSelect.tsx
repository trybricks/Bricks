// The model and its reasoning level, in one control: creator lab logo, model name,
// and active reasoning effort. Uses a Popover with a pinned search input, a freely
// scrollable model list (no hover-triggered submenus that lock scrolling), inline
// click-to-expand reasoning levels per model, and a pinned reasoning bar for the active model.
import { Fragment, useEffect, useMemo, useState, useSyncExternalStore } from 'react'
import { CheckIcon, ChevronDownIcon, ChevronRightIcon, SearchIcon, Settings2Icon } from 'lucide-react'
import { Button } from '$lib/components/ui/button'
import { Input } from '$lib/components/ui/input'
import { Popover, PopoverContent, PopoverTrigger } from '$lib/components/ui/popover'
import ProviderLogo from '$lib/features/settings/ProviderLogo'
import { t, useLanguage } from '$lib/i18n/i18n'
import type { CatalogProviderView } from '$lib/ipc/bindings/CatalogProviderView'
import type { ModelChoice } from '$lib/ipc/engine'
import { catalogStore } from '$lib/state/catalog'
import { ui } from '$lib/state/ui'
import { cn } from '$lib/utils'

export interface ModelSelectProps {
  /** Opened from outside (`/model`, `/effort`); the menu reports its own state. */
  open?: boolean
  onOpenChange?: (open: boolean) => void
  /** Selected `provider/model`, or `null` when none is chosen yet. */
  value: string | null
  /** The level in force for the selected model, `null` when it has none. */
  level: string | null
  models: ModelChoice[]
  /** Optional catalog override (defaults to shared `catalogStore`). */
  catalogProviders?: CatalogProviderView[]
  /** Optional callback to open Settings -> Models when no model is configured. */
  onOpenSettings?: () => void
  disabled?: boolean
  /** Timestamp of the latest async `set_model` / `set_reasoning` rejection from the engine. */
  rejectedAt?: number | null
  /** Resolves with the refusal message, or `null` when the change is accepted. */
  onPick: (selection: string, level: string | null) => Promise<string | null>
}

export function ModelSelect({
  open: openProp,
  onOpenChange,
  value,
  level,
  models,
  catalogProviders,
  onOpenSettings,
  disabled = false,
  rejectedAt = null,
  onPick,
}: ModelSelectProps) {
  useLanguage()
  const catalogState = useSyncExternalStore(
    (cb) => catalogStore.subscribe(cb),
    () => catalogStore.state,
  )
  useEffect(() => {
    void catalogStore.ensureLoaded()
  }, [])

  const [internalOpen, setInternalOpen] = useState(false)
  const isControlled = openProp !== undefined
  const open = isControlled ? openProp : internalOpen
  const [query, setQuery] = useState('')
  const [expandedSelection, setExpandedSelection] = useState<string | null>(null)

  function handleOpenChange(next: boolean) {
    if (!isControlled) setInternalOpen(next)
    if (!next) {
      setQuery('')
      setExpandedSelection(null)
    }
    onOpenChange?.(next)
  }

  /** Shown choice: follows the props, shows a pick at once, reverts if refused. */
  const propSelection = value ?? ''
  const [optimistic, setOptimistic] = useState<{
    selection: string
    level: string | null
    forValue: string
    forLevel: string | null
  } | null>(null)

  useEffect(() => {
    setOptimistic(null)
  }, [propSelection, level, rejectedAt])

  const shown =
    optimistic && optimistic.forValue === propSelection && optimistic.forLevel === level
      ? { selection: optimistic.selection, level: optimistic.level }
      : { selection: propSelection, level }

  const activeCatalogProviders = catalogProviders ?? catalogState?.providers

  const enriched = useMemo(() => {
    return models.map((model) => ({
      model,
      meta: catalogStore.resolveChoicePresentation(model, activeCatalogProviders),
    }))
  }, [models, activeCatalogProviders])

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    if (!q) return enriched
    return enriched.filter(
      ({ model, meta }) =>
        model.name.toLowerCase().includes(q) ||
        model.selection.toLowerCase().includes(q) ||
        model.provider.toLowerCase().includes(q) ||
        (meta.lab ?? '').toLowerCase().includes(q),
    )
  }, [enriched, query])

  /** Models grouped by provider, in catalogue order. */
  const groups = useMemo(() => {
    const out: {
      provider: string
      providerLogo: string | null
      items: typeof filtered
    }[] = []
    for (const entry of filtered) {
      const existing = out.find((g) => g.provider === entry.model.provider)
      if (existing) {
        existing.items.push(entry)
      } else {
        out.push({
          provider: entry.model.provider,
          providerLogo: entry.meta.providerLogo,
          items: [entry],
        })
      }
    }
    return out
  }, [filtered])

  const currentEntry = enriched.find((e) => e.model.selection === shown.selection)
  const current = currentEntry?.model

  function levelLabel(model: ModelChoice | undefined, id: string | null): string {
    if (!model || !id) return ''
    return model.profiles.find((p) => p.id === id)?.label ?? id
  }

  /** The level a model would run with: the one in force for the selected model, else its first. */
  function levelOf(model: ModelChoice): string | null {
    if (model.selection === shown.selection && shown.level) return shown.level
    return model.default_profile ?? model.profiles[0]?.id ?? null
  }

  const name =
    models.length === 0 ? t('composer.noModelConfigured2') : (current?.name ?? t('composer.chooseAModel'))
  const currentLevel = current ? levelLabel(current, levelOf(current)) : ''

  async function pick(selection: string, next: string | null) {
    handleOpenChange(false)
    if (selection === shown.selection && next === shown.level) return
    const before = shown
    setOptimistic({ selection, level: next, forValue: propSelection, forLevel: level })
    const refusal = await onPick(selection, next)
    if (refusal) {
      setOptimistic((curr) => {
        if (!curr || curr.selection !== selection || curr.level !== next) return curr
        return { selection: before.selection, level: before.level, forValue: propSelection, forLevel: level }
      })
    }
  }

  function openModelSettings() {
    handleOpenChange(false)
    if (onOpenSettings) onOpenSettings()
    else ui.openSettings('models')
  }

  return (
    <Popover open={open} onOpenChange={handleOpenChange}>
      <PopoverTrigger asChild>
        <button
          type="button"
          disabled={disabled}
          className="group/model inline-flex h-control-md max-w-72 min-w-0 items-center gap-1.5 rounded-lg px-2 text-ui text-foreground outline-none hover:bg-element-hover focus-visible:ring-2 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50 data-[state=open]:bg-element-selected"
          aria-label={t('composer.model', { label: currentLevel ? `${name} ${currentLevel}` : name })}
        >
          {currentEntry?.meta.displayLogo && (
            <ProviderLogo logo={currentEntry.meta.displayLogo} className="size-3.5" />
          )}
          <span className="truncate">{name}</span>
          {currentLevel && <span className="shrink-0 text-muted-foreground">{currentLevel}</span>}
          <ChevronDownIcon
            className="size-3.5 shrink-0 text-muted-foreground transition-transform duration-150 group-data-[state=open]/model:rotate-180"
            aria-hidden="true"
          />
        </button>
      </PopoverTrigger>
      <PopoverContent
        side="top"
        align="start"
        className="w-96 max-w-[92vw] overflow-hidden rounded-xl bg-popover p-0 shadow-float"
      >
        {models.length === 0 ? (
          <div className="flex flex-col gap-1.5 p-2">
            <p className="px-2 py-1 text-xs text-muted-foreground">
              {t('composer.noModelConfigured')}
            </p>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="justify-start gap-2 px-2 text-ui"
              onClick={openModelSettings}
            >
              <Settings2Icon className="size-3.5 text-muted-foreground" aria-hidden="true" />
              <span>{t('composer.configureModelsInSettings')}</span>
            </Button>
          </div>
        ) : (
          <div className="flex flex-col">
            <div className="border-b border-border/60 p-2">
              <div className="relative">
                <SearchIcon className="pointer-events-none absolute top-2.5 left-2.5 size-3.5 text-muted-foreground" />
                <Input
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  placeholder={t('composer.searchModels')}
                  className="h-8 pl-8 text-xs"
                  autoFocus
                />
              </div>
            </div>

            <div
              data-slot="model-select-list"
              className="max-h-64 overflow-y-auto overscroll-contain p-1.5"
            >
              {groups.length === 0 ? (
                <p className="px-3 py-4 text-center text-xs text-muted-foreground">
                  {t('composer.noMatchingModels')}
                </p>
              ) : (
                groups.map((group, index) => (
                  <Fragment key={group.provider}>
                    {index > 0 && <div className="my-1.5 h-px bg-border/60" />}
                    <div className="flex flex-col gap-0.5">
                      <div className="flex items-center gap-1.5 px-2 pt-1.5 pb-1 text-caption font-medium text-muted-foreground">
                        {group.providerLogo && (
                          <ProviderLogo logo={group.providerLogo} className="size-3" />
                        )}
                        <span className="truncate">{group.provider}</span>
                      </div>
                      {group.items.map(({ model, meta }) => {
                        const selected = model.selection === shown.selection
                        const modelLevel = levelOf(model)
                        const hasMultipleLevels = model.profiles.length > 1
                        const expanded = hasMultipleLevels && expandedSelection === model.selection
                        const subtitle = meta.isAggregator
                          ? [meta.lab, t('composer.viaProvider', { provider: model.provider })]
                              .filter(Boolean)
                              .join(' · ')
                          : null

                        return (
                          <div key={model.selection} className="flex flex-col gap-1">
                            <div
                              className={cn(
                                'flex items-center gap-1 rounded-lg px-1 transition-colors',
                                selected ? 'bg-element-selected/70' : 'hover:bg-element-hover',
                              )}
                            >
                              <button
                                type="button"
                                className="flex min-w-0 flex-1 items-center gap-2.5 py-1.5 pl-1.5 text-left text-ui outline-none focus-visible:ring-2 focus-visible:ring-ring"
                                onClick={() =>
                                  void pick(model.selection, modelLevel)
                                }
                              >
                                <ProviderLogo logo={meta.displayLogo} className="size-4" />
                                <div className="min-w-0 flex-1">
                                  <span className="block truncate">{model.name}</span>
                                  {subtitle && (
                                    <span className="block truncate text-xs text-muted-foreground">
                                      {subtitle}
                                    </span>
                                  )}
                                </div>
                                {selected && (
                                  <CheckIcon className="size-4 shrink-0" aria-hidden="true" />
                                )}
                              </button>

                              {hasMultipleLevels ? (
                                <button
                                  type="button"
                                  aria-expanded={expanded}
                                  className="inline-flex shrink-0 items-center gap-1 rounded-md px-1.5 py-1 text-xs text-muted-foreground hover:bg-element-hover hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                                  onClick={(e) => {
                                    e.stopPropagation()
                                    setExpandedSelection((curr) =>
                                      curr === model.selection ? null : model.selection,
                                    )
                                  }}
                                >
                                  <span>{levelLabel(model, modelLevel)}</span>
                                  <ChevronRightIcon
                                    className={cn(
                                      'size-3 transition-transform',
                                      expanded && 'rotate-90',
                                    )}
                                    aria-hidden="true"
                                  />
                                </button>
                              ) : (
                                modelLevel && (
                                  <span className="shrink-0 pr-1.5 text-xs text-muted-foreground">
                                    {levelLabel(model, modelLevel)}
                                  </span>
                                )
                              )}
                            </div>

                            {expanded && (
                              <div className="flex flex-wrap gap-1 pb-1 pl-8">
                                {model.profiles.map((profile) => {
                                  const activeProfile = selected && profile.id === modelLevel
                                  return (
                                    <button
                                      key={profile.id}
                                      type="button"
                                      onClick={() => void pick(model.selection, profile.id)}
                                      className={cn(
                                        'rounded-md border px-2 py-0.5 text-xs transition-colors focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none',
                                        activeProfile
                                          ? 'border-border-strong bg-element-selected font-medium text-foreground'
                                          : 'border-border/70 text-muted-foreground hover:border-border-strong hover:bg-element-hover hover:text-foreground',
                                      )}
                                    >
                                      {profile.label}
                                    </button>
                                  )
                                })}
                              </div>
                            )}
                          </div>
                        )
                      })}
                    </div>
                  </Fragment>
                ))
              )}
            </div>
          </div>
        )}
      </PopoverContent>
    </Popover>
  )
}

export default ModelSelect

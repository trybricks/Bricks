// Step-by-step picker for native provider templates: shows all native providers in order
// (distinguishing configured vs available), catalog sync status + manual refresh, and when
// adding a provider, lets the user review and check/uncheck curated models before creating.
import { useEffect, useId, useMemo, useState, type FormEvent } from 'react'
import { openUrl } from '@tauri-apps/api/opener'
import {
  ArrowLeftIcon,
  CheckIcon,
  ExternalLinkIcon,
  PlusIcon,
  RefreshCwIcon,
  SearchIcon,
} from 'lucide-react'
import { Alert, AlertDescription } from '$lib/components/ui/alert'
import { Badge } from '$lib/components/ui/badge'
import { Button } from '$lib/components/ui/button'
import { Checkbox } from '$lib/components/ui/checkbox'
import { Field, FieldLabel } from '$lib/components/ui/field'
import { FieldError } from '$lib/components/ui/field'
import { Input } from '$lib/components/ui/input'
import {
  PasswordInput,
  PasswordInputGroup,
  PasswordInputInput,
  PasswordInputTrigger,
} from '$lib/components/ui/password-input'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import { Spinner } from '$lib/components/ui/spinner'
import { localeTag, t, useLanguage } from '$lib/i18n/i18n'
import type { CatalogModelView } from '$lib/ipc/bindings/CatalogModelView'
import type { CatalogStateView } from '$lib/ipc/bindings/CatalogStateView'
import type { ProviderTemplate } from '$lib/ipc/bindings/ProviderTemplate'
import type { ProviderView } from '$lib/ipc/bindings/ProviderView'
import { cn } from '$lib/utils'
import { formatPrice } from './format'
import ProviderLogo from './ProviderLogo'
import { keyProblem, protocolLabel } from './models'
import { compactCount } from './usage'

export interface ProviderTemplatePickerProps {
  templates: ProviderTemplate[]
  configuredProviders?: ProviderView[]
  catalog?: CatalogStateView | null
  refreshingCatalog?: boolean
  onRefreshCatalog?: () => void
  loadError?: string | null
  canGoBack?: boolean
  onCreate: (
    template: ProviderTemplate,
    apiKey: string,
    selectedModelIds?: string[],
  ) => Promise<string | null>
  onCustom: () => void
  onBack?: () => void
}

function isTemplateConfigured(template: ProviderTemplate, providers: ProviderView[]): boolean {
  return providers.some((p) => {
    if (template.id === 'opencode-go') {
      return p.endpoint.includes('opencode.ai/inference/go')
    }
    if (template.id === 'opencode') {
      return (
        p.endpoint.includes('opencode.ai/inference') &&
        !p.endpoint.includes('opencode.ai/inference/go')
      )
    }
    return p.logo === template.logo || p.id === template.id
  })
}

function formatSyncTimestamp(iso: string | null | undefined, locale: string): string {
  if (!iso) return '—'
  const date = new Date(iso)
  if (Number.isNaN(date.getTime())) return iso
  return new Intl.DateTimeFormat(locale, {
    dateStyle: 'medium',
    timeStyle: 'short',
  }).format(date)
}

function catalogSourceLabel(source: string | undefined): string {
  if (source === 'live') return t('settings.catalogSourceLive')
  if (source === 'cache') return t('settings.catalogSourceCache')
  return t('settings.catalogSourceEmbedded')
}

export function ProviderTemplatePicker({
  templates,
  configuredProviders = [],
  catalog = null,
  refreshingCatalog = false,
  onRefreshCatalog,
  loadError = null,
  canGoBack = false,
  onCreate,
  onCustom,
  onBack,
}: ProviderTemplatePickerProps) {
  useLanguage()
  const keyId = useId()
  const searchId = useId()
  const locale = localeTag()

  const [chosenId, setChosenId] = useState<string | null>(null)
  const [apiKey, setApiKey] = useState('')
  const [revealed, setRevealed] = useState(false)
  const [busy, setBusy] = useState(false)
  const [submitError, setSubmitError] = useState<string | null>(null)
  const [keyError, setKeyError] = useState<string | null>(null)
  const [selectionError, setSelectionError] = useState<string | null>(null)
  const [query, setQuery] = useState('')
  const [selectedIds, setSelectedIds] = useState<Set<string>>(() => new Set())

  const chosen = useMemo(
    () => templates.find((item) => item.id === chosenId) ?? null,
    [templates, chosenId],
  )

  const catalogModels: CatalogModelView[] = useMemo(() => {
    if (!chosen || !catalog) return []
    return catalog.providers.find((p) => p.id === chosen.id)?.models ?? []
  }, [chosen, catalog])

  useEffect(() => {
    setSelectedIds(new Set(catalogModels.map((m) => m.id)))
    setQuery('')
    setSelectionError(null)
  }, [chosen?.id, catalogModels])

  const filteredModels = useMemo(() => {
    const q = query.trim().toLowerCase()
    if (!q) return catalogModels
    return catalogModels.filter(
      (m) =>
        m.id.toLowerCase().includes(q) ||
        m.name.toLowerCase().includes(q) ||
        (m.lab ?? '').toLowerCase().includes(q),
    )
  }, [catalogModels, query])

  const totalModels = catalogModels.length
  const selectedCount = selectedIds.size
  const allSelected = totalModels > 0 && selectedCount === totalModels

  function selectTemplate(template: ProviderTemplate) {
    setChosenId(template.id)
    setApiKey('')
    setRevealed(false)
    setKeyError(null)
    setSubmitError(null)
    setSelectionError(null)
  }

  function toggleModel(id: string) {
    setSelectionError(null)
    setSelectedIds((prev) => {
      const next = new Set(prev)
      if (next.has(id)) next.delete(id)
      else next.add(id)
      return next
    })
  }

  function toggleAll() {
    setSelectionError(null)
    if (allSelected) {
      setSelectedIds(new Set())
    } else {
      setSelectedIds(new Set(catalogModels.map((m) => m.id)))
    }
  }

  async function submit(event: FormEvent) {
    event.preventDefault()
    if (!chosen || busy) return
    const trimmed = apiKey.trim()
    if (trimmed !== '') {
      const problem = keyProblem(trimmed)
      if (problem) {
        setKeyError(problem)
        return
      }
    }
    if (totalModels > 0 && selectedIds.size === 0) {
      setSelectionError(t('settings.selectAtLeastOneModel'))
      return
    }
    setKeyError(null)
    setSelectionError(null)
    setSubmitError(null)
    setBusy(true)
    const ids =
      totalModels > 0
        ? catalogModels.filter((m) => selectedIds.has(m.id)).map((m) => m.id)
        : undefined
    const err = await onCreate(chosen, trimmed, ids)
    setBusy(false)
    if (err) setSubmitError(err)
  }

  const syncBusy = refreshingCatalog || catalog?.syncing === true

  if (!chosen) {
    return (
      <div className="flex flex-col gap-5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
            <Badge variant="outline">{catalogSourceLabel(catalog?.source)}</Badge>
            <span>
              {t('settings.catalogLastSynced', {
                date: formatSyncTimestamp(catalog?.synced_at, locale),
              })}
            </span>
          </div>
          <div className="flex items-center gap-2">
            {onRefreshCatalog && (
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={syncBusy || busy}
                onClick={onRefreshCatalog}
              >
                {syncBusy ? <Spinner /> : <RefreshCwIcon className="size-3.5" />}
                {syncBusy ? t('settings.refreshingCatalog') : t('settings.refreshCatalog')}
              </Button>
            )}
            {canGoBack && onBack && (
              <Button type="button" variant="ghost" size="sm" onClick={onBack}>
                {t('common.cancel')}
              </Button>
            )}
          </div>
        </div>

        {(loadError || catalog?.last_error) && (
          <Alert variant="destructive">
            <AlertDescription>
              {loadError ?? t('settings.catalogSyncError', { error: catalog?.last_error ?? '' })}
            </AlertDescription>
          </Alert>
        )}

        <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
          {templates.map((template) => {
            const configured = isTemplateConfigured(template, configuredProviders)
            const modelCount =
              catalog?.providers.find((p) => p.id === template.id)?.models.length ?? null
            return (
              <button
                key={template.id}
                type="button"
                disabled={busy}
                onClick={() => selectTemplate(template)}
                className={cn(
                  'group flex items-start gap-3 rounded-xl border border-border bg-surface-raised/60 p-3.5 text-left transition-colors hover:border-border-strong hover:bg-element-hover focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none disabled:opacity-50',
                )}
              >
                <div className="flex size-9 shrink-0 items-center justify-center rounded-lg border border-border/70 bg-background">
                  <ProviderLogo logo={template.logo} className="size-5" />
                </div>
                <div className="flex min-w-0 flex-1 flex-col gap-1">
                  <div className="flex items-center justify-between gap-2">
                    <span className="truncate text-sm font-medium text-foreground">
                      {template.name}
                    </span>
                    {configured && (
                      <Badge variant="secondary" className="shrink-0 gap-1">
                        <CheckIcon className="size-3" />
                        {t('settings.configured')}
                      </Badge>
                    )}
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground">
                    <span>{protocolLabel(template.protocol)}</span>
                    {modelCount !== null && (
                      <>
                        <span>·</span>
                        <span>{t('settings.modelCount', { count: modelCount })}</span>
                      </>
                    )}
                  </div>
                </div>
              </button>
            )
          })}
        </div>

        <div className="flex items-center justify-between border-t border-border/70 pt-3">
          <Button type="button" variant="outline" size="sm" disabled={busy} onClick={onCustom}>
            <PlusIcon className="size-3.5" />
            {t('settings.createCustomProvider')}
          </Button>
        </div>
      </div>
    )
  }

  return (
    <form className="flex flex-col gap-5" onSubmit={(e) => void submit(e)}>
      <div className="flex items-center justify-between gap-2">
        <Button
          type="button"
          variant="ghost"
          size="sm"
          disabled={busy}
          onClick={() => setChosenId(null)}
        >
          <ArrowLeftIcon className="size-3.5" />
          {t('settings.backToProviders')}
        </Button>
        <div className="flex items-center gap-2">
          <ProviderLogo logo={chosen.logo} className="size-4" />
          <span className="text-sm font-medium text-foreground">{chosen.name}</span>
          <Badge variant="outline">{protocolLabel(chosen.protocol)}</Badge>
        </div>
      </div>

      <Field data-invalid={keyError ? 'true' : undefined}>
        <div className="flex items-center justify-between gap-2">
          <FieldLabel htmlFor={keyId}>{t('settings.apiKey')}</FieldLabel>
          {chosen.key_url && (
            <Button
              type="button"
              variant="link"
              size="sm"
              className="h-auto px-0 py-0 text-xs"
              onClick={() => void openUrl(chosen.key_url).catch(() => {})}
            >
              {t('settings.createAKey')}
              <ExternalLinkIcon data-icon="inline-end" />
            </Button>
          )}
        </div>
        <PasswordInput visible={revealed} onVisibleChange={setRevealed}>
          <PasswordInputGroup>
            <PasswordInputInput
              id={keyId}
              value={apiKey}
              placeholder={t('settings.optional')}
              disabled={busy}
              aria-invalid={keyError ? 'true' : undefined}
              onChange={(e) => {
                setApiKey(e.target.value)
                if (keyError) setKeyError(null)
              }}
            />
            <PasswordInputTrigger />
          </PasswordInputGroup>
        </PasswordInput>
        {keyError && <FieldError>{keyError}</FieldError>}
      </Field>

      {totalModels > 0 && (
        <div className="flex flex-col gap-2.5 rounded-xl border border-border bg-surface-raised/40 p-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-xs font-medium text-foreground">
              {t('settings.selectModelsToEnable', { count: selectedCount, total: totalModels })}
            </span>
            <Button type="button" variant="ghost" size="sm" onClick={toggleAll}>
              {allSelected ? t('settings.deselectAllModels') : t('settings.selectAllModels')}
            </Button>
          </div>

          <div className="relative">
            <SearchIcon className="pointer-events-none absolute top-2.5 left-2.5 size-3.5 text-muted-foreground" />
            <Input
              id={searchId}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t('settings.searchCatalogModels')}
              className="h-8 pl-8 text-xs"
            />
          </div>

          <ScrollArea className="h-64 pr-2">
            <div className="flex flex-col gap-1.5">
              {filteredModels.map((model) => {
                const checked = selectedIds.has(model.id)
                const labLogo = model.lab_logo ?? chosen.logo
                return (
                  <label
                    key={model.id}
                    className={cn(
                      'flex cursor-pointer items-start gap-2.5 rounded-lg border px-2.5 py-2 transition-colors',
                      checked
                        ? 'border-border-strong bg-element-selected/60'
                        : 'border-transparent hover:border-border hover:bg-element-hover',
                    )}
                  >
                    <Checkbox
                      checked={checked}
                      onCheckedChange={() => toggleModel(model.id)}
                      className="mt-0.5"
                    />
                    <div className="flex min-w-0 flex-1 flex-col gap-1">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <ProviderLogo logo={labLogo} className="size-3.5" />
                        <span className="truncate text-xs font-medium text-foreground">
                          {model.name}
                        </span>
                        <span className="font-mono text-xs text-muted-foreground">{model.id}</span>
                      </div>
                      <div className="flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground">
                        {model.release_date && <span>{model.release_date}</span>}
                        <Badge variant="outline">
                          {compactCount(model.context_window || model.max_input_tokens, locale)}
                        </Badge>
                        {model.reasoning && (
                          <Badge variant="outline">{t('settings.reasoningCap')}</Badge>
                        )}
                        {model.tool_call && (
                          <Badge variant="outline">{t('settings.toolCallCap')}</Badge>
                        )}
                        {model.structured_output && (
                          <Badge variant="outline">{t('settings.structuredOutputCap')}</Badge>
                        )}
                        {model.input_modalities.includes('image') && (
                          <Badge variant="outline">{t('settings.vision')}</Badge>
                        )}
                        {model.pricing && (
                          <span className="tabular-nums">
                            {t('settings.inputOutputCache', {
                              input: formatPrice(model.pricing.input),
                              output: formatPrice(model.pricing.output),
                              cacheRead: formatPrice(model.pricing.cache_read ?? '0'),
                            })}
                          </span>
                        )}
                      </div>
                    </div>
                  </label>
                )
              })}
            </div>
          </ScrollArea>
          {selectionError && <p className="text-xs text-destructive">{selectionError}</p>}
        </div>
      )}

      {submitError && (
        <Alert variant="destructive">
          <AlertDescription>{submitError}</AlertDescription>
        </Alert>
      )}

      <div className="flex items-center justify-end gap-2">
        {canGoBack && onBack && (
          <Button type="button" variant="ghost" size="sm" disabled={busy} onClick={onBack}>
            {t('common.cancel')}
          </Button>
        )}
        <Button type="submit" size="sm" disabled={busy}>
          {busy && <Spinner />}
          {t('settings.addAProvider')}
        </Button>
      </div>
    </form>
  )
}

export default ProviderTemplatePicker

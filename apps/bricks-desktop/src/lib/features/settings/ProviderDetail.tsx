// One provider rendered as a Bricks SettingsGroup card: uppercase header with logo, active/total
// count, green/red readiness dot, collapsible « Clé & API » drawer (real KeyReveal, URL, protocol),
// quick add model action (+), edit/delete menu, and its ModelRow items separated cleanly.
import { Fragment, useEffect, useId, useMemo, useRef, useState, type KeyboardEvent } from 'react'
import { openUrl } from '@tauri-apps/api/opener'
import {
  EllipsisIcon,
  ExternalLinkIcon,
  KeyRoundIcon,
  LibraryIcon,
  PencilIcon,
  PlusIcon,
  SearchIcon,
  TrashIcon,
} from 'lucide-react'
import { KeyReveal } from '$lib/components/react-bits/KeyReveal'
import { Badge } from '$lib/components/ui/badge'
import { Button } from '$lib/components/ui/button'
import { Checkbox } from '$lib/components/ui/checkbox'
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '$lib/components/ui/dialog'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '$lib/components/ui/dropdown-menu'
import { Field, FieldError, FieldGroup, FieldLabel } from '$lib/components/ui/field'
import { Input } from '$lib/components/ui/input'
import { ItemGroup, ItemSeparator } from '$lib/components/ui/item'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
} from '$lib/components/ui/select'
import { Spinner } from '$lib/components/ui/spinner'
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '$lib/components/ui/tooltip'
import { localeTag, t, useLanguage } from '$lib/i18n/i18n'
import { errorMessage, modelTest } from '$lib/ipc/client'
import type { CatalogProviderView } from '$lib/ipc/bindings/CatalogProviderView'
import type { ModelView } from '$lib/ipc/bindings/ModelView'
import type { ProviderPatch } from '$lib/ipc/bindings/ProviderPatch'
import type { ProviderView } from '$lib/ipc/bindings/ProviderView'
import { cn } from '$lib/utils'
import { resolveChatError } from '../conversation/chat-error'
import { formatPrice } from './format'
import ModelRow, { type ModelTest } from './ModelRow'
import ModalityBadges from './ModalityBadges'
import ProviderLogo from './ProviderLogo'
import {
  KEY_URLS,
  PROTOCOL_OPTIONS,
  displayName,
  findCatalogModelForView,
  keyProblem,
  protocolLabel,
  providerFieldPatch,
  providerReady,
  type WriteOutcome,
} from './models'
import { compactCount } from './usage'

const PING_VISIBLE_MS = 3_500

export interface ProviderDetailProps {
  provider: ProviderView
  /** Subset of models to render when a search filter is active. */
  models?: ModelView[]
  catalogProvider?: CatalogProviderView | null
  onSave: (patch: ProviderPatch) => Promise<WriteOutcome>
  onToggleModel: (model: ModelView, enabled: boolean) => Promise<WriteOutcome>
  onEditProvider: () => void
  onDeleteProvider: () => void
  onEditModel: (model: ModelView) => void
  onDeleteModel: (model: ModelView) => void
  onAddModel: () => void
  onAddFromCatalog?: (
    catalogProvider: CatalogProviderView,
    selectedIds: string[],
  ) => Promise<WriteOutcome>
}

export function ProviderDetail({
  provider,
  models,
  catalogProvider = null,
  onSave,
  onToggleModel,
  onEditProvider,
  onDeleteProvider,
  onEditModel,
  onDeleteModel,
  onAddModel,
  onAddFromCatalog,
}: ProviderDetailProps) {
  useLanguage()
  const uid = useId()
  const title = displayName(provider.name, provider.id)
  const keyUrl = provider.logo ? KEY_URLS[provider.logo] : undefined
  const ready = providerReady(provider)
  const shownModels = models ?? provider.models
  const activeCount = provider.models.filter((m) => m.enabled).length
  const missingKey = provider.auth !== 'none' && !provider.has_credentials

  // Auto-open the « Clé & API » drawer when credentials are missing so the user can fix it fast.
  const [configOpen, setConfigOpen] = useState(missingKey)
  const [catalogOpen, setCatalogOpen] = useState(false)

  const savedEndpoint = provider.endpoint
  const savedKey = provider.api_key ?? ''
  const [endpoint, setEndpoint] = useState(savedEndpoint)
  const [apiKey, setApiKey] = useState(savedKey)
  const [saving, setSaving] = useState<'endpoint' | 'protocol' | 'key' | null>(null)
  const [fieldError, setFieldError] = useState<{
    field: 'endpoint' | 'protocol' | 'key'
    message: string
  } | null>(null)
  const [toggling, setToggling] = useState<string | null>(null)
  const [toggleError, setToggleError] = useState<string | null>(null)
  const [tests, setTests] = useState<Record<string, ModelTest | null>>({})
  const [lastTests, setLastTests] = useState<Record<string, ModelTest>>({})
  const pingTimersRef = useRef<Record<string, ReturnType<typeof setTimeout>>>({})

  useEffect(() => {
    setEndpoint(savedEndpoint)
  }, [savedEndpoint])

  useEffect(() => {
    setApiKey(savedKey)
  }, [savedKey])

  useEffect(() => {
    const timers = pingTimersRef.current
    return () => {
      for (const timer of Object.values(timers)) clearTimeout(timer)
    }
  }, [])

  async function save(field: 'endpoint' | 'protocol' | 'key', patch: ProviderPatch) {
    if (saving) return
    setSaving(field)
    const outcome = await onSave(patch)
    setSaving(null)
    setFieldError(outcome.ok ? null : { field, message: outcome.message })
  }

  function saveEndpoint() {
    const value = endpoint.trim()
    if (value === '' || value === provider.endpoint) {
      setEndpoint(provider.endpoint)
      return
    }
    void save('endpoint', providerFieldPatch({ endpoint: value }))
  }

  function saveKey() {
    const value = apiKey.trim()
    if (value === savedKey) return
    if (value === '') {
      setApiKey(savedKey)
      return
    }
    const problem = keyProblem(value)
    if (problem) {
      setFieldError({ field: 'key', message: problem })
      return
    }
    void save('key', providerFieldPatch({ api_key: value }))
  }

  function onEnter(event: KeyboardEvent<HTMLInputElement>, commit: () => void) {
    if (event.key === 'Enter' && !event.nativeEvent.isComposing) {
      event.preventDefault()
      commit()
    }
  }

  async function toggle(model: ModelView, enabled: boolean) {
    setToggling(model.id)
    const outcome = await onToggleModel(model, enabled)
    setToggling(null)
    setToggleError(outcome.ok ? null : outcome.message)
  }

  async function test(model: ModelView) {
    const prevTimer = pingTimersRef.current[model.id]
    if (prevTimer) clearTimeout(prevTimer)
    setTests((prev) => ({ ...prev, [model.id]: { state: 'running' } }))
    let result: ModelTest
    try {
      const ms = await modelTest(provider.id, model.id)
      result = { state: 'passed', ms }
    } catch (e) {
      result = { state: 'failed', error: resolveChatError(errorMessage(e)).message }
    }
    setTests((prev) => ({ ...prev, [model.id]: result }))
    setLastTests((prev) => ({ ...prev, [model.id]: result }))
    pingTimersRef.current[model.id] = setTimeout(() => {
      setTests((prev) => ({ ...prev, [model.id]: null }))
      delete pingTimersRef.current[model.id]
    }, PING_VISIBLE_MS)
  }

  return (
    <section className="flex flex-col gap-2.5" aria-labelledby={`${uid}-name`}>
      <div className="flex min-h-7 items-center justify-between gap-2 px-1">
        <div className="flex min-w-0 items-center gap-2">
          <ProviderLogo logo={provider.logo} className="size-4" />
          <h3
            id={`${uid}-name`}
            className="truncate text-xs font-semibold tracking-wide text-muted-foreground uppercase"
          >
            {title}
          </h3>
          <span className="shrink-0 text-xs text-muted-foreground tabular-nums">
            {activeCount}/{provider.models.length}
          </span>
          <TooltipProvider delayDuration={150}>
            <Tooltip>
              <TooltipTrigger asChild>
                <span
                  aria-label={missingKey ? t('settings.missingApiKey') : ready ? t('settings.providerReady') : t('settings.noModelForThisProvider')}
                  className={cn(
                    'inline-flex size-2 shrink-0 rounded-full',
                    missingKey
                      ? 'bg-destructive'
                      : ready
                        ? 'bg-success'
                        : 'bg-warning',
                  )}
                />
              </TooltipTrigger>
              <TooltipContent>
                {missingKey
                  ? t('settings.missingApiKey')
                  : ready
                    ? t('settings.providerReady')
                    : t('settings.noModelForThisProvider')}
              </TooltipContent>
            </Tooltip>
          </TooltipProvider>
        </div>

        <div className="flex shrink-0 items-center gap-1">
          <Button
            type="button"
            variant="ghost"
            size="compact"
            className="text-muted-foreground hover:text-foreground"
            aria-expanded={configOpen}
            onClick={() => setConfigOpen((prev) => !prev)}
          >
            <KeyRoundIcon aria-hidden="true" data-icon="inline-start" />
            {configOpen ? t('settings.hideKeyAndApi') : t('settings.keyAndApi')}
          </Button>

          {catalogProvider && onAddFromCatalog ? (
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  className="text-muted-foreground hover:text-foreground"
                  aria-label={t('settings.addAModelTo', { title })}
                >
                  <PlusIcon />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                <DropdownMenuGroup>
                  <DropdownMenuItem onSelect={() => setCatalogOpen(true)}>
                    <LibraryIcon />
                    {t('settings.addFromCatalog')}
                  </DropdownMenuItem>
                  <DropdownMenuItem onSelect={onAddModel}>
                    <PlusIcon />
                    {t('settings.addManually')}
                  </DropdownMenuItem>
                </DropdownMenuGroup>
              </DropdownMenuContent>
            </DropdownMenu>
          ) : (
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              className="text-muted-foreground hover:text-foreground"
              aria-label={t('settings.addAModelTo', { title })}
              onClick={onAddModel}
            >
              <PlusIcon />
            </Button>
          )}

          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button
                variant="ghost"
                size="icon-sm"
                className="text-muted-foreground hover:text-foreground"
                aria-label={t('settings.moreProviderActions', { title })}
              >
                <EllipsisIcon />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              <DropdownMenuGroup>
                <DropdownMenuItem onSelect={onEditProvider}>
                  <PencilIcon />
                  {t('common.edit')}
                </DropdownMenuItem>
                <DropdownMenuItem variant="destructive" onSelect={onDeleteProvider}>
                  <TrashIcon />
                  {t('common.delete')}
                </DropdownMenuItem>
              </DropdownMenuGroup>
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
      </div>

      <div className="flex flex-col overflow-hidden rounded-2xl border border-border bg-card/75 text-foreground shadow-xs">
        {configOpen && (
          <div className="border-b border-border-subtle/70 bg-background/45 px-4 py-4">
            <FieldGroup className="gap-4">
              {provider.auth !== 'none' && (
                <Field data-invalid={fieldError?.field === 'key' ? 'true' : undefined}>
                  <div className="flex items-center justify-between gap-2">
                    <FieldLabel htmlFor={`${uid}-key`}>{t('settings.apiKey')}</FieldLabel>
                    <div className="flex items-center gap-3">
                      <span className="text-xs text-muted-foreground">
                        {protocolLabel(provider.protocol)}
                      </span>
                      {keyUrl && (
                        <Button
                          type="button"
                          variant="link"
                          size="sm"
                          className="h-auto p-0 text-xs"
                          onClick={() => void openUrl(keyUrl)}
                        >
                          {t('settings.createAKey')}
                          <ExternalLinkIcon data-icon="inline-end" />
                        </Button>
                      )}
                    </div>
                  </div>
                  <KeyReveal
                    id={`${uid}-key`}
                    label={t('settings.apiKey')}
                    mode="hold"
                    copyable
                    hideAfter={5000}
                    prefix={3}
                    suffix={4}
                    width="100%"
                    radius={16}
                    value={apiKey}
                    onChange={(e) => setApiKey(e.target.value)}
                    disabled={saving === 'key'}
                    aria-invalid={fieldError?.field === 'key' ? 'true' : undefined}
                    onBlur={saveKey}
                    onKeyDown={(e) => onEnter(e, saveKey)}
                  />
                  {fieldError?.field === 'key' && <FieldError>{fieldError.message}</FieldError>}
                </Field>
              )}

              <div className="grid gap-3 sm:grid-cols-[minmax(0,1fr)_13rem]">
                <Field data-invalid={fieldError?.field === 'endpoint' ? 'true' : undefined}>
                  <FieldLabel htmlFor={`${uid}-endpoint`}>{t('settings.apiUrl')}</FieldLabel>
                  <Input
                    id={`${uid}-endpoint`}
                    className="h-8 bg-background/70 font-mono text-xs"
                    spellCheck={false}
                    autoComplete="off"
                    value={endpoint}
                    onChange={(e) => setEndpoint(e.target.value)}
                    disabled={saving === 'endpoint'}
                    aria-invalid={fieldError?.field === 'endpoint' ? 'true' : undefined}
                    onBlur={saveEndpoint}
                    onKeyDown={(e) => onEnter(e, saveEndpoint)}
                  />
                  {fieldError?.field === 'endpoint' && <FieldError>{fieldError.message}</FieldError>}
                </Field>

                <Field data-invalid={fieldError?.field === 'protocol' ? 'true' : undefined}>
                  <FieldLabel htmlFor={`${uid}-protocol`}>{t('settings.protocol')}</FieldLabel>
                  <Select
                    value={provider.protocol}
                    onValueChange={(value) => {
                      if (value && value !== provider.protocol) {
                        void save('protocol', providerFieldPatch({ protocol: value }))
                      }
                    }}
                    disabled={saving === 'protocol'}
                  >
                    <SelectTrigger id={`${uid}-protocol`} className="h-8 w-full bg-background/70 text-xs">
                      {protocolLabel(provider.protocol)}
                    </SelectTrigger>
                    <SelectContent>
                      <SelectGroup>
                        {PROTOCOL_OPTIONS.map((option) => (
                          <SelectItem key={option.value} value={option.value}>
                            {option.label}
                          </SelectItem>
                        ))}
                      </SelectGroup>
                    </SelectContent>
                  </Select>
                  {fieldError?.field === 'protocol' && <FieldError>{fieldError.message}</FieldError>}
                </Field>
              </div>
            </FieldGroup>
          </div>
        )}

        {toggleError && (
          <p role="alert" className="border-b border-border-subtle/70 px-4 py-2 text-xs text-destructive">
            {toggleError}
          </p>
        )}

        {shownModels.length > 0 ? (
          <ItemGroup
            className="gap-0 has-data-[size=sm]:gap-0"
            aria-label={t('settings.modelsOf', { title })}
          >
            {shownModels.map((model, index) => (
              <Fragment key={model.id}>
                {index > 0 && <ItemSeparator className="my-0" />}
                <ModelRow
                  model={model}
                  catalogModel={findCatalogModelForView(catalogProvider, model)}
                  providerLogo={provider.logo}
                  providerName={title}
                  test={tests[model.id] ?? null}
                  lastTest={lastTests[model.id] ?? null}
                  busy={toggling === model.id}
                  onTest={() => void test(model)}
                  onEdit={() => onEditModel(model)}
                  onDelete={() => onDeleteModel(model)}
                  onToggle={(enabled) => void toggle(model, enabled)}
                />
              </Fragment>
            ))}
          </ItemGroup>
        ) : (
          <p className="px-4 py-4 text-ui text-muted-foreground">
            {t('settings.noModelForThisProvider')}
          </p>
        )}
      </div>

      {catalogProvider && onAddFromCatalog && (
        <CatalogModelsDialog
          open={catalogOpen}
          onOpenChange={setCatalogOpen}
          catalogProvider={catalogProvider}
          existingModels={provider.models}
          onAdd={(ids) => onAddFromCatalog(catalogProvider, ids)}
        />
      )}
    </section>
  )
}

function CatalogModelsDialog({
  open,
  onOpenChange,
  catalogProvider,
  existingModels,
  onAdd,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  catalogProvider: CatalogProviderView
  existingModels: ModelView[]
  onAdd: (selectedIds: string[]) => Promise<WriteOutcome>
}) {
  const [query, setQuery] = useState('')
  const [selectedIds, setSelectedIds] = useState<Set<string>>(() => new Set())
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const locale = localeTag()

  const missingModels = useMemo(() => {
    const existing = new Set<string>()
    for (const m of existingModels) {
      existing.add(m.api_model)
      existing.add(m.id)
    }
    return catalogProvider.models.filter((m) => !existing.has(m.id))
  }, [catalogProvider.models, existingModels])

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    if (!q) return missingModels
    return missingModels.filter(
      (m) =>
        m.id.toLowerCase().includes(q) ||
        m.name.toLowerCase().includes(q) ||
        (m.lab ?? '').toLowerCase().includes(q),
    )
  }, [missingModels, query])

  useEffect(() => {
    if (open) {
      setQuery('')
      setError(null)
      setSelectedIds(new Set(missingModels.map((m) => m.id)))
    }
  }, [open, missingModels])

  function toggle(id: string) {
    setError(null)
    setSelectedIds((prev) => {
      const next = new Set(prev)
      if (next.has(id)) next.delete(id)
      else next.add(id)
      return next
    })
  }

  async function submit() {
    if (selectedIds.size === 0 || saving) return
    setSaving(true)
    setError(null)
    const ids = missingModels.filter((m) => selectedIds.has(m.id)).map((m) => m.id)
    const outcome = await onAdd(ids)
    setSaving(false)
    if (outcome.ok) {
      onOpenChange(false)
    } else {
      setError(outcome.message)
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <ProviderLogo logo={catalogProvider.logo} className="size-4" />
            <span>{t('settings.addFromCatalog')}</span>
          </DialogTitle>
        </DialogHeader>

        {missingModels.length === 0 ? (
          <p className="text-sm text-muted-foreground">{t('settings.allCatalogModelsAdded')}</p>
        ) : (
          <div className="flex flex-col gap-3">
            <div className="relative">
              <SearchIcon className="pointer-events-none absolute top-2.5 left-2.5 size-3.5 text-muted-foreground" />
              <Input
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t('settings.searchCatalogModels')}
                className="h-8 pl-8 text-xs"
              />
            </div>

            <ScrollArea className="h-64 pr-2">
              <div className="flex flex-col gap-1.5">
                {filtered.map((model) => {
                  const checked = selectedIds.has(model.id)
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
                        onCheckedChange={() => toggle(model.id)}
                        className="mt-0.5"
                      />
                      <div className="flex min-w-0 flex-1 flex-col gap-1">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <ProviderLogo logo={catalogProvider.logo} className="size-3.5" />
                          <span className="truncate text-xs font-medium text-foreground">
                            {model.name}
                          </span>
                        </div>
                        <div className="flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground">
                          <Badge variant="outline" className="tabular-nums">
                            {compactCount(model.context_window || model.max_input_tokens, locale)}
                          </Badge>
                          <ModalityBadges
                            input={model.input_modalities}
                            output={model.output_modalities}
                          />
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
          </div>
        )}

        {error && (
          <p role="alert" className="text-xs text-destructive">
            {error}
          </p>
        )}

        <DialogFooter>
          <Button type="button" variant="ghost" size="sm" onClick={() => onOpenChange(false)}>
            {t('common.cancel')}
          </Button>
          {missingModels.length > 0 && (
            <Button
              type="button"
              size="sm"
              disabled={selectedIds.size === 0 || saving}
              onClick={() => void submit()}
            >
              {saving && <Spinner />}
              {t('settings.addSelectedModels', { count: selectedIds.size })}
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

export default ProviderDetail

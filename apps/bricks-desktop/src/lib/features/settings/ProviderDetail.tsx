// The right column of « Modèles »: one provider, edited in place. Its URL, API format and key
// are saved when they change (a field leaves or Enter), then come its models: test, edit,
// delete and the switch that offers each one in the model lists.
import { Fragment, useEffect, useId, useMemo, useState, type KeyboardEvent } from 'react'
import { openUrl } from '@tauri-apps/api/opener'
import {
  EllipsisIcon,
  ExternalLinkIcon,
  LibraryIcon,
  PencilIcon,
  PlusIcon,
  SearchIcon,
  TrashIcon,
} from 'lucide-react'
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
import {
  PasswordInput,
  PasswordInputGroup,
  PasswordInputInput,
  PasswordInputTrigger,
} from '$lib/components/ui/password-input'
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
import ProviderLogo from './ProviderLogo'
import {
  KEY_URLS,
  PROTOCOL_OPTIONS,
  displayName,
  findCatalogModelForView,
  keyProblem,
  modelCountLabel,
  protocolLabel,
  providerFieldPatch,
  type WriteOutcome,
} from './models'
import { compactCount } from './usage'

export interface ProviderDetailProps {
  provider: ProviderView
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

  // The fields start from the file and follow it (another window, a conflict reload); what is
  // typed stays until it is saved or the field leaves.
  const savedEndpoint = provider.endpoint
  const savedKey = provider.api_key ?? ''
  const [endpoint, setEndpoint] = useState(savedEndpoint)
  const [apiKey, setApiKey] = useState(savedKey)
  const [revealed, setRevealed] = useState(false)
  const [saving, setSaving] = useState<'endpoint' | 'protocol' | 'key' | null>(null)
  const [fieldError, setFieldError] = useState<{
    field: 'endpoint' | 'protocol' | 'key'
    message: string
  } | null>(null)
  const [toggling, setToggling] = useState<string | null>(null)
  const [toggleError, setToggleError] = useState<string | null>(null)
  const [tests, setTests] = useState<Record<string, ModelTest>>({})

  useEffect(() => {
    setEndpoint(savedEndpoint)
  }, [savedEndpoint])

  useEffect(() => {
    setApiKey(savedKey)
  }, [savedKey])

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
    // A provider that needs a key keeps one: clearing the field restores it.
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
    setTests((prev) => ({ ...prev, [model.id]: { state: 'running' } }))
    try {
      const ms = await modelTest(provider.id, model.id)
      setTests((prev) => ({ ...prev, [model.id]: { state: 'passed', ms } }))
    } catch (e) {
      setTests((prev) => ({
        ...prev,
        [model.id]: { state: 'failed', error: resolveChatError(errorMessage(e)).message },
      }))
    }
  }

  return (
    <section className="flex flex-col gap-5" aria-labelledby={`${uid}-name`}>
      <header className="flex items-center gap-2.5">
        <ProviderLogo logo={provider.logo} className="size-6" />
        <h4 id={`${uid}-name`} className="min-w-0 flex-1 truncate text-base font-semibold text-foreground">
          {title}
        </h4>
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button
              variant="ghost"
              size="icon-sm"
              className="text-muted-foreground"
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
      </header>

      <FieldGroup>
        <Field data-invalid={fieldError?.field === 'endpoint' ? 'true' : undefined}>
          <FieldLabel htmlFor={`${uid}-endpoint`}>{t('settings.apiUrl')}</FieldLabel>
          <Input
            id={`${uid}-endpoint`}
            className="font-mono"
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
            <SelectTrigger id={`${uid}-protocol`} className="w-full">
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

        {provider.auth !== 'none' && (
          <Field data-invalid={fieldError?.field === 'key' ? 'true' : undefined}>
            <div className="flex items-center justify-between gap-2">
              <FieldLabel htmlFor={`${uid}-key`}>{t('settings.apiKey')}</FieldLabel>
              {keyUrl && (
                <Button
                  type="button"
                  variant="link"
                  size="sm"
                  className="h-auto p-0"
                  onClick={() => void openUrl(keyUrl)}
                >
                  {t('settings.createAKey')}
                  <ExternalLinkIcon data-icon="inline-end" />
                </Button>
              )}
            </div>
            <PasswordInput visible={revealed} onVisibleChange={setRevealed}>
              <PasswordInputGroup>
                <PasswordInputInput
                  id={`${uid}-key`}
                  className={cn(!revealed && 'text-muted-foreground')}
                  value={apiKey}
                  onChange={(e) => setApiKey(e.target.value)}
                  disabled={saving === 'key'}
                  aria-invalid={fieldError?.field === 'key' ? 'true' : undefined}
                  onBlur={saveKey}
                  onKeyDown={(e) => onEnter(e, saveKey)}
                />
                <PasswordInputTrigger />
              </PasswordInputGroup>
            </PasswordInput>
            {fieldError?.field === 'key' && <FieldError>{fieldError.message}</FieldError>}
          </Field>
        )}
      </FieldGroup>

      <div className="flex flex-col gap-2">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-baseline gap-2">
            <h5 className="text-ui text-muted-foreground">{t('settings.models')}</h5>
            <span className="text-xs text-muted-foreground tabular-nums">
              {modelCountLabel(provider.models.length)}
            </span>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            {catalogProvider && onAddFromCatalog && (
              <CatalogModelsAddButton
                catalogProvider={catalogProvider}
                existingModels={provider.models}
                onAdd={(ids) => onAddFromCatalog(catalogProvider, ids)}
              />
            )}
            <Button
              variant="outline"
              size="sm"
              aria-label={t('settings.addAModelTo', { title })}
              onClick={onAddModel}
            >
              <PlusIcon data-icon="inline-start" />
              {t('settings.addAModel')}
            </Button>
          </div>
        </div>

        {toggleError && (
          <p role="alert" className="text-ui text-destructive">
            {toggleError}
          </p>
        )}

        {provider.models.length > 0 && (
          <ItemGroup
            className="gap-0 rounded-lg border border-border has-data-[size=sm]:gap-0"
            aria-label={t('settings.modelsOf', { title })}
          >
            {provider.models.map((model, index) => (
              <Fragment key={model.id}>
                {index > 0 && <ItemSeparator className="my-0" />}
                <ModelRow
                  model={model}
                  catalogModel={findCatalogModelForView(catalogProvider, model)}
                  providerLogo={provider.logo}
                  providerName={title}
                  test={tests[model.id] ?? null}
                  busy={toggling === model.id}
                  onTest={() => void test(model)}
                  onEdit={() => onEditModel(model)}
                  onDelete={() => onDeleteModel(model)}
                  onToggle={(enabled) => void toggle(model, enabled)}
                />
              </Fragment>
            ))}
          </ItemGroup>
        )}
      </div>
    </section>
  )
}

function CatalogModelsAddButton({
  catalogProvider,
  existingModels,
  onAdd,
}: {
  catalogProvider: CatalogProviderView
  existingModels: ModelView[]
  onAdd: (selectedIds: string[]) => Promise<WriteOutcome>
}) {
  const [open, setOpen] = useState(false)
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

  function handleOpenChange(next: boolean) {
    setOpen(next)
    if (next) {
      setQuery('')
      setError(null)
      setSelectedIds(new Set(missingModels.map((m) => m.id)))
    }
  }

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
      setOpen(false)
    } else {
      setError(outcome.message)
    }
  }

  return (
    <>
      <Button type="button" variant="outline" size="sm" onClick={() => handleOpenChange(true)}>
        <LibraryIcon data-icon="inline-start" />
        {t('settings.addFromCatalog')}
      </Button>

      <Dialog open={open} onOpenChange={handleOpenChange}>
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
                            <ProviderLogo
                              logo={model.lab_logo ?? catalogProvider.logo}
                              className="size-3.5"
                            />
                            <span className="truncate text-xs font-medium text-foreground">
                              {model.name}
                            </span>
                            <span className="font-mono text-xs text-muted-foreground">
                              {model.id}
                            </span>
                          </div>
                          <div className="flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground">
                            {model.release_date && <span>{model.release_date}</span>}
                            <Badge variant="outline">
                              {compactCount(model.context_window || model.max_input_tokens, locale)}
                            </Badge>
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
            <Button type="button" variant="ghost" size="sm" onClick={() => setOpen(false)}>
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
    </>
  )
}

export default ProviderDetail

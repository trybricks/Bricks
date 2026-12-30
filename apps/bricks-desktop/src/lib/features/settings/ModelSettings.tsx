// « Modèles » of the settings: a single vertical flow of Bricks SettingsGroup cards (one per
// provider, or a flat sortable list of all models), with a search bar, view toggle, and a right-side
// Sheet to add native or custom providers. Reads and writes the providers file through the IPC.
import { Fragment, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react'
import { LayoutListIcon, PlusIcon, Rows3Icon, SearchIcon, TriangleAlertIcon } from 'lucide-react'
import { RefreshCWIcon, useIconHover, type RefreshCWIconHandle } from '$lib/components/icons'
import { Alert, AlertDescription } from '$lib/components/ui/alert'
import { Button } from '$lib/components/ui/button'
import { Input } from '$lib/components/ui/input'
import { ItemGroup, ItemSeparator } from '$lib/components/ui/item'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from '$lib/components/ui/sheet'
import { ToggleGroup, ToggleGroupItem } from '$lib/components/ui/toggle-group'
import { t, useLanguage } from '$lib/i18n/i18n'
import type { CatalogProviderView } from '$lib/ipc/bindings/CatalogProviderView'
import type { ModelPatch } from '$lib/ipc/bindings/ModelPatch'
import type { ModelView } from '$lib/ipc/bindings/ModelView'
import type { ProviderPatch } from '$lib/ipc/bindings/ProviderPatch'
import type { ProviderTemplate } from '$lib/ipc/bindings/ProviderTemplate'
import type { ProviderView } from '$lib/ipc/bindings/ProviderView'
import type { ProvidersFile } from '$lib/ipc/bindings/ProvidersFile'
import {
  errorMessage,
  modelCreate,
  modelDelete,
  modelTest,
  modelUpdate,
  providerAddCatalogModels,
  providerCreate,
  providerCreateFromTemplate,
  providerDelete,
  providerTemplates,
  providerUpdate,
  providersConfig,
  providersFillMissingPrices,
} from '$lib/ipc/client'
import { app } from '$lib/state/app'
import { catalogStore } from '$lib/state/catalog'
import { cn } from '$lib/utils'
import { resolveChatError } from '../conversation/chat-error'
import DeleteDialog from './DeleteDialog'
import ModelFormDialog from './ModelFormDialog'
import ModelRow, { type ModelTest } from './ModelRow'
import ProviderDetail from './ProviderDetail'
import ProviderFormDialog from './ProviderFormDialog'
import ProviderTemplatePicker from './ProviderTemplatePicker'
import {
  CONFLICT_MESSAGE,
  displayName,
  enabledPatch,
  findCatalogModelForView,
  findCatalogProviderForView,
  providerDeletionDetail,
  providerGroups,
  unpricedModels,
  writeFailure,
  type WriteOutcome,
} from './models'

const PING_VISIBLE_MS = 3_500

type ViewMode = 'grouped' | 'flat'

type DialogState =
  | { kind: 'create-provider'; notice?: string }
  | { kind: 'create-model'; provider: ProviderView; notice?: string }
  | { kind: 'edit-provider'; provider: ProviderView; notice?: string }
  | { kind: 'edit-model'; provider: ProviderView; model: ModelView; notice?: string }
  | { kind: 'delete-provider'; provider: ProviderView; notice?: string }
  | { kind: 'delete-model'; provider: ProviderView; model: ModelView; notice?: string }

export function ModelSettings() {
  useLanguage()
  const [file, setFile] = useState<ProvidersFile | null>(null)
  const fileRef = useRef<ProvidersFile | null>(null)
  const [loading, setLoading] = useState(false)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [dialog, setDialog] = useState<DialogState | null>(null)
  const dialogRef = useRef<DialogState | null>(null)
  const [dialogKey, setDialogKey] = useState(0)
  const [pageNotice, setPageNotice] = useState<string | null>(null)

  const [addingOpen, setAddingOpen] = useState(false)
  const [viewMode, setViewMode] = useState<ViewMode>('grouped')
  const [query, setQuery] = useState('')
  const [templates, setTemplates] = useState<ProviderTemplate[] | null>(null)
  const [templatesError, setTemplatesError] = useState<string | null>(null)
  const [filling, setFilling] = useState(false)
  const [fillError, setFillError] = useState<string | null>(null)

  // Flat-view ephemeral ping state (mirrors ProviderDetail).
  const [flatTests, setFlatTests] = useState<Record<string, ModelTest | null>>({})
  const [flatLastTests, setFlatLastTests] = useState<Record<string, ModelTest>>({})
  const [flatToggling, setFlatToggling] = useState<string | null>(null)
  const flatPingTimersRef = useRef<Record<string, ReturnType<typeof setTimeout>>>({})

  const refreshHover = useIconHover<RefreshCWIconHandle>()
  const retryHover = useIconHover<RefreshCWIconHandle>()
  const retryInvalidHover = useIconHover<RefreshCWIconHandle>()
  const writesRef = useRef<Promise<unknown>>(Promise.resolve())

  useEffect(() => {
    const timers = flatPingTimersRef.current
    return () => {
      for (const timer of Object.values(timers)) clearTimeout(timer)
    }
  }, [])

  const updateFile = useCallback((next: ProvidersFile | null) => {
    fileRef.current = next
    setFile(next)
  }, [])

  const updateDialog = useCallback((next: DialogState | null) => {
    dialogRef.current = next
    setDialog(next)
    if (next !== null) setDialogKey((k) => k + 1)
  }, [])

  const providers = useMemo(() => {
    const list = file?.providers ?? []
    return providerGroups(list).flatMap((g) => g.providers)
  }, [file?.providers])

  const unpriced = unpricedModels(providers)
  const catalog = useSyncExternalStore(
    (cb) => catalogStore.subscribe(cb),
    () => catalogStore.state,
  )
  const refreshingCatalog = useSyncExternalStore(
    (cb) => catalogStore.subscribe(cb),
    () => catalogStore.refreshing,
  )

  const filteredGroups = useMemo(() => {
    const q = query.trim().toLowerCase()
    return providers
      .map((provider) => {
        const catalogProvider = findCatalogProviderForView(catalog?.providers, provider)
        const pName = displayName(provider.name, provider.id)
        const models = provider.models.filter((model) => {
          if (!q) return true
          const cm = findCatalogModelForView(catalogProvider, model)
          return (
            displayName(model.name, model.id).toLowerCase().includes(q) ||
            model.api_model.toLowerCase().includes(q) ||
            pName.toLowerCase().includes(q) ||
            (cm?.lab ?? '').toLowerCase().includes(q)
          )
        })
        return { provider, catalogProvider, models }
      })
      .filter(({ provider, models }) => {
        if (!q) return true
        return (
          models.length > 0 ||
          displayName(provider.name, provider.id).toLowerCase().includes(q)
        )
      })
  }, [providers, catalog?.providers, query])

  const flatRows = useMemo(
    () =>
      filteredGroups.flatMap(({ provider, catalogProvider, models }) =>
        models.map((model) => ({ provider, catalogProvider, model })),
      ),
    [filteredGroups],
  )

  const loadTemplates = useCallback(async () => {
    try {
      const next = await providerTemplates()
      setTemplates(next)
      setTemplatesError(null)
    } catch (e) {
      setTemplatesError(errorMessage(e))
    }
  }, [])

  const load = useCallback(async (): Promise<boolean> => {
    setLoading(true)
    try {
      const next = await providersConfig()
      updateFile(next)
      setLoadError(null)
      return true
    } catch (e) {
      setLoadError(errorMessage(e))
      return false
    } finally {
      setLoading(false)
    }
  }, [updateFile])

  useEffect(() => {
    void load()
    void loadTemplates()
    void catalogStore.ensureLoaded()
  }, [load, loadTemplates])

  function openDialog(next: DialogState) {
    setPageNotice(null)
    updateDialog(next)
  }

  function closeDialog() {
    updateDialog(null)
  }

  const reopenAfterConflict = useCallback(async () => {
    const open = dialogRef.current
    const reloaded = await load()
    const fresh = fileRef.current
    if (!open) return
    if (!reloaded || !fresh) {
      updateDialog(null)
      return
    }
    if (open.kind === 'create-provider') return
    const provider = fresh.providers.find((p) => p.id === open.provider.id)
    if (!provider) {
      updateDialog(null)
      setPageNotice(
        t('settings.providerNoLongerExistsInThe', {
          id: displayName(open.provider.name, open.provider.id),
        }),
      )
      return
    }
    if (open.kind === 'create-model') return
    if (open.kind === 'edit-provider' || open.kind === 'delete-provider') {
      updateDialog({ kind: open.kind, provider, notice: CONFLICT_MESSAGE() })
      return
    }
    const model = provider.models.find((m) => m.id === open.model.id)
    if (!model) {
      updateDialog(null)
      setPageNotice(
        t('settings.modelNoLongerExistsInThe', {
          id: displayName(open.model.name, open.model.id),
        }),
      )
      return
    }
    updateDialog({ kind: open.kind, provider, model, notice: CONFLICT_MESSAGE() })
  }, [load, updateDialog])

  const writeNow = useCallback(
    async (run: (revision: string) => Promise<ProvidersFile>): Promise<WriteOutcome> => {
      const currentFile = fileRef.current
      if (!currentFile) {
        return {
          ok: false,
          message: t('settings.theProvidersFileHasntBeenRead'),
          conflict: false,
        }
      }
      try {
        const nextFile = await run(currentFile.revision)
        updateFile(nextFile)
        void app.reloadModels()
        return { ok: true }
      } catch (e) {
        const outcome = writeFailure(e)
        if (!outcome.ok && outcome.conflict) await reopenAfterConflict()
        return outcome
      }
    },
    [reopenAfterConflict, updateFile],
  )

  function write(run: (revision: string) => Promise<ProvidersFile>): Promise<WriteOutcome> {
    const next = writesRef.current.then(() => writeNow(run))
    writesRef.current = next
    return next
  }

  async function createFromTemplate(
    template: ProviderTemplate,
    apiKey: string,
    selectedModelIds?: string[],
  ): Promise<string | null> {
    const outcome = await write((revision) =>
      providerCreateFromTemplate(
        template.id,
        apiKey === '' ? null : apiKey,
        revision,
        selectedModelIds,
      ),
    )
    if (!outcome.ok) return outcome.message
    setAddingOpen(false)
    return null
  }

  function addCatalogModels(
    provider: ProviderView,
    catalogProvider: CatalogProviderView,
    selectedIds: string[],
  ): Promise<WriteOutcome> {
    return write((revision) =>
      providerAddCatalogModels(provider.id, catalogProvider.id, selectedIds, revision),
    )
  }

  async function fillMissingPrices() {
    if (filling) return
    setFilling(true)
    const outcome = await write((revision) => providersFillMissingPrices(revision))
    setFilling(false)
    setFillError(outcome.ok ? null : outcome.message)
  }

  function saveProvider(provider: ProviderView, patch: ProviderPatch): Promise<WriteOutcome> {
    return write((revision) => providerUpdate(provider.id, patch, revision))
  }

  function saveModel(
    provider: ProviderView,
    model: ModelView,
    patch: ModelPatch,
  ): Promise<WriteOutcome> {
    return write((revision) => modelUpdate(provider.id, model.id, patch, revision))
  }

  function createProvider(id: string, patch: ProviderPatch): Promise<WriteOutcome> {
    return write((revision) => providerCreate(id, patch, revision))
  }

  function createModel(
    provider: ProviderView,
    id: string,
    patch: ModelPatch,
  ): Promise<WriteOutcome> {
    return write((revision) => modelCreate(provider.id, id, patch, revision))
  }

  function removeProvider(provider: ProviderView): Promise<WriteOutcome> {
    return write((revision) => providerDelete(provider.id, revision))
  }

  function removeModel(provider: ProviderView, model: ModelView): Promise<WriteOutcome> {
    return write((revision) => modelDelete(provider.id, model.id, revision))
  }

  async function testFlatModel(provider: ProviderView, model: ModelView) {
    const key = model.selection
    const prevTimer = flatPingTimersRef.current[key]
    if (prevTimer) clearTimeout(prevTimer)
    setFlatTests((prev) => ({ ...prev, [key]: { state: 'running' } }))
    let result: ModelTest
    try {
      const ms = await modelTest(provider.id, model.id)
      result = { state: 'passed', ms }
    } catch (e) {
      result = { state: 'failed', error: resolveChatError(errorMessage(e)).message }
    }
    setFlatTests((prev) => ({ ...prev, [key]: result }))
    setFlatLastTests((prev) => ({ ...prev, [key]: result }))
    flatPingTimersRef.current[key] = setTimeout(() => {
      setFlatTests((prev) => ({ ...prev, [key]: null }))
      delete flatPingTimersRef.current[key]
    }, PING_VISIBLE_MS)
  }

  async function toggleFlatModel(provider: ProviderView, model: ModelView, enabled: boolean) {
    setFlatToggling(model.selection)
    await saveModel(provider, model, enabledPatch(enabled))
    setFlatToggling(null)
  }

  function openAddProviderSheet() {
    setAddingOpen(true)
    if (!templates) void loadTemplates()
  }

  return (
    <div className="flex flex-col gap-5">
      {pageNotice && (
        <p role="alert" className="text-ui text-pretty text-destructive">
          {pageNotice}
        </p>
      )}

      {!file ? (
        loadError ? (
          <Alert variant="destructive" className="rounded-2xl">
            <TriangleAlertIcon aria-hidden="true" />
            <AlertDescription className="flex flex-col items-start gap-3">
              <p>{t('settings.couldNotReadTheProviders', { loadError })}</p>
              <Button
                variant="outline"
                size="sm"
                onMouseEnter={retryHover.onMouseEnter}
                onMouseLeave={retryHover.onMouseLeave}
                onClick={() => void load()}
                disabled={loading}
              >
                <RefreshCWIcon ref={retryHover.ref} aria-hidden="true" />
                {t('common.retry')}
              </Button>
            </AlertDescription>
          </Alert>
        ) : (
          <p role="status" className="text-ui text-muted-foreground">
            {t('settings.readingProviders')}
          </p>
        )
      ) : (
        <>
          <div className="flex flex-wrap items-center gap-2">
            <div className="relative min-w-48 flex-1">
              <SearchIcon
                className="pointer-events-none absolute top-1/2 left-3 size-3.5 -translate-y-1/2 text-muted-foreground"
                aria-hidden="true"
              />
              <Input
                type="search"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t('settings.modelsSearchPlaceholder')}
                aria-label={t('settings.modelsSearchPlaceholder')}
                className="h-9 rounded-xl bg-background/70 pl-9 text-xs"
              />
            </div>

            <ToggleGroup
              type="single"
              size="sm"
              variant="outline"
              value={viewMode}
              onValueChange={(next) => {
                if (next === 'grouped' || next === 'flat') setViewMode(next)
              }}
              aria-label={t('settings.models')}
            >
              <ToggleGroupItem
                value="grouped"
                aria-label={t('settings.viewByProvider')}
                title={t('settings.viewByProvider')}
              >
                <Rows3Icon className="size-3.5" aria-hidden="true" />
              </ToggleGroupItem>
              <ToggleGroupItem
                value="flat"
                aria-label={t('settings.viewFlatList')}
                title={t('settings.viewFlatList')}
              >
                <LayoutListIcon className="size-3.5" aria-hidden="true" />
              </ToggleGroupItem>
            </ToggleGroup>

            <Button
              variant="outline"
              size="icon-sm"
              className="rounded-xl"
              aria-label={t('common.refresh')}
              onMouseEnter={refreshHover.onMouseEnter}
              onMouseLeave={refreshHover.onMouseLeave}
              onClick={() => void load()}
              disabled={loading}
            >
              <RefreshCWIcon ref={refreshHover.ref} className={cn(loading && 'animate-spin')} />
            </Button>

            <Button size="sm" className="rounded-xl" onClick={openAddProviderSheet}>
              <PlusIcon data-icon="inline-start" />
              {t('common.add')}
            </Button>
          </div>

          {loadError && (
            <p role="alert" className="text-ui text-pretty text-destructive">
              {t('settings.couldNotReload', { loadError })}
            </p>
          )}

          {file.error && (
            <Alert variant="destructive" className="rounded-2xl">
              <TriangleAlertIcon aria-hidden="true" />
              <AlertDescription className="flex flex-col items-start gap-3">
                <p>{t('settings.theProvidersFileIsInvalid', { error: file.error })}</p>
                <Button
                  variant="outline"
                  size="sm"
                  onMouseEnter={retryInvalidHover.onMouseEnter}
                  onMouseLeave={retryInvalidHover.onMouseLeave}
                  onClick={() => void load()}
                  disabled={loading}
                >
                  <RefreshCWIcon ref={retryInvalidHover.ref} aria-hidden="true" />
                  {t('common.retry')}
                </Button>
              </AlertDescription>
            </Alert>
          )}

          {unpriced > 0 && (
            <Alert variant="warning" role="status" className="rounded-2xl">
              <TriangleAlertIcon aria-hidden="true" />
              <AlertDescription className="flex flex-wrap items-center gap-3">
                <p className="flex-1">{t('settings.modelsWithoutCosts', { count: unpriced })}</p>
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => void fillMissingPrices()}
                  disabled={filling}
                >
                  {t('settings.setTheMissingCostsTo0')}
                </Button>
                {fillError && (
                  <p role="alert" className="w-full text-destructive">
                    {fillError}
                  </p>
                )}
              </AlertDescription>
            </Alert>
          )}

          {providers.length === 0 ? (
            <div className="flex flex-col items-center justify-center gap-3 rounded-2xl border border-dashed border-border bg-card/50 px-6 py-12 text-center">
              <p className="text-sm font-medium text-foreground">{t('settings.addAProvider')}</p>
              <p className="text-xs text-muted-foreground">{t('settings.addProviderSubtitle')}</p>
              <Button size="sm" className="mt-1 rounded-xl" onClick={openAddProviderSheet}>
                <PlusIcon data-icon="inline-start" />
                {t('settings.addAProvider')}
              </Button>
            </div>
          ) : filteredGroups.length === 0 ? (
            <div className="rounded-2xl border border-dashed border-border px-6 py-10 text-center text-xs text-muted-foreground">
              {t('settings.noMatchingModelsOrProviders')}
            </div>
          ) : viewMode === 'grouped' ? (
            <div className="flex flex-col gap-6">
              {filteredGroups.map(({ provider, catalogProvider, models }) => (
                <ProviderDetail
                  key={provider.id}
                  provider={provider}
                  models={query.trim() ? models : provider.models}
                  catalogProvider={catalogProvider}
                  onSave={(patch) => saveProvider(provider, patch)}
                  onToggleModel={(model, enabled) =>
                    saveModel(provider, model, enabledPatch(enabled))
                  }
                  onEditProvider={() => openDialog({ kind: 'edit-provider', provider })}
                  onDeleteProvider={() => openDialog({ kind: 'delete-provider', provider })}
                  onEditModel={(model) => openDialog({ kind: 'edit-model', provider, model })}
                  onDeleteModel={(model) => openDialog({ kind: 'delete-model', provider, model })}
                  onAddModel={() => openDialog({ kind: 'create-model', provider })}
                  onAddFromCatalog={(cp, ids) => addCatalogModels(provider, cp, ids)}
                />
              ))}
            </div>
          ) : (
            <section className="flex flex-col gap-2.5">
              <div className="flex items-center justify-between px-1 text-xs text-muted-foreground">
                <span className="font-semibold tracking-wide uppercase tabular-nums">
                  {t('settings.modelCount', { count: flatRows.length })}
                </span>
                <span className="hidden pr-28 lg:inline">
                  {t('settings.inputOutputPerMHeader')}
                </span>
              </div>
              <div className="overflow-hidden rounded-2xl border border-border bg-card/75 shadow-xs">
                <ItemGroup className="gap-0 has-data-[size=sm]:gap-0">
                  {flatRows.map(({ provider, catalogProvider, model }, index) => (
                    <Fragment key={model.selection}>
                      {index > 0 && <ItemSeparator className="my-0" />}
                      <ModelRow
                        model={model}
                        catalogModel={findCatalogModelForView(catalogProvider, model)}
                        providerLogo={provider.logo}
                        providerName={displayName(provider.name, provider.id)}
                        showProvider
                        test={flatTests[model.selection] ?? null}
                        lastTest={flatLastTests[model.selection] ?? null}
                        busy={flatToggling === model.selection}
                        onTest={() => void testFlatModel(provider, model)}
                        onEdit={() => openDialog({ kind: 'edit-model', provider, model })}
                        onDelete={() => openDialog({ kind: 'delete-model', provider, model })}
                        onToggle={(enabled) => void toggleFlatModel(provider, model, enabled)}
                      />
                    </Fragment>
                  ))}
                </ItemGroup>
              </div>
            </section>
          )}
        </>
      )}

      <Sheet open={addingOpen} onOpenChange={setAddingOpen}>
        <SheetContent side="right" className="flex w-full flex-col gap-0 p-0 sm:max-w-lg">
          <SheetHeader className="shrink-0 border-b border-border px-5 py-4 pr-12">
            <SheetTitle className="text-sm">{t('settings.addAProvider')}</SheetTitle>
            <SheetDescription className="text-xs">
              {t('settings.addProviderSubtitle')}
            </SheetDescription>
          </SheetHeader>
          <ScrollArea className="min-h-0 flex-1">
            <div className="p-5">
              <ProviderTemplatePicker
                templates={templates ?? []}
                configuredProviders={providers}
                catalog={catalog}
                refreshingCatalog={refreshingCatalog}
                onRefreshCatalog={() => void catalogStore.refresh()}
                loadError={templatesError}
                canGoBack={false}
                onBack={() => setAddingOpen(false)}
                onCustom={() => {
                  setAddingOpen(false)
                  openDialog({ kind: 'create-provider' })
                }}
                onCreate={createFromTemplate}
              />
            </div>
          </ScrollArea>
        </SheetContent>
      </Sheet>

      {dialog?.kind === 'create-provider' && (
        <ProviderFormDialog
          key={dialogKey}
          provider={null}
          notice={dialog.notice}
          onSave={(patch, id) => createProvider(id, patch)}
          onClose={closeDialog}
        />
      )}
      {dialog?.kind === 'create-model' && (
        <ModelFormDialog
          key={dialogKey}
          model={null}
          protocol={dialog.provider.protocol}
          providerName={displayName(dialog.provider.name, dialog.provider.id)}
          notice={dialog.notice}
          onSave={(patch, id) => createModel(dialog.provider, id, patch)}
          onClose={closeDialog}
        />
      )}
      {dialog?.kind === 'edit-provider' && (
        <ProviderFormDialog
          key={dialogKey}
          provider={dialog.provider}
          notice={dialog.notice}
          onSave={(patch) => saveProvider(dialog.provider, patch)}
          onClose={closeDialog}
        />
      )}
      {dialog?.kind === 'edit-model' && (
        <ModelFormDialog
          key={dialogKey}
          model={dialog.model}
          protocol={dialog.model.protocol ?? dialog.provider.protocol}
          providerName={displayName(dialog.provider.name, dialog.provider.id)}
          notice={dialog.notice}
          onSave={(patch) => saveModel(dialog.provider, dialog.model, patch)}
          onClose={closeDialog}
        />
      )}
      {dialog?.kind === 'delete-provider' && (
        <DeleteDialog
          key={dialogKey}
          title={t('settings.deleteProvider', {
            id: displayName(dialog.provider.name, dialog.provider.id),
          })}
          description={t('settings.theProviderLeavesBricksConfiguration', {
            target: providerDeletionDetail(dialog.provider),
          })}
          notice={dialog.notice}
          onConfirm={() => removeProvider(dialog.provider)}
          onClose={closeDialog}
        />
      )}
      {dialog?.kind === 'delete-model' && (
        <DeleteDialog
          key={dialogKey}
          title={t('settings.deleteModel2', {
            id: displayName(dialog.model.name, dialog.model.id),
          })}
          description={t('settings.theModelLeavesBricksConfiguration')}
          notice={dialog.notice}
          onConfirm={() => removeModel(dialog.provider, dialog.model)}
          onClose={closeDialog}
        />
      )}
    </div>
  )
}

export default ModelSettings

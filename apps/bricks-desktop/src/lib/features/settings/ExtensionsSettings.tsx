// Extensions: Computer Use (Cua Driver) at the top, followed by tabs to discover new
// extensions, manage MCP servers, and manage skills. On macOS, Computer Use permissions
// are those of the driver's own process, read again when the window comes back to the front.
import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react'
import {
  CircleCheckIcon,
  CircleXIcon,
  ExternalLinkIcon,
  MousePointerClickIcon,
  RotateCwIcon,
  SearchIcon,
  TriangleAlertIcon,
} from 'lucide-react'
import { RefreshCWIcon, useIconHover, type RefreshCWIconHandle } from '$lib/components/icons'
import { Alert, AlertDescription } from '$lib/components/ui/alert'
import { Button } from '$lib/components/ui/button'
import { Input } from '$lib/components/ui/input'
import { Spinner } from '$lib/components/ui/spinner'
import { Switch } from '$lib/components/ui/switch'
import { Tabs, TabsContent, TabsList, TabsTrigger } from '$lib/components/ui/tabs'
import { ExtensionCard } from '$lib/features/extensions/ExtensionCard'
import { t, useLanguage } from '$lib/i18n/i18n'
import * as ipc from '$lib/ipc/client'
import type { ExtensionInstallResult } from '$lib/ipc/bindings/ExtensionInstallResult'
import type { ExtensionSearchResultView } from '$lib/ipc/bindings/ExtensionSearchResultView'
import type { ComputerUsePermission } from '$lib/ipc/bindings/ComputerUsePermission'
import type { ComputerUseStatus } from '$lib/ipc/bindings/ComputerUseStatus'
import { app, useApp } from '$lib/state/app'
import { FocusGate } from '$lib/state/focus-gate'
import { cn } from '$lib/utils'
import McpServers from './McpServers'
import SettingsGroup from './SettingsGroup'
import SkillsSettings from './SkillsSettings'
import { computerUseLabel, permissionLabel } from './extensions'

const DIRECT_REF_PREFIX = /^(bricks|registry|github|url):/i

function isDirectReference(value: string): boolean {
  return DIRECT_REF_PREFIX.test(value)
}

const PERMISSIONS: {
  id: ComputerUsePermission
  label: string
  key: 'accessibility' | 'screen_recording'
}[] = [
  { id: 'accessibility', get label() { return t('settings.accessibility') }, key: 'accessibility' },
  { id: 'screen_recording', get label() { return t('settings.screenCapture') }, key: 'screen_recording' },
]

export function ExtensionsSettings() {
  useLanguage()
  const platform = useApp((s) => s.info?.platform)
  const computerUsePref = useApp((s) => s.prefs.computer_use_enabled)
  const cursorOverlayPref = useApp((s) => s.prefs.computer_use_cursor_overlay)

  const [status, setStatus] = useState<ComputerUseStatus | null>(null)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [restarting, setRestarting] = useState(false)
  const [checking, setChecking] = useState(false)
  const [actionError, setActionError] = useState<string | null>(null)

  const [discoverQuery, setDiscoverQuery] = useState('')
  const [appliedQuery, setAppliedQuery] = useState('')
  const [directRef, setDirectRef] = useState<string | null>(null)
  const [searchResult, setSearchResult] = useState<ExtensionSearchResultView | null>(null)
  const [searching, setSearching] = useState(false)
  const [searchError, setSearchError] = useState<string | null>(null)
  const searchSeqRef = useRef(0)

  const inFlightRef = useRef<Promise<void> | null>(null)
  const focusGateRef = useRef(new FocusGate(1_500))

  const available =
    status !== null && status.state !== 'unsupported' && status.state !== 'missing'
  /** Accessibility and Screen Recording are macOS grants. */
  const hasPermissions = platform === 'macos'
  const enabled = status?.enabled ?? computerUsePref
  const refreshHover = useIconHover<RefreshCWIconHandle>()

  const refresh = useCallback((): Promise<void> => {
    if (inFlightRef.current) return inFlightRef.current
    setChecking(true)
    const run = (async () => {
      try {
        const next = await ipc.computerUseStatus()
        setStatus(next)
        setLoadError(null)
      } catch (e) {
        setLoadError(ipc.errorMessage(e))
      } finally {
        setChecking(false)
        inFlightRef.current = null
      }
    })()
    inFlightRef.current = run
    return run
  }, [])

  async function setEnabled(on: boolean) {
    setBusy(true)
    setActionError(null)
    try {
      const next = await ipc.computerUseSetEnabled(on)
      setStatus(next)
      app.noteComputerUse(next.enabled)
    } catch (e) {
      setActionError(ipc.errorMessage(e))
    } finally {
      setBusy(false)
    }
  }

  async function restart() {
    setBusy(true)
    setRestarting(true)
    setActionError(null)
    try {
      const next = await ipc.computerUseRestart()
      setStatus(next)
    } catch (e) {
      setActionError(ipc.errorMessage(e))
    } finally {
      setRestarting(false)
      setBusy(false)
    }
  }

  async function fixDuplicates() {
    setBusy(true)
    setActionError(null)
    try {
      const next = await ipc.computerUseFixDuplicates()
      setStatus(next)
    } catch (e) {
      setActionError(ipc.errorMessage(e))
    } finally {
      setBusy(false)
    }
  }

  async function setCursorOverlay(on: boolean) {
    setBusy(true)
    setActionError(null)
    try {
      const next = await ipc.computerUseSetCursorOverlay(on)
      setStatus(next)
      app.noteComputerUseCursorOverlay(on)
    } catch (e) {
      setActionError(ipc.errorMessage(e))
    } finally {
      setBusy(false)
    }
  }

  async function request(permission: ComputerUsePermission) {
    setActionError(null)
    try {
      await ipc.computerUseRequestPermission(permission)
    } catch (e) {
      setActionError(ipc.errorMessage(e))
    }
  }

  useEffect(() => {
    void refresh()
    // Back from System Settings: the grants are read again.
    const onFocus = () => {
      if (inFlightRef.current || !focusGateRef.current.canRunOnFocus()) return
      void focusGateRef.current.track(() => refresh())
    }
    const onVisible = () => {
      if (document.visibilityState === 'visible') onFocus()
    }
    window.addEventListener('focus', onFocus)
    document.addEventListener('visibilitychange', onVisible)
    return () => {
      window.removeEventListener('focus', onFocus)
      document.removeEventListener('visibilitychange', onVisible)
    }
  }, [refresh])

  // While the driver starts, its state is read again every second.
  useEffect(() => {
    if (status?.state !== 'starting') return
    const timer = setTimeout(() => void refresh(), 1000)
    return () => clearTimeout(timer)
  }, [status?.state, refresh])

  const runSearch = useCallback(async (rawQuery: string) => {
    const trimmed = rawQuery.trim()
    setAppliedQuery(trimmed)
    if (isDirectReference(trimmed)) {
      searchSeqRef.current += 1
      setDirectRef(trimmed)
      setSearchError(null)
      setSearchResult(null)
      setSearching(false)
      return
    }
    setDirectRef(null)
    const seq = ++searchSeqRef.current
    setSearching(true)
    setSearchError(null)
    try {
      const next = await ipc.extensionsSearch(trimmed, null)
      if (seq !== searchSeqRef.current) return
      setSearchResult(next)
    } catch (e) {
      if (seq !== searchSeqRef.current) return
      setSearchResult(null)
      setSearchError(ipc.errorMessage(e))
    } finally {
      if (seq === searchSeqRef.current) setSearching(false)
    }
  }, [])

  useEffect(() => {
    void runSearch('')
  }, [runSearch])

  function handleSearchSubmit(event: FormEvent) {
    event.preventDefault()
    void runSearch(discoverQuery)
  }

  function handleSearchInputChange(next: string) {
    setDiscoverQuery(next)
    if (next.trim() === '' && (appliedQuery !== '' || directRef !== null)) {
      void runSearch('')
    }
  }

  function handleExtensionInstalled(result: ExtensionInstallResult) {
    if (result.status === 'installed' && !directRef) {
      void runSearch(appliedQuery)
    }
  }

  return (
    <div className="flex flex-col gap-6">
      <SettingsGroup title={t('settings.extComputerUse')}>
        <div className="flex items-center gap-3 px-4 py-3">
          <div className="flex size-8 shrink-0 items-center justify-center rounded-xl border border-border-subtle/70 bg-muted/40 text-muted-foreground">
            <MousePointerClickIcon className="size-4" aria-hidden="true" />
          </div>
          <div className="flex min-w-0 flex-1 flex-col gap-0.5">
            <div className="flex flex-wrap items-center gap-2">
              <span id="computer-use-label" className="text-ui font-medium text-foreground">
                Computer Use
              </span>
              <span className="h-2.5 w-px bg-border-strong" aria-hidden="true" />
              <span className="text-caption text-muted-foreground">{t('common.builtIn')}</span>
            </div>
            {status && (
              <span className="text-caption text-muted-foreground" data-testid="computer-use-state">
                {computerUseLabel(status)}
              </span>
            )}
          </div>
          <div className="flex shrink-0 items-center gap-2">
            {available && enabled && (
              <Button
                size="compact"
                variant="outline"
                disabled={busy || status?.state === 'starting'}
                data-testid="computer-use-restart"
                onClick={() => void restart()}
              >
                <RotateCwIcon
                  className={cn((restarting || status?.state === 'starting') && 'animate-spin')}
                  aria-hidden="true"
                  data-icon="inline-start"
                />
                {t('settings.computerUseRestart')}
              </Button>
            )}
            <Switch
              aria-labelledby="computer-use-label"
              checked={enabled}
              disabled={busy || !available}
              onCheckedChange={(on) => void setEnabled(on)}
            />
          </div>
        </div>
        {available && (
          <div className="flex items-center gap-3 px-4 py-3">
            <div className="flex min-w-0 flex-1 flex-col gap-0.5">
              <span id="computer-use-cursor-label" className="text-ui font-medium text-foreground">
                {t('settings.computerUseShowCursor')}
              </span>
              <span className="text-caption text-pretty text-muted-foreground">
                {t('settings.computerUseShowCursorHint')}
              </span>
            </div>
            <Switch
              aria-labelledby="computer-use-cursor-label"
              checked={cursorOverlayPref}
              disabled={busy}
              onCheckedChange={(on) => void setCursorOverlay(on)}
            />
          </div>
        )}
        {status?.driver && (
          <div
            className="flex items-center justify-between gap-3 px-4 py-2.5 text-caption"
            data-testid="computer-use-driver"
          >
            <span className="shrink-0 whitespace-nowrap text-muted-foreground">
              Cua Driver{status.driver.version ? ` ${status.driver.version}` : ''}
            </span>
            <span className="text-muted-foreground">
              {status.driver.bundled ? t('common.builtIn') : t('settings.computerUseExternal')}
            </span>
          </div>
        )}
        {status?.state === 'error' && status.error && (
          <p role="alert" className="px-4 py-3 text-ui text-pretty text-destructive">
            {status.error}
          </p>
        )}
        {loadError && (
          <p role="alert" className="px-4 py-3 text-ui text-pretty text-destructive">
            {loadError}
          </p>
        )}
      </SettingsGroup>

      {available && status && hasPermissions && (
        <SettingsGroup
          title={t('settings.computerUsePermissions')}
          action={
            <Button
              size="icon-xs"
              variant="ghost"
              className="text-muted-foreground hover:text-foreground"
              disabled={checking}
              aria-label={t('settings.checkAgain')}
              title={t('settings.checkAgain')}
              onMouseEnter={refreshHover.onMouseEnter}
              onMouseLeave={refreshHover.onMouseLeave}
              onClick={() => void refresh()}
            >
              <RefreshCWIcon
                ref={refreshHover.ref}
                className={cn('size-3.5', checking && 'animate-spin')}
                aria-hidden="true"
              />
            </Button>
          }
        >
          {status.duplicate_copies > 0 && (
            <div
              className="flex items-center gap-3 px-4 py-3"
              data-testid="duplicate-copies-warning"
            >
              <TriangleAlertIcon className="size-4 shrink-0 text-warning" aria-hidden="true" />
              <span className="flex-1 text-ui text-pretty text-foreground">
                {t('settings.computerUseDuplicateCopies', { count: status.duplicate_copies })}
              </span>
              <Button
                size="compact"
                variant="outline"
                disabled={busy}
                onClick={() => void fixDuplicates()}
              >
                {t('settings.computerUseCleanDuplicates')}
              </Button>
            </div>
          )}
          {PERMISSIONS.map((permission) => {
            const state = status[permission.key]
            return (
              <div
                key={permission.id}
                className="flex items-center gap-3 px-4 py-3"
                data-testid={`permission-${permission.id}`}
              >
                <span className="flex-1 text-ui text-foreground">{permission.label}</span>
                <span
                  className={cn(
                    'inline-flex items-center gap-1.5 text-ui',
                    state === 'granted'
                      ? 'text-foreground'
                      : state === 'missing'
                        ? 'text-destructive'
                        : 'text-muted-foreground',
                  )}
                >
                  {state === 'granted' ? (
                    <CircleCheckIcon className="size-4" aria-hidden="true" />
                  ) : state === 'missing' ? (
                    <CircleXIcon className="size-4" aria-hidden="true" />
                  ) : null}
                  {permissionLabel(state)}
                </span>
                {state === 'missing' && (
                  <Button size="compact" variant="outline" onClick={() => void request(permission.id)}>
                    <ExternalLinkIcon aria-hidden="true" data-icon="inline-start" />
                    {t('settings.openSettings')}
                  </Button>
                )}
              </div>
            )
          })}
        </SettingsGroup>
      )}
      {actionError && (
        <p
          role="alert"
          className="rounded-2xl border border-destructive/30 bg-destructive/5 px-4 py-3 text-ui text-pretty text-destructive"
        >
          {actionError}
        </p>
      )}

      <Tabs defaultValue="discover" className="gap-4">
        <TabsList>
          <TabsTrigger value="discover">{t('settings.extensionsDiscover')}</TabsTrigger>
          <TabsTrigger value="mcp">{t('common.mcpServers')}</TabsTrigger>
          <TabsTrigger value="skills">{t('common.skills')}</TabsTrigger>
        </TabsList>

        <TabsContent value="discover" className="flex flex-col gap-4">
          <div className="flex flex-col gap-2">
            <p className="text-caption text-pretty text-muted-foreground">
              {t('settings.extDiscoverHint')}
            </p>
            <form onSubmit={handleSearchSubmit} className="flex items-center gap-2">
              <div className="relative flex-1">
                <SearchIcon
                  className="pointer-events-none absolute top-1/2 left-3 size-3.5 -translate-y-1/2 text-muted-foreground"
                  aria-hidden="true"
                />
                <Input
                  type="search"
                  value={discoverQuery}
                  onChange={(e) => handleSearchInputChange(e.currentTarget.value)}
                  placeholder={t('settings.extensionsSearchPlaceholder')}
                  aria-label={t('settings.extensionsSearchPlaceholder')}
                  autoComplete="off"
                  spellCheck={false}
                  className="h-9 bg-surface pl-9 text-ui"
                />
              </div>
              <Button type="submit" variant="outline" size="compact" disabled={searching}>
                {searching ? (
                  <Spinner aria-hidden="true" data-icon="inline-start" />
                ) : (
                  <SearchIcon aria-hidden="true" data-icon="inline-start" />
                )}
                {t('common.search')}
              </Button>
            </form>
            <p className="text-caption text-pretty text-muted-foreground">
              {t('settings.extensionsRegistryNotice')}
            </p>
          </div>

          {directRef ? (
            <ExtensionCard
              key={directRef}
              reference={directRef}
              onInstalled={handleExtensionInstalled}
            />
          ) : (
            <>
              {searchResult &&
                searchResult.warnings.map((warning, index) => (
                  <Alert key={`${index}:${warning}`} className="rounded-2xl">
                    <TriangleAlertIcon aria-hidden="true" />
                    <AlertDescription className="text-pretty">{warning}</AlertDescription>
                  </Alert>
                ))}

              {searchError ? (
                <Alert variant="destructive" className="rounded-2xl">
                  <TriangleAlertIcon aria-hidden="true" />
                  <AlertDescription className="flex flex-col items-start gap-3">
                    <p className="text-pretty">
                      {t('settings.extensionsSearchError')}: {searchError}
                    </p>
                    <Button
                      variant="outline"
                      size="compact"
                      disabled={searching}
                      onClick={() => void runSearch(appliedQuery)}
                    >
                      {t('common.retry')}
                    </Button>
                  </AlertDescription>
                </Alert>
              ) : searching && !searchResult ? (
                <div className="flex items-center gap-2 px-1 py-4 text-ui text-muted-foreground">
                  <Spinner className="size-4" aria-hidden="true" />
                  <span>{t('common.loading')}</span>
                </div>
              ) : searchResult && searchResult.hits.length === 0 ? (
                <p className="rounded-2xl border border-border bg-card/75 px-4 py-6 text-center text-ui text-muted-foreground">
                  {t('settings.extensionsNoResults')}
                </p>
              ) : searchResult ? (
                <div className="flex flex-col gap-3">
                  {searchResult.hits.map((hit) => (
                    <ExtensionCard
                      key={hit.reference}
                      reference={hit.reference}
                      initialHit={hit}
                      onInstalled={handleExtensionInstalled}
                    />
                  ))}
                </div>
              ) : null}
            </>
          )}
        </TabsContent>

        <TabsContent value="mcp" className="flex flex-col gap-6">
          <McpServers />
        </TabsContent>

        <TabsContent value="skills" className="flex flex-col gap-6">
          <SkillsSettings />
        </TabsContent>
      </Tabs>
    </div>
  )
}

export default ExtensionsSettings

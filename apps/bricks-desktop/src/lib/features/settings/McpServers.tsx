// The MCP servers of the person (~/.bricks/config.json, shared with `bricks mcp`) and those the
// project in view declares in its .bricks/config.json: a project's server connects only once allowed,
// as declared. Changes reach the conversations opened afterwards.
import { useEffect, useState } from 'react'
import {
  AppWindowIcon,
  CircleCheckIcon,
  CircleXIcon,
  GlobeIcon,
  LogInIcon,
  LogOutIcon,
  PencilIcon,
  PlugZapIcon,
  PlusIcon,
  TerminalIcon,
  TrashIcon,
} from 'lucide-react'
import { Badge } from '$lib/components/ui/badge'
import { Button } from '$lib/components/ui/button'
import { Spinner } from '$lib/components/ui/spinner'
import { Switch } from '$lib/components/ui/switch'
import { t, useLanguage } from '$lib/i18n/i18n'
import * as ipc from '$lib/ipc/client'
import type { McpServerInput, McpServerItem, McpServersView, McpTestResult } from '$lib/ipc/client'
import { useApp } from '$lib/state/app'
import McpAppDialog from './McpAppDialog'
import McpServerDialog from './McpServerDialog'
import SettingsGroup from './SettingsGroup'

export function McpServers() {
  useLanguage()
  const currentProject = useApp((s) => s.currentProject)
  const projectId = currentProject && !currentProject.chats ? currentProject.id : null

  const [list, setList] = useState<McpServersView | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [adding, setAdding] = useState(false)
  const [editing, setEditing] = useState<McpServerItem | null>(null)
  /** The interface shown (MCP Apps prototype). */
  const [appView, setAppView] = useState<{ server: string; tool: string } | null>(null)
  /** Test results by server name; `null` while the test runs. */
  const [tests, setTests] = useState<Record<string, McpTestResult | null>>({})
  /** Servers currently waiting for browser OAuth sign-in. */
  const [signingIn, setSigningIn] = useState<Record<string, boolean>>({})
  /** Servers currently signing out. */
  const [signingOut, setSigningOut] = useState<Record<string, boolean>>({})

  const mine = list?.servers.filter((s) => s.source === 'user') ?? []
  const theirs = list?.servers.filter((s) => s.source === 'project') ?? []

  async function run(action: () => Promise<McpServersView>) {
    try {
      const next = await action()
      setList(next)
      setError(null)
    } catch (e) {
      setError(ipc.errorMessage(e))
    }
  }

  async function add(input: McpServerInput): Promise<string | null> {
    try {
      const next = await ipc.mcpAdd(input, projectId)
      setList(next)
      return null
    } catch (e) {
      return ipc.errorMessage(e)
    }
  }

  async function update(oldName: string, input: McpServerInput): Promise<string | null> {
    try {
      const next = await ipc.mcpUpdate(oldName, input, projectId)
      setList(next)
      if (oldName !== input.name) {
        setTests((prev) => {
          if (!(oldName in prev)) return prev
          const copy = { ...prev }
          delete copy[oldName]
          return copy
        })
      }
      setError(null)
      return null
    } catch (e) {
      return ipc.errorMessage(e)
    }
  }

  async function test(server: McpServerItem) {
    setTests((prev) => ({ ...prev, [server.name]: null }))
    try {
      const result = await ipc.mcpTest(server.name, projectId)
      setTests((prev) => ({ ...prev, [server.name]: result }))
    } catch (e) {
      setTests((prev) => ({
        ...prev,
        [server.name]: {
          ok: false,
          tools: [],
          apps: [],
          error: ipc.errorMessage(e),
          auth_required: false,
        },
      }))
    }
  }

  async function signIn(server: McpServerItem) {
    setSigningIn((prev) => ({ ...prev, [server.name]: true }))
    setError(null)
    try {
      const result = await ipc.mcpSignIn(server.name, projectId)
      setTests((prev) => ({ ...prev, [server.name]: result }))
      if (result.ok) {
        try {
          const next = await ipc.mcpServers(projectId)
          setList(next)
        } catch (e) {
          setError(ipc.errorMessage(e))
        }
      }
    } catch (e) {
      setTests((prev) => ({
        ...prev,
        [server.name]: {
          ok: false,
          tools: [],
          apps: [],
          error: ipc.errorMessage(e),
          auth_required: false,
        },
      }))
    } finally {
      setSigningIn((prev) => {
        const copy = { ...prev }
        delete copy[server.name]
        return copy
      })
    }
  }

  function cancelSignIn(server: McpServerItem) {
    void ipc.mcpCancelSignIn(server.name).catch((e) => {
      setError(ipc.errorMessage(e))
    })
  }

  async function signOut(server: McpServerItem) {
    setSigningOut((prev) => ({ ...prev, [server.name]: true }))
    try {
      const next = await ipc.mcpSignOut(server.name, projectId)
      setList(next)
      setError(null)
      setTests((prev) => {
        if (!(server.name in prev)) return prev
        const copy = { ...prev }
        delete copy[server.name]
        return copy
      })
    } catch (e) {
      setError(ipc.errorMessage(e))
    } finally {
      setSigningOut((prev) => {
        const copy = { ...prev }
        delete copy[server.name]
        return copy
      })
    }
  }

  // The servers, again when another project comes into view.
  useEffect(() => {
    let cancelled = false
    ipc
      .mcpServers(projectId)
      .then((next) => {
        if (!cancelled) {
          setList(next)
          setError(null)
        }
      })
      .catch((e) => {
        if (!cancelled) setError(ipc.errorMessage(e))
      })
    return () => {
      cancelled = true
    }
  }, [projectId])

  function renderRow(server: McpServerItem) {
    const result = tests[server.name]
    const isSigningIn = Boolean(signingIn[server.name])
    const isSigningOut = Boolean(signingOut[server.name])
    const isHttpUser = server.source === 'user' && server.transport === 'http'
    const showUntrustedHint =
      !server.read_only_trusted && (server.source === 'user' || server.decision === 'approved')
    const Icon = server.transport === 'http' ? GlobeIcon : TerminalIcon
    return (
      <div
        key={`${server.source}:${server.name}`}
        className="flex flex-col gap-2 px-4 py-3 transition-colors hover:bg-element-hover/40"
        data-testid={`mcp-server-${server.name}`}
      >
        <div className="flex items-center gap-3">
          <div className="flex size-8 shrink-0 items-center justify-center rounded-xl border border-border-subtle/70 bg-muted/40 text-muted-foreground">
            <Icon className="size-4" aria-hidden="true" />
          </div>
          <div className="flex min-w-0 flex-1 flex-col gap-0.5">
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="truncate text-ui font-medium text-foreground">{server.name}</span>
              {server.origin_checked === true && (
                <Badge variant="secondary">{t('settings.mcpOriginChecked')}</Badge>
              )}
              {server.origin_checked === false && (
                <Badge variant="outline">{t('settings.mcpOriginUnchecked')}</Badge>
              )}
              {server.origin_version && (
                <Badge variant="outline" className="font-mono">
                  {server.origin_version}
                </Badge>
              )}
              {isHttpUser && server.has_auth && (
                <Badge variant="secondary">{t('settings.mcpSignedIn')}</Badge>
              )}
            </div>
            <span className="truncate font-mono text-caption text-muted-foreground" title={server.target}>
              {server.target}
            </span>
            {showUntrustedHint && (
              <span className="text-caption text-pretty text-muted-foreground/80">
                {t('settings.mcpReadOnlyUntrusted')}
              </span>
            )}
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
          {server.source === 'project' && server.decision !== 'approved' ? (
            server.shadowed ? (
              <span className="text-caption text-muted-foreground">{t('settings.mcpShadowed')}</span>
            ) : (
              <>
                <span className="text-caption text-muted-foreground">
                  {server.decision === 'denied' ? t('settings.mcpDenied') : t('settings.mcpPending')}
                </span>
                <Button
                  size="compact"
                  variant="outline"
                  onClick={() => projectId && void run(() => ipc.mcpDecide(projectId, server.name, true))}
                >
                  {t('settings.mcpApprove')}
                </Button>
                {server.decision === 'pending' && (
                  <Button
                    size="compact"
                    variant="ghost"
                    onClick={() => projectId && void run(() => ipc.mcpDecide(projectId, server.name, false))}
                  >
                    {t('settings.mcpDeny')}
                  </Button>
                )}
              </>
            )
          ) : (
            <>
              {isHttpUser && !isSigningIn &&
                (server.has_auth ? (
                  <Button
                    size="icon-sm"
                    variant="ghost"
                    className="text-muted-foreground hover:text-foreground"
                    disabled={isSigningOut}
                    aria-label={t('settings.mcpSignOut')}
                    title={t('settings.mcpSignOut')}
                    onClick={() => void signOut(server)}
                  >
                    {isSigningOut ? <Spinner aria-hidden="true" /> : <LogOutIcon aria-hidden="true" />}
                  </Button>
                ) : (
                  <Button
                    size="icon-sm"
                    variant="ghost"
                    className="text-muted-foreground hover:text-foreground"
                    disabled={result === null}
                    aria-label={t('settings.mcpSignIn')}
                    title={t('settings.mcpSignIn')}
                    onClick={() => void signIn(server)}
                  >
                    <LogInIcon aria-hidden="true" />
                  </Button>
                ))}
              <Button
                size="icon-sm"
                variant="ghost"
                className="text-muted-foreground hover:text-foreground"
                disabled={result === null || isSigningIn || isSigningOut}
                aria-label={t('settings.mcpTest', { name: server.name })}
                title={t('settings.mcpTest', { name: server.name })}
                onClick={() => void test(server)}
              >
                {result === null ? <Spinner aria-hidden="true" /> : <PlugZapIcon aria-hidden="true" />}
              </Button>
              {server.source === 'user' ? (
                <>
                  <Button
                    size="icon-sm"
                    variant="ghost"
                    className="text-muted-foreground hover:text-foreground"
                    disabled={isSigningIn || isSigningOut}
                    aria-label={t('settings.mcpEdit')}
                    title={t('settings.mcpEdit')}
                    onClick={() => setEditing(server)}
                  >
                    <PencilIcon aria-hidden="true" />
                  </Button>
                  <Button
                    size="icon-sm"
                    variant="ghost"
                    className="text-muted-foreground hover:text-destructive"
                    disabled={isSigningIn || isSigningOut}
                    aria-label={t('settings.mcpRemove', { name: server.name })}
                    title={t('settings.mcpRemove', { name: server.name })}
                    onClick={() => void run(() => ipc.mcpRemove(server.name, projectId))}
                  >
                    <TrashIcon aria-hidden="true" />
                  </Button>
                  <Switch
                    aria-label={t('settings.mcpEnabled', { name: server.name })}
                    checked={server.enabled}
                    onCheckedChange={(on) =>
                      void run(() => ipc.mcpSetEnabled(server.name, on, projectId))
                    }
                  />
                </>
              ) : projectId ? (
                <Button
                  size="compact"
                  variant="ghost"
                  onClick={() => void run(() => ipc.mcpDecide(projectId, server.name, false))}
                >
                  {t('settings.mcpDeny')}
                </Button>
              ) : null}
            </>
          )}
          </div>
        </div>
        {isSigningIn && (
          <div className="flex flex-wrap items-center gap-2 pl-11 text-caption text-muted-foreground">
            <Spinner className="size-3.5 shrink-0" aria-hidden="true" />
            <span>{t('settings.mcpWaitingForBrowser')}</span>
            <Button size="compact" variant="outline" onClick={() => cancelSignIn(server)}>
              {t('common.cancel')}
            </Button>
          </div>
        )}
        {!isSigningIn &&
          result &&
          (result.ok ? (
            <>
              <p className="flex items-center gap-1.5 pl-11 text-caption text-foreground">
                <CircleCheckIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                <span className="min-w-0 truncate">
                  {result.tools.length === 1
                    ? t('settings.mcpOneTool')
                    : t('settings.mcpTools', { count: result.tools.length })}
                  {result.tools.length > 0 ? `: ${result.tools.join(', ')}` : ''}
                </span>
              </p>
              {result.apps.map((tool) => (
                <div key={tool} className="pl-11">
                  <Button
                    size="compact"
                    variant="outline"
                    onClick={() => setAppView({ server: server.name, tool })}
                  >
                    <AppWindowIcon aria-hidden="true" data-icon="inline-start" />
                    {t('settings.mcpOpenApp', { tool })}
                  </Button>
                </div>
              ))}
            </>
          ) : result.auth_required ? (
            <div className="flex flex-wrap items-center gap-2 pl-11 text-caption text-foreground">
              <LogInIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
              <span>{t('settings.mcpSignInNeeded')}</span>
              {server.transport === 'http' && (
                <Button size="compact" variant="outline" onClick={() => void signIn(server)}>
                  <LogInIcon aria-hidden="true" data-icon="inline-start" />
                  {t('settings.mcpSignIn')}
                </Button>
              )}
            </div>
          ) : (
            <p role="alert" className="flex items-start gap-1.5 pl-11 text-caption text-pretty text-destructive">
              <CircleXIcon className="mt-px size-3.5 shrink-0" aria-hidden="true" />
              <span>{result.error}</span>
            </p>
          ))}
      </div>
    )
  }

  return (
    <>
      <SettingsGroup
        title={t('settings.mcpYours')}
        action={
          <Button
            size="icon-xs"
            variant="ghost"
            className="text-muted-foreground hover:text-foreground"
            aria-label={t('settings.mcpAdd')}
            title={t('settings.mcpAdd')}
            onClick={() => setAdding(true)}
          >
            <PlusIcon aria-hidden="true" />
          </Button>
        }
      >
        {mine.length > 0 ? (
          mine.map(renderRow)
        ) : (
          <p className="px-4 py-4 text-ui text-muted-foreground">{t('settings.mcpNone')}</p>
        )}
      </SettingsGroup>

      {theirs.length > 0 && (
        <SettingsGroup title={t('settings.mcpProjectServers', { name: currentProject?.name ?? '' })}>
          {theirs.map(renderRow)}
        </SettingsGroup>
      )}

      {[...(list?.errors ?? []), ...(error ? [error] : [])].map((message, index) => (
        <p
          key={`${index}:${message}`}
          role="alert"
          className="rounded-2xl border border-destructive/30 bg-destructive/5 px-4 py-3 text-ui text-pretty text-destructive"
        >
          {message}
        </p>
      ))}

      {appView && (
        <McpAppDialog
          server={appView.server}
          tool={appView.tool}
          projectId={projectId}
          onClose={() => setAppView(null)}
        />
      )}

      {adding && <McpServerDialog onSave={add} onClose={() => setAdding(false)} />}

      {editing && (
        <McpServerDialog
          initial={editing}
          onSave={(input) => update(editing.name, input)}
          onClose={() => setEditing(null)}
        />
      )}
    </>
  )
}

export default McpServers

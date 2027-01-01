// Self-contained review and install card for an extension reference (MCP server or skill).
// Always resolves verified metadata from the backend by `reference`; never trusts model-written
// names, descriptions, URLs, or commands. Only the optional one-line `reason` comes from the model.

import { useCallback, useEffect, useState } from 'react'
import { listen } from '@tauri-apps/api/event'
import {
  AlertTriangleIcon,
  CheckCircle2Icon,
  KeyRoundIcon,
  MessageSquarePlusIcon,
  PlugIcon,
  ShieldAlertIcon,
  ShieldCheckIcon,
  SparklesIcon,
} from 'lucide-react'
import { AnimateIcon } from '@animate-ui/react/icons'
import { RotateCw } from '$lib/components/animate-ui/icons/rotate-cw'
import { Alert, AlertDescription } from '$lib/components/ui/alert'
import { Badge } from '$lib/components/ui/badge'
import { Button } from '$lib/components/ui/button'
import {
  Card,
  CardContent,
  CardDescription,
  CardFooter,
  CardHeader,
  CardTitle,
} from '$lib/components/ui/card'
import { Input } from '$lib/components/ui/input'
import { Spinner } from '$lib/components/ui/spinner'
import { t, useLanguage } from '$lib/i18n/i18n'
import * as ipc from '$lib/ipc/client'
import type {
  ExtensionInstallResult,
  ExtensionInstallStageEvent,
  ExtensionResolveView,
  ExtensionSearchHitView,
} from '$lib/ipc/client'
import { router } from '$lib/state/router'

export interface ExtensionCardProps {
  reference: string
  reason?: string | null
  inConversation?: boolean
  initialHit?: ExtensionSearchHitView | null
  onInstalled?: (result: ExtensionInstallResult) => void
}

type CardPhase =
  | 'resolving'
  | 'resolve_error'
  | 'ready'
  | 'connecting'
  | 'waiting_for_browser'
  | 'installed'
  | 'failed'
  | 'cancelled'

const INSTALL_STAGE_EVENT = 'extension-install-stage'

function mcpEndpointText(resolved: ExtensionResolveView): string | null {
  const mcp = resolved.mcp
  if (!mcp) return null
  if (mcp.url) return mcp.url
  const parts = [mcp.command, ...mcp.args].filter((part): part is string => Boolean(part))
  if (parts.length > 0) return parts.join(' ')
  return mcp.package
}

export function ExtensionCard({
  reference,
  reason = null,
  inConversation = false,
  onInstalled,
}: ExtensionCardProps) {
  useLanguage()
  const refKey = reference.trim()

  const [resolved, setResolved] = useState<ExtensionResolveView | null>(null)
  const [phase, setPhase] = useState<CardPhase>('resolving')
  const [errorText, setErrorText] = useState<string | null>(null)
  const [apiKey, setApiKey] = useState('')
  const [cancelling, setCancelling] = useState(false)

  const loadDetails = useCallback(async () => {
    setPhase('resolving')
    setErrorText(null)
    try {
      const view = await ipc.extensionsResolve(refKey)
      setResolved(view)
      setPhase(view.installed ? 'installed' : 'ready')
    } catch (e) {
      setResolved(null)
      setErrorText(ipc.errorMessage(e))
      setPhase('resolve_error')
    }
  }, [refKey])

  useEffect(() => {
    let active = true
    setResolved(null)
    setApiKey('')
    setCancelling(false)
    setErrorText(null)
    setPhase('resolving')

    void ipc
      .extensionsResolve(refKey)
      .then((view) => {
        if (!active) return
        setResolved(view)
        setPhase(view.installed ? 'installed' : 'ready')
      })
      .catch((e) => {
        if (!active) return
        setResolved(null)
        setErrorText(ipc.errorMessage(e))
        setPhase('resolve_error')
      })

    return () => {
      active = false
    }
  }, [refKey])

  useEffect(() => {
    let disposed = false
    let unlisten: (() => void) | null = null

    void listen<ExtensionInstallStageEvent>(INSTALL_STAGE_EVENT, (event) => {
      if (disposed) return
      const payload = event.payload
      if (!payload || payload.reference !== refKey) return
      if (payload.stage === 'connecting') {
        setCancelling(false)
        setPhase('connecting')
      } else if (payload.stage === 'waiting_for_browser') {
        setPhase('waiting_for_browser')
      }
    }).then((fn) => {
      if (disposed) fn()
      else unlisten = fn
    })

    return () => {
      disposed = true
      unlisten?.()
    }
  }, [refKey])

  async function handleInstall() {
    if (!resolved) return
    if (phase === 'connecting' || phase === 'waiting_for_browser') return

    setErrorText(null)
    setCancelling(false)
    setPhase('connecting')

    try {
      const result = await ipc.extensionsInstall({
        reference: resolved.reference,
        expected_digest: resolved.digest,
        server_name: null,
        api_key: apiKey.trim() || null,
      })
      if (result.status === 'installed') {
        setApiKey('')
        setResolved((prev) => (prev ? { ...prev, installed: true } : prev))
        setPhase('installed')
        onInstalled?.(result)
      } else if (result.status === 'cancelled') {
        setPhase('cancelled')
      } else {
        setErrorText(result.error ?? t('common.failed'))
        setPhase('failed')
      }
    } catch (e) {
      setErrorText(ipc.errorMessage(e))
      setPhase('failed')
    }
  }

  async function handleCancelAuth() {
    if (cancelling) return
    setCancelling(true)
    try {
      await ipc.extensionsCancelAuth(resolved?.reference ?? refKey)
    } catch (e) {
      setErrorText(ipc.errorMessage(e))
      setCancelling(false)
    }
  }

  function handleRetry() {
    setErrorText(null)
    setCancelling(false)
    setPhase(resolved?.installed ? 'installed' : 'ready')
  }

  if (phase === 'resolving') {
    return (
      <Card className="w-full gap-3 py-4" data-slot="extension-card">
        <CardContent className="flex items-center gap-2.5 px-4 text-sm text-muted-foreground">
          <Spinner className="size-4" />
          <span>{t('settings.extResolving')}</span>
        </CardContent>
      </Card>
    )
  }

  if (phase === 'resolve_error' || !resolved) {
    return (
      <Card className="w-full gap-3 py-4" data-slot="extension-card">
        <CardContent className="flex flex-col gap-3 px-4">
          <Alert variant="destructive">
            <AlertTriangleIcon aria-hidden="true" />
            <AlertDescription>
              <p className="font-medium">{t('settings.extResolveFailed')}</p>
              <p className="break-all font-mono text-xs">{refKey}</p>
              {errorText && <p className="break-words text-xs">{errorText}</p>}
            </AlertDescription>
          </Alert>
          <div>
            <AnimateIcon animateOnTap completeOnStop initialOnAnimateEnd asChild>
              <Button size="sm" variant="outline" onClick={() => void loadDetails()}>
                <RotateCw size={14} className="size-3.5" aria-hidden="true" />
                {t('settings.extRetry')}
              </Button>
            </AnimateIcon>
          </div>
        </CardContent>
      </Card>
    )
  }

  const isMcp = resolved.kind === 'mcp'
  const isSkill = resolved.kind === 'skill'
  const isUnsupported = Boolean(resolved.unsupported_reason)
  const apiKeyAuth = resolved.auth.type === 'api_key' ? resolved.auth : null
  const keyRequired = apiKeyAuth !== null && !apiKeyAuth.optional
  const keyMissing = keyRequired && apiKey.trim() === ''
  const isBusy = phase === 'connecting' || phase === 'waiting_for_browser'
  const endpointText = isMcp ? mcpEndpointText(resolved) : null
  const KindIcon = isSkill ? SparklesIcon : PlugIcon
  const trimmedReason = inConversation && reason ? reason.trim() : ''

  return (
    <Card className="w-full gap-4 py-4" data-slot="extension-card">
      <CardHeader className="gap-2 px-4">
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div className="flex min-w-0 items-start gap-2.5">
            <span className="mt-0.5 flex size-8 shrink-0 items-center justify-center rounded-lg border border-border bg-background text-foreground">
              <KindIcon className="size-4" aria-hidden="true" />
            </span>
            <div className="min-w-0">
              <CardTitle className="truncate text-sm font-semibold">{resolved.name}</CardTitle>
              <div className="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-muted-foreground">
                <span>{t('settings.extByPublisher', { publisher: resolved.publisher })}</span>
                {resolved.version && (
                  <span>{t('settings.extVersion', { version: resolved.version })}</span>
                )}
              </div>
            </div>
          </div>

          <div className="flex shrink-0 flex-wrap items-center gap-1.5">
            <Badge variant={resolved.checked ? 'secondary' : 'outline'}>
              {resolved.checked ? (
                <ShieldCheckIcon aria-hidden="true" />
              ) : (
                <ShieldAlertIcon aria-hidden="true" />
              )}
              {resolved.checked
                ? t('settings.mcpOriginChecked')
                : t('settings.mcpOriginUnchecked')}
            </Badge>
            {phase === 'installed' && (
              <Badge variant="default">
                <CheckCircle2Icon aria-hidden="true" />
                {t('settings.extInstalled')}
              </Badge>
            )}
            {isUnsupported && (
              <Badge variant="secondary">{t('settings.extUnsupported')}</Badge>
            )}
          </div>
        </div>

        {trimmedReason && (
          <CardDescription className="text-xs text-foreground/90">{trimmedReason}</CardDescription>
        )}
        {resolved.description && (
          <CardDescription className="text-xs">{resolved.description}</CardDescription>
        )}
      </CardHeader>

      <CardContent className="flex flex-col gap-3 px-4">
        {endpointText && (
          <div className="rounded-md border border-border bg-muted/40 px-2.5 py-1.5 font-mono text-xs break-all text-foreground">
            {endpointText}
          </div>
        )}

        {isMcp && !resolved.checked && (
          <p className="text-xs text-muted-foreground">{t('settings.mcpReadOnlyUntrusted')}</p>
        )}

        {isSkill && resolved.skill && (
          <div className="flex flex-col gap-2">
            <div className="flex flex-wrap items-center gap-1.5">
              <Badge variant="outline">
                {resolved.skill.file_count === 1
                  ? t('settings.extSkillOneFile')
                  : t('settings.extSkillFiles', { count: resolved.skill.file_count })}
              </Badge>
              {resolved.skill.license && (
                <Badge variant="outline">
                  {t('settings.extSkillLicense', { license: resolved.skill.license })}
                </Badge>
              )}
            </div>
            {resolved.skill.has_scripts && (
              <Alert variant="warning" className="px-3 py-2 text-xs">
                <AlertTriangleIcon aria-hidden="true" />
                <AlertDescription className="text-xs">
                  {t('settings.extSkillHasScripts')}
                </AlertDescription>
              </Alert>
            )}
          </div>
        )}

        {isUnsupported && resolved.unsupported_reason && (
          <Alert variant="warning" className="px-3 py-2 text-xs">
            <AlertTriangleIcon aria-hidden="true" />
            <AlertDescription className="text-xs">{resolved.unsupported_reason}</AlertDescription>
          </Alert>
        )}

        {!isUnsupported && phase !== 'installed' && apiKeyAuth && (
          <div className="flex flex-col gap-1.5">
            <div className="flex items-center justify-between gap-2 text-xs">
              <span className="inline-flex items-center gap-1.5 font-medium text-foreground">
                <KeyRoundIcon className="size-3.5 text-muted-foreground" aria-hidden="true" />
                {apiKeyAuth.label}
              </span>
              <Badge variant={apiKeyAuth.optional ? 'outline' : 'secondary'}>
                {apiKeyAuth.optional
                  ? t('settings.extKeyOptional')
                  : t('settings.extKeyNeeded')}
              </Badge>
            </div>
            <Input
              type="password"
              value={apiKey}
              onChange={(e) => setApiKey(e.target.value)}
              placeholder={apiKeyAuth.label}
              aria-label={apiKeyAuth.label}
              disabled={isBusy}
              autoComplete="off"
              spellCheck={false}
            />
            <p className="text-[11px] text-muted-foreground">{t('settings.extKeyPrivateNote')}</p>
          </div>
        )}

        {phase === 'connecting' && (
          <div className="flex items-center gap-2 text-xs text-muted-foreground" role="status">
            <Spinner className="size-3.5" />
            <span>{t('settings.extConnecting')}</span>
          </div>
        )}

        {phase === 'waiting_for_browser' && (
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-muted/40 px-3 py-2 text-xs text-muted-foreground" role="status">
            <span className="inline-flex items-center gap-2">
              <Spinner className="size-3.5" />
              <span>{t('settings.mcpWaitingForBrowser')}</span>
            </span>
            <Button
              size="sm"
              variant="outline"
              disabled={cancelling}
              onClick={() => void handleCancelAuth()}
            >
              {t('common.cancel')}
            </Button>
          </div>
        )}

        {phase === 'failed' && (
          <Alert variant="destructive" className="px-3 py-2 text-xs">
            <AlertTriangleIcon aria-hidden="true" />
            <AlertDescription className="text-xs break-words">
              {errorText ?? t('common.failed')}
            </AlertDescription>
          </Alert>
        )}

        {phase === 'cancelled' && (
          <Alert className="px-3 py-2 text-xs">
            <AlertDescription className="text-xs">{t('settings.extCancelled')}</AlertDescription>
          </Alert>
        )}
      </CardContent>

      {!isUnsupported && (
        <CardFooter className="flex flex-wrap items-center justify-between gap-2 px-4">
          {phase === 'installed' ? (
            <>
              <span className="text-xs text-muted-foreground">
                {isMcp ? t('settings.extRestartNote') : t('settings.extReadySkill')}
              </span>
              {isMcp && (
                <Button size="sm" variant="outline" onClick={() => void router.openNewSession()}>
                  <MessageSquarePlusIcon className="size-3.5" aria-hidden="true" />
                  {t('settings.extNewConversation')}
                </Button>
              )}
            </>
          ) : phase === 'failed' || phase === 'cancelled' ? (
            <AnimateIcon animateOnTap completeOnStop initialOnAnimateEnd asChild>
              <Button size="sm" variant="outline" onClick={handleRetry}>
                <RotateCw size={14} className="size-3.5" aria-hidden="true" />
                {t('settings.extRetry')}
              </Button>
            </AnimateIcon>
          ) : (
            <Button
              size="sm"
              disabled={isBusy || keyMissing}
              onClick={() => void handleInstall()}
            >
              {t('settings.extInstall')}
            </Button>
          )}
        </CardFooter>
      )}
    </Card>
  )
}

export default ExtensionCard

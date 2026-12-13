// Session inspector (`/session`): identifier, title, folder, model and effort
// (requested and applied), activity, memory space, approvals.
import { useEffect, useRef, useState } from 'react'
import { t, useLanguage } from '$lib/i18n/i18n'
import { CheckIcon } from 'lucide-react'
import { CopyIcon, useIconHover, type CopyIconHandle } from '$lib/components/icons'
import { Button } from '$lib/components/ui/button'
import { Separator } from '$lib/components/ui/separator'
import { errorMessage, sessionSnapshot } from '$lib/ipc/client'
import type { Snapshot } from '$lib/ipc/engine'
import EmptyState from '$lib/layout/EmptyState'
import { useApp } from '$lib/state/app'
import { useConversation } from '$lib/state/conversation'
import type { InspectorState } from '$lib/state/ui'
import { displayTitle } from '$lib/features/navigation/format'
import ConfigView from './ConfigView'
import { activityLabel } from './format'

// Opened without options: the view shows the conversation on screen.
export function SessionView({ args: _args }: { args: InspectorState['args'] }) {
  useLanguage()
  const conv = useApp((s) => s.current)
  useConversation(conv)

  const sessionId = conv?.sessionId ?? null
  const running = conv?.running ?? false
  const busy = conv?.busy ?? null

  const [snapshot, setSnapshot] = useState<Snapshot | null>(null)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [copied, setCopied] = useState(false)
  const [copyError, setCopyError] = useState<string | null>(null)
  const copyHover = useIconHover<CopyIconHandle>()

  /** Only the newest read may write the view (a slower earlier one is dropped). */
  const loadTokenRef = useRef(0)
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)

  useEffect(() => () => clearTimeout(copyTimerRef.current), [])

  // Read on open, then again when a run or a command starts or ends, since the
  // activity and the approvals come from the engine's snapshot.
  useEffect(() => {
    if (!sessionId) {
      loadTokenRef.current += 1
      setSnapshot(null)
      setLoadError(null)
      return
    }
    const token = ++loadTokenRef.current
    void sessionSnapshot(sessionId).then(
      (next) => {
        if (token !== loadTokenRef.current) return
        setSnapshot(next)
        setLoadError(null)
      },
      (e: unknown) => {
        if (token !== loadTokenRef.current) return
        setLoadError(errorMessage(e))
      },
    )
    return () => {
      loadTokenRef.current += 1
    }
  }, [sessionId, running, busy])

  async function copyId() {
    if (!sessionId) return
    setCopyError(null)
    try {
      await navigator.clipboard.writeText(sessionId)
      setCopied(true)
      clearTimeout(copyTimerRef.current)
      copyTimerRef.current = setTimeout(() => setCopied(false), 1500)
    } catch {
      setCopyError(t('sessionInfo.couldNotCopySelectTheIdentifier'))
    }
  }

  if (!conv || !sessionId) {
    return <EmptyState title={t('common.noOpenConversation2')} />
  }

  const activity = snapshot ? activityLabel(snapshot.activity) : t('common.loading')

  return (
    <div className="flex flex-col gap-4">
      <dl className="divide-y divide-border-subtle text-ui">
        <div className="flex items-center justify-between gap-6 pb-2.5">
          <dt className="shrink-0 text-muted-foreground">{t('common.identifier')}</dt>
          <dd className="flex min-w-0 items-center justify-end gap-1.5">
            <code className="min-w-0 truncate font-mono text-xs select-all">{sessionId}</code>
            <Button
              variant="ghost"
              size="icon-compact"
              onMouseEnter={copyHover.onMouseEnter}
              onMouseLeave={copyHover.onMouseLeave}
              onClick={() => void copyId()}
              aria-label={copied ? t('sessionInfo.identifierCopied') : t('sessionInfo.copyTheIdentifier')}
            >
              {copied ? <CheckIcon aria-hidden="true" /> : <CopyIcon ref={copyHover.ref} aria-hidden="true" />}
            </Button>
          </dd>
        </div>

        <div className="flex items-baseline justify-between gap-6 py-2.5">
          <dt className="shrink-0 text-muted-foreground">{t('sessionInfo.title')}</dt>
          <dd className="min-w-0 text-right break-words">{displayTitle(conv.title)}</dd>
        </div>

        <div className="flex items-baseline justify-between gap-6 py-2.5">
          <dt className="shrink-0 text-muted-foreground">{t('common.folder')}</dt>
          <dd className="min-w-0 text-right font-mono text-xs break-all">
            {conv.workingDir || t('common.unknownValue')}
          </dd>
        </div>

        <div className="flex items-baseline justify-between gap-6 py-2.5">
          <dt className="shrink-0 text-muted-foreground">{t('common.model')}</dt>
          <dd className="min-w-0 text-right font-mono text-xs break-all">{conv.model || t('common.unknownValue')}</dd>
        </div>

        <div className="flex items-baseline justify-between gap-6 py-2.5">
          <dt className="shrink-0 text-muted-foreground">{t('sessionInfo.effort')}</dt>
          <dd className="text-right">{conv.effectiveReasoning ?? t('common.noValue')}</dd>
        </div>

        <div className="flex items-baseline justify-between gap-6 py-2.5">
          <dt className="shrink-0 text-muted-foreground">{t('sessionInfo.activity')}</dt>
          <dd className="text-right">{activity}</dd>
        </div>

        <div className="flex items-baseline justify-between gap-6 py-2.5">
          <dt className="shrink-0 text-muted-foreground">{t('sessionInfo.memorySpace')}</dt>
          <dd className="min-w-0 text-right break-words">
            {snapshot ? snapshot.memory_space ?? t('sessionInfo.noneLongTermMemoryDisabled') : t('common.loading')}
          </dd>
        </div>

        <div className="flex items-baseline justify-between gap-6 pt-2.5">
          <dt className="shrink-0 text-muted-foreground">{t('sessionInfo.approvals')}</dt>
          <dd className="text-right">
            {snapshot
              ? snapshot.interactive
                ? t('sessionInfo.askedOfAPerson')
                : t('sessionInfo.nobodyToAnswerActionsNeedingApproval')
              : t('common.loading')}
          </dd>
        </div>
      </dl>

      {copyError && (
        <p role="alert" className="text-sm text-destructive">
          {copyError}
        </p>
      )}
      {loadError && (
        <p role="alert" className="text-sm text-destructive">
          {t('sessionInfo.couldNotReadTheSession', { loadError })}
        </p>
      )}

      <Separator />

      <div className="flex flex-col gap-3">
        <h3 className="text-ui font-semibold text-foreground">{t('common.configuration')}</h3>
        <ConfigView args={_args} />
      </div>
    </div>
  )
}

export default SessionView

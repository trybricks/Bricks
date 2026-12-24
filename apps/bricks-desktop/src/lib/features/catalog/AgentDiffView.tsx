// Sub-agent living workspace diff inspector (replaces ChangesetView).
// Backed by `agent_diff` and sends `apply_agent` / `discard_agent`.
import { useCallback, useEffect, useState } from 'react'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from '$lib/components/ui/alert-dialog'
import { Badge } from '$lib/components/ui/badge'
import { Button } from '$lib/components/ui/button'
import { changeStatusLabel } from '$lib/features/agents/agentView'
import DiffView from '$lib/features/changes/DiffView'
import { t, useLanguage } from '$lib/i18n/i18n'
import { agentDiff } from '$lib/ipc/client'
import type { WorkspaceDiff } from '$lib/ipc/engine'
import DiffStat from '$lib/layout/DiffStat'
import { useApp } from '$lib/state/app'
import { useConversation } from '$lib/state/conversation'
import type { InspectorState } from '$lib/state/ui'
import { argText } from './labels'
import { controlSlot, useEngineRequest, type ControlAnswer } from './request'

type Write = 'apply_agent' | 'discard_agent'

export function AgentDiffView({ args }: { args: InspectorState['args'] }) {
  useLanguage()
  const conv = useApp((s) => s.current)
  useConversation(conv)

  const agentName = argText(args.agentName) ?? argText(args.agentId)
  const requested = argText(args.action) ?? 'diff'
  const [diff, setDiff] = useState<WorkspaceDiff | null>(null)
  const [loading, setLoading] = useState(false)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [confirmOpen, setConfirmOpen] = useState(false)
  const [confirmWrite, setConfirmWrite] = useState<Write>('apply_agent')

  const act = useEngineRequest()
  const actAnswer = act.answered<ControlAnswer>()

  const refresh = useCallback(async () => {
    if (!conv || !agentName) return
    setLoading(true)
    setLoadError(null)
    try {
      const next = await agentDiff(conv.sessionId, agentName)
      setDiff(next)
    } catch (e) {
      setLoadError(e instanceof Error ? e.message : String(e))
      setDiff(null)
    } finally {
      setLoading(false)
    }
  }, [conv, agentName])

  useEffect(() => {
    void refresh()
  }, [refresh])

  useEffect(() => {
    if (requested === 'apply') {
      setConfirmWrite('apply_agent')
      setConfirmOpen(true)
    } else if (requested === 'discard') {
      setConfirmWrite('discard_agent')
      setConfirmOpen(true)
    }
  }, [requested])

  useEffect(() => {
    if (actAnswer?.ok) {
      void refresh()
    }
  }, [actAnswer, refresh])

  function ask(write: Write) {
    setConfirmWrite(write)
    setConfirmOpen(true)
  }

  function writeConfirmed() {
    if (!agentName) return
    if (confirmWrite === 'apply_agent') {
      void act.send({ type: 'apply_agent', name: agentName }, controlSlot, 'apply_agent')
    } else {
      void act.send({ type: 'discard_agent', name: agentName }, controlSlot, 'discard_agent')
    }
  }

  const hasChanges = diff !== null && (diff.files.length > 0 || diff.patch.trim().length > 0)

  if (!conv) {
    return <p className="text-sm text-muted-foreground">{t('common.noOpenConversation')}</p>
  }

  if (!agentName) {
    const agents = [...conv.agents.values()]
    return (
      <div className="flex flex-col gap-2 text-sm">
        {agents.length === 0 ? (
          <p className="text-muted-foreground">{t('sidePanel.noSubagents')}</p>
        ) : (
          <p className="text-muted-foreground">{t('catalog.subAgentDiff')}</p>
        )}
      </div>
    )
  }

  return (
    <div className="flex flex-col gap-4 text-sm">
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-mono text-xs font-medium">{agentName}</span>
        {diff && (
          <Badge variant={hasChanges ? 'default' : 'secondary'}>
            {t('common.fileCount', { count: diff.files.length })}
          </Badge>
        )}
        {diff?.from_saved_patch && (
          <span className="text-xs text-muted-foreground">{t('catalog.savedPatchNotice')}</span>
        )}
        <div className="ml-auto flex items-center gap-2">
          <Button
            variant="outline"
            size="sm"
            disabled={loading}
            onClick={() => void refresh()}
          >
            {t('common.refresh')}
          </Button>
          {hasChanges && (
            <>
              <Button size="sm" disabled={act.pending} onClick={() => ask('apply_agent')}>
                {t('catalog.apply')}
              </Button>
              <Button variant="outline" size="sm" disabled={act.pending} onClick={() => ask('discard_agent')}>
                {t('catalog.discard')}
              </Button>
            </>
          )}
        </div>
      </div>

      {loading ? (
        <p role="status" className="text-xs text-muted-foreground">{t('common.loading')}</p>
      ) : loadError ? (
        <p role="alert" className="rounded-md bg-destructive/10 px-3 py-2 text-xs text-destructive">
          {loadError}
        </p>
      ) : !hasChanges ? (
        <p className="text-xs text-muted-foreground">{t('catalog.noAgentDiff', { name: agentName })}</p>
      ) : (
        <>
          {diff.files.length > 0 && (
            <ul className="flex flex-col gap-1 text-xs">
              {diff.files.map((file) => (
                <li key={file.path} className="flex min-w-0 items-center gap-2">
                  <span className="w-16 shrink-0 text-muted-foreground">{changeStatusLabel(file.status)}</span>
                  <span className="min-w-0 flex-1 break-all">
                    {file.path}
                    {file.from ? <span className="text-muted-foreground"> ← {file.from}</span> : null}
                  </span>
                  {file.binary ? (
                    <span className="shrink-0 text-muted-foreground">{t('common.binary')}</span>
                  ) : (
                    <DiffStat additions={file.added ?? 0} deletions={file.removed ?? 0} className="shrink-0" />
                  )}
                </li>
              ))}
            </ul>
          )}
          <DiffView patch={diff.patch} truncated={diff.truncated} />
        </>
      )}

      {act.refusal ? (
        <p role="alert" className="rounded-md bg-destructive/10 px-3 py-2 text-xs text-destructive">
          {t('catalog.commandRefused', { refusal: act.refusal })}
        </p>
      ) : actAnswer ? (
        actAnswer.ok ? (
          <p role="status" className="text-xs text-muted-foreground">
            {t('catalog.engineAnswer', { text: actAnswer.text })}
          </p>
        ) : (
          <p role="alert" className="rounded-md bg-destructive/10 px-3 py-2 text-xs text-destructive">
            {actAnswer.text}
          </p>
        )
      ) : null}

      <AlertDialog open={confirmOpen} onOpenChange={setConfirmOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            {confirmWrite === 'apply_agent' ? (
              <>
                <AlertDialogTitle>{t('catalog.applyThisChange')}</AlertDialogTitle>
                <AlertDialogDescription>
                  {t('catalog.filesWillBeWritten', { count: diff?.files.length ?? 0 })}
                </AlertDialogDescription>
              </>
            ) : (
              <>
                <AlertDialogTitle>{t('catalog.discardThisChange')}</AlertDialogTitle>
                <AlertDialogDescription>
                  {t('catalog.theIsolatedChangeWillBeDeleted')}
                </AlertDialogDescription>
              </>
            )}
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction
              variant={confirmWrite === 'discard_agent' ? 'destructive' : 'default'}
              onClick={writeConfirmed}
            >
              {confirmWrite === 'apply_agent' ? t('catalog.apply') : t('catalog.discard')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  )
}

export default AgentDiffView

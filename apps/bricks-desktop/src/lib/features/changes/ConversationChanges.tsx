import { useEffect } from 'react'
import { FileDiffIcon, XIcon } from 'lucide-react'
import { t, useLanguage } from '$lib/i18n/i18n'
import { changeLogDiff } from '$lib/ipc/client'
import { Badge } from '$lib/components/ui/badge'
import { Button } from '$lib/components/ui/button'
import { BranchedMenu } from '$lib/components/react-bits/BranchedMenu'
import EmptyState from '$lib/layout/EmptyState'
import { app, useApp } from '$lib/state/app'
import { useConversation } from '$lib/state/conversation'
import { useUi } from '$lib/state/ui'
import { changesetIdsOf, changesetLinkLabel } from '$lib/features/catalog/changeset-links'
import { conversationChanges, type FileView } from './conversation-changes'
import FileChangeRow from './FileChangeRow'
import { buildFileTree } from './tree'
import { useSessionJournal } from './journal'
import { formatDateTime, kindLabel, shortId } from './format'
import type { PatchSource } from './types'

function matchesFocusedFile(entry: FileView, target: string | null | undefined): boolean {
  if (!target) return false
  const norm = (p: string) => p.replace(/\\/g, '/')
  const a = norm(entry.path)
  const b = norm(target)
  return a === b || a.endsWith(`/${b}`) || b.endsWith(`/${a}`)
}

export function ConversationChanges() {
  useLanguage()
  const ui = useUi()
  const currentConv = useApp((s) => s.current)
  const changesFocus = useApp((s) => s.changesFocus)
  const conv = useConversation(currentConv)
  const journal = useSessionJournal(conv?.projectId, conv?.sessionId)

  // Load once per conversation. An error waits for « Réessayer », no retry loop.
  useEffect(() => {
    if (journal && !journal.loaded && !journal.loading && !journal.error) {
      void journal.load()
    }
  }, [journal])

  const focusedRunId = changesFocus?.runId ?? null
  const focusedFilePath = changesFocus?.filePath ?? null
  const focusSeq = changesFocus?.seq ?? 0

  const groups = conv
    ? conversationChanges(
        conv.items,
        journal?.records ?? [],
        (runId) => conv.runs.get(runId)?.startedAt,
        focusedRunId ? { runId: focusedRunId, excludeSubagents: true } : undefined,
      )
    : []

  const fileCount = new Set(groups.flatMap((g) => g.files.map((f) => f.path))).size

  function promptOf(runId: string | null): string {
    const prompt = runId && conv ? conv.runs.get(runId)?.prompt.trim() : ''
    if (!prompt) return t('common.run')
    return prompt.length > 80 ? `${prompt.slice(0, 80)}…` : prompt
  }

  /** One patch per journal record that holds this file. Live edits have none yet. */
  function patchesOf(file: FileView): PatchSource[] {
    return file.operations.flatMap((op) => {
      const recordId = op.recordId
      if (!recordId || !op.hasPatch) return []
      return [
        {
          key: `${recordId}:${file.path}`,
          title: op.at ? t('changes.operationOf', { at: formatDateTime(op.at) }) : t('changes.operation'),
          load: () => changeLogDiff(recordId, file.path),
        },
      ]
    })
  }

  if (!conv) {
    return (
      <EmptyState
        title={t('common.noOpenConversation2')}
        description={t('changes.openAConversationToSeeThe')}
      />
    )
  }

  if (groups.length === 0) {
    if (journal?.error) {
      return (
        <EmptyState
          title={t('changes.logUnavailable')}
          description={journal.error}
          action={
            <Button variant="outline" size="sm" onClick={() => void journal.load()}>
              {t('common.retry')}
            </Button>
          }
        />
      )
    }
    if (!journal?.loaded) {
      return <p className="px-3 py-6 text-center text-sm text-muted-foreground">{t('common.loading')}</p>
    }
    return (
      <EmptyState
        icon={FileDiffIcon}
        title={t('changes.noConversationChanges')}
        description={t('changes.noConversationChangesDescription')}
      />
    )
  }

  return (
    <div className="flex flex-col gap-4">
      <div className="flex items-center justify-between gap-2">
        <p className="flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground">
          {focusedRunId && (
            <Badge variant="secondary" className="h-5 shrink-0 px-1.5 text-[11px] font-normal">
              {t('changes.thisTurn')}
            </Badge>
          )}
          <span className="truncate">{t('common.filesChanged', { count: fileCount })}</span>
        </p>
        {focusedRunId && (
          <Button
            type="button"
            variant="ghost"
            size="xs"
            className="shrink-0 gap-1 text-muted-foreground hover:text-foreground"
            onClick={() => app.clearChangesFocus()}
          >
            <span>{t('changes.allTurns')}</span>
            <XIcon className="size-3" aria-hidden="true" />
          </Button>
        )}
      </div>

      {groups.map((group) => (
        <section
          key={group.runId ?? 'sans-execution'}
          className="flex flex-col gap-1"
          aria-label={promptOf(group.runId)}
        >
          <header className="flex items-baseline justify-between gap-2 text-xs text-muted-foreground">
            <h3 className="min-w-0 truncate font-medium text-foreground">{promptOf(group.runId)}</h3>
            {group.startedAt ? <time className="shrink-0 tabular-nums">{formatDateTime(group.startedAt)}</time> : null}
          </header>
          <div className="rounded-lg border border-border bg-card p-1">
            <BranchedMenu
              nodes={buildFileTree(group.files, (entry) => entry.path)}
              renderFile={(entry, name) => {
                const ids = changesetIdsOf(entry.operations)
                return (
                  <FileChangeRow
                    name={name}
                    path={entry.path}
                    status={kindLabel(entry.kind)}
                    added={entry.added}
                    removed={entry.removed}
                    binary={entry.binary}
                    agents={entry.agents.map((id) => t('common.agent', { profile: shortId(id) }))}
                    patches={patchesOf(entry)}
                    defaultExpanded={matchesFocusedFile(entry, focusedFilePath)}
                    expandSignal={focusSeq}
                    actions={
                      ids.length > 0 ? (
                        <>
                          {ids.map((id) => (
                            <Button
                              key={id}
                              variant="ghost"
                              size="xs"
                              onClick={() => ui.open('changeset', { changesetId: id })}
                            >
                              {changesetLinkLabel(ids, id)}
                            </Button>
                          ))}
                        </>
                      ) : undefined
                    }
                  />
                )
              }}
            />
          </div>
        </section>
      ))}
    </div>
  )
}

export default ConversationChanges

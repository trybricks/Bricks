import { useEffect, useMemo, useState } from 'react'
import { t, useLanguage } from '$lib/i18n/i18n'
import { changeLogDiff, type ChangeRecord, type FileDiff } from '$lib/ipc/client'
import { Button } from '$lib/components/ui/button'
import { BranchedMenu, type BranchedMenuItem } from '$lib/components/react-bits/BranchedMenu'
import FileIcon from '$lib/features/file-icons/FileIcon'
import EmptyState from '$lib/layout/EmptyState'
import { useApp } from '$lib/state/app'
import { useUi } from '$lib/state/ui'
import { basename } from '$lib/features/conversation/format'
import DiffView from './DiffView'
import { useProjectJournal } from './journal'
import { formatDateTime, kindLabel, shortId } from './format'
import { historyView } from './history-state'

export function HistoryChanges() {
  useLanguage()
  const ui = useUi()
  const projectId = useApp((s) => s.currentProjectId)
  const sessions = useApp((s) => s.sessions)
  const journal = useProjectJournal(projectId)
  const [selectedKey, setSelectedKey] = useState<string>('')
  const [diff, setDiff] = useState<FileDiff | null>(null)
  const [diffError, setDiffError] = useState<string | null>(null)
  const [diffLoading, setDiffLoading] = useState(false)

  const shown = historyView({
    hasProject: journal !== null,
    loaded: journal?.loaded ?? false,
    error: journal?.error ?? null,
    count: journal?.records.length ?? 0,
  })

  // Load once per project. An error waits for « Réessayer », no retry loop.
  useEffect(() => {
    if (journal && !journal.loaded && !journal.loading && !journal.error) {
      void journal.load()
    }
  }, [journal])

  function sessionTitle(sessionId: string): string {
    const session = sessions.find((s) => s.id === sessionId)
    return session?.title.trim() || t('changes.conversation', { sessionId: shortId(sessionId) })
  }

  const menuItems = useMemo<BranchedMenuItem[]>(() => {
    if (!journal) return []
    const grouped: Array<{
      sessionId: string
      title: string
      latestAt: number
      files: Array<{ record: ChangeRecord; entry: ChangeRecord['files'][number] }>
    }> = []
    for (const record of journal.records) {
      const last = grouped[grouped.length - 1]
      if (last && last.sessionId === record.session_id) {
        for (const entry of record.files) last.files.push({ record, entry })
      } else {
        grouped.push({
          sessionId: record.session_id,
          title: sessionTitle(record.session_id),
          latestAt: record.at,
          files: record.files.map((entry) => ({ record, entry })),
        })
      }
    }
    return grouped.map((group, groupIndex) => ({
      value: `${group.sessionId}:${groupIndex}`,
      label: group.title,
      title: group.title,
      meta: `${formatDateTime(group.latestAt)} · ${group.files.length}`,
      children: group.files.map(({ record, entry }, idx) => ({
        value: `${record.id}::${entry.path}::${idx}`,
        label: basename(entry.path),
        title: entry.path,
        icon: <FileIcon path={entry.path} />,
        badge: !entry.binary ? (
          <span className="flex items-center gap-1 font-mono text-[11px] font-medium tabular-nums">
            {entry.added > 0 && <span className="text-diff-add">+{entry.added}</span>}
            {entry.removed > 0 && <span className="text-diff-del">-{entry.removed}</span>}
          </span>
        ) : undefined,
      })),
    }))
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [journal?.records, sessions])

  const selectedEntry = useMemo(() => {
    if (!selectedKey || !journal) return null
    const parts = selectedKey.split('::')
    if (parts.length < 2) return null
    const [recordId, path] = parts
    const record: ChangeRecord | undefined = journal.records.find((r) => r.id === recordId)
    const file = record?.files.find((f) => f.path === path)
    if (!record || !file) return null
    return { record, file }
  }, [selectedKey, journal])

  async function selectFile(value: string) {
    setSelectedKey(value)
    setDiff(null)
    setDiffError(null)
    if (!journal) return
    const parts = value.split('::')
    if (parts.length < 2) return
    const [recordId, path] = parts
    const record = journal.records.find((r) => r.id === recordId)
    const file = record?.files.find((f) => f.path === path)
    if (!record || !file || !file.has_patch) return
    setDiffLoading(true)
    try {
      const result = await changeLogDiff(record.id, file.path)
      setDiff(result)
    } catch (e) {
      setDiffError(e instanceof Error ? e.message : String(e))
    } finally {
      setDiffLoading(false)
    }
  }

  if (shown.view === 'no_project') {
    return <EmptyState title={t('common.noOpenProject')} description={t('changes.chooseAProjectToSeeIts2')} />
  }

  if (shown.view === 'failed' && journal) {
    return (
      <EmptyState
        title={t('changes.historyUnavailable2')}
        description={journal.error ?? undefined}
        action={
          <Button variant="outline" size="sm" onClick={() => void journal.load()}>
            {t('common.retry')}
          </Button>
        }
      />
    )
  }

  if (shown.view === 'loading') {
    return <p className="px-3 py-6 text-center text-sm text-muted-foreground">{t('common.loading')}</p>
  }

  if (shown.view === 'entries' && journal) {
    return (
      <div className="flex flex-col gap-3">
        {shown.inlineError ? (
          <div role="alert" className="flex flex-wrap items-center justify-between gap-2 text-xs text-destructive">
            <p className="min-w-0 break-words">{t('changes.couldNotLoadMore', { inlineError: shown.inlineError })}</p>
            <Button variant="outline" size="sm" disabled={journal.loading} onClick={() => void journal.more()}>
              {t('common.retry')}
            </Button>
          </div>
        ) : null}

        <BranchedMenu
          items={menuItems}
          defaultOpen={[0]}
          active={selectedKey}
          onSelect={(value) => void selectFile(value)}
          lineColor="var(--border-strong)"
          width="100%"
          rowHeight={32}
          indent={30}
          trunk={11}
          radius={9}
          lineWidth={1.5}
          fontSize={13}
        />

        {selectedEntry && (
          <section className="overflow-hidden rounded-xl border border-border bg-card">
            <header className="flex items-center justify-between gap-2 border-b border-border px-3 py-2 text-xs">
              <span className="flex min-w-0 items-center gap-1.5 font-medium text-foreground">
                <FileIcon path={selectedEntry.file.path} />
                <span className="truncate" title={selectedEntry.file.path}>
                  {basename(selectedEntry.file.path)}
                </span>
              </span>
              {selectedEntry.record.changeset_id && (
                <Button
                  variant="ghost"
                  size="xs"
                  className="shrink-0"
                  onClick={() => ui.open('changeset', { changesetId: selectedEntry.record.changeset_id! })}
                >
                  {shortId(selectedEntry.record.changeset_id)}
                </Button>
              )}
            </header>
            <div className="p-2">
              {diffLoading ? (
                <p className="px-1 py-2 text-xs text-muted-foreground">{t('common.loading')}</p>
              ) : diffError ? (
                <p role="alert" className="px-1 py-2 text-xs text-destructive">
                  {diffError}
                </p>
              ) : diff ? (
                <DiffView patch={diff.patch} truncated={diff.truncated} binary={diff.binary} />
              ) : (
                <p className="px-1 py-2 text-xs text-muted-foreground">{kindLabel(selectedEntry.file.kind)}</p>
              )}
            </div>
          </section>
        )}

        {!journal.exhausted && (
          <div className="flex justify-center">
            <Button variant="outline" size="sm" disabled={journal.loading} onClick={() => void journal.more()}>
              {journal.loading ? t('common.loading') : t('changes.loadMore')}
            </Button>
          </div>
        )}
      </div>
    )
  }

  return null
}

export default HistoryChanges

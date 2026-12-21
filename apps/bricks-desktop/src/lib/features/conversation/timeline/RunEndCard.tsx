// End of a response, under its answer: why it stopped early (an error shows in the banner
// above the composer), then a compact collapsible summary of the files changed by the main
// agent in this turn (sub-agent edits stay excluded). Collapsed by default with a direct
// « Review » button; clicking a file row opens its diff in Review for this turn, and the
// Finder button sits at the far right.
import { useState } from 'react'
import { ChevronRightIcon, CircleAlertIcon, FileDiffIcon, TriangleAlertIcon } from 'lucide-react'
import { localeTag, t, useLanguage } from '$lib/i18n/i18n'
import { Button } from '$lib/components/ui/button'
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '$lib/components/ui/collapsible'
import { Marker, MarkerContent, MarkerIcon } from '$lib/components/ui/marker'
import FileIcon from '$lib/features/file-icons/FileIcon'
import FileManagerButton from '$lib/features/file-icons/FileManagerButton'
import DiffStat from '$lib/layout/DiffStat'
import { readerFileReveal } from '$lib/ipc/reader'
import { app, useApp } from '$lib/state/app'
import {
  useConversation,
  type Conversation,
  type RunEndItem,
  type RunFileSummary,
  type RunInfo,
} from '$lib/state/conversation'
import { ui } from '$lib/state/ui'
import { resolveChatError } from '../chat-error'
import { runEndSummary } from '../runend'

export interface RunEndCardProps {
  item: RunEndItem
  conversation: Conversation
}

function toSlashes(path: string): string {
  return path.replace(/\\/g, '/')
}

/**
 * The folder of a file relative to the project root (or `~/...` when outside the project).
 * Never shows a full absolute `/Users/...` or `/home/...` prefix. Empty at the project root.
 */
export function relativeFolderOf(file: Pick<RunFileSummary, 'path' | 'absolute'>, projectPath?: string | null): string {
  let target = toSlashes(file.path)
  if (projectPath) {
    const root = toSlashes(projectPath).replace(/\/+$/, '')
    if (root) {
      const windowsDrive = /^[a-zA-Z]:\//.test(root)
      const normTarget = windowsDrive ? target.toLowerCase() : target
      const normRoot = windowsDrive ? root.toLowerCase() : root
      if (normTarget.startsWith(`${normRoot}/`)) {
        target = target.slice(root.length + 1)
      } else if (file.absolute) {
        const abs = toSlashes(file.absolute)
        const normAbs = windowsDrive ? abs.toLowerCase() : abs
        if (normAbs.startsWith(`${normRoot}/`)) {
          target = abs.slice(root.length + 1)
        }
      }
    }
  }
  const cut = target.lastIndexOf('/')
  if (cut <= 0) return ''
  const folder = target.slice(0, cut)
  const homeMatch = folder.match(/^\/(?:Users|home)\/[^/]+(?:\/(.*))?$/)
  if (homeMatch) return homeMatch[1] ? `~/${homeMatch[1]}` : '~'
  return folder
}

export function RunEndCard({ item, conversation }: RunEndCardProps) {
  useLanguage()
  const projectPath = useApp((s) => {
    const project = s.projects.find((p) => p.id === conversation.projectId) ?? s.currentProject
    return project && !project.chats ? project.path : null
  })
  const liveConversation =
    conversation && typeof conversation.subscribe === 'function' ? conversation : null
  const subscribedRun = useConversation(liveConversation, (c) => c.runs.get(item.runId))
  const run: RunInfo | undefined = liveConversation
    ? subscribedRun
    : conversation?.runs?.get(item.runId)

  const summary = runEndSummary(run)
  const tag = localeTag()
  // Exclude sub-agent edits so isolated worktrees never pollute the main turn summary.
  const files = run
    ? [...run.fileSummaries]
        .filter((f) => f.agentIds.length === 0)
        .sort((a, b) => a.name.localeCompare(b.name, tag) || a.path.localeCompare(b.path, tag))
    : []
  const totals =
    files.length === 0 || files.every((f) => f.binary)
      ? null
      : files.reduce(
          (acc, f) => ({ added: acc.added + f.added, removed: acc.removed + f.removed }),
          { added: 0, removed: 0 },
        )
  const unsatisfied = run?.approvalsUnsatisfied.length ?? 0
  const reason = summary.outcome === 'incomplete' ? summary.reason : null
  const errorMessage = summary.error ? resolveChatError(summary.error).message : null

  const [open, setOpen] = useState(false)
  /** Error of the last « Afficher dans le Finder »; cleared by the next one. */
  const [revealError, setRevealError] = useState<string | null>(null)

  function openReview(filePath?: string) {
    app.openChangesReview({ runId: item.runId, filePath: filePath ?? null })
    ui.openRightPanel()
  }

  async function reveal(file: RunFileSummary) {
    setRevealError(null)
    try {
      await readerFileReveal({
        sessionId: conversation.sessionId,
        projectId: conversation.projectId,
        agentId: null,
        path: file.absolute ?? file.path,
      })
    } catch (e) {
      setRevealError(e instanceof Error ? e.message : String(e))
    }
  }

  if (!errorMessage && !reason && unsatisfied === 0 && files.length === 0) return null

  return (
    <div className="flex flex-col gap-2">
      {errorMessage && (
        <Marker tone="error" role="alert">
          <MarkerIcon>
            <CircleAlertIcon aria-hidden="true" />
          </MarkerIcon>
          <MarkerContent>{errorMessage}</MarkerContent>
        </Marker>
      )}
      {reason && (
        <Marker tone="warning">
          <MarkerIcon>
            <TriangleAlertIcon aria-hidden="true" />
          </MarkerIcon>
          <MarkerContent>{t('conversation.reason', { reason })}</MarkerContent>
        </Marker>
      )}
      {unsatisfied > 0 && (
        <Marker tone="warning">
          <MarkerIcon>
            <TriangleAlertIcon aria-hidden="true" />
          </MarkerIcon>
          <MarkerContent>{t('conversation.approvalsNotGranted', { count: unsatisfied })}</MarkerContent>
        </Marker>
      )}

      {files.length > 0 && (
        <section
          aria-label={t('conversation.filesChanged')}
          className="rounded-xl border border-border bg-card text-ui text-card-foreground"
        >
          <Collapsible open={open} onOpenChange={setOpen}>
            <div className="flex min-w-0 items-center gap-2 px-3 py-1.5">
              <CollapsibleTrigger className="group flex min-w-0 flex-1 items-center gap-2 rounded-lg py-0.5 text-start outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring">
                <span className="truncate font-medium">{t('common.filesChanged', { count: files.length })}</span>
                {totals && <DiffStat additions={totals.added} deletions={totals.removed} className="shrink-0 text-ui" />}
                <ChevronRightIcon
                  className="size-3.5 shrink-0 text-muted-foreground transition-transform group-data-[state=open]:rotate-90"
                  aria-hidden="true"
                />
              </CollapsibleTrigger>
              <Button
                type="button"
                variant="outline"
                size="xs"
                className="shrink-0 gap-1.5 rounded-lg bg-background/60 px-2 font-medium shadow-none hover:bg-element-hover"
                onClick={() => openReview()}
              >
                <FileDiffIcon className="size-3.5 text-muted-foreground" aria-hidden="true" />
                <span>{t('changes.review')}</span>
              </Button>
            </div>
            <CollapsibleContent>
              <ul className="border-t border-border/70">
                {files.map((file) => {
                  const folder = relativeFolderOf(file, projectPath)
                  return (
                    <li
                      key={file.key}
                      className="flex min-w-0 items-center gap-2 border-b border-border/60 px-3 py-1.5 last:border-b-0 hover:bg-element-hover/50"
                    >
                      <button
                        type="button"
                        className="flex min-w-0 flex-1 items-center gap-2 rounded-sm text-left outline-none focus-visible:ring-2 focus-visible:ring-ring"
                        title={file.absolute ?? file.path}
                        aria-label={t('conversation.viewTheChangesOf', { name: file.name })}
                        onClick={() => openReview(file.path)}
                      >
                        <FileIcon path={file.path} />
                        <span className="shrink-0 font-medium text-foreground">{file.name}</span>
                        {folder && (
                          <span className="min-w-0 truncate text-xs text-muted-foreground">{folder}</span>
                        )}
                        <span className="ml-auto shrink-0">
                          {file.binary ? (
                            <span className="text-xs text-muted-foreground">{t('common.binary')}</span>
                          ) : (
                            <DiffStat additions={file.added} deletions={file.removed} />
                          )}
                        </span>
                      </button>
                      <FileManagerButton
                        compact
                        className="shrink-0"
                        targetName={file.name}
                        onClick={() => void reveal(file)}
                      />
                    </li>
                  )
                })}
              </ul>
            </CollapsibleContent>
          </Collapsible>
          {revealError && (
            <Marker tone="error" role="alert" className="border-t border-border px-3 py-1.5">
              <MarkerIcon>
                <CircleAlertIcon aria-hidden="true" />
              </MarkerIcon>
              <MarkerContent>{revealError}</MarkerContent>
            </Marker>
          )}
        </section>
      )}
    </div>
  )
}

export default RunEndCard

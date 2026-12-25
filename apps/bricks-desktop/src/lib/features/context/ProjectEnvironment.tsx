import { useCallback, useEffect, useRef, useState } from 'react'
import { revealItemInDir } from '@tauri-apps/api/opener'
import { toast } from 'sonner'
import {
  CheckIcon,
  ChevronRightIcon,
  CopyIcon,
  EllipsisVerticalIcon,
  FileDiffIcon,
  FolderOpenIcon,
  GitBranchIcon,
  TriangleAlertIcon,
} from 'lucide-react'
import { fileManagerRevealTitle } from '$lib/features/file-icons/FileManagerButton'
import { t, useLanguage } from '$lib/i18n/i18n'
import { app, useApp } from '$lib/state/app'
import { errorMessage, gitStatus, type GitStatus, type Project } from '$lib/ipc/client'
import { FocusGate } from '$lib/state/focus-gate'
import { Button } from '$lib/components/ui/button'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '$lib/components/ui/dropdown-menu'
import SectionCard from '$lib/layout/SectionCard'

type GitResult =
  | { kind: 'error'; message: string }
  | { kind: 'ready'; status: GitStatus }

function headLabel(s: GitStatus): string {
  if (s.detached) return s.head ? t('context.detachedHead', { head: s.head }) : t('context.detachedHead2')
  const branch = s.branch ?? t('context.unknownBranch')
  return s.head ? branch : t('context.noCommits', { branch })
}

export interface ProjectEnvironmentProps {
  project: Project
}

export function ProjectEnvironment({ project }: ProjectEnvironmentProps) {
  useLanguage()
  const conversations = useApp((s) => s.conversations)
  const platform = useApp((s) => s.info?.platform)

  const projectId = project.id
  const projectMissing = project.missing
  const projectPath = project.folders[0] ?? ''

  /** Last git result, tagged with the project it describes. */
  const [git, setGit] = useState<{ projectId: string; result: GitResult } | null>(null)
  /** `null` while the first read of the current project is pending. */
  const gitView = git && git.projectId === projectId ? git.result : null

  const [copied, setCopied] = useState(false)

  const requestSeqRef = useRef(0)
  const inFlightProjectIdRef = useRef<string | null>(null)
  const queuedProjectIdRef = useRef<string | null>(null)
  const destroyedRef = useRef(false)
  const gitFocusGateRef = useRef(new FocusGate())
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  const lastRunningRef = useRef<Record<string, boolean>>({})
  const latestProjectRef = useRef({ id: projectId, missing: projectMissing })
  latestProjectRef.current = { id: projectId, missing: projectMissing }

  useEffect(() => {
    destroyedRef.current = false
    return () => {
      destroyedRef.current = true
      clearTimeout(copyTimerRef.current)
    }
  }, [])

  const refreshGit = useCallback(async (id: string, queueIfBusy = false) => {
    const gate = gitFocusGateRef.current
    if (gate.busy && inFlightProjectIdRef.current === id) {
      if (queueIfBusy) queuedProjectIdRef.current = id
      return
    }
    const seq = ++requestSeqRef.current
    inFlightProjectIdRef.current = id
    queuedProjectIdRef.current = null
    try {
      const status = await gate.track(() => gitStatus(id))
      if (seq === requestSeqRef.current && !destroyedRef.current) {
        setGit({ projectId: id, result: { kind: 'ready', status } })
      }
    } catch (e) {
      if (seq === requestSeqRef.current && !destroyedRef.current) {
        setGit({ projectId: id, result: { kind: 'error', message: errorMessage(e) } })
      }
    } finally {
      if (seq === requestSeqRef.current) {
        inFlightProjectIdRef.current = null
        const latest = latestProjectRef.current
        if (!destroyedRef.current && queuedProjectIdRef.current === latest.id && !latest.missing) {
          const queued = queuedProjectIdRef.current
          queuedProjectIdRef.current = null
          if (queued) void refreshGit(queued)
        }
      }
    }
  }, [])

  // Project change: read the workspace state of the new folder.
  useEffect(() => {
    if (!projectMissing) void refreshGit(projectId)
  }, [projectId, projectMissing, refreshGit])

  // A run finished in a conversation of this project: the working tree may
  // have changed. Plain memory of each conversation's last state (not UI state).
  useEffect(() => {
    const checkFinished = () => {
      let finished = false
      for (const c of conversations.values()) {
        const running = c.running
        if (c.projectId === projectId && !running && lastRunningRef.current[c.sessionId] === true) {
          finished = true
        }
        lastRunningRef.current[c.sessionId] = running
      }
      if (finished && !projectMissing) void refreshGit(projectId, true)
    }
    checkFinished()
    const unsubs: (() => void)[] = []
    for (const c of conversations.values()) {
      if (c.projectId === projectId) {
        unsubs.push(c.subscribe(checkFinished))
      }
    }
    return () => {
      for (const unsub of unsubs) unsub()
    }
  }, [conversations, projectId, projectMissing, refreshGit])

  // Window focus refresh (gated).
  useEffect(() => {
    const onFocus = () => {
      if (!projectMissing && gitFocusGateRef.current.canRunOnFocus()) {
        void refreshGit(projectId)
      }
    }
    window.addEventListener('focus', onFocus)
    return () => window.removeEventListener('focus', onFocus)
  }, [projectId, projectMissing, refreshGit])

  async function copyPath() {
    try {
      await navigator.clipboard.writeText(projectPath)
      setCopied(true)
      clearTimeout(copyTimerRef.current)
      copyTimerRef.current = setTimeout(() => setCopied(false), 1500)
    } catch (e) {
      toast.error(t('common.couldNotCopy'), { description: errorMessage(e) })
    }
  }

  const revealLabel = fileManagerRevealTitle(platform)

  return (
    <SectionCard
      title={t('context.overview')}
      actions={
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button
              variant="ghost"
              size="icon-xs"
              className="text-muted-foreground hover:text-foreground"
              aria-label={t('common.actions')}
              title={t('common.actions')}
            >
              <EllipsisVerticalIcon aria-hidden="true" />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="w-56">
            <DropdownMenuItem onSelect={() => void copyPath()}>
              {copied ? <CheckIcon aria-hidden="true" /> : <CopyIcon aria-hidden="true" />}
              {copied ? t('common.copied') : t('context.copyTheFolderPath')}
            </DropdownMenuItem>
            <DropdownMenuItem
              disabled={projectMissing}
              onSelect={() => void revealItemInDir(projectPath).catch(() => {})}
            >
              <FolderOpenIcon aria-hidden="true" />
              {revealLabel}
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      }
    >
      <div className="-mx-3.5 -my-2.5 divide-y divide-border-subtle text-xs">
        <button
          type="button"
          onClick={() => app.setRightView('changes')}
          className="flex w-full items-center justify-between gap-2 px-3.5 py-2 text-left transition-colors hover:bg-element-hover"
        >
          <span className="flex items-center gap-2 font-medium text-foreground">
            <FileDiffIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
            <span>{t('common.changes')}</span>
          </span>
          <ChevronRightIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
        </button>

        <div className="flex items-center justify-between gap-3 px-3.5 py-2">
          <span className="flex shrink-0 items-center gap-2 text-muted-foreground">
            <GitBranchIcon className="size-3.5 shrink-0" aria-hidden="true" />
            <span>Git</span>
          </span>
          <span className="min-w-0 truncate text-right">
            {projectMissing ? (
              <span className="text-muted-foreground">{t('context.folderNotFound')}</span>
            ) : gitView === null ? (
              <span className="text-muted-foreground">{t('context.readingTheRepositoryStatus')}</span>
            ) : gitView.kind === 'error' ? (
              <span className="inline-flex items-center gap-1 text-destructive" title={gitView.message}>
                <TriangleAlertIcon className="size-3 shrink-0" aria-hidden="true" />
                <span>{t('context.gitUnavailable', { message: gitView.message })}</span>
              </span>
            ) : !gitView.status.is_repo ? (
              <span className="text-muted-foreground">{t('common.gitIsntInstalledInThisFolder')}</span>
            ) : (
              <span className="font-mono font-medium text-foreground" title={headLabel(gitView.status)}>
                {headLabel(gitView.status)}
              </span>
            )}
          </span>
        </div>
      </div>
    </SectionCard>
  )
}

export default ProjectEnvironment

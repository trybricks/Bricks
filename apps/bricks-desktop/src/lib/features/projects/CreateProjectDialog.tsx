// Create Project dialog: chooses one or more folders on disk, detects existing
// projects sharing a folder, and names the project when needed. Mounted once in App.tsx.
import { useEffect, useMemo, useRef, useState } from 'react'
import { open as openDialog } from '@tauri-apps/api/dialog'
import { CornerDownLeftIcon, FolderIcon, FolderPlusIcon, XIcon } from 'lucide-react'
import { Button } from '$lib/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '$lib/components/ui/dialog'
import { Input } from '$lib/components/ui/input'
import { t, useLanguage } from '$lib/i18n/i18n'
import type { Project } from '$lib/ipc/client'
import { app, useApp } from '$lib/state/app'
import { router } from '$lib/state/router'

type Step = 'folders' | 'existing' | 'name'

const MAX_NAME_CHARS = 120
const RESERVED_NAMES = new Set(['no project', 'sans projet'])

export function folderBasename(path: string): string {
  const trimmed = path.replace(/[\\/]+$/, '')
  if (!trimmed) return path
  const parts = trimmed.split(/[\\/]/)
  return parts[parts.length - 1] || path
}

function normalizeFolderKey(path: string): string {
  const trimmed = path.trim().replace(/[\\/]+$/, '')
  return trimmed || path.trim()
}

function findExistingProject(projects: readonly Project[], chosen: readonly string[]): Project | null {
  if (chosen.length === 0) return null
  const keys = new Set(chosen.map(normalizeFolderKey))
  const matches = projects.filter(
    (p) => !p.chats && p.folders.some((f) => keys.has(normalizeFolderKey(f))),
  )
  if (matches.length === 0) return null
  matches.sort((a, b) => (b.last_opened_at - a.last_opened_at) || (b.added_at - a.added_at))
  return matches[0]
}

function validateProjectName(raw: string, projects: readonly Project[]): string | null {
  const trimmed = raw.trim()
  if (!trimmed) return t('createProject.nameEmpty')
  if ([...trimmed].length > MAX_NAME_CHARS) {
    return t('createProject.nameTooLong', { max: MAX_NAME_CHARS })
  }
  const lowered = trimmed.toLowerCase()
  if (RESERVED_NAMES.has(lowered)) return t('createProject.nameReserved')
  if (projects.some((p) => p.name.trim().toLowerCase() === lowered)) {
    return t('createProject.nameTaken')
  }
  return null
}

export function CreateProjectDialog() {
  useLanguage()
  const dialogState = useApp((s) => s.createProjectDialog)
  const projects = useApp((s) => s.projects)

  const [step, setStep] = useState<Step>('folders')
  const [nameBackStep, setNameBackStep] = useState<'folders' | 'existing'>('folders')
  const [folders, setFolders] = useState<string[]>([])
  const [name, setName] = useState('')
  const [submitting, setSubmitting] = useState(false)

  const nameInputRef = useRef<HTMLInputElement | null>(null)
  const wasOpenRef = useRef(false)

  // Reset state whenever the dialog transitions from closed to open.
  useEffect(() => {
    if (dialogState.open && !wasOpenRef.current) {
      const initial: string[] = []
      const seen = new Set<string>()
      for (const f of dialogState.initialFolders) {
        const key = normalizeFolderKey(f)
        if (f.trim() && !seen.has(key)) {
          seen.add(key)
          initial.push(f.trim())
        }
      }
      setFolders(initial)
      setName('')
      setStep('folders')
      setNameBackStep('folders')
      setSubmitting(false)
    }
    wasOpenRef.current = dialogState.open
  }, [dialogState.open, dialogState.initialFolders])

  // Select the pre-filled name when entering the naming step.
  useEffect(() => {
    if (dialogState.open && step === 'name') {
      const timer = requestAnimationFrame(() => {
        nameInputRef.current?.focus()
        nameInputRef.current?.select()
      })
      return () => cancelAnimationFrame(timer)
    }
  }, [dialogState.open, step])

  const existingProject = useMemo(
    () => findExistingProject(projects, folders),
    [projects, folders],
  )

  const defaultName = useMemo(
    () => folders.map(folderBasename).join(' + '),
    [folders],
  )

  const singleUnused = useMemo(() => {
    if (folders.length !== 1) return false
    if (existingProject !== null) return false
    return validateProjectName(folderBasename(folders[0]), projects) === null
  }, [folders, existingProject, projects])

  const nameError = useMemo(
    () => (step === 'name' ? validateProjectName(name, projects) : null),
    [step, name, projects],
  )

  async function pickFolders() {
    const picked = await openDialog({
      directory: true,
      multiple: true,
      title: t('app.chooseTheProjectFolder'),
    })
    if (!picked) return
    const list = Array.isArray(picked) ? picked : [picked]
    setFolders((prev) => {
      const next = [...prev]
      const seen = new Set(prev.map(normalizeFolderKey))
      for (const entry of list) {
        const trimmed = entry.trim()
        const key = normalizeFolderKey(trimmed)
        if (trimmed && !seen.has(key)) {
          seen.add(key)
          next.push(trimmed)
        }
      }
      return next
    })
  }

  function removeFolder(index: number) {
    setFolders((prev) => prev.filter((_, i) => i !== index))
  }

  function goToName(from: 'folders' | 'existing') {
    setNameBackStep(from)
    setName(defaultName)
    setStep('name')
  }

  async function finishCreate(explicitName: string | null) {
    if (submitting || folders.length === 0) return
    setSubmitting(true)
    try {
      const project = await app.createProject(explicitName, folders)
      if (project) {
        await router.openNewSession(project.id)
      }
    } finally {
      setSubmitting(false)
    }
  }

  function handleFoldersPrimary() {
    if (folders.length === 0 || submitting) return
    if (singleUnused) {
      void finishCreate(null)
      return
    }
    if (existingProject) {
      setStep('existing')
      return
    }
    goToName('folders')
  }

  function handleUseExisting() {
    if (!existingProject) return
    const targetId = existingProject.id
    app.closeCreateProject()
    void router.openNewSession(targetId)
  }

  function handleSubmitName() {
    if (nameError || submitting || folders.length === 0) return
    void finishCreate(name.trim())
  }

  function onOpenChange(open: boolean) {
    if (!open) app.closeCreateProject()
  }

  return (
    <Dialog open={dialogState.open} onOpenChange={onOpenChange}>
      <DialogContent className="w-[calc(100vw-2rem)] max-w-[400px] gap-0 rounded-[22px] border border-border/70 bg-card p-5 shadow-float sm:max-w-[400px] sm:rounded-[22px]">
        {step === 'folders' && (
          <>
            <DialogTitle className="pr-6 text-[15px] font-semibold tracking-tight text-foreground">
              {t('createProject.title')}
            </DialogTitle>

            <div className="mt-4 flex flex-col gap-2">
              {folders.length > 0 && (
                <ul className="flex max-h-48 flex-col gap-1 overflow-y-auto">
                  {folders.map((folder, index) => {
                    const label = folderBasename(folder)
                    return (
                      <li
                        key={folder}
                        className="flex min-w-0 items-center gap-2 rounded-xl border border-border/60 bg-background/60 px-3 py-1.5 text-ui"
                      >
                        <FolderIcon className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
                        <span className="min-w-0 flex-1 truncate font-medium text-foreground">
                          {label}
                        </span>
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon-xs"
                          className="shrink-0 bg-transparent text-muted-foreground hover:bg-transparent hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
                          aria-label={t('createProject.removeFolder', { name: label })}
                          onClick={() => removeFolder(index)}
                        >
                          <XIcon className="size-3.5" aria-hidden="true" />
                        </Button>
                      </li>
                    )
                  })}
                </ul>
              )}

              <button
                type="button"
                onClick={() => void pickFolders()}
                className="inline-flex h-9 w-full cursor-pointer items-center justify-center gap-2 rounded-full border border-dashed border-border-strong px-4 text-[13px] font-medium text-foreground transition-colors hover:bg-element-hover focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
              >
                <FolderPlusIcon className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
                <span>{t('createProject.addFolder')}</span>
              </button>
            </div>

            <div className="mt-5 flex items-center justify-end gap-2">
              <button
                type="button"
                className="inline-flex h-8 cursor-pointer items-center justify-center rounded-full px-3 text-[13px] font-medium text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                onClick={() => app.closeCreateProject()}
              >
                {t('common.cancel')}
              </button>
              <button
                type="button"
                disabled={folders.length === 0 || submitting}
                className="inline-flex h-8 cursor-pointer items-center justify-center gap-1.5 rounded-full bg-foreground px-4 text-[13px] font-medium text-background transition-all hover:opacity-90 active:scale-[0.97] disabled:cursor-not-allowed disabled:opacity-50 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                onClick={handleFoldersPrimary}
              >
                <span>{singleUnused ? t('createProject.create') : t('createProject.next')}</span>
                {singleUnused && <CornerDownLeftIcon className="size-3.5" aria-hidden="true" />}
              </button>
            </div>
          </>
        )}

        {step === 'existing' && existingProject && (
          <>
            <DialogTitle className="pr-6 text-[15px] font-semibold tracking-tight text-foreground">
              {t('createProject.existingTitle')}
            </DialogTitle>
            <DialogDescription className="mt-2.5 text-[13.5px] leading-snug text-muted-foreground">
              {t('createProject.existingDescription', { name: existingProject.name })}
            </DialogDescription>

            <div className="mt-5 flex flex-wrap items-center justify-end gap-2">
              <button
                type="button"
                className="inline-flex h-8 cursor-pointer items-center justify-center rounded-full px-3 text-[13px] font-medium text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                onClick={() => setStep('folders')}
              >
                {t('common.back')}
              </button>
              <button
                type="button"
                className="inline-flex h-8 cursor-pointer items-center justify-center rounded-full border border-border px-3.5 text-[13px] font-medium text-foreground transition-colors hover:bg-element-hover focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                onClick={() => goToName('existing')}
              >
                {t('createProject.createNew')}
              </button>
              <button
                type="button"
                className="inline-flex h-8 cursor-pointer items-center justify-center rounded-full bg-foreground px-4 text-[13px] font-medium text-background transition-all hover:opacity-90 active:scale-[0.97] focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                onClick={handleUseExisting}
              >
                {t('createProject.useExisting')}
              </button>
            </div>
          </>
        )}

        {step === 'name' && (
          <form
            onSubmit={(e) => {
              e.preventDefault()
              handleSubmitName()
            }}
          >
            <DialogTitle className="pr-6 text-[15px] font-semibold tracking-tight text-foreground">
              {t('createProject.nameTitle')}
            </DialogTitle>

            <div className="mt-4">
              <Input
                ref={nameInputRef}
                value={name}
                onChange={(e) => setName(e.target.value)}
                onFocus={(e) => e.currentTarget.select()}
                aria-label={t('createProject.nameLabel')}
                aria-invalid={nameError !== null}
                placeholder={t('createProject.namePlaceholder')}
                autoComplete="off"
                className="h-9 rounded-xl text-ui"
              />
              {nameError && (
                <p role="alert" className="mt-1.5 text-xs text-destructive">
                  {nameError}
                </p>
              )}
            </div>

            <div className="mt-5 flex items-center justify-end gap-2">
              <button
                type="button"
                className="inline-flex h-8 cursor-pointer items-center justify-center rounded-full px-3 text-[13px] font-medium text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                onClick={() => setStep(nameBackStep)}
              >
                {t('common.back')}
              </button>
              <button
                type="submit"
                disabled={nameError !== null || submitting || folders.length === 0}
                className="inline-flex h-8 cursor-pointer items-center justify-center gap-1.5 rounded-full bg-foreground px-4 text-[13px] font-medium text-background transition-all hover:opacity-90 active:scale-[0.97] disabled:cursor-not-allowed disabled:opacity-50 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
              >
                <span>{t('createProject.create')}</span>
                <CornerDownLeftIcon className="size-3.5" aria-hidden="true" />
              </button>
            </div>
          </form>
        )}
      </DialogContent>
    </Dialog>
  )
}

export default CreateProjectDialog

import { Fragment, useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react'
import { revealItemInDir } from '@tauri-apps/api/opener'
import {
  ArrowUpDownIcon,
  ArrowUpRightIcon,
  ChevronDownIcon,
  ChevronUpIcon,
  EllipsisVerticalIcon,
  FolderIcon,
  GitForkIcon,
  MessageSquareIcon,
  PencilIcon,
  SearchIcon,
  TrashIcon,
  XIcon,
} from 'lucide-react'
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
import { Button } from '$lib/components/ui/button'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '$lib/components/ui/dropdown-menu'
import { Input } from '$lib/components/ui/input'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '$lib/components/ui/select'
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from '$lib/components/ui/table'
import { FileManagerButton } from '$lib/features/file-icons/FileManagerButton'
import { dateTimeFormat, localeTag, t, useLanguage } from '$lib/i18n/i18n'
import type { Project, SessionItem } from '$lib/ipc/client'
import EmptyState from '$lib/layout/EmptyState'
import StatusDot from '$lib/layout/StatusDot'
import { app, useApp } from '$lib/state/app'
import { useConversation, type Conversation } from '$lib/state/conversation'
import { router } from '$lib/state/router'
import { cn } from '$lib/utils'

type SortColumn = 'title' | 'project' | 'created' | 'opened'
type SortOption =
  | 'opened_desc'
  | 'opened_asc'
  | 'created_desc'
  | 'created_asc'
  | 'title_asc'
  | 'title_desc'
  | 'project_asc'
  | 'project_desc'

const cellDateFormatter = dateTimeFormat({ dateStyle: 'medium', timeStyle: 'short' })
const fullDateFormatter = dateTimeFormat({ dateStyle: 'full', timeStyle: 'medium' })

function isSortOption(value: string): value is SortOption {
  return (
    value === 'opened_desc' ||
    value === 'opened_asc' ||
    value === 'created_desc' ||
    value === 'created_asc' ||
    value === 'title_asc' ||
    value === 'title_desc' ||
    value === 'project_asc' ||
    value === 'project_desc'
  )
}

function projectLabelFor(project: Project | undefined): string {
  if (!project) return t('common.unknownProject')
  return project.chats ? t('sessions.chats') : project.name
}

function sessionDisplayTitle(session: SessionItem): string {
  const trimmed = session.title.trim()
  if (trimmed) return trimmed
  return session.message_count === 0 ? t('common.newConversation') : t('common.untitled')
}

function formatTimestamp(timestampMs: number): { short: string; full: string; iso?: string } {
  if (!Number.isFinite(timestampMs) || timestampMs <= 0) {
    return { short: '—', full: '' }
  }
  return {
    short: cellDateFormatter.format(timestampMs),
    full: fullDateFormatter.format(timestampMs),
    iso: new Date(timestampMs).toISOString(),
  }
}

interface SessionRowProps {
  session: SessionItem
  project: Project | undefined
  conversation: Conversation | undefined
  isEditing: boolean
  draft: string
  onDraftChange: (value: string) => void
  onStartRename: (session: SessionItem) => void
  onCommitRename: () => void
  onCancelRename: () => void
  onAskDelete: (session: SessionItem) => void
  renameInputRef: React.RefObject<HTMLInputElement | null>
}

function SessionRow({
  session,
  project,
  conversation,
  isEditing,
  draft,
  onDraftChange,
  onStartRename,
  onCommitRename,
  onCancelRename,
  onAskDelete,
  renameInputRef,
}: SessionRowProps) {
  const convRunning = useConversation(conversation, (c) => c.running) ?? false
  const keepFocusRef = useRef(false)
  const isRunning = session.running || convRunning
  const title = sessionDisplayTitle(session)
  const projectLabel = project
    ? project.chats
      ? t('sessions.chats')
      : project.name
    : t('common.unknownProject')

  const rawRevealPath = (project && !project.chats ? project.path : null) ?? session.working_dir
  const revealPath = rawRevealPath?.trim() ? rawRevealPath.trim() : null

  const created = formatTimestamp(session.created_at)
  const opened = formatTimestamp(session.updated_at || session.created_at)

  function onRenameKeyDown(e: KeyboardEvent<HTMLInputElement>) {
    if (e.nativeEvent.isComposing || e.keyCode === 229) return
    if (e.key === 'Enter') {
      e.preventDefault()
      e.stopPropagation()
      onCommitRename()
    } else if (e.key === 'Escape') {
      e.preventDefault()
      e.stopPropagation()
      onCancelRename()
    }
  }

  return (
    <TableRow
      className="group cursor-pointer border-border-subtle/70 hover:bg-element-hover/80"
      onClick={() => {
        if (!isEditing) void router.openSession(session.id)
      }}
    >
      <TableCell className="max-w-0 py-2.5 pl-4">
        <div className="flex min-w-0 items-center gap-2">
          {isEditing ? (
            <Input
              ref={renameInputRef}
              value={draft}
              onChange={(e) => onDraftChange(e.target.value)}
              onClick={(e) => e.stopPropagation()}
              onKeyDown={onRenameKeyDown}
              onBlur={onCommitRename}
              aria-label={t('navigation.newConversationTitle')}
              maxLength={200}
              autoComplete="off"
              className="h-7 max-w-md text-ui"
            />
          ) : (
            <>
              <button
                type="button"
                title={t('sessions.renameHint')}
                className="min-w-0 truncate rounded-md px-1.5 py-0.5 text-left font-medium text-foreground transition-colors hover:bg-element-selected focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                onClick={(e) => {
                  e.stopPropagation()
                  onStartRename(session)
                }}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' || e.key === ' ') e.stopPropagation()
                }}
              >
                {title}
              </button>
              {isRunning && (
                <StatusDot
                  status="running"
                  label={t('sessions.runningInBackground')}
                  title={t('sessions.runningInBackground')}
                />
              )}
            </>
          )}
        </div>
      </TableCell>

      <TableCell className="w-48 max-w-56 py-2.5">
        <div className="flex min-w-0 items-center gap-1.5 text-ui text-muted-foreground">
          {project && !project.chats && (
            <FolderIcon className="size-3.5 shrink-0 opacity-75" aria-hidden="true" />
          )}
          <span className="truncate">{projectLabel}</span>
        </div>
      </TableCell>

      <TableCell className="w-44 py-2.5 text-ui text-muted-foreground tabular-nums">
        {created.iso ? (
          <time dateTime={created.iso} title={created.full}>
            {created.short}
          </time>
        ) : (
          <span>{created.short}</span>
        )}
      </TableCell>

      <TableCell className="w-56 py-2.5 pr-3">
        <div className="flex items-center justify-between gap-2">
          <span className="text-ui text-muted-foreground tabular-nums">
            {opened.iso ? (
              <time dateTime={opened.iso} title={opened.full}>
                {opened.short}
              </time>
            ) : (
              <span>{opened.short}</span>
            )}
          </span>

          <div
            className="flex shrink-0 items-center gap-1"
            onClick={(e) => e.stopPropagation()}
          >
            <FileManagerButton
              compact
              targetName={project && !project.chats ? project.name : title}
              disabled={!revealPath}
              title={!revealPath ? t('sessions.openFolder') : undefined}
              onClick={(e) => {
                e.stopPropagation()
                if (revealPath) void revealItemInDir(revealPath).catch(() => {})
              }}
            />

            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-xs"
                  className="text-muted-foreground hover:text-foreground"
                  aria-label={t('navigation.actionsForConversation', { title })}
                  onClick={(e) => e.stopPropagation()}
                >
                  <EllipsisVerticalIcon className="size-3.5" aria-hidden="true" />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent
                align="end"
                className="w-44"
                onClick={(e) => e.stopPropagation()}
                onCloseAutoFocus={(e) => {
                  if (keepFocusRef.current) e.preventDefault()
                  keepFocusRef.current = false
                }}
              >
                <DropdownMenuItem onSelect={() => void router.openSession(session.id)}>
                  <ArrowUpRightIcon className="size-4" aria-hidden="true" />
                  {t('sessionInfo.open')}
                </DropdownMenuItem>
                <DropdownMenuItem
                  onSelect={() => {
                    keepFocusRef.current = true
                    onStartRename(session)
                  }}
                >
                  <PencilIcon className="size-4" aria-hidden="true" />
                  {t('navigation.rename')}
                </DropdownMenuItem>
                <DropdownMenuItem onSelect={() => void app.forkSession(session.id)}>
                  <GitForkIcon className="size-4" aria-hidden="true" />
                  {t('navigation.fork')}
                </DropdownMenuItem>
                <DropdownMenuSeparator />
                <DropdownMenuItem
                  variant="destructive"
                  onSelect={() => {
                    keepFocusRef.current = true
                    onAskDelete(session)
                  }}
                >
                  <TrashIcon className="size-4" aria-hidden="true" />
                  {t('common.delete')}
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          </div>
        </div>
      </TableCell>
    </TableRow>
  )
}

export function SessionsPage() {
  const language = useLanguage()
  const sessions = useApp((s) => s.allSessions)
  const projects = useApp((s) => s.projects)
  const conversations = useApp((s) => s.conversations)

  const [query, setQuery] = useState('')
  const [sortBy, setSortBy] = useState<SortOption>('opened_desc')

  const [editingId, setEditingId] = useState<string | null>(null)
  const [draft, setDraft] = useState('')
  const renamingIdRef = useRef<string | null>(null)
  const renameInputRef = useRef<HTMLInputElement | null>(null)

  const [deleteTarget, setDeleteTarget] = useState<SessionItem | null>(null)
  const [deleteOpen, setDeleteOpen] = useState(false)

  const projectsById = useMemo(
    () => new Map(projects.map((p) => [p.id, p])),
    [projects],
  )

  useEffect(() => {
    if (editingId !== null && renameInputRef.current) {
      renameInputRef.current.focus()
      renameInputRef.current.select()
    }
  }, [editingId])

  const sortOptions: { value: SortOption; label: string }[] = [
    { value: 'opened_desc', label: t('sessions.sortOpenedDesc') },
    { value: 'opened_asc', label: t('sessions.sortOpenedAsc') },
    { value: 'created_desc', label: t('sessions.sortCreatedDesc') },
    { value: 'created_asc', label: t('sessions.sortCreatedAsc') },
    { value: 'title_asc', label: t('sessions.sortTitleAsc') },
    { value: 'title_desc', label: t('sessions.sortTitleDesc') },
    { value: 'project_asc', label: t('sessions.sortProjectAsc') },
    { value: 'project_desc', label: t('sessions.sortProjectDesc') },
  ]

  function toggleColumnSort(column: SortColumn) {
    setSortBy((prev) => {
      switch (column) {
        case 'title':
          return prev === 'title_asc' ? 'title_desc' : 'title_asc'
        case 'project':
          return prev === 'project_asc' ? 'project_desc' : 'project_asc'
        case 'created':
          return prev === 'created_desc' ? 'created_asc' : 'created_desc'
        case 'opened':
          return prev === 'opened_desc' ? 'opened_asc' : 'opened_desc'
      }
    })
  }

  function renderSortHeader(column: SortColumn, label: string) {
    const active = sortBy.startsWith(`${column}_`)
    const asc = sortBy.endsWith('_asc')
    const Icon = active ? (asc ? ChevronUpIcon : ChevronDownIcon) : ChevronDownIcon
    return (
      <button
        type="button"
        onClick={() => toggleColumnSort(column)}
        aria-pressed={active}
        className={cn(
          'inline-flex cursor-pointer items-center gap-1 rounded-sm tracking-wide uppercase transition-colors hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none',
          active && 'text-foreground',
        )}
      >
        <span>{label}</span>
        <Icon
          className={cn(
            'size-3.5 shrink-0 transition-opacity',
            active ? 'opacity-100' : 'opacity-35',
          )}
          aria-hidden="true"
        />
      </button>
    )
  }

  const isProjectSort = sortBy === 'project_asc' || sortBy === 'project_desc'

  const visibleSessions = useMemo(() => {
    const needle = query.trim().toLowerCase()
    const filtered = needle
      ? sessions.filter((s) => {
          const project = s.project_id ? projectsById.get(s.project_id) : undefined
          const projectLabel = projectLabelFor(project)
          const display = sessionDisplayTitle(s)
          return (
            s.title.toLowerCase().includes(needle) ||
            display.toLowerCase().includes(needle) ||
            projectLabel.toLowerCase().includes(needle) ||
            s.id.toLowerCase().includes(needle)
          )
        })
      : [...sessions]

    const tag = localeTag()
    return filtered.sort((a, b) => {
      switch (sortBy) {
        case 'opened_desc':
          return (b.updated_at || b.created_at) - (a.updated_at || a.created_at)
        case 'opened_asc':
          return (a.updated_at || a.created_at) - (b.updated_at || b.created_at)
        case 'created_desc':
          return b.created_at - a.created_at
        case 'created_asc':
          return a.created_at - b.created_at
        case 'title_asc':
          return sessionDisplayTitle(a).localeCompare(sessionDisplayTitle(b), tag, {
            sensitivity: 'base',
          })
        case 'title_desc':
          return sessionDisplayTitle(b).localeCompare(sessionDisplayTitle(a), tag, {
            sensitivity: 'base',
          })
        case 'project_asc':
        case 'project_desc': {
          const projA = a.project_id ? projectsById.get(a.project_id) : undefined
          const projB = b.project_id ? projectsById.get(b.project_id) : undefined
          const isChatsA = Boolean(projA?.chats)
          const isChatsB = Boolean(projB?.chats)
          if (isChatsA !== isChatsB) return isChatsA ? 1 : -1
          const pa = projectLabelFor(projA)
          const pb = projectLabelFor(projB)
          const cmp = pa.localeCompare(pb, tag, { sensitivity: 'base' })
          if (cmp !== 0) return sortBy === 'project_asc' ? cmp : -cmp
          return (b.updated_at || b.created_at) - (a.updated_at || a.created_at)
        }
      }
    })
  }, [sessions, projectsById, query, sortBy, language])

  const projectGroups = useMemo(() => {
    if (!isProjectSort) return []
    const groups: Array<{ key: string; label: string; isChats: boolean; items: SessionItem[] }> = []
    for (const session of visibleSessions) {
      const project = session.project_id ? projectsById.get(session.project_id) : undefined
      const key = project ? project.id : '__unknown__'
      const label = projectLabelFor(project)
      const isChats = Boolean(project?.chats)
      const last = groups[groups.length - 1]
      if (last && last.key === key) last.items.push(session)
      else groups.push({ key, label, isChats, items: [session] })
    }
    return groups
  }, [isProjectSort, visibleSessions, projectsById])

  function startRename(session: SessionItem) {
    renamingIdRef.current = session.id
    setEditingId(session.id)
    setDraft(session.title)
  }

  function commitRename() {
    const id = renamingIdRef.current
    if (!id) return
    renamingIdRef.current = null
    setEditingId(null)
    const session = sessions.find((s) => s.id === id)
    const next = draft.trim()
    if (session && next && next !== session.title) {
      void app.renameSession(id, next)
    }
  }

  function cancelRename() {
    renamingIdRef.current = null
    setEditingId(null)
  }

  function askDelete(session: SessionItem) {
    setDeleteTarget(session)
    setDeleteOpen(true)
  }

  function confirmDelete() {
    const target = deleteTarget
    setDeleteOpen(false)
    if (target) void app.deleteSession(target.id)
  }

  const deleteTargetTitle = deleteTarget ? sessionDisplayTitle(deleteTarget) : ''
  const deleteTargetRunning = deleteTarget
    ? Boolean(deleteTarget.running || conversations.get(deleteTarget.id)?.running)
    : false

  return (
    <div
      className="flex h-full min-h-0 w-full flex-col px-4 pt-2 pb-4"
      role="region"
      aria-label={t('sessions.title')}
    >
      <div className="mx-auto flex h-full min-h-0 w-full max-w-6xl flex-col gap-4">
        <header className="flex flex-wrap items-center justify-between gap-3 px-1">
          <h1 className="text-2xl font-semibold tracking-tight text-foreground">
            {t('sessions.title')}
          </h1>

          <div className="flex flex-1 flex-wrap items-center justify-end gap-2.5">
            <div className="relative w-full max-w-sm min-w-52">
              <SearchIcon
                className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-muted-foreground"
                aria-hidden="true"
              />
              <Input
                type="search"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t('sessions.filterPlaceholder')}
                aria-label={t('sessions.filterPlaceholder')}
                autoComplete="off"
                spellCheck={false}
                className={cn('h-8 bg-card/60 pl-9 text-ui', query && 'pr-8')}
              />
              {query && (
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-xs"
                  className="absolute top-1/2 right-1 -translate-y-1/2 text-muted-foreground hover:text-foreground"
                  aria-label={t('common.close')}
                  onClick={() => setQuery('')}
                >
                  <XIcon className="size-3.5" aria-hidden="true" />
                </Button>
              )}
            </div>

            <Select
              value={sortBy}
              onValueChange={(value) => {
                if (isSortOption(value)) setSortBy(value)
              }}
            >
              <SelectTrigger
                size="sm"
                aria-label={t('sessions.sortBy')}
                className="w-52 bg-card/60 text-ui"
              >
                <span className="flex min-w-0 items-center gap-2 truncate">
                  <ArrowUpDownIcon
                    className="size-3.5 shrink-0 text-muted-foreground"
                    aria-hidden="true"
                  />
                  <SelectValue />
                </span>
              </SelectTrigger>
              <SelectContent align="end">
                {sortOptions.map((opt) => (
                  <SelectItem key={opt.value} value={opt.value}>
                    {opt.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
        </header>

        <div className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-2xl border border-border bg-card/60 shadow-sm">
          {sessions.length === 0 ? (
            <div className="grid flex-1 place-items-center p-6">
              <EmptyState icon={MessageSquareIcon} title={t('sessions.empty')} />
            </div>
          ) : visibleSessions.length === 0 ? (
            <div className="grid flex-1 place-items-center p-6">
              <EmptyState icon={SearchIcon} title={t('sessions.noMatches')} />
            </div>
          ) : (
            <ScrollArea
              className="min-h-0 flex-1 overflow-hidden"
              viewportClass="[&_[data-slot=table-container]]:overflow-visible"
            >
              <Table className="table-fixed">
                <TableHeader className="sticky top-0 z-10 bg-card/95 backdrop-blur-sm">
                  <TableRow className="border-border hover:bg-transparent">
                    <TableHead className="pl-4 text-caption font-medium tracking-wide text-muted-foreground uppercase">
                      {renderSortHeader('title', t('sessions.columnConversation'))}
                    </TableHead>
                    <TableHead className="w-48 text-caption font-medium tracking-wide text-muted-foreground uppercase">
                      {renderSortHeader('project', t('sessions.columnProject'))}
                    </TableHead>
                    <TableHead className="w-44 text-caption font-medium tracking-wide text-muted-foreground uppercase">
                      {renderSortHeader('created', t('sessions.columnCreated'))}
                    </TableHead>
                    <TableHead className="w-56 pr-3 text-caption font-medium tracking-wide text-muted-foreground uppercase">
                      {renderSortHeader('opened', t('sessions.columnOpened'))}
                    </TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {isProjectSort
                    ? projectGroups.map((group, groupIndex) => (
                        <Fragment key={group.key}>
                          <TableRow
                            className={cn(
                              'bg-muted/35 hover:bg-muted/35',
                              groupIndex > 0 && 'border-t-2 border-border',
                            )}
                          >
                            <TableCell
                              colSpan={4}
                              className="py-1.5 pl-4 text-caption font-semibold text-foreground"
                            >
                              <div className="flex items-center gap-2">
                                {!group.isChats && (
                                  <FolderIcon
                                    className="size-3.5 shrink-0 text-muted-foreground"
                                    aria-hidden="true"
                                  />
                                )}
                                <span className="truncate">{group.label}</span>
                                <span className="font-mono text-xs font-normal text-muted-foreground tabular-nums">
                                  {group.items.length}
                                </span>
                              </div>
                            </TableCell>
                          </TableRow>
                          {group.items.map((session) => (
                            <SessionRow
                              key={session.id}
                              session={session}
                              project={session.project_id ? projectsById.get(session.project_id) : undefined}
                              conversation={conversations.get(session.id)}
                              isEditing={editingId === session.id}
                              draft={draft}
                              onDraftChange={setDraft}
                              onStartRename={startRename}
                              onCommitRename={commitRename}
                              onCancelRename={cancelRename}
                              onAskDelete={askDelete}
                              renameInputRef={renameInputRef}
                            />
                          ))}
                        </Fragment>
                      ))
                    : visibleSessions.map((session) => (
                        <SessionRow
                          key={session.id}
                          session={session}
                          project={session.project_id ? projectsById.get(session.project_id) : undefined}
                          conversation={conversations.get(session.id)}
                          isEditing={editingId === session.id}
                          draft={draft}
                          onDraftChange={setDraft}
                          onStartRename={startRename}
                          onCommitRename={commitRename}
                          onCancelRename={cancelRename}
                          onAskDelete={askDelete}
                          renameInputRef={renameInputRef}
                        />
                      ))}
                </TableBody>
              </Table>
            </ScrollArea>
          )}
        </div>
      </div>

      <AlertDialog
        open={deleteOpen}
        onOpenChange={(open) => {
          setDeleteOpen(open)
          if (!open) setDeleteTarget(null)
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('sessions.deleteConfirmTitle')}</AlertDialogTitle>
            <AlertDialogDescription>
              {t('sessions.deleteConfirmDescription', { title: deleteTargetTitle })}
              {deleteTargetRunning && ` ${t('navigation.theConversationIsRunningItWill')}`}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction variant="destructive" onClick={confirmDelete}>
              {t('common.delete')}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  )
}

export default SessionsPage

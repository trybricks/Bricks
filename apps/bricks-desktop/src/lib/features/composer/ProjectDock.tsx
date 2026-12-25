// Top dock tucked directly above the Composer card: shows the active session's
// project and, on a blank new session, lets the user pick another project,
// create a new one, or choose an existing folder on disk.
import { useMemo } from 'react'
import { open as openDialog } from '@tauri-apps/api/dialog'
import {
  CheckIcon,
  ChevronDownIcon,
  FolderIcon,
  FolderMinusIcon,
  FolderOpenIcon,
  FolderPlusIcon,
} from 'lucide-react'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '$lib/components/ui/dropdown-menu'
import { localeTag, t, useLanguage } from '$lib/i18n/i18n'
import { app, useApp } from '$lib/state/app'
import type { Conversation } from '$lib/state/conversation'
import { cn } from '$lib/utils'

export interface ProjectDockProps {
  conversation: Conversation | null
}

export function ProjectDock({ conversation }: ProjectDockProps) {
  const language = useLanguage()
  const projects = useApp((s) => s.projects)
  const currentProject = useApp((s) => s.currentProject)
  const folders = useApp((s) => s.folders)
  const chatsProject = useApp((s) => s.chatsProject)

  const sortedProjects = useMemo(() => {
    const tag = localeTag()
    return [...folders].sort((a, b) => a.name.localeCompare(b.name, tag, { sensitivity: 'base' }))
  }, [folders, language])

  const boundProject = conversation
    ? (projects.find((p) => p.id === conversation.projectId) ?? currentProject)
    : currentProject

  const label = boundProject
    ? boundProject.chats
      ? t('sessionInfo.noProject')
      : boundProject.name
    : t('composer.chooseProject')

  const Icon = boundProject?.chats ? FolderMinusIcon : FolderIcon

  async function pickExistingFolder() {
    const picked = await openDialog({
      directory: true,
      multiple: false,
      title: t('app.chooseTheProjectFolder'),
    })
    if (!picked || Array.isArray(picked)) return
    app.openCreateProject([picked])
  }

  if (conversation !== null) {
    return (
      <div
        aria-label={t('composer.projectDock')}
        className="inline-flex h-6 max-w-full items-center gap-1.5 rounded-full border border-border/70 bg-card/85 px-2.5 text-xs text-muted-foreground shadow-2xs"
      >
        <Icon className="size-3.5 shrink-0 text-muted-foreground/80" aria-hidden="true" />
        <span className="truncate font-medium text-foreground/85">{label}</span>
      </div>
    )
  }

  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        aria-label={t('composer.projectDock')}
        className={cn(
          'inline-flex h-6 max-w-full items-center gap-1.5 rounded-full border border-border/70 bg-card/85 px-2.5 text-xs text-muted-foreground shadow-2xs transition-colors outline-none',
          'hover:border-border-strong hover:bg-element-hover hover:text-foreground',
          'focus-visible:ring-2 focus-visible:ring-ring data-[state=open]:border-border-strong data-[state=open]:bg-element-selected data-[state=open]:text-foreground',
        )}
      >
        <Icon className="size-3.5 shrink-0 text-muted-foreground/80" aria-hidden="true" />
        <span className="truncate font-medium text-foreground/90">{label}</span>
        <ChevronDownIcon className="size-3 shrink-0 text-muted-foreground" aria-hidden="true" />
      </DropdownMenuTrigger>
      <DropdownMenuContent
        align="start"
        side="top"
        sideOffset={6}
        className="max-h-72 min-w-64 overflow-y-auto rounded-xl p-1.5 shadow-float"
      >
        {sortedProjects.map((folder) => {
          const selected = boundProject?.id === folder.id
          return (
            <DropdownMenuItem
              key={folder.id}
              className="h-8 gap-2 rounded-lg px-2 text-ui"
              onSelect={() => {
                void app.selectProject(folder.id)
              }}
            >
              <FolderIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
              <span className="min-w-0 flex-1 truncate">{folder.name}</span>
              {selected && <CheckIcon className="ml-auto size-3.5 shrink-0 text-foreground" aria-hidden="true" />}
            </DropdownMenuItem>
          )
        })}
        {sortedProjects.length > 0 && <DropdownMenuSeparator />}
        <DropdownMenuItem
          className="h-8 gap-2 rounded-lg px-2 text-ui"
          onSelect={() => {
            void pickExistingFolder()
          }}
        >
          <FolderOpenIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
          <span className="min-w-0 flex-1 truncate">{t('composer.chooseExistingFolder')}</span>
        </DropdownMenuItem>
        <DropdownMenuItem
          className="h-8 gap-2 rounded-lg px-2 text-ui"
          onSelect={() => {
            app.openCreateProject([])
          }}
        >
          <FolderPlusIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
          <span className="min-w-0 flex-1 truncate">{t('composer.createNewProject')}</span>
        </DropdownMenuItem>
        {chatsProject && (
          <DropdownMenuItem
            className="h-8 gap-2 rounded-lg px-2 text-ui"
            onSelect={() => {
              void app.selectProject(chatsProject.id)
            }}
          >
            <FolderMinusIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
            <span className="min-w-0 flex-1 truncate">{t('sessionInfo.noProject')}</span>
            {boundProject?.id === chatsProject.id && (
              <CheckIcon className="ml-auto size-3.5 shrink-0 text-foreground" aria-hidden="true" />
            )}
          </DropdownMenuItem>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

export default ProjectDock

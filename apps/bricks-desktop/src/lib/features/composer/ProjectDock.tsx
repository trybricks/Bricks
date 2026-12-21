// Top dock tucked directly above the Composer card: shows the active session's
// project folder and, on a blank new session, lets the user pick another project
// or add a folder from disk.
import { CheckIcon, ChevronDownIcon, FolderIcon, FolderPlusIcon, MessageSquareIcon } from 'lucide-react'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '$lib/components/ui/dropdown-menu'
import { t, useLanguage } from '$lib/i18n/i18n'
import { app, useApp } from '$lib/state/app'
import type { Conversation } from '$lib/state/conversation'
import { cn } from '$lib/utils'

export interface ProjectDockProps {
  conversation: Conversation | null
}

export function ProjectDock({ conversation }: ProjectDockProps) {
  useLanguage()
  const projects = useApp((s) => s.projects)
  const currentProject = useApp((s) => s.currentProject)
  const folders = app.folders
  const chatsProject = app.chatsProject

  const boundProject = conversation
    ? (projects.find((p) => p.id === conversation.projectId) ?? currentProject)
    : currentProject

  const label = boundProject
    ? boundProject.chats
      ? t('sessions.chats')
      : boundProject.name
    : t('composer.chooseProject')

  const Icon = boundProject?.chats ? MessageSquareIcon : FolderIcon

  if (conversation !== null) {
    return (
      <div
        aria-label={t('composer.projectDock')}
        title={boundProject?.path || label}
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
        title={boundProject?.path || t('composer.chooseProject')}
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
        className="max-h-72 min-w-56 overflow-y-auto rounded-xl p-1.5 shadow-float"
      >
        {folders.map((folder) => {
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
        {chatsProject && (
          <DropdownMenuItem
            className="h-8 gap-2 rounded-lg px-2 text-ui"
            onSelect={() => {
              void app.selectProject(chatsProject.id)
            }}
          >
            <MessageSquareIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
            <span className="min-w-0 flex-1 truncate">{t('sessions.chats')}</span>
            {boundProject?.id === chatsProject.id && (
              <CheckIcon className="ml-auto size-3.5 shrink-0 text-foreground" aria-hidden="true" />
            )}
          </DropdownMenuItem>
        )}
        {(folders.length > 0 || chatsProject) && <DropdownMenuSeparator />}
        <DropdownMenuItem
          className="h-8 gap-2 rounded-lg px-2 text-ui"
          onSelect={() => {
            void app.addProject()
          }}
        >
          <FolderPlusIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
          <span>{t('composer.addFolder')}</span>
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

export default ProjectDock

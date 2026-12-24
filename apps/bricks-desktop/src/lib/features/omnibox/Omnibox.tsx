import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react'
import {
  BotIcon,
  FolderIcon,
  FolderPlusIcon,
  HomeIcon,
  MessageSquareIcon,
  PlayIcon,
  PlusIcon,
  SearchIcon,
  SettingsIcon,
} from 'lucide-react'
import { currentLanguage, t, useLanguage } from '$lib/i18n/i18n'
import { Button } from '$lib/components/ui/button'
import {
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
  CommandSeparator,
} from '$lib/components/ui/command'
import { Popover, PopoverAnchor, PopoverContent } from '$lib/components/ui/popover'
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '$lib/components/ui/tooltip'
import { app, useApp } from '$lib/state/app'
import { useConversation, type AgentInfo } from '$lib/state/conversation'
import { router, useRouter } from '$lib/state/router'
import { ui, useUi } from '$lib/state/ui'
import { agentName } from '$lib/features/agents/branch'
import SessionActivity from '$lib/features/sessions/SessionActivity'
import StatusDot from '$lib/layout/StatusDot'
import { cn } from '$lib/utils'

const MAX_SESSION_RESULTS = 30
const EMPTY_AGENTS: readonly AgentInfo[] = []

function sameAgentRefs(
  a: readonly AgentInfo[] | undefined,
  b: readonly AgentInfo[] | undefined,
): boolean {
  if (a === b) return true
  if (!a || !b || a.length !== b.length) return false
  return a.every((item, idx) => item === b[idx])
}

interface QuickAction {
  id: string
  label: string
  detail?: string
  icon: typeof HomeIcon
  keywords: string
  run: () => void
}

function compactSessionAge(timestampMs: number, now: number = Date.now()): string {
  if (!Number.isFinite(timestampMs) || timestampMs <= 0) return ''
  const fr = currentLanguage() === 'fr'
  const startOfDay = (ms: number) => {
    const d = new Date(ms)
    return new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime()
  }
  const days = Math.max(0, Math.round((startOfDay(now) - startOfDay(timestampMs)) / 86_400_000))
  if (days === 0) return fr ? 'auj.' : 'today'
  if (days < 7) return fr ? `${days}j` : `${days}d`
  if (days < 30) {
    const weeks = Math.floor(days / 7)
    return fr ? `${weeks} sem` : `${weeks}w`
  }
  if (days < 365) {
    const months = Math.floor(days / 30)
    return fr ? `${months} mois` : `${months}mo`
  }
  const years = Math.floor(days / 365)
  return fr ? `${years} an${years > 1 ? 's' : ''}` : `${years}y`
}

function matchesTerms(haystack: string, terms: string[]): boolean {
  if (terms.length === 0) return true
  const lower = haystack.toLowerCase()
  return terms.every((term) => lower.includes(term))
}

export interface OmniboxProps {
  className?: string
}

export function Omnibox({ className }: OmniboxProps) {
  useLanguage()
  const route = useRouter((s) => s.route)
  const current = useApp((s) => s.current)
  const projects = useApp((s) => s.projects)
  const folders = useApp((s) => s.folders)
  const currentProject = useApp((s) => s.currentProject)
  const sessionsByProject = useApp((s) => s.sessionsByProject)
  const resumableSession = useApp((s) => s.resumableSession)

  const agentId = useUi((s) => s.agentId)

  const convProjectId = useConversation(current, (c) => c.projectId) ?? null
  const convTitle = useConversation(current, (c) => c.title) ?? ''
  const branch =
    useConversation(current, (c) => (agentId ? (c.agents.get(agentId) ?? null) : null)) ?? null
  const convAgents =
    useConversation(
      current,
      (c) => (c.agents.size > 0 ? Array.from(c.agents.values()) : EMPTY_AGENTS),
      sameAgentRefs,
    ) ?? EMPTY_AGENTS

  const [open, setOpen] = useState(false)
  const [query, setQuery] = useState('')
  const triggerRef = useRef<HTMLButtonElement | null>(null)
  const inputRef = useRef<HTMLInputElement | null>(null)
  const selectedRef = useRef(false)

  const openOmnibox = useCallback(() => {
    selectedRef.current = false
    setQuery('')
    setOpen(true)
    requestAnimationFrame(() => {
      inputRef.current?.focus()
    })
  }, [])

  // Global Cmd+L / Ctrl+L shortcut to open and focus the omnibox.
  useEffect(() => {
    const onKeyDown = (e: globalThis.KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229) return
      if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'l') {
        e.preventDefault()
        openOmnibox()
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [openOmnibox])

  const projectsById = useMemo(() => new Map(projects.map((p) => [p.id, p])), [projects])

  const activeSessionProject = useMemo(() => {
    if (current) {
      return (convProjectId ? projectsById.get(convProjectId) : undefined) ?? currentProject
    }
    return currentProject
  }, [current, convProjectId, projectsById, currentProject])

  const destinationParts = useMemo(() => {
    if (route === 'home') return { prefix: null, title: t('router.home') }
    if (route === 'sessions') return { prefix: null, title: t('router.sessions') }
    if (route === 'settings') return { prefix: null, title: t('router.settings') }
    const projectName = activeSessionProject && !activeSessionProject.chats ? activeSessionProject.name : null
    if (current) {
      return {
        prefix: projectName,
        title: convTitle.trim() || t('common.newConversation'),
      }
    }
    return {
      prefix: projectName,
      title: t('router.newSession'),
    }
  }, [route, activeSessionProject, current, convTitle])

  const allSessions = useMemo(
    () => (open ? app.allSessions : []),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [open, sessionsByProject],
  )

  const terms = useMemo(() => {
    const trimmed = query.trim().toLowerCase()
    return trimmed ? trimmed.split(/\s+/) : []
  }, [query])

  const runAction = useCallback((fn: () => void) => {
    selectedRef.current = true
    setOpen(false)
    setQuery('')
    fn()
  }, [])

  const quickActions = useMemo<QuickAction[]>(() => {
    const items: QuickAction[] = [
      {
        id: 'action:home',
        label: t('omnibox.goHome'),
        icon: HomeIcon,
        keywords: 'home',
        run: () => router.openHome(),
      },
      {
        id: 'action:sessions',
        label: t('omnibox.viewAllSessions'),
        icon: MessageSquareIcon,
        keywords: 'sessions list history',
        run: () => router.openSessions(),
      },
      {
        id: 'action:new-session',
        label: t('router.newSession'),
        icon: PlusIcon,
        keywords: 'new session conversation',
        run: () => void router.openNewSession(),
      },
    ]

    if (resumableSession) {
      items.push({
        id: 'action:resume',
        label: t('omnibox.resumeLast'),
        detail: resumableSession.title.trim() || t('common.untitled'),
        icon: PlayIcon,
        keywords: `resume continue ${resumableSession.title} ${resumableSession.id}`,
        run: () => void router.resumeLastSession(),
      })
    }

    items.push(
      {
        id: 'action:settings',
        label: t('omnibox.openSettings'),
        icon: SettingsIcon,
        keywords: 'settings preferences',
        run: () => router.openSettings(),
      },
      {
        id: 'action:add-project',
        label: t('omnibox.newProject'),
        icon: FolderPlusIcon,
        keywords: 'add project folder',
        run: () => void app.addProject(),
      },
    )

    return items.filter((item) => matchesTerms(`${item.label} ${item.detail ?? ''} ${item.keywords}`, terms))
  }, [resumableSession, terms])

  const filteredSessions = useMemo(() => {
    if (!open) return []
    const matched = []
    for (const s of allSessions) {
      const title = s.title.trim() || t('common.untitled')
      const project = s.project_id ? projectsById.get(s.project_id) : undefined
      const projectName = project && !project.chats ? project.name : t('sessions.chats')
      if (matchesTerms(`${title} ${projectName} ${s.id}`, terms)) {
        matched.push({
          session: s,
          title,
          projectName,
          age: compactSessionAge(s.updated_at || s.created_at),
        })
        if (matched.length >= MAX_SESSION_RESULTS) break
      }
    }
    return matched
  }, [open, allSessions, projectsById, terms])

  const filteredAgents = useMemo(() => {
    if (!open || !current || convAgents.length === 0) return []
    return convAgents.filter((agent) =>
      matchesTerms(`${agentName(agent)} ${agent.spawn.profile} ${agent.id}`, terms),
    )
  }, [open, current, convAgents, terms])

  const filteredProjects = useMemo(() => {
    if (!open) return []
    return folders.filter((p) => matchesTerms(`${p.name} ${p.path}`, terms))
  }, [open, folders, terms])

  const handleOpenChange = (next: boolean) => {
    setOpen(next)
    if (!next) setQuery('')
  }

  const handleInputKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.nativeEvent.isComposing || e.keyCode === 229) return
    if (e.key === 'Escape') {
      e.preventDefault()
      selectedRef.current = false
      setOpen(false)
      setQuery('')
      requestAnimationFrame(() => triggerRef.current?.focus())
    }
  }

  const handleCloseAutoFocus = (event: Event) => {
    event.preventDefault()
    if (!selectedRef.current) {
      triggerRef.current?.focus()
    }
    selectedRef.current = false
  }

  return (
    <TooltipProvider delayDuration={400}>
      <Popover open={open} onOpenChange={handleOpenChange}>
        <PopoverAnchor asChild>
          <div
            className={cn(
              'flex h-8 min-w-0 items-center gap-0.5 rounded-full border border-border-strong/60 bg-card/85 px-1 text-foreground shadow-omnibox backdrop-blur-md transition-[border-color,background-color,box-shadow] hover:border-border-strong/85 focus-within:border-border-strong',
              className,
            )}
          >
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-xs"
                  className="shrink-0 rounded-full text-muted-foreground hover:text-foreground"
                  aria-label={t('router.home')}
                  onClick={() => router.openHome()}
                >
                  <HomeIcon className="size-3.5" aria-hidden="true" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom" sideOffset={6}>
                {t('router.home')}
              </TooltipContent>
            </Tooltip>

            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-xs"
                  className="shrink-0 rounded-full text-muted-foreground hover:text-foreground"
                  aria-label={t('router.newSession')}
                  onClick={() => void router.openNewSession()}
                >
                  <PlusIcon className="size-3.5" aria-hidden="true" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom" sideOffset={6}>
                {t('router.newSession')}
              </TooltipContent>
            </Tooltip>

            <span className="mx-0.5 h-3.5 w-px shrink-0 bg-border-subtle/80" aria-hidden="true" />

            {branch ? (
              <div className="flex h-6 min-w-0 flex-1 items-center justify-center gap-1 px-1.5 text-ui">
                {destinationParts.prefix && (
                  <>
                    <span className="min-w-0 truncate text-muted-foreground">
                      {destinationParts.prefix}
                    </span>
                    <span className="shrink-0 text-muted-foreground/50" aria-hidden="true">
                      /
                    </span>
                  </>
                )}
                <button
                  type="button"
                  title={destinationParts.title}
                  onClick={() => ui.closeAgent()}
                  className="min-w-0 truncate rounded-full px-1.5 py-0.5 text-muted-foreground outline-none transition-colors hover:bg-element-hover/60 hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
                >
                  {destinationParts.title}
                </button>
                <span className="shrink-0 text-muted-foreground/50" aria-hidden="true">
                  /
                </span>
                <button
                  ref={triggerRef}
                  type="button"
                  aria-label={t('omnibox.ariaLabel')}
                  aria-haspopup="dialog"
                  aria-expanded={open}
                  onClick={openOmnibox}
                  className="flex min-w-0 items-center gap-1.5 rounded-full px-1.5 py-0.5 font-medium text-foreground outline-none transition-colors hover:bg-element-hover/60 focus-visible:ring-2 focus-visible:ring-ring"
                >
                  <span className="min-w-0 truncate">{agentName(branch)}</span>
                  {branch.state === 'running' && (
                    <StatusDot status="running" label={t('common.running')} className="shrink-0" />
                  )}
                </button>
              </div>
            ) : (
              <button
                ref={triggerRef}
                type="button"
                aria-label={t('omnibox.ariaLabel')}
                aria-haspopup="dialog"
                aria-expanded={open}
                onClick={openOmnibox}
                className="flex h-6 min-w-0 flex-1 items-center justify-center gap-1.5 rounded-full px-2.5 text-ui outline-none transition-colors hover:bg-element-hover/60 focus-visible:ring-2 focus-visible:ring-ring"
              >
                {destinationParts.prefix && (
                  <>
                    <span className="min-w-0 truncate text-muted-foreground">
                      {destinationParts.prefix}
                    </span>
                    <span className="shrink-0 text-muted-foreground/50" aria-hidden="true">
                      /
                    </span>
                  </>
                )}
                <span className="min-w-0 truncate font-medium text-foreground">{destinationParts.title}</span>
              </button>
            )}

            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-xs"
                  className="shrink-0 rounded-full text-muted-foreground hover:text-foreground"
                  aria-label={t('omnibox.openSearch')}
                  onClick={openOmnibox}
                >
                  <SearchIcon className="size-3.5" aria-hidden="true" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom" sideOffset={6}>
                {t('omnibox.openSearch')}
              </TooltipContent>
            </Tooltip>
          </div>
        </PopoverAnchor>

        <PopoverContent
          align="center"
          side="bottom"
          sideOffset={8}
          onOpenAutoFocus={(event) => {
            event.preventDefault()
            inputRef.current?.focus()
          }}
          onCloseAutoFocus={handleCloseAutoFocus}
          className="w-[max(var(--radix-popover-trigger-width),420px)] max-w-[min(92vw,720px)] overflow-hidden p-0"
        >
          <Command shouldFilter={false} loop className="bg-transparent">
            <CommandInput
              ref={inputRef}
              value={query}
              onValueChange={setQuery}
              onKeyDown={handleInputKeyDown}
              placeholder={t('omnibox.placeholder')}
              aria-label={t('omnibox.ariaLabel')}
            />
            <CommandList className="max-h-[min(56vh,380px)] p-1">
              <CommandEmpty className="py-6 text-center text-ui text-muted-foreground">
                {t('omnibox.empty')}
              </CommandEmpty>

              {quickActions.length > 0 && (
                <CommandGroup heading={t('omnibox.groupActions')}>
                  {quickActions.map((action) => {
                    const Icon = action.icon
                    return (
                      <CommandItem
                        key={action.id}
                        value={action.id}
                        onSelect={() => runAction(action.run)}
                      >
                        <Icon aria-hidden="true" />
                        <span className="truncate font-medium">{action.label}</span>
                        {action.detail && (
                          <span className="ml-auto max-w-[45%] truncate text-caption text-muted-foreground">
                            {action.detail}
                          </span>
                        )}
                      </CommandItem>
                    )
                  })}
                </CommandGroup>
              )}

              {quickActions.length > 0 &&
                (filteredAgents.length > 0 || filteredSessions.length > 0 || filteredProjects.length > 0) && (
                  <CommandSeparator />
                )}

              {filteredAgents.length > 0 && (
                <CommandGroup heading={t('omnibox.groupAgents')}>
                  {filteredAgents.map((agent) => (
                    <CommandItem
                      key={agent.id}
                      value={`agent:${agent.id}`}
                      onSelect={() => runAction(() => ui.openAgent(agent.id))}
                    >
                      <BotIcon aria-hidden="true" />
                      <span className="min-w-0 flex-1 truncate">{agentName(agent)}</span>
                      <span className="ml-auto flex shrink-0 items-center gap-1.5 text-caption text-muted-foreground">
                        {agent.spawn.profile && <span className="max-w-28 truncate">{agent.spawn.profile}</span>}
                        {agent.state === 'running' && (
                          <StatusDot status="running" label={t('common.running')} className="shrink-0" />
                        )}
                      </span>
                    </CommandItem>
                  ))}
                </CommandGroup>
              )}

              {filteredAgents.length > 0 && (filteredSessions.length > 0 || filteredProjects.length > 0) && (
                <CommandSeparator />
              )}

              {filteredSessions.length > 0 && (
                <CommandGroup heading={t('omnibox.groupSessions')}>
                  {filteredSessions.map(({ session, title, projectName, age }) => (
                    <CommandItem
                      key={session.id}
                      value={`session:${session.id}`}
                      onSelect={() => runAction(() => void router.openSession(session.id))}
                    >
                      <MessageSquareIcon aria-hidden="true" />
                      <span className="min-w-0 flex-1 truncate">{title}</span>
                      <span className="ml-auto flex shrink-0 items-center gap-2 text-caption text-muted-foreground">
                        <SessionActivity session={session} />
                        <span className="max-w-28 truncate">{projectName}</span>
                        {age && <span className="tabular-nums text-muted-foreground/75">{age}</span>}
                      </span>
                    </CommandItem>
                  ))}
                </CommandGroup>
              )}

              {filteredSessions.length > 0 && filteredProjects.length > 0 && <CommandSeparator />}

              {filteredProjects.length > 0 && (
                <CommandGroup heading={t('omnibox.groupProjects')}>
                  {filteredProjects.map((project) => (
                    <CommandItem
                      key={project.id}
                      value={`project:${project.id}`}
                      onSelect={() => runAction(() => void router.openNewSession(project.id))}
                    >
                      <FolderIcon aria-hidden="true" />
                      <span className="shrink-0 font-medium">{project.name}</span>
                      <span className="ml-2 min-w-0 flex-1 truncate text-caption text-muted-foreground">
                        {project.path}
                      </span>
                    </CommandItem>
                  ))}
                </CommandGroup>
              )}
            </CommandList>
          </Command>
        </PopoverContent>
      </Popover>
    </TooltipProvider>
  )
}

export default Omnibox

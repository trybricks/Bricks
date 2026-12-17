// Home view of the right-hand side panel: pill search/URL bar, primary tools,
// active sub-agents of the current conversation, and forked side questions.
import { useEffect, useMemo, useRef, useState, type FormEvent } from 'react'
import {
  CheckCircle2Icon,
  FileDiffIcon,
  FileTextIcon,
  GlobeIcon,
  Loader2Icon,
  MessageSquarePlusIcon,
  SearchIcon,
  SquareTerminalIcon,
  Trash2Icon,
  XCircleIcon,
} from 'lucide-react'
import { Badge } from '$lib/components/ui/badge'
import { Button } from '$lib/components/ui/button'
import { Input } from '$lib/components/ui/input'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import { isLive } from '$lib/features/agents/agentView'
import FileIcon from '$lib/features/file-icons/FileIcon'
import { t, useLanguage } from '$lib/i18n/i18n'
import { projectFiles, type ProjectFileEntry } from '$lib/ipc/client'
import { app, useApp } from '$lib/state/app'
import { useConversation, type AgentInfo } from '$lib/state/conversation'
import { reader } from '$lib/state/reader'
import { terminals } from '$lib/features/terminal/terminals'

const URL_PATTERNS = [
  /^https?:\/\//i,
  /^(localhost|127\.0\.0\.1)(:\d+)?(\/|$)/i,
  /^[a-z0-9-]+(\.[a-z0-9-]+)+(\/.*)?$/i,
]

const SUBAGENTS_COLLAPSED_LIMIT = 4

function looksLikeUrl(value: string): boolean {
  return URL_PATTERNS.some((pattern) => pattern.test(value))
}

function agentDisplayName(agent: AgentInfo): string {
  const description = agent.spawn.description?.trim()
  if (description) return description
  const profile = agent.spawn.profile?.trim()
  if (profile) return profile
  const task = agent.spawn.task?.trim()
  if (task) return task
  return t('common.agent2')
}

function AgentStatusIcon({ agent }: { agent: AgentInfo }) {
  if (agent.state === 'completed') {
    return <CheckCircle2Icon className="size-4 shrink-0 text-emerald-500" aria-hidden="true" />
  }
  if (isLive(agent.state)) {
    return <Loader2Icon className="size-4 shrink-0 animate-spin text-muted-foreground" aria-hidden="true" />
  }
  return <XCircleIcon className="size-4 shrink-0 text-destructive" aria-hidden="true" />
}

export function SidePanelHome() {
  useLanguage()
  const store = useApp()
  const current = store.current
  const currentProject = store.currentProject
  const projectId = currentProject && !currentProject.chats ? currentProject.id : null
  const conv = useConversation(current)

  const [query, setQuery] = useState('')
  const [matches, setMatches] = useState<ProjectFileEntry[]>([])
  const [showAllSubagents, setShowAllSubagents] = useState(false)
  const searchSeqRef = useRef(0)

  const trimmed = query.trim()
  const isUrl = trimmed !== '' && looksLikeUrl(trimmed)

  useEffect(() => {
    if (!projectId || trimmed === '' || isUrl) {
      searchSeqRef.current += 1
      setMatches([])
      return
    }
    const seq = ++searchSeqRef.current
    const timer = setTimeout(() => {
      void projectFiles(projectId, trimmed, 8, false)
        .then((entries) => {
          if (seq !== searchSeqRef.current) return
          setMatches(entries.filter((entry) => !entry.is_dir))
        })
        .catch(() => {
          if (seq !== searchSeqRef.current) return
          setMatches([])
        })
    }, 150)
    return () => clearTimeout(timer)
  }, [projectId, trimmed, isUrl])

  const primaryActions = useMemo(
    () => [
      {
        id: 'review',
        label: t('sidePanel.review'),
        icon: FileDiffIcon,
        run: () => app.setRightView('changes'),
      },
      {
        id: 'open-file',
        label: t('sidePanel.openFile'),
        icon: FileTextIcon,
        run: () => app.setRightView('reader'),
      },
      {
        id: 'terminal',
        label: t('sidePanel.terminal'),
        icon: SquareTerminalIcon,
        run: () => {
          const activeProjectId = app.currentProjectId
          if (activeProjectId) {
            terminals.create(activeProjectId, app.current?.sessionId ?? null)
          }
          app.setRightView('terminal')
        },
      },
      {
        id: 'browser',
        label: t('sidePanel.browser'),
        icon: GlobeIcon,
        run: () => {
          void app.openSidePanelBrowser(undefined, { newTab: true })
        },
      },
      {
        id: 'side-question',
        label: t('sidePanel.sideQuestion'),
        icon: MessageSquarePlusIcon,
        run: () => {
          void app.createSideQuestion()
        },
      },
    ],
    // Recompute when language updates via useLanguage() above.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [t('sidePanel.review')],
  )

  const agents = conv ? Array.from(conv.agents.values()).reverse() : []
  const visibleAgents = showAllSubagents ? agents : agents.slice(0, SUBAGENTS_COLLAPSED_LIMIT)
  const sideQuestions = store.sideQuestionsForCurrent()

  function openProjectFile(path: string) {
    if (!projectId) return
    reader.open({ sessionId: conv?.sessionId ?? null, projectId, path })
    app.setRightView('reader')
    setQuery('')
    setMatches([])
  }

  function handleSubmit(event: FormEvent) {
    event.preventDefault()
    if (!trimmed) return
    if (isUrl) {
      void app.openSidePanelBrowser(trimmed)
      setQuery('')
      setMatches([])
      return
    }
    const topFile = matches[0]
    if (topFile) {
      openProjectFile(topFile.path)
      return
    }
    const lower = trimmed.toLowerCase()
    const action = primaryActions.find((item) => item.label.toLowerCase().includes(lower))
    if (action) {
      action.run()
      setQuery('')
      setMatches([])
    }
  }

  return (
    <section aria-label={t('sidePanel.home')} className="flex h-full min-h-0 flex-col bg-transparent">
      <ScrollArea className="min-h-0 flex-1">
        <div className="mx-auto flex w-full max-w-lg flex-col gap-5 px-4 py-5">
          <div className="flex flex-col gap-2">
            <form
              role="search"
              onSubmit={handleSubmit}
              className="flex items-center gap-2 rounded-xl border border-border/80 bg-card/70 px-3 shadow-2xs transition-[color,box-shadow,border-color] focus-within:border-border-strong focus-within:ring-[3px] focus-within:ring-ring/40"
            >
              <SearchIcon className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
              <Input
                type="text"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t('sidePanel.searchOrUrl')}
                aria-label={t('sidePanel.searchOrUrl')}
                autoComplete="off"
                spellCheck={false}
                className="h-9 border-0 bg-transparent px-0 text-ui shadow-none focus-visible:border-transparent focus-visible:ring-0 dark:bg-transparent"
              />
            </form>

            {isUrl && (
              <Button
                type="button"
                variant="ghost"
                className="h-9 w-full justify-start gap-2.5 rounded-lg px-2.5 text-ui font-normal"
                onClick={() => {
                  void app.openSidePanelBrowser(trimmed)
                  setQuery('')
                }}
              >
                <GlobeIcon className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
                <span className="shrink-0 text-muted-foreground">{t('sidePanel.openInBrowser')}</span>
                <span className="min-w-0 flex-1 truncate text-left font-mono text-xs">{trimmed}</span>
              </Button>
            )}

            {!isUrl && matches.length > 0 && (
              <div className="flex flex-col gap-0.5 rounded-xl border border-border/70 bg-card/70 p-1">
                {matches.map((entry) => (
                  <Button
                    key={entry.path}
                    type="button"
                    variant="ghost"
                    className="h-8 w-full justify-start gap-2 rounded-md px-2 font-mono text-xs font-normal"
                    onClick={() => openProjectFile(entry.path)}
                  >
                    <FileIcon path={entry.path} />
                    <span className="min-w-0 flex-1 truncate text-left">{entry.path}</span>
                  </Button>
                ))}
              </div>
            )}
          </div>

          <nav aria-label={t('sidePanel.home')} className="flex flex-col gap-0.5 rounded-xl border border-border/60 bg-card/50 p-1">
            {primaryActions.map((action) => {
              const Icon = action.icon
              return (
                <Button
                  key={action.id}
                  type="button"
                  variant="ghost"
                  className="h-8 w-full justify-start gap-2.5 rounded-lg px-2.5 text-ui font-normal hover:bg-element-hover"
                  onClick={action.run}
                >
                  <Icon className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
                  <span className="min-w-0 flex-1 truncate text-left">{action.label}</span>
                </Button>
              )
            })}
          </nav>

          <div className="flex flex-col gap-1.5">
            <div className="flex items-center gap-2 px-2.5">
              <span className="text-xs font-medium text-muted-foreground">{t('sidePanel.subagents')}</span>
              <Badge variant="secondary" className="h-5 px-1.5 text-[11px] tabular-nums">
                {agents.length}
              </Badge>
            </div>
            {agents.length === 0 ? (
              <p className="px-2.5 py-1 text-xs text-muted-foreground">{t('sidePanel.noSubagents')}</p>
            ) : (
              <div className="flex flex-col gap-0.5">
                {visibleAgents.map((agent) => (
                  <Button
                    key={agent.id}
                    type="button"
                    variant="ghost"
                    className="h-9 w-full justify-start gap-3 rounded-lg px-2.5 text-ui font-normal"
                    onClick={() => app.openSubagentPanel(agent.id)}
                  >
                    <AgentStatusIcon agent={agent} />
                    <span className="min-w-0 flex-1 truncate text-left">{agentDisplayName(agent)}</span>
                  </Button>
                ))}
                {agents.length > SUBAGENTS_COLLAPSED_LIMIT && (
                  <Button
                    type="button"
                    variant="ghost"
                    size="xs"
                    className="self-start px-2.5 text-muted-foreground hover:text-foreground"
                    onClick={() => setShowAllSubagents((prev) => !prev)}
                  >
                    {showAllSubagents ? t('sidePanel.showLess') : t('sidePanel.seeAll')}
                  </Button>
                )}
              </div>
            )}
          </div>

          <div className="flex flex-col gap-1.5">
            <div className="flex items-center gap-2 px-2.5">
              <span className="text-xs font-medium text-muted-foreground">{t('sidePanel.sideQuestions')}</span>
              <Badge variant="secondary" className="h-5 px-1.5 text-[11px] tabular-nums">
                {sideQuestions.length}
              </Badge>
            </div>
            {sideQuestions.length === 0 ? (
              <p className="px-2.5 py-1 text-xs text-muted-foreground">{t('sidePanel.noSideQuestions')}</p>
            ) : (
              <div className="flex flex-col gap-0.5">
                {sideQuestions.map((sq) => {
                  const title = sq.title.trim() || t('sidePanel.sideQuestion')
                  return (
                    <div
                      key={sq.id}
                      className="group flex h-9 items-center gap-2 rounded-lg px-2.5 transition-colors hover:bg-accent"
                    >
                      <Button
                        type="button"
                        variant="ghost"
                        className="h-full min-w-0 flex-1 justify-start gap-3 px-0 text-left text-ui font-normal hover:bg-transparent dark:hover:bg-transparent"
                        onClick={() => void app.openSideQuestion(sq.id)}
                      >
                        <MessageSquarePlusIcon
                          className="size-4 shrink-0 text-muted-foreground"
                          aria-hidden="true"
                        />
                        <span className="min-w-0 flex-1 truncate">{title}</span>
                      </Button>
                      <Button
                        type="button"
                        variant="ghost"
                        size="icon-xs"
                        aria-label={t('sidePanel.deleteSideQuestion')}
                        title={t('sidePanel.deleteSideQuestion')}
                        className="shrink-0 opacity-0 transition-opacity group-focus-within:opacity-100 group-hover:opacity-100"
                        onClick={(event) => {
                          event.stopPropagation()
                          void app.deleteSideQuestion(sq.id)
                        }}
                      >
                        <Trash2Icon className="size-3.5" aria-hidden="true" />
                      </Button>
                    </div>
                  )
                })}
              </div>
            )}
          </div>
        </div>
      </ScrollArea>
    </section>
  )
}

export default SidePanelHome

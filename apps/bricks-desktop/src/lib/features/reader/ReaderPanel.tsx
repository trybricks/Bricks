// Read-only reader of the right column: one tab per file of the open
// conversation, and per tab a source view (highlighted, numbered lines,
// virtualized for large files), a Markdown preview, and the recorded edit
// operations of that file (each patch on its own, never merged).
import { Fragment, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type UIEvent } from 'react'
import { ArrowLeftIcon, CircleAlertIcon, PlusIcon, SearchIcon, XIcon } from 'lucide-react'
import { numberFormat, t, useLanguage } from '$lib/i18n/i18n'
import { Button } from '$lib/components/ui/button'
import { Input } from '$lib/components/ui/input'
import { Marker, MarkerContent, MarkerIcon } from '$lib/components/ui/marker'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import { ToggleGroup, ToggleGroupItem } from '$lib/components/ui/toggle-group'
import FileIcon from '$lib/features/file-icons/FileIcon'
import FileManagerButton from '$lib/features/file-icons/FileManagerButton'
import DiffView from '$lib/features/changes/DiffView'
import SvgViewer from '$lib/features/conversation/markdown/SvgViewer'
import MarkdownView from '$lib/features/conversation/markdown/MarkdownView'
import { projectFiles, type ProjectFileEntry } from '$lib/ipc/client'
import { readerFileReveal } from '$lib/ipc/reader'
import DiffStat from '$lib/layout/DiffStat'
import { useApp } from '$lib/state/app'
import { useConversation, type Conversation } from '$lib/state/conversation'
import { reader, scopeKeyFor, useReader, type ReaderTab } from '$lib/state/reader'
import {
  canHighlightText,
  isHighlightable,
  plainLines,
  shouldUseWorkerHighlight,
  useCodeLanguagesVersion,
} from '$lib/code-highlight'
import { useVirtualLines, longestLineOf } from '$lib/hooks/use-virtual-lines'
import { highlightHtmlLinesAsync } from '$lib/shiki-async'
import { cn } from '$lib/utils'
import { highlightLines } from './highlight'

const SOURCE_LINE_HEIGHT = 20
const SOURCE_VIRTUALIZE_THRESHOLD = 200

const MODES: { id: ReaderTab['mode']; readonly label: string }[] = [
  { id: 'source', get label() { return t('reader.source') } },
  { id: 'preview', get label() { return t('reader.preview') } },
  { id: 'changes', get label() { return t('common.changes') } },
]

function available(tab: ReaderTab, mode: ReaderTab['mode']): boolean {
  if (mode === 'preview') return tab.isMarkdown || tab.isSvg
  if (mode === 'changes') return tab.operations.length > 0
  return true
}

function prefixOf(tab: ReaderTab): string {
  const safe = tab.id.toLowerCase().replace(/[^a-z0-9-]/g, '-')
  return `r${safe.length}-${safe}`
}

const nf = numberFormat()

export interface ReaderPanelProps {
  conversation?: Conversation | null
  onHome?: () => void
}

export function ReaderPanel({ conversation: conversationProp, onHome }: ReaderPanelProps) {
  useLanguage()
  const codeVersion = useCodeLanguagesVersion()
  const readerStore = useReader()
  const appCurrent = useApp((s) => s.current)
  const currentProject = useApp((s) => s.currentProject)
  const projectId = currentProject && !currentProject.chats ? currentProject.id : null
  const resolved = conversationProp !== undefined ? conversationProp : appCurrent
  const conversation = useConversation(resolved)

  const sessionId = conversation?.sessionId ?? null
  const scopeKey = scopeKeyFor({ sessionId, projectId })
  const tabs = readerStore.tabsFor({ sessionId, projectId })
  const active = readerStore.activeFor({ sessionId, projectId })

  const [pickerOpen, setPickerOpen] = useState(false)
  const [fileQuery, setFileQuery] = useState('')
  const [fileEntries, setFileEntries] = useState<ProjectFileEntry[]>([])
  const [revealError, setRevealError] = useState<string | null>(null)
  const showFilePicker = tabs.length === 0 || pickerOpen
  const openRequests = readerStore.openRequests
  const lastOpenRequestsRef = useRef(openRequests)

  useEffect(() => {
    if (openRequests !== lastOpenRequestsRef.current) {
      lastOpenRequestsRef.current = openRequests
      setPickerOpen(false)
    }
  }, [openRequests])

  useEffect(() => {
    setPickerOpen(false)
  }, [scopeKey])

  useEffect(() => {
    if (!showFilePicker || !projectId) {
      setFileEntries([])
      return
    }
    let cancelled = false
    const timer = window.setTimeout(() => {
      void projectFiles(projectId, fileQuery.trim(), 40, false)
        .then((entries) => {
          if (!cancelled) setFileEntries(entries.filter((e) => !e.is_dir))
        })
        .catch(() => {
          if (!cancelled) setFileEntries([])
        })
    }, 100)
    return () => {
      cancelled = true
      window.clearTimeout(timer)
    }
  }, [showFilePicker, projectId, fileQuery])

  function openPickedFile(path: string) {
    if (!projectId) return
    setPickerOpen(false)
    setFileQuery('')
    reader.open({ sessionId, projectId, path })
  }

  async function revealActive(tab: ReaderTab) {
    setRevealError(null)
    try {
      await readerFileReveal({
        sessionId,
        projectId: tab.projectId ?? projectId,
        agentId: tab.agentId || null,
        path: tab.fullPath,
      })
    } catch (e) {
      setRevealError(e instanceof Error ? e.message : String(e))
    }
  }

  const activeWindow = active?.window ?? null
  const activeLanguage = active?.language ?? null
  const activeMode = active?.mode ?? 'source'
  const rawLines = activeWindow?.lines ?? null

  const sourceText = useMemo(() => (rawLines && rawLines.length > 0 ? rawLines.join('\n') : ''), [rawLines])
  const isSourceMode = activeMode === 'source'
  const useWorker =
    isSourceMode &&
    sourceText !== '' &&
    isHighlightable(activeLanguage) &&
    canHighlightText(sourceText) &&
    shouldUseWorkerHighlight(sourceText, rawLines?.length)

  const [workerHighlight, setWorkerHighlight] = useState<{
    source: string
    language: string | null
    lines: string[]
  } | null>(null)

  useEffect(() => {
    if (!useWorker || !activeLanguage) {
      setWorkerHighlight(null)
      return
    }
    const controller = new AbortController()
    void highlightHtmlLinesAsync(sourceText, activeLanguage, controller.signal).then((lines) => {
      if (!controller.signal.aborted && lines) {
        setWorkerHighlight({ source: sourceText, language: activeLanguage, lines })
      }
    })
    return () => controller.abort()
  }, [useWorker, sourceText, activeLanguage])

  const highlighted = useMemo(() => {
    if (!isSourceMode || !sourceText) return []
    void codeVersion
    if (useWorker) {
      if (
        workerHighlight &&
        workerHighlight.source === sourceText &&
        workerHighlight.language === activeLanguage
      ) {
        return workerHighlight.lines
      }
      return plainLines(sourceText)
    }
    return highlightLines(sourceText, activeLanguage)
  }, [isSourceMode, sourceText, activeLanguage, codeVersion, useWorker, workerHighlight])

  const totalSourceLines = highlighted.length
  const virtualizeSource = isSourceMode && totalSourceLines > SOURCE_VIRTUALIZE_THRESHOLD

  const widestLine = useMemo(() => {
    if (!virtualizeSource || !rawLines) return ''
    return longestLineOf(rawLines)
  }, [virtualizeSource, rawLines])

  // Each tab keeps its scroll position when the view changes.
  const scrollerRef = useRef<HTMLDivElement | null>(null)
  const [sourceScrollEl, setSourceScrollEl] = useState<HTMLDivElement | null>(null)
  const attachScroller = useCallback((el: HTMLDivElement | null) => {
    scrollerRef.current = el
    setSourceScrollEl(el)
  }, [])

  const sourceWindow = useVirtualLines({
    totalLines: totalSourceLines,
    lineHeight: SOURCE_LINE_HEIGHT,
    enabled: virtualizeSource,
    scrollElement: sourceScrollEl,
  })

  const visibleHighlighted = useMemo(() => {
    if (!virtualizeSource) return highlighted
    return highlighted.slice(sourceWindow.startIndex, sourceWindow.endIndex)
  }, [virtualizeSource, highlighted, sourceWindow.startIndex, sourceWindow.endIndex])

  const activeId = active?.id
  const activeLoading = activeWindow?.loading ?? false
  const activeFocusSeq = active?.focusSeq ?? 0
  const showSourceRegion = Boolean(
    active &&
      active.mode === 'source' &&
      activeWindow &&
      !activeWindow.loading &&
      !activeWindow.error,
  )

  useEffect(() => {
    setRevealError(null)
  }, [activeId])

  useLayoutEffect(() => {
    const el = scrollerRef.current
    if (!el || !active) return
    if (showSourceRegion && activeWindow && active.highlightRange && active.focusSeq > active.scrolledFocusSeq) {
      const targetStart = active.highlightRange.start
      if (virtualizeSource) {
        const targetIndex = Math.max(0, targetStart - activeWindow.start)
        const centerOffset = Math.max(0, (el.clientHeight || 300) / 2 - SOURCE_LINE_HEIGHT / 2)
        el.scrollTop = Math.max(0, targetIndex * SOURCE_LINE_HEIGHT - centerOffset)
        sourceWindow.onScroll()
      } else {
        el.querySelector<HTMLElement>('[data-first-marked]')?.scrollIntoView?.({ block: 'center' })
      }
      reader.markFocused(active.id, active.focusSeq)
      reader.rememberScroll(active.id, el.scrollTop)
      return
    }
    el.scrollTop = active.scrollTop
    sourceWindow.onScroll()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active, activeId, activeLoading, activeMode, activeFocusSeq, showSourceRegion, virtualizeSource])

  function handleScroll(e: UIEvent<HTMLDivElement>) {
    sourceWindow.onScroll()
    if (active) reader.rememberScroll(active.id, e.currentTarget.scrollTop)
  }

  return (
    <section aria-label={t('common.reader')} className="flex h-full min-h-0 flex-col bg-background">
      {showFilePicker ? (
        <div className="flex h-full min-h-0 flex-col">
          <div className="flex h-10 shrink-0 items-center gap-1.5 border-b border-border/60 px-2.5">
            {onHome && (
              <Button
                variant="ghost"
                size="icon-xs"
                onClick={onHome}
                aria-label={t('sidePanel.backHome')}
                title={t('sidePanel.backHome')}
              >
                <ArrowLeftIcon className="size-3.5" aria-hidden="true" />
              </Button>
            )}
            <span className="text-ui font-medium text-foreground">{t('sidePanel.openFile')}</span>
            {tabs.length > 0 && (
              <Button
                variant="ghost"
                size="icon-xs"
                className="ml-auto"
                onClick={() => setPickerOpen(false)}
                aria-label={t('common.close')}
                title={t('common.close')}
              >
                <XIcon className="size-3.5" aria-hidden="true" />
              </Button>
            )}
          </div>
          <div className="flex flex-col gap-3 p-3">
            <div className="flex items-center gap-2 rounded-full border border-border bg-background px-3 py-1">
              <SearchIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
              <Input
                value={fileQuery}
                onChange={(e) => setFileQuery(e.target.value)}
                placeholder={t('sidePanel.openFilePlaceholder')}
                aria-label={t('sidePanel.openFilePlaceholder')}
                className="h-7 border-0 bg-transparent px-0 text-ui shadow-none focus-visible:ring-0"
                autoFocus
              />
            </div>
            {!projectId ? (
              <p className="px-1 text-ui text-muted-foreground">{t('reader.noOpenFile')}</p>
            ) : fileEntries.length === 0 ? (
              <p className="px-1 text-ui text-muted-foreground">
                {fileQuery.trim() ? t('sidePanel.noMatchingFiles') : t('sidePanel.selectFileHint')}
              </p>
            ) : null}
          </div>
          {projectId && fileEntries.length > 0 && (
            <ScrollArea className="min-h-0 flex-1 px-2 pb-3">
              <ul className="flex flex-col gap-0.5">
                {fileEntries.map((entry) => (
                  <li key={entry.path}>
                    <Button
                      variant="ghost"
                      className="h-8 w-full justify-start gap-2 rounded-lg px-2.5 text-left text-xs font-normal"
                      onClick={() => openPickedFile(entry.path)}
                    >
                      <FileIcon path={entry.path} />
                      <span className="min-w-0 flex-1 truncate">{entry.path}</span>
                    </Button>
                  </li>
                ))}
              </ul>
            </ScrollArea>
          )}
        </div>
      ) : (
        <>
          <div className="flex shrink-0 items-center border-b border-border/50">
            {onHome && (
              <Button
                variant="ghost"
                size="icon-xs"
                className="ml-1.5 shrink-0"
                onClick={onHome}
                aria-label={t('sidePanel.backHome')}
                title={t('sidePanel.backHome')}
              >
                <ArrowLeftIcon className="size-3.5" aria-hidden="true" />
              </Button>
            )}
            <ScrollArea className="min-w-0 flex-1" orientation="horizontal">
              <div className="flex items-center gap-0.5 px-1.5 py-1" role="tablist" aria-label={t('reader.openFiles')}>
                {tabs.map((tab) => (
                  <div
                    key={tab.id}
                    className={cn(
                      'group flex max-w-48 min-w-12 shrink items-center rounded-md text-ui',
                      tab.id === active?.id
                        ? 'bg-element-selected text-foreground'
                        : 'text-muted-foreground hover:bg-element-hover',
                    )}
                  >
                    <button
                      type="button"
                      role="tab"
                      aria-selected={tab.id === active?.id}
                      title={tab.fullPath}
                      className="flex min-w-0 flex-1 items-center gap-1.5 rounded-md py-1 pr-1 pl-2 text-xs focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                      onClick={() => reader.activate(tab.id)}
                    >
                      <FileIcon path={tab.fullPath || tab.title} />
                      <span className="min-w-0 truncate">{tab.title}</span>
                    </button>
                    <button
                      type="button"
                      aria-label={t('reader.close', { title: tab.title })}
                      title={t('common.close')}
                      className="mr-0.5 inline-flex size-5 shrink-0 items-center justify-center rounded-sm text-muted-foreground hover:bg-background hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                      onClick={() => reader.close(tab.id)}
                    >
                      <XIcon className="size-3" aria-hidden="true" />
                    </button>
                  </div>
                ))}
              </div>
            </ScrollArea>
            {projectId && (
              <Button
                variant="ghost"
                size="icon-xs"
                className="mr-1.5 shrink-0"
                onClick={() => setPickerOpen(true)}
                aria-label={t('sidePanel.openFile')}
                title={t('sidePanel.openFile')}
              >
                <PlusIcon className="size-3.5" aria-hidden="true" />
              </Button>
            )}
          </div>

          {active && (
            <>
              <div className="flex shrink-0 items-center gap-2 px-2 py-1">
                <ToggleGroup
                  type="single"
                  size="sm"
                  spacing={0.5}
                  aria-label={t('reader.readingMode')}
                  value={active.mode}
                  onValueChange={(mode) => {
                    if (mode) reader.setMode(active.id, mode as ReaderTab['mode'])
                  }}
                >
                  {MODES.filter((mode) => available(active, mode.id)).map((mode) => (
                    <ToggleGroupItem key={mode.id} value={mode.id} className="h-6 px-2 text-xs font-normal">
                      {mode.label}
                    </ToggleGroupItem>
                  ))}
                </ToggleGroup>
                <span className="ml-auto min-w-0 truncate text-caption text-muted-foreground" title={active.fullPath}>
                  {active.fullPath}
                </span>
                <FileManagerButton
                  compact
                  className="shrink-0"
                  targetName={active.title}
                  onClick={() => void revealActive(active)}
                />
              </div>

              {revealError && (
                <Marker tone="error" role="alert" className="mx-2 mb-1">
                  <MarkerIcon>
                    <CircleAlertIcon aria-hidden="true" />
                  </MarkerIcon>
                  <MarkerContent>{revealError}</MarkerContent>
                </Marker>
              )}

              {showSourceRegion && activeWindow ? (
                <div
                  ref={attachScroller}
                  onScroll={handleScroll}
                  role="region"
                  aria-label={t('common.contentOf', { path: active.title })}
                  tabIndex={0}
                  className="min-h-0 flex-1 overflow-auto scrollbar-thin outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
                >
                  <div className="min-w-max py-1 font-mono text-xs leading-5">
                    {virtualizeSource && widestLine ? (
                      <div
                        aria-hidden="true"
                        className="invisible h-0 overflow-hidden grid grid-cols-[3.5rem_minmax(0,1fr)] select-none"
                      >
                        <span className="px-2">{activeWindow.start + totalSourceLines}</span>
                        <span className="pr-3 whitespace-pre">{widestLine}</span>
                      </div>
                    ) : null}
                    {virtualizeSource && sourceWindow.topPadPx > 0 ? (
                      <div aria-hidden="true" style={{ height: sourceWindow.topPadPx }} />
                    ) : null}
                    {visibleHighlighted.map((html, i) => {
                      const lineIndex = sourceWindow.startIndex + i
                      const n = activeWindow.start + lineIndex
                      const marked =
                        active.highlightRange !== null &&
                        n >= active.highlightRange.start &&
                        n <= active.highlightRange.end
                      return (
                        <div
                          key={lineIndex}
                          className={cn('grid grid-cols-[3.5rem_minmax(0,1fr)]', marked && 'bg-info-soft')}
                          data-first-marked={marked && n === active.highlightRange?.start ? '' : undefined}
                        >
                          <span className="px-2 text-right text-muted-foreground tabular-nums select-none">
                            {n}
                          </span>
                          <span className="pr-3 whitespace-pre" dangerouslySetInnerHTML={{ __html: html || ' ' }} />
                        </div>
                      )
                    })}
                    {virtualizeSource && sourceWindow.bottomPadPx > 0 ? (
                      <div aria-hidden="true" style={{ height: sourceWindow.bottomPadPx }} />
                    ) : null}
                  </div>
                </div>
              ) : (
                <ScrollArea
                  className="min-h-0 flex-1"
                  viewportClass="outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
                  orientation="vertical"
                  viewportRef={attachScroller}
                  viewportProps={{
                    onScroll: handleScroll,
                    role: 'region',
                    'aria-label': t('common.contentOf', { path: active.title }),
                    tabIndex: 0,
                  }}
                >
                  {active.mode === 'changes' ? (
                    <div className="flex flex-col gap-3 p-2">
                      {active.operations.map((op, i) => (
                        <section key={op.key} aria-label={t('reader.operation', { value: i + 1 })} className="flex flex-col gap-1">
                          <p className="flex items-center gap-2 px-0.5 text-xs text-muted-foreground">
                            <span>{t('reader.operationOf', { value: i + 1, operations: active.operations.length })}</span>
                            <DiffStat additions={op.added} deletions={op.removed} />
                          </p>
                          {op.patch ? (
                            <DiffView patch={op.patch} truncated={op.truncated} loose />
                          ) : op.truncated ? (
                            <p className="px-0.5 text-xs text-muted-foreground">{t('reader.changesTooLargeNotKeptFor')}</p>
                          ) : (
                            <p className="px-0.5 text-xs text-muted-foreground">
                              {t('reader.changesNotSavedForThisOperation')}
                            </p>
                          )}
                        </section>
                      ))}
                    </div>
                  ) : !activeWindow || activeWindow.loading ? (
                    <p className="p-3 text-xs text-muted-foreground" role="status">
                      {t('common.reading2')}
                    </p>
                  ) : activeWindow.error ? (
                    <p className="p-3 text-xs text-destructive" role="alert">
                      {activeWindow.error}
                    </p>
                  ) : (
                    <div className="flex flex-col gap-2 p-3">
                      {activeWindow.truncated && (
                        <p className="text-xs text-muted-foreground">
                          {t('reader.partialPreviewLinesToOf', {
                            start: nf.format(activeWindow.start),
                            value: nf.format(activeWindow.start + activeWindow.lines.length - 1),
                            totalLines: nf.format(activeWindow.totalLines),
                          })}
                        </p>
                      )}
                      <Fragment key={active.id}>
                        {active.isSvg ? (
                          activeWindow.truncated ? (
                            <p className="text-xs text-muted-foreground">{t('reader.theSvgFileMustBeFully')}</p>
                          ) : (
                            <SvgViewer
                              svg={sourceText}
                              title={active.title}
                              fileName={active.title}
                            />
                          )
                        ) : (
                          <MarkdownView source={sourceText} idPrefix={prefixOf(active)} />
                        )}
                      </Fragment>
                    </div>
                  )}
                </ScrollArea>
              )}

              {active.mode !== 'changes' &&
                activeWindow &&
                !activeWindow.loading &&
                !activeWindow.error &&
                activeWindow.truncated && (
                  <div className="flex shrink-0 items-center gap-2 border-t border-border/50 px-2 py-1 text-xs text-muted-foreground">
                    <span className="tabular-nums">
                      {t('reader.linesOf', {
                        start: nf.format(activeWindow.start),
                        value: nf.format(activeWindow.start + activeWindow.lines.length - 1),
                        totalLines: nf.format(activeWindow.totalLines),
                      })}
                    </span>
                  </div>
                )}
            </>
          )}
        </>
      )}
    </section>
  )
}

export default ReaderPanel

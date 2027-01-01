// Read-only reader of the right column: one tab per file of the open
// conversation, and per tab a source view (highlighted, numbered lines,
// virtualized for large files), a Markdown preview, and the recorded edit
// operations of that file (each patch on its own, never merged).
import {
  Fragment,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type UIEvent,
} from 'react'
import {
  ArrowLeftIcon,
  ChevronDownIcon,
  ChevronUpIcon,
  CircleAlertIcon,
  CopyIcon,
  CornerDownLeftIcon,
  DownloadIcon,
  EllipsisVerticalIcon,
  FileTextIcon,
  PlusIcon,
  SearchIcon,
  XIcon,
} from 'lucide-react'
import { AnimateIcon } from '@animate-ui/react/icons'
import { RotateCw } from '$lib/components/animate-ui/icons/rotate-cw'
import { toast } from 'sonner'
import { numberFormat, t, useLanguage } from '$lib/i18n/i18n'
import { Button } from '$lib/components/ui/button'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuShortcut,
  DropdownMenuTrigger,
} from '$lib/components/ui/dropdown-menu'
import { Input } from '$lib/components/ui/input'
import { Marker, MarkerContent, MarkerIcon } from '$lib/components/ui/marker'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import { Tooltip, TooltipContent, TooltipTrigger } from '$lib/components/ui/tooltip'
import FileIcon from '$lib/features/file-icons/FileIcon'
import FileManagerButton, { isWindowsPlatform } from '$lib/features/file-icons/FileManagerButton'
import DiffView from '$lib/features/changes/DiffView'
import SvgViewer from '$lib/features/conversation/markdown/SvgViewer'
import MarkdownView from '$lib/features/conversation/markdown/MarkdownView'
import { errorMessage, projectFiles, saveTextFile, type ProjectFileEntry } from '$lib/ipc/client'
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
const MAX_SEARCH_MATCHES = 2000
const SEARCH_HIGHLIGHT_ALL = 'reader-search-match'
const SEARCH_HIGHLIGHT_ACTIVE = 'reader-search-active'
const OMNIBOX_PILL_CLASS =
  'flex h-8 min-w-0 items-center gap-1.5 rounded-full border border-border-strong/60 bg-card/85 px-2.5 text-foreground shadow-omnibox backdrop-blur-md transition-[border-color,background-color,box-shadow] hover:border-border-strong/85 focus-within:border-border-strong'

type CustomHighlightRegistry = {
  set: (name: string, highlight: unknown) => void
  delete: (name: string) => void
}
type HighlightConstructor = new (...ranges: Range[]) => unknown

function getCustomHighlights(): { registry: CustomHighlightRegistry; HighlightCtor: HighlightConstructor } | null {
  if (typeof globalThis === 'undefined') return null
  const css = (globalThis as { CSS?: { highlights?: CustomHighlightRegistry } }).CSS
  const HighlightCtor = (globalThis as { Highlight?: HighlightConstructor }).Highlight
  if (!css?.highlights || typeof HighlightCtor !== 'function') return null
  return { registry: css.highlights, HighlightCtor }
}

function clearSearchHighlights(): void {
  const api = getCustomHighlights()
  if (!api) return
  api.registry.delete(SEARCH_HIGHLIGHT_ALL)
  api.registry.delete(SEARCH_HIGHLIGHT_ACTIVE)
}

function applySearchHighlights(ranges: Range[], activeIndex: number): void {
  const api = getCustomHighlights()
  if (!api) return
  if (ranges.length === 0) {
    api.registry.delete(SEARCH_HIGHLIGHT_ALL)
    api.registry.delete(SEARCH_HIGHLIGHT_ACTIVE)
    return
  }
  const activeRange = ranges[activeIndex]
  const rest = activeRange ? ranges.filter((_, i) => i !== activeIndex) : ranges
  if (rest.length > 0) {
    api.registry.set(SEARCH_HIGHLIGHT_ALL, new api.HighlightCtor(...rest))
  } else {
    api.registry.delete(SEARCH_HIGHLIGHT_ALL)
  }
  if (activeRange) {
    api.registry.set(SEARCH_HIGHLIGHT_ACTIVE, new api.HighlightCtor(activeRange))
  } else {
    api.registry.delete(SEARCH_HIGHLIGHT_ACTIVE)
  }
}

export interface SearchLineMatch {
  lineIndex: number
  column: number
  length: number
}

export function findTextLineMatches(lines: readonly string[], query: string): SearchLineMatch[] {
  const needle = query.toLowerCase()
  if (!needle) return []
  const matches: SearchLineMatch[] = []
  for (let lineIndex = 0; lineIndex < lines.length; lineIndex += 1) {
    const line = lines[lineIndex].toLowerCase()
    let from = 0
    while (from <= line.length - needle.length) {
      const idx = line.indexOf(needle, from)
      if (idx === -1) break
      matches.push({ lineIndex, column: idx, length: needle.length })
      if (matches.length >= MAX_SEARCH_MATCHES) return matches
      from = idx + Math.max(1, needle.length)
    }
  }
  return matches
}

function collectDomRanges(root: HTMLElement, query: string, skipLineNumbers: boolean): Range[] {
  const needle = query.toLowerCase()
  if (!needle) return []
  const ranges: Range[] = []
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, {
    acceptNode(node) {
      const parent = node.parentElement
      if (!parent) return NodeFilter.FILTER_REJECT
      if (skipLineNumbers && parent.hasAttribute('data-line-number')) {
        return NodeFilter.FILTER_REJECT
      }
      if (parent.closest('[aria-hidden="true"]')) return NodeFilter.FILTER_REJECT
      return NodeFilter.FILTER_ACCEPT
    },
  })
  let current = walker.nextNode()
  while (current) {
    const value = current.nodeValue ?? ''
    const lower = value.toLowerCase()
    let from = 0
    while (from <= lower.length - needle.length) {
      const idx = lower.indexOf(needle, from)
      if (idx === -1) break
      const range = document.createRange()
      range.setStart(current, idx)
      range.setEnd(current, idx + needle.length)
      ranges.push(range)
      if (ranges.length >= MAX_SEARCH_MATCHES) return ranges
      from = idx + Math.max(1, needle.length)
    }
    current = walker.nextNode()
  }
  return ranges
}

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
  const platform = useApp((s) => s.info?.platform)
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
  const [searchOpen, setSearchOpen] = useState(false)
  const [searchQuery, setSearchQuery] = useState('')
  const [activeMatchIndex, setActiveMatchIndex] = useState(0)
  const [domMatchCount, setDomMatchCount] = useState(0)
  const [wordWrap, setWordWrap] = useState(true)
  const [selectedLine, setSelectedLine] = useState<number | null>(null)
  const anchorLineRef = useRef<number | null>(null)
  const searchInputRef = useRef<HTMLInputElement | null>(null)
  const searchShortcutLabel = isWindowsPlatform(platform) ? 'Ctrl+F' : '⌘F'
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
  const virtualizeSource = !wordWrap && isSourceMode && totalSourceLines > SOURCE_VIRTUALIZE_THRESHOLD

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
      !activeWindow.error &&
      (!activeWindow.loading || activeWindow.lines.length > 0),
  )
  const canExportContent = Boolean(
    activeWindow && !activeWindow.error && (!activeWindow.loading || activeWindow.lines.length > 0),
  )

  const sourceMatches = useMemo(() => {
    if (!searchOpen || !isSourceMode || !searchQuery || !rawLines) return []
    return findTextLineMatches(rawLines, searchQuery)
  }, [searchOpen, isSourceMode, searchQuery, rawLines])

  const sourceMatchLines = useMemo(() => {
    const set = new Set<number>()
    for (const m of sourceMatches) set.add(m.lineIndex)
    return set
  }, [sourceMatches])

  const activeSourceMatch =
    isSourceMode && sourceMatches.length > 0
      ? sourceMatches[activeMatchIndex % sourceMatches.length]
      : null
  const totalMatches = isSourceMode ? sourceMatches.length : domMatchCount
  const displayMatchIndex = totalMatches > 0 ? (activeMatchIndex % totalMatches) + 1 : 0

  const openSearch = useCallback(() => {
    setSearchOpen(true)
    requestAnimationFrame(() => {
      searchInputRef.current?.focus()
      searchInputRef.current?.select()
    })
  }, [])

  const closeSearch = useCallback(() => {
    setSearchOpen(false)
    clearSearchHighlights()
    requestAnimationFrame(() => scrollerRef.current?.focus({ preventScroll: true }))
  }, [])

  const stepMatch = useCallback(
    (delta: number) => {
      if (totalMatches === 0) return
      setActiveMatchIndex((prev) => (prev + delta + totalMatches) % totalMatches)
    },
    [totalMatches],
  )

  const handleCopyPath = useCallback(async (tab: ReaderTab) => {
    try {
      await navigator.clipboard.writeText(tab.fullPath)
      toast.success(t('common.copied'))
    } catch (e) {
      toast.error(errorMessage(e))
    }
  }, [])

  const handleCopyContent = useCallback(async () => {
    if (!canExportContent) return
    try {
      await navigator.clipboard.writeText(sourceText)
      toast.success(t('common.copied'))
    } catch (e) {
      toast.error(errorMessage(e))
    }
  }, [canExportContent, sourceText])

  const handleDownloadFile = useCallback(async (tab: ReaderTab) => {
    if (!canExportContent) return
    try {
      await saveTextFile(tab.title, sourceText)
    } catch (e) {
      toast.error(errorMessage(e))
    }
  }, [canExportContent, sourceText])

  const handleSectionKeyDown = useCallback(
    (e: KeyboardEvent<HTMLElement>) => {
      if (e.nativeEvent.isComposing || e.keyCode === 229) return
      if (showFilePicker || !active) return
      if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'f') {
        e.preventDefault()
        e.stopPropagation()
        openSearch()
      }
    },
    [showFilePicker, active, openSearch],
  )

  const handleSearchKeyDown = useCallback(
    (e: KeyboardEvent<HTMLInputElement>) => {
      if (e.nativeEvent.isComposing || e.keyCode === 229) return
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        closeSearch()
      } else if (e.key === 'Enter') {
        e.preventDefault()
        stepMatch(e.shiftKey ? -1 : 1)
      }
    },
    [closeSearch, stepMatch],
  )

  useEffect(() => {
    setRevealError(null)
    setSelectedLine(null)
  }, [activeId])

  useEffect(() => {
    if (selectedLine === null || !activeWindow) return
    const maxLine = activeWindow.start + activeWindow.lines.length - 1
    if (activeWindow.lines.length === 0 || selectedLine < activeWindow.start || selectedLine > maxLine) {
      setSelectedLine(null)
    }
  }, [selectedLine, activeWindow])

  // Reset active match when the query, tab, or view mode changes.
  useEffect(() => {
    setActiveMatchIndex(0)
  }, [searchQuery, activeId, activeMode])

  // Clean up highlights on unmount or when search closes / picker opens.
  useEffect(() => {
    if (!searchOpen || showFilePicker || !searchQuery) {
      clearSearchHighlights()
      if (!isSourceMode) setDomMatchCount(0)
    }
    return () => {
      clearSearchHighlights()
    }
  }, [searchOpen, showFilePicker, searchQuery, isSourceMode])

  // Scroll the active match into view in source mode (supports virtualization).
  useEffect(() => {
    if (!searchOpen || showFilePicker || !isSourceMode || !activeSourceMatch) return
    const el = scrollerRef.current
    if (!el) return
    if (virtualizeSource) {
      const centerOffset = Math.max(0, (el.clientHeight || 300) / 2 - SOURCE_LINE_HEIGHT / 2)
      const nextTop = Math.max(0, activeSourceMatch.lineIndex * SOURCE_LINE_HEIGHT - centerOffset)
      el.scrollTop = nextTop
      sourceWindow.onScroll()
      if (active) reader.rememberScroll(active.id, nextTop)
    } else {
      el.querySelector<HTMLElement>(`[data-source-line="${activeSourceMatch.lineIndex}"]`)?.scrollIntoView({
        block: 'center',
      })
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [searchOpen, showFilePicker, isSourceMode, activeSourceMatch?.lineIndex, activeSourceMatch?.column, virtualizeSource])

  // Apply CSS Custom Highlight API ranges for visible source lines.
  useEffect(() => {
    if (!searchOpen || showFilePicker || !isSourceMode || !searchQuery) return
    const el = scrollerRef.current
    if (!el || sourceMatches.length === 0) {
      clearSearchHighlights()
      return
    }
    const ranges = collectDomRanges(el, searchQuery, true)
    let activeDomIndex = -1
    if (activeSourceMatch) {
      const targetLine = el.querySelector<HTMLElement>(`[data-source-line="${activeSourceMatch.lineIndex}"]`)
      if (targetLine) {
        const lineRanges = collectDomRanges(targetLine, searchQuery, true)
        const sameLineMatches = sourceMatches.filter((m) => m.lineIndex === activeSourceMatch.lineIndex)
        const occurrenceInLine = sameLineMatches.indexOf(activeSourceMatch)
        const targetRange = lineRanges[Math.max(0, occurrenceInLine)]
        if (targetRange) {
          activeDomIndex = ranges.findIndex(
            (r) => r.startContainer === targetRange.startContainer && r.startOffset === targetRange.startOffset,
          )
        }
      }
    }
    applySearchHighlights(ranges, activeDomIndex)
  }, [
    searchOpen,
    showFilePicker,
    isSourceMode,
    searchQuery,
    sourceMatches,
    activeSourceMatch,
    sourceWindow.startIndex,
    sourceWindow.endIndex,
    highlighted,
  ])

  // Find, highlight, and scroll matches in preview / changes DOM modes.
  useEffect(() => {
    if (!searchOpen || showFilePicker || isSourceMode || !searchQuery) return
    const el = scrollerRef.current
    if (!el) {
      setDomMatchCount(0)
      clearSearchHighlights()
      return
    }
    const ranges = collectDomRanges(el, searchQuery, false)
    setDomMatchCount(ranges.length)
    if (ranges.length === 0) {
      clearSearchHighlights()
      return
    }
    const idx = activeMatchIndex % ranges.length
    applySearchHighlights(ranges, idx)
    const target = ranges[idx]?.startContainer.parentElement
    target?.scrollIntoView?.({ block: 'center' })
  }, [searchOpen, showFilePicker, isSourceMode, searchQuery, activeMatchIndex, activeId, activeMode, activeLoading, sourceText])

  useLayoutEffect(() => {
    const el = scrollerRef.current
    if (!el || !active) return
    if (showSourceRegion && anchorLineRef.current !== null) {
      const targetLine = anchorLineRef.current
      anchorLineRef.current = null
      if (virtualizeSource) {
        el.scrollTop = Math.max(0, targetLine * SOURCE_LINE_HEIGHT)
        sourceWindow.onScroll()
      } else {
        el.querySelector<HTMLElement>(`[data-source-line="${targetLine}"]`)?.scrollIntoView?.({ block: 'start' })
      }
      reader.rememberScroll(active.id, el.scrollTop)
      return
    }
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

  function toggleWordWrap() {
    const el = scrollerRef.current
    if (el && showSourceRegion) {
      if (virtualizeSource) {
        anchorLineRef.current = Math.floor(el.scrollTop / SOURCE_LINE_HEIGHT)
      } else {
        const containerTop = el.getBoundingClientRect().top
        const rows = el.querySelectorAll<HTMLElement>('[data-source-line]')
        for (const row of rows) {
          if (row.getBoundingClientRect().bottom > containerTop) {
            const parsed = Number(row.getAttribute('data-source-line'))
            if (Number.isFinite(parsed)) anchorLineRef.current = parsed
            break
          }
        }
      }
    }
    setWordWrap((prev) => !prev)
  }

  function handleScroll(e: UIEvent<HTMLDivElement>) {
    sourceWindow.onScroll()
    if (active) reader.rememberScroll(active.id, e.currentTarget.scrollTop)
  }

  return (
    <section
      aria-label={t('common.reader')}
      className="flex h-full min-h-0 flex-col bg-background"
      onKeyDown={handleSectionKeyDown}
    >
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
            <div className={cn(OMNIBOX_PILL_CLASS, 'px-3')}>
              <SearchIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
              <Input
                value={fileQuery}
                onChange={(e) => setFileQuery(e.target.value)}
                placeholder={t('sidePanel.openFilePlaceholder')}
                aria-label={t('sidePanel.openFilePlaceholder')}
                className="h-7 border-0 bg-transparent px-0 text-ui shadow-none focus-visible:border-transparent focus-visible:ring-0 dark:bg-transparent"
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

          {active && (() => {
            const availableModes = MODES.filter((mode) => available(active, mode.id))
            const activeModeIdx = Math.max(
              0,
              availableModes.findIndex((mode) => mode.id === active.mode),
            )
            const wrapTooltip = wordWrap ? t('reader.wrapDisable') : t('reader.wrapEnable')
            return (
            <>
              <div className="flex shrink-0 items-center gap-2 border-b border-border/50 px-2 py-1">
                <div
                  role="group"
                  aria-label={t('reader.readingMode')}
                  className="relative inline-grid items-center rounded-lg bg-foreground/[0.06] p-0.5"
                  style={{ gridTemplateColumns: `repeat(${availableModes.length}, minmax(0, 1fr))` }}
                >
                  <span
                    aria-hidden="true"
                    className="pointer-events-none absolute top-0.5 bottom-0.5 left-0.5 rounded-md bg-card shadow-2xs motion-safe:transition-transform motion-safe:duration-200 motion-safe:ease-[cubic-bezier(0.22,1,0.36,1)]"
                    style={{
                      width: `calc(${100 / availableModes.length}% - ${4 / availableModes.length}px)`,
                      transform: `translateX(${activeModeIdx * 100}%)`,
                    }}
                  />
                  {availableModes.map((mode) => {
                    const selected = active.mode === mode.id
                    return (
                      <button
                        key={mode.id}
                        type="button"
                        aria-pressed={selected}
                        onClick={() => reader.setMode(active.id, mode.id)}
                        className={cn(
                          'relative z-10 cursor-pointer rounded-md px-2.5 py-1 text-xs leading-4 font-medium whitespace-nowrap transition-colors outline-none focus-visible:ring-2 focus-visible:ring-ring',
                          selected ? 'text-foreground' : 'text-muted-foreground hover:text-foreground',
                        )}
                      >
                        {mode.label}
                      </button>
                    )
                  })}
                </div>
                <div className="ml-auto flex shrink-0 items-center gap-0.5">
                  {active.mode === 'source' && (
                    <Tooltip>
                      <TooltipTrigger asChild>
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon-xs"
                          aria-pressed={wordWrap}
                          aria-label={wrapTooltip}
                          onClick={toggleWordWrap}
                          className={cn(
                            'size-6 shrink-0 rounded-md hover:bg-element-hover',
                            wordWrap ? 'text-foreground' : 'text-muted-foreground hover:text-foreground',
                          )}
                        >
                          <CornerDownLeftIcon className="size-3.5" aria-hidden="true" />
                        </Button>
                      </TooltipTrigger>
                      <TooltipContent side="bottom" sideOffset={6}>
                        {wrapTooltip}
                      </TooltipContent>
                    </Tooltip>
                  )}
                  <Tooltip>
                    <TooltipTrigger asChild>
                      <AnimateIcon
                        animate={activeLoading ? true : undefined}
                        loop={activeLoading}
                        animateOnTap
                        completeOnStop
                        initialOnAnimateEnd
                        asChild
                      >
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon-xs"
                          disabled={activeLoading}
                          aria-label={t('reader.reloadFile')}
                          onClick={() => reader.reload(active.id)}
                          className="size-6 shrink-0 rounded-md text-muted-foreground hover:bg-element-hover hover:text-foreground"
                        >
                          <RotateCw size={14} className="size-3.5" aria-hidden="true" />
                        </Button>
                      </AnimateIcon>
                    </TooltipTrigger>
                    <TooltipContent side="bottom" sideOffset={6}>
                      {t('reader.reloadFile')}
                    </TooltipContent>
                  </Tooltip>
                  <FileManagerButton
                    compact
                    borderless
                    className="shrink-0"
                    targetName={active.title}
                    onClick={() => void revealActive(active)}
                  />
                  <DropdownMenu>
                  <DropdownMenuTrigger asChild>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-xs"
                      aria-label={t('reader.moreActions')}
                      title={t('reader.moreActions')}
                      className="size-6 shrink-0 rounded-md text-muted-foreground hover:bg-element-hover hover:text-foreground"
                    >
                      <EllipsisVerticalIcon className="size-3.5" aria-hidden="true" />
                    </Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end" className="min-w-48">
                    <DropdownMenuItem onSelect={() => void handleCopyPath(active)}>
                      <CopyIcon aria-hidden="true" />
                      <span>{t('reader.copyPath')}</span>
                    </DropdownMenuItem>
                    <DropdownMenuItem
                      disabled={!canExportContent}
                      onSelect={() => void handleCopyContent()}
                    >
                      <FileTextIcon aria-hidden="true" />
                      <span>{t('reader.copyContent')}</span>
                    </DropdownMenuItem>
                    <DropdownMenuItem
                      disabled={!canExportContent}
                      onSelect={() => void handleDownloadFile(active)}
                    >
                      <DownloadIcon aria-hidden="true" />
                      <span>{t('reader.downloadFile')}</span>
                    </DropdownMenuItem>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem onSelect={openSearch}>
                      <SearchIcon aria-hidden="true" />
                      <span>{t('common.search')}</span>
                      <DropdownMenuShortcut>{searchShortcutLabel}</DropdownMenuShortcut>
                    </DropdownMenuItem>
                  </DropdownMenuContent>
                </DropdownMenu>
                </div>
              </div>

              {searchOpen && (
                <div className="shrink-0 px-2 pb-1.5">
                  <div className={OMNIBOX_PILL_CLASS}>
                    <SearchIcon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                    <input
                      ref={searchInputRef}
                      type="text"
                      value={searchQuery}
                      onChange={(e) => setSearchQuery(e.target.value)}
                      onKeyDown={handleSearchKeyDown}
                      placeholder={t('reader.searchPlaceholder')}
                      aria-label={t('reader.searchPlaceholder')}
                      autoComplete="off"
                      spellCheck={false}
                      className="h-7 min-w-0 flex-1 border-0 bg-transparent text-ui text-foreground outline-none placeholder:text-muted-foreground"
                    />
                    {searchQuery && (
                      <span className="shrink-0 px-1 text-xs text-muted-foreground tabular-nums">
                        {displayMatchIndex}/{totalMatches}
                      </span>
                    )}
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-xs"
                      className="size-6 shrink-0 rounded-full text-muted-foreground hover:text-foreground"
                      disabled={totalMatches === 0}
                      aria-label={t('reader.previousMatch')}
                      title={t('reader.previousMatch')}
                      onClick={() => stepMatch(-1)}
                    >
                      <ChevronUpIcon className="size-3.5" aria-hidden="true" />
                    </Button>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-xs"
                      className="size-6 shrink-0 rounded-full text-muted-foreground hover:text-foreground"
                      disabled={totalMatches === 0}
                      aria-label={t('reader.nextMatch')}
                      title={t('reader.nextMatch')}
                      onClick={() => stepMatch(1)}
                    >
                      <ChevronDownIcon className="size-3.5" aria-hidden="true" />
                    </Button>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-xs"
                      className="size-6 shrink-0 rounded-full text-muted-foreground hover:text-foreground"
                      aria-label={t('common.close')}
                      title={t('common.close')}
                      onClick={closeSearch}
                    >
                      <XIcon className="size-3.5" aria-hidden="true" />
                    </Button>
                  </div>
                </div>
              )}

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
                  <div className={cn('py-1 font-mono text-xs leading-5', wordWrap ? 'w-full min-w-0' : 'min-w-max')}>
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
                      const isSelected = selectedLine === n
                      const hasSearchMatch = searchOpen && sourceMatchLines.has(lineIndex)
                      const isActiveSearchLine =
                        searchOpen && activeSourceMatch !== null && activeSourceMatch.lineIndex === lineIndex
                      return (
                        <div
                          key={lineIndex}
                          data-source-line={lineIndex}
                          data-selected={isSelected ? 'true' : undefined}
                          aria-selected={isSelected || undefined}
                          onClick={(e) => {
                            const sel = typeof window !== 'undefined' ? window.getSelection() : null
                            if (sel && sel.toString() && sel.anchorNode && e.currentTarget.closest('[role="region"]')?.contains(sel.anchorNode)) {
                              return
                            }
                            setSelectedLine((prev) => (prev === n ? null : n))
                          }}
                          className={cn(
                            'grid cursor-pointer grid-cols-[3.5rem_minmax(0,1fr)] transition-colors',
                            marked && 'bg-info-soft',
                            !marked && isActiveSearchLine && 'bg-warning/20',
                            !marked && !isActiveSearchLine && hasSearchMatch && 'bg-warning/10',
                            !marked && !isActiveSearchLine && !hasSearchMatch && isSelected && 'bg-element-selected',
                            !marked && !isActiveSearchLine && !hasSearchMatch && !isSelected && 'hover:bg-element-hover',
                            isSelected && marked && 'ring-1 ring-inset ring-border-strong/50',
                          )}
                          data-first-marked={marked && n === active.highlightRange?.start ? '' : undefined}
                        >
                          <button
                            type="button"
                            data-line-number=""
                            aria-pressed={isSelected}
                            onClick={(e) => {
                              e.stopPropagation()
                              setSelectedLine((prev) => (prev === n ? null : n))
                            }}
                            className={cn(
                              'cursor-pointer border-0 bg-transparent px-2 text-right tabular-nums outline-none select-none focus-visible:ring-1 focus-visible:ring-ring focus-visible:ring-inset',
                              isSelected ? 'font-medium text-foreground' : 'text-muted-foreground',
                            )}
                          >
                            {n}
                          </button>
                          <span
                            className={cn(
                              'pr-3',
                              wordWrap ? 'whitespace-pre-wrap [overflow-wrap:anywhere]' : 'whitespace-pre',
                            )}
                            dangerouslySetInnerHTML={{ __html: html || ' ' }}
                          />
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
            )
          })()}
        </>
      )}
    </section>
  )
}

export default ReaderPanel

// The reader of the right column (Sprint 14.6.2): the files a conversation
// names, read whole by Rust, and the edit operations recorded
// on each of them. Tabs are kept per session.
//
// A tab is one file of one workspace. Its identity is (session, agent, file):
// the agent is '' for the main agent, the file is its full path, canonical once
// Rust has read it. The name is never an identity: two files may share a
// basename. Opening an identity already open activates its tab.
//
// Operations come from the `edit` items of the session's conversation, in
// order. Each recorded patch stands on its own (never merged, never rebuilt): a
// patch that was not recorded, or was truncated, is unavailable.
//
// Owner: logique 2. Components read `reader` and call its methods.

import { readerFileRead, type ReaderFileRequest, type ReaderFileWindow } from '$lib/ipc/reader'
import type { TimelineItem } from './conversation'
import { ObservableStore, useStoreSelector, useStoreVersion } from './observable'

export type ReaderMode = 'source' | 'preview' | 'changes'

/** Scope of a reader tab strip: session-bound, project-bound (before first session), or global. */
export interface ReaderScope {
  sessionId?: string | null
  projectId?: string | null
}

export function scopeKeyFor(scope: ReaderScope): string {
  if (scope.sessionId) return `session:${scope.sessionId}`
  if (scope.projectId) return `project:${scope.projectId}`
  return 'global'
}

/** What a caller asks the reader to open. */
export interface ReaderTarget {
  sessionId?: string | null
  projectId?: string | null
  /** The agent whose workspace holds the file; absent or `null`: the main agent. */
  agentId?: string | null
  /** The path as the conversation gives it: relative to the workspace, or absolute. */
  path: string
  /** The absolute path the conversation recorded for the file, when it has one. */
  absolute?: string | null
  /** 1-based line to show, or the first line of `endLine`. */
  line?: number | null
  endLine?: number | null
}

/** A window of a file, as the reader shows it. */
export interface ReaderWindow {
  /** The number of the first line of `lines` (1-based). */
  start: number
  lines: string[]
  /** Lines of the file that were read: a lower bound when the read limit cut it. */
  totalLines: number
  truncated: boolean
  loading: boolean
  error: string | null
}

/** One applied edit of a file, as the conversation recorded it. */
export interface PatchOperation {
  /** Stable key: the edit item and the position of the file in it. */
  key: string
  /** The agent that made the edit; `null` for the main agent. */
  agentId: string | null
  toolCallId: string
  kind: string
  added: number
  removed: number
  /** The unified diff of this edit, or `null` when it was not recorded or was truncated. */
  patch: string | null
  /** The recorded diff was cut at the engine's limit: `patch` is then `null`. */
  truncated: boolean
}

/**
 * The fields of an edited file the reader reads (`EditItem.files[i]`). The
 * absolute path and the patch are recorded by the engine; they are optional
 * for sessions that predate them.
 */
interface EditedFile {
  path: string
  kind: string
  added: number
  removed: number
  absolute?: string | null
  patch?: string | null
  patchTruncated?: boolean
}

/** The timeline of a session, as the reader reads it. */
export type ItemsOf = (sessionId: string) => readonly TimelineItem[]

/** Normalises a path for comparison: no empty or `.` segment, no trailing slash. `..` is kept (Rust refuses it). */
export function normalizePath(path: string): string {
  const parts = path.split('/').filter((part) => part !== '' && part !== '.')
  const joined = parts.join('/')
  return path.startsWith('/') ? `/${joined}` : joined
}

function baseName(path: string): string {
  return path.slice(path.lastIndexOf('/') + 1)
}

function messageOf(e: unknown): string {
  return e instanceof Error ? e.message : String(e)
}

const MARKDOWN = /\.(md|markdown|mdx)$/i
const EMPTY_TABS: readonly ReaderTab[] = []

/** The patch an edited file recorded, or `null` when it is missing or was truncated. */
function recordedPatch(file: EditedFile): string | null {
  if (file.patchTruncated === true) return null
  return typeof file.patch === 'string' ? file.patch : null
}

/** Whether an edited file is the file of `tab`. */
function isTabFile(tab: ReaderTab, agentId: string | null, file: EditedFile): boolean {
  if (typeof file.absolute === 'string' && file.absolute !== '') {
    return tab.hasKey(normalizePath(file.absolute))
  }
  // A relative path is relative to the workspace of its agent: only that agent's tabs match it.
  return tab.isRelative && (agentId ?? '') === tab.agentId && normalizePath(file.path) === tab.path
}

/** One open file in a reader scope. Read it through `reader`; its fields are the reader's state. */
export class ReaderTab {
  /** Fixed at creation: scope, agent and the path first asked. */
  readonly id: string
  scopeKey: string
  sessionId: string | null
  readonly projectId: string | null
  /** The agent whose workspace holds the file; `''` for the main agent. */
  readonly agentId: string
  /** The file's name as the conversation gives it. */
  readonly title: string
  /** The path as the conversation gives it, normalised: relative to the workspace, or absolute. */
  readonly path: string
  /** The path sent to Rust for every window of this tab. */
  readonly request: string
  readonly isSvg: boolean

  /** The canonical absolute path once Rust has read the file; until then the path asked. */
  fullPath = ''
  /** Language of the file (a Shiki name or alias), from Rust, when known. */
  language: string | null = null
  window: ReaderWindow | null = null
  scrollTop = 0
  /** Highlighted 1-based line or range when opened from a file reference. */
  highlightRange: { start: number; end: number } | null = null
  /** Bumped each time a caller asks to focus a line/range on this tab. */
  focusSeq = 0
  /** Latest `focusSeq` the UI has already scrolled into view. */
  scrolledFocusSeq = 0
  /** The mode the user picked; `mode` falls back to `source` when it is not available. */
  requested: ReaderMode = 'source'
  /** Paths that identify this file: the path asked, then the canonical path. */
  private keys: string[] = []
  /** Token of the latest window request: the answers of older requests are ignored. */
  private loadToken = 0
  private closed = false
  private readonly opsOf: (tab: ReaderTab) => PatchOperation[]
  private readonly itemsOf: ItemsOf
  private opsCache: { items: readonly TimelineItem[]; keysLen: number; ops: PatchOperation[] } | null = null

  constructor(
    init: {
      scopeKey: string
      sessionId: string | null
      projectId: string | null
      agentId: string
      path: string
      request: string
    },
    opsOf: (tab: ReaderTab) => PatchOperation[],
    itemsOf: ItemsOf = () => [],
  ) {
    this.scopeKey = init.scopeKey
    this.sessionId = init.sessionId
    this.projectId = init.projectId
    this.agentId = init.agentId
    this.path = init.path
    this.request = init.request
    this.title = baseName(init.path) || baseName(init.request)
    this.id = `${init.scopeKey}|${init.agentId}|${init.request}`
    this.isSvg = /\.svg$/i.test(init.path)
    this.opsOf = opsOf
    this.itemsOf = itemsOf
    this.fullPath = init.request
    this.keys = [init.request]
  }

  /** Whether the tab renders a Markdown preview (native `.md` or extracted document). */
  get isMarkdown(): boolean {
    return MARKDOWN.test(this.path) || this.language === 'markdown'
  }

  /** Whether the path was given relative to the workspace. */
  get isRelative(): boolean {
    return !this.path.startsWith('/')
  }

  /** The recorded edit operations of this file, in conversation order. */
  get operations(): PatchOperation[] {
    if (!this.sessionId) return []
    const items = this.itemsOf(this.sessionId)
    if (this.opsCache && this.opsCache.items === items && this.opsCache.keysLen === this.keys.length) {
      return this.opsCache.ops
    }
    const ops = this.opsOf(this)
    this.opsCache = { items, keysLen: this.keys.length, ops }
    return ops
  }

  /** The modes this file offers: source always, preview for Markdown, changes when edited. */
  get modes(): ReaderMode[] {
    const modes: ReaderMode[] = ['source']
    if (this.isMarkdown || this.isSvg) modes.push('preview')
    if (this.operations.length > 0) modes.push('changes')
    return modes
  }

  /** The mode shown: the requested one when this file offers it, else `source`. */
  get mode(): ReaderMode {
    return this.modes.includes(this.requested) ? this.requested : 'source'
  }

  hasKey(key: string): boolean {
    return this.keys.includes(key)
  }

  /** @internal Called by `ReaderStore`. */
  addKey(key: string): void {
    if (!this.keys.includes(key)) {
      this.keys = [...this.keys, key]
      this.opsCache = null
    }
  }

  /** @internal */
  applyTargetRange(line: number | null, endLine: number | null): void {
    if (line !== null) {
      this.highlightRange = { start: line, end: endLine ?? line }
      this.focusSeq += 1
      this.requested = 'source'
    } else {
      this.highlightRange = null
    }
  }

  /** @internal */
  markFocused(seq: number): void {
    if (seq > this.scrolledFocusSeq) {
      this.scrolledFocusSeq = seq
    }
  }

  /** @internal */
  assignSession(scopeKey: string, sessionId: string): void {
    this.scopeKey = scopeKey
    this.sessionId = sessionId
    this.opsCache = null
  }

  /** @internal */
  accepts(token: number): boolean {
    return !this.closed && this.loadToken === token
  }

  /** @internal */
  close(): void {
    this.closed = true
  }

  /** @internal */
  beginLoad(token: number, keepContent = false): void {
    this.loadToken = token
    const previous = this.window
    if (keepContent && previous && !previous.error) {
      this.window = {
        ...previous,
        loading: true,
        error: null,
      }
      return
    }
    this.window = {
      start: previous?.start ?? 1,
      lines: [],
      totalLines: previous?.totalLines ?? 0,
      truncated: false,
      loading: true,
      error: null,
    }
  }

  /** @internal */
  receive(read: ReaderFileWindow): void {
    this.language = read.language ?? null
    this.window = {
      start: read.start,
      lines: read.lines,
      totalLines: read.totalLines,
      truncated: read.truncated,
      loading: false,
      error: null,
    }
    this.fullPath = read.absolute
    this.addKey(read.absolute)
  }

  /** @internal */
  fail(message: string): void {
    const previous = this.window
    this.window = {
      start: previous?.start ?? 1,
      lines: [],
      totalLines: previous?.totalLines ?? 0,
      truncated: false,
      loading: false,
      error: message,
    }
  }
}

/** Tabs of the reader, per scope. Use the `reader` instance; the class is exported for tests. */
export class ReaderStore extends ObservableStore {
  /** Bumped by every `open`: the right column shows the reader when it changes. */
  openRequests = 0

  private tabsByScope = new Map<string, ReaderTab[]>()
  private activeByScope = new Map<string, string>()
  private itemsOf: ItemsOf = () => []
  private readonly read: (request: ReaderFileRequest) => Promise<ReaderFileWindow>
  private seq = 0

  constructor(read: (request: ReaderFileRequest) => Promise<ReaderFileWindow> = readerFileRead) {
    super()
    this.read = read
  }

  /** Gives the reader the timeline of each session, from which the edit operations are read. */
  connect(itemsOf: ItemsOf): void {
    this.itemsOf = itemsOf
  }

  /** The tabs of a scope, in the order they were opened. */
  tabsFor(scope: ReaderScope): readonly ReaderTab[] {
    return this.tabsByScope.get(scopeKeyFor(scope)) ?? EMPTY_TABS
  }

  /** The tab shown in a scope, or `null` when none is open. */
  activeFor(scope: ReaderScope): ReaderTab | null {
    const key = scopeKeyFor(scope)
    const id = this.activeByScope.get(key)
    return this.tabsOfScope(key).find((tab) => tab.id === id) ?? null
  }

  /** The tabs of a session, in the order they were opened. */
  tabs(sessionId: string): readonly ReaderTab[] {
    return sessionId ? this.tabsFor({ sessionId }) : EMPTY_TABS
  }

  /** The tab shown in a session, or `null` when none is open. */
  active(sessionId: string): ReaderTab | null {
    return sessionId ? this.activeFor({ sessionId }) : null
  }

  /**
   * Opens a file: its tab is activated when the same file of the same agent is
   * already open (no second tab), else a tab is created and read. `line` and
   * `endLine` read it again and point at the line or the range. Returns the tab.
   */
  open(target: ReaderTarget): ReaderTab {
    this.openRequests += 1
    const { tab, range } = this.prepareTab(target)
    if (!tab.window || range.line !== null || tab.window.error !== null) {
      this.fetch(tab, range)
    }
    this.emit()
    return tab
  }

  /**
   * Probes the file before opening a tab or revealing the reader panel. When
   * the file cannot be read, no tab is created and `openRequests` is unchanged
   * so callers can surface a discreet notice instead of an empty error panel.
   */
  async openIfReadable(
    target: ReaderTarget,
  ): Promise<{ ok: true; tab: ReaderTab } | { ok: false; error: string }> {
    const sessionId = target.sessionId ?? null
    const projectId = target.projectId ?? null
    const agentId = target.agentId ?? ''
    const request = normalizePath(target.absolute || target.path)
    const range = { line: target.line ?? null, endLine: target.endLine ?? null }

    let read: ReaderFileWindow
    try {
      read = await this.read({
        projectId,
        sessionId,
        agentId: agentId === '' ? null : agentId,
        path: request,
        line: range.line,
        endLine: range.endLine,
      })
    } catch (e: unknown) {
      return { ok: false, error: messageOf(e) }
    }

    const scopeKey = scopeKeyFor({ sessionId, projectId })
    const canonical = normalizePath(read.absolute)
    const existing = this.tabsOfScope(scopeKey).find(
      (tab) => tab.agentId === agentId && (tab.hasKey(request) || tab.hasKey(canonical)),
    )
    let tab: ReaderTab
    if (existing) {
      tab = existing
      tab.applyTargetRange(range.line, range.endLine)
    } else {
      const path = normalizePath(target.path || request)
      tab = new ReaderTab(
        { scopeKey, sessionId, projectId, agentId, path, request },
        (owner) => this.operationsOf(owner),
        (sid) => this.itemsOf(sid),
      )
      tab.applyTargetRange(range.line, range.endLine)
      this.tabsByScope.set(scopeKey, [...this.tabsOfScope(scopeKey), tab])
    }
    this.show(tab)
    tab.receive(read)
    const kept = this.adopt(tab)
    this.openRequests += 1
    this.emit()
    return { ok: true, tab: kept }
  }

  private prepareTab(target: ReaderTarget): {
    tab: ReaderTab
    range: { line: number | null; endLine: number | null }
  } {
    const sessionId = target.sessionId ?? null
    const projectId = target.projectId ?? null
    const scopeKey = scopeKeyFor({ sessionId, projectId })
    const agentId = target.agentId ?? ''
    const request = normalizePath(target.absolute || target.path)
    const range = { line: target.line ?? null, endLine: target.endLine ?? null }

    const existing = this.tabsOfScope(scopeKey).find(
      (tab) => tab.agentId === agentId && tab.hasKey(request),
    )
    if (existing) {
      this.show(existing)
      existing.applyTargetRange(range.line, range.endLine)
      return { tab: existing, range }
    }

    const path = normalizePath(target.path || request)
    const tab = new ReaderTab(
      { scopeKey, sessionId, projectId, agentId, path, request },
      (owner) => this.operationsOf(owner),
      (sid) => this.itemsOf(sid),
    )
    tab.applyTargetRange(range.line, range.endLine)
    this.tabsByScope.set(scopeKey, [...this.tabsOfScope(scopeKey), tab])
    this.show(tab)
    return { tab, range }
  }

  /** Migrates open project-scoped tabs into `sessionId` once a session starts or opens. */
  adoptProjectTabs(projectId: string, sessionId: string): void {
    if (!projectId || !sessionId) return
    const fromKey = scopeKeyFor({ projectId })
    const toKey = scopeKeyFor({ sessionId })
    const fromTabs = this.tabsByScope.get(fromKey)
    if (!fromTabs || fromTabs.length === 0) return

    const fromActiveId = this.activeByScope.get(fromKey)
    const merged = [...this.tabsOfScope(toKey)]
    let nextActiveId = this.activeByScope.get(toKey) ?? null

    for (const tab of fromTabs) {
      const twin = merged.find(
        (other) => other.agentId === tab.agentId && (other.hasKey(tab.request) || other.hasKey(tab.fullPath)),
      )
      if (twin) {
        if (fromActiveId === tab.id && !nextActiveId) nextActiveId = twin.id
        tab.close()
      } else {
        tab.assignSession(toKey, sessionId)
        merged.push(tab)
        if (fromActiveId === tab.id && !nextActiveId) nextActiveId = tab.id
      }
    }

    this.tabsByScope.delete(fromKey)
    this.activeByScope.delete(fromKey)
    this.tabsByScope.set(toKey, merged)
    if (nextActiveId) this.activeByScope.set(toKey, nextActiveId)
    this.emit()
  }

  /** Shows the tab `tabId` of its scope. */
  activate(tabId: string): void {
    const tab = this.find(tabId)
    if (tab) {
      this.show(tab)
      this.emit()
    }
  }

  /** Closes the tab `tabId`. Closing the shown tab shows the next one, else the previous one. */
  close(tabId: string): void {
    const tab = this.find(tabId)
    if (tab) {
      this.remove(tab)
      this.emit()
    }
  }

  /** Re-reads the file of `tabId` from disk while keeping its mode, content, and scroll position. */
  reload(tabId: string): void {
    const tab = this.find(tabId)
    if (!tab) return
    this.fetch(tab, { line: null, endLine: null }, true)
    this.emit()
  }

  /** Shows `mode` for the tab `tabId`; `false` when that tab does not offer it. */
  setMode(tabId: string, mode: ReaderMode): boolean {
    const tab = this.find(tabId)
    if (!tab || !tab.modes.includes(mode)) return false
    tab.requested = mode
    this.emit()
    return true
  }

  /** Keeps the scroll position of a tab, to restore it when the tab is shown again. */
  rememberScroll(tabId: string, px: number): void {
    const tab = this.find(tabId)
    if (tab) tab.scrollTop = Math.max(0, px)
  }

  /** Marks a `focusSeq` jump as already scrolled into view so tab switches keep user scroll. */
  markFocused(tabId: string, seq: number): void {
    this.find(tabId)?.markFocused(seq)
  }

  /** Drops every tab of a session (its conversation is gone). */
  forget(sessionId: string): void {
    if (!sessionId) return
    const key = scopeKeyFor({ sessionId })
    for (const tab of this.tabsOfScope(key)) tab.close()
    this.tabsByScope.delete(key)
    this.activeByScope.delete(key)
    this.emit()
  }

  private tabsOfScope(scopeKey: string): readonly ReaderTab[] {
    return this.tabsByScope.get(scopeKey) ?? EMPTY_TABS
  }

  private find(tabId: string): ReaderTab | null {
    for (const tabs of this.tabsByScope.values()) {
      const tab = tabs.find((t) => t.id === tabId)
      if (tab) return tab
    }
    return null
  }

  private show(tab: ReaderTab): void {
    this.activeByScope.set(tab.scopeKey, tab.id)
  }

  private remove(tab: ReaderTab): void {
    const list = this.tabsOfScope(tab.scopeKey)
    const index = list.indexOf(tab)
    if (index < 0) return
    tab.close()
    const rest = list.filter((other) => other !== tab)
    this.tabsByScope.set(tab.scopeKey, rest)
    if (this.activeByScope.get(tab.scopeKey) === tab.id) {
      const next = rest[index] ?? rest[index - 1]
      if (next) this.activeByScope.set(tab.scopeKey, next.id)
      else this.activeByScope.delete(tab.scopeKey)
    }
  }

  private fetch(
    tab: ReaderTab,
    range: { line: number | null; endLine: number | null },
    keepContent = false,
  ): void {
    const token = ++this.seq
    tab.beginLoad(token, keepContent)
    this.read({
      projectId: tab.projectId,
      sessionId: tab.sessionId,
      agentId: tab.agentId === '' ? null : tab.agentId,
      path: tab.request,
      line: range.line,
      endLine: range.endLine,
    })
      .then((read) => {
        if (!tab.accepts(token)) return
        tab.receive(read)
        this.adopt(tab)
        this.emit()
      })
      .catch((e: unknown) => {
        if (tab.accepts(token)) {
          tab.fail(messageOf(e))
          this.emit()
        }
      })
  }

  /**
   * Once the canonical path of `tab` is known, a tab of the same file opened
   * under another spelling (relative, or another absolute path) is the same
   * tab: this one goes away and the other one takes the view.
   */
  private adopt(tab: ReaderTab): ReaderTab {
    const canonical = tab.fullPath
    const twin = this.tabsOfScope(tab.scopeKey).find(
      (other) => other !== tab && other.agentId === tab.agentId && other.hasKey(canonical),
    )
    if (!twin) return tab
    if (tab.highlightRange) {
      twin.highlightRange = tab.highlightRange
      twin.focusSeq += 1
      twin.requested = 'source'
    } else {
      twin.highlightRange = null
    }
    if (this.activeByScope.get(tab.scopeKey) === tab.id) this.show(twin)
    this.remove(tab)
    return twin
  }

  private operationsOf(tab: ReaderTab): PatchOperation[] {
    if (!tab.sessionId) return []
    const found: PatchOperation[] = []
    for (const item of this.itemsOf(tab.sessionId)) {
      if (item.kind !== 'edit') continue
      const files = item.files as readonly EditedFile[]
      files.forEach((file, index) => {
        if (!isTabFile(tab, item.agentId ?? null, file)) return
        found.push({
          key: `${item.id}#${index}`,
          agentId: item.agentId ?? null,
          toolCallId: item.toolCallId,
          kind: file.kind,
          added: file.added,
          removed: file.removed,
          patch: recordedPatch(file),
          truncated: file.patchTruncated === true,
        })
      })
    }
    return found
  }
}

export const reader = new ReaderStore()

export function useReader(): ReaderStore
export function useReader<T>(selector: (store: ReaderStore) => T, isEqual?: (a: T, b: T) => boolean): T
export function useReader<T>(
  selector?: (store: ReaderStore) => T,
  isEqual?: (a: T, b: T) => boolean,
): ReaderStore | T {
  if (selector) {
    return useStoreSelector(reader, selector, isEqual)
  }
  useStoreVersion(reader)
  return reader
}

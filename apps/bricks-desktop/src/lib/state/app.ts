// Application state: configuration, projects, conversations, the open
// sessions and the single event subscription that feeds them.
// Owner: orchestrator. Components read `app` and call its methods; they
// never call the provider or recompute engine state themselves.

import { currentLanguage, setLanguage, t } from '$lib/i18n/i18n'
import { open as openDialog } from '@tauri-apps/api/dialog'
import * as ipc from '$lib/ipc/client'
import type {
  AppInfo,
  DesktopEvent,
  Preferences,
  Project,
  SessionItem,
  SessionSearchHit,
  UpdateStatus,
} from '$lib/ipc/client'
import type {
  AskTimer,
  Command,
  Envelope,
  ModelChoice,
  PromptBlock,
  QuestionAnswer,
  SessionPolicy,
} from '$lib/ipc/engine'
import { Conversation, type Draft, type TimelineItem, type UserItem } from './conversation'
import { defaultDiagramSettings } from '$lib/features/diagrams/settings'
import { ObservableStore, useStoreSelector, useStoreVersion } from './observable'
import { browser } from './browser'
import { reader } from './reader'
import { RecentModels } from './recent-models'

/** How many conversations can be pinned (the same cap as the preferences file). */
const PINNED_MAX = 50
const EMPTY_SESSIONS: SessionItem[] = []
const EMPTY_ITEMS: readonly TimelineItem[] = []

export const DEFAULT_PREFERENCES: Preferences = {
  theme: 'dark',
  left_open: false,
  right_open: false,
  left_width: 250,
  right_width: 560,
  terminal_open: false,
  terminal_height: 240,
  last_project_id: null,
  last_session_id: null,
  terminal_ratio: null,
  diagrams: defaultDiagramSettings(),
  app_icon: 'aligned',
  graph_main_icon: 'brain',
  graph_agent_icon: 'state',
  ask_timer: { enabled: false, mode: 'smart', seconds: 300 },
  memory_enabled: false,
  computer_use_enabled: false,
  computer_use_cursor_overlay: true,
  keep_awake: false,
  language: 'en',
  pinned_sessions: [],
  skipped_update_version: null,
  browser: {
    open_links_in: 'bricks_browser',
    download_location: '',
    keep_history: true,
  },
  compression_level: null,
}

/** An IPC refusal because a project's folder is missing. */
function isFolderMissing(e: unknown): boolean {
  return typeof e === 'object' && e !== null && 'code' in e && e.code === 'folder_missing'
}

export type RightView =
  | 'home'
  | 'context'
  | 'changes'
  | 'reader'
  | 'terminal'
  | 'browser'
  | 'side-question'
  | 'subagent'

/**
 * How a conversation that has just opened takes the view: `always` (the user
 * asked for it), `draft` (a new conversation: only while the user is still on
 * the draft of its project), `never` (kept in the background).
 */
type Reveal = 'always' | 'draft' | 'never'

/** A project whose folder is missing, and what waits for it to be found again. */
export interface FolderRequest {
  projectId: string
  /** The action asked for, run again once the folder is chosen. */
  retry: (() => Promise<unknown>) | null
}

/** Active work blocking an immediate quit, shown by the root quit confirmation dialog. */
export interface QuitPrompt {
  runs: string[]
  activeTerminals: number
  updating: boolean
}

interface OpenOptions {
  /** The project draft a new conversation takes over (copied before it is shown). */
  draftFrom?: Draft
  reveal?: Reveal
}

class AppStore extends ObservableStore {
  ready = false
  /** Fatal start-up error (the bridge itself failed). */
  startError: string | null = null

  info: AppInfo | null = null
  models: ModelChoice[] = []
  prefs: Preferences = { ...DEFAULT_PREFERENCES }

  /** The registered projects, then the built-in one of the conversations without a project (`chats`). */
  projects: Project[] = []
  sessionsByProject = new Map<string, SessionItem[]>()
  /** Projects whose conversations are folded away in the left panel. */
  collapsedProjects = new Set<string>()
  conversations = new Map<string, Conversation>()

  currentProjectId: string | null = null
  currentSessionId: string | null = null
  /** Active side panel view requested from the top bar or side panel home. */
  rightView: RightView = 'home'
  /** Last active view inside the side panel (excluding the standalone context view). */
  lastSidePanelView: Exclude<RightView, 'context'> = 'home'
  /** Open non-browser side panel tabs displayed in the global top tab bar. */
  openSideViews: Exclude<RightView, 'home' | 'context' | 'browser'>[] = []
  /** Active side-question session displayed in the side panel. */
  activeSideQuestionId: string | null = null
  /** Active sub-agent identifier displayed in the side panel. */
  activeSubagentId: string | null = null
  /** Optional turn/file focus when opening Review from a turn summary card. */
  changesFocus: { runIds: string[] | null; filePath: string | null; seq: number } | null = null
  private changesFocusSeq = 0
  /** Images queued from external UI actions (e.g. browser screenshot capture) for the active composer. */
  pendingComposerImages: { id: string; name: string; dataBase64: string }[] = []

  /** Set while the folder of a project must be found again before an action goes on. */
  folderRequest: FolderRequest | null = null
  /** State of the create-project dialog mounted at the root. */
  createProjectDialog: { open: boolean; initialFolders: string[] } = { open: false, initialFolders: [] }
  /** Pending quit confirmation when runs or open terminals are active. */
  quitPrompt: QuitPrompt | null = null

  /** Last user-facing error of an action (shown as a toast by the UI). */
  lastError: { message: string; at: number } | null = null
  /** Current state of the GitHub Releases auto-updater. */
  updateStatus: UpdateStatus = { phase: 'idle' }

  /** Bumped by `newConversation()`: the composer focuses its editor when it changes. */
  composerFocus = 0
  /** Local composer drafts per project, kept until a conversation takes one over. */
  private drafts = new Map<string, Draft>()
  /** Model and effort chosen for the next conversation of each project. */
  private draftChoices = new Map<string, { model: string; reasoning: string | null }>()
  /** Conversations being created, per project: concurrent callers share the promise. */
  private starting = new Map<string, Promise<Conversation | null>>()

  private unsubscribe: (() => Promise<void>) | null = null
  /** Counts `init` and `dispose`: an `init` overtaken by either keeps nothing. */
  private lifecycle = 0
  private prefsTimer: ReturnType<typeof setTimeout> | null = null
  private foldersCache: { version: number; list: Project[] } | null = null
  private pinnedCache: { version: number; list: SessionItem[] } | null = null
  private readonly modelHistory = new RecentModels()

  get currentProject(): Project | null {
    return this.projects.find((p) => p.id === this.currentProjectId) ?? null
  }

  /** The registered project folders (the built-in one left out). */
  get folders(): Project[] {
    const version = this.getSnapshot()
    if (this.foldersCache && this.foldersCache.version === version) {
      return this.foldersCache.list
    }
    const list = this.projects.filter((p) => !p.chats)
    this.foldersCache = { version, list }
    return list
  }

  /** The built-in project of the conversations without a project. */
  get chatsProject(): Project | null {
    return this.projects.find((p) => p.chats) ?? null
  }

  /** The conversations of a project, most recent first (as loaded). */
  sessionsOf(projectId: string): SessionItem[] {
    return this.sessionsByProject.get(projectId) ?? EMPTY_SESSIONS
  }

  /** All non-side-question sessions across every project, most recently updated first. */
  get allSessions(): SessionItem[] {
    const out: SessionItem[] = []
    for (const list of this.sessionsByProject.values()) {
      for (const s of list) {
        if (!s.side_question) out.push(s)
      }
    }
    return out.sort((a, b) => (b.updated_at || b.created_at) - (a.updated_at || a.created_at))
  }

  /** The session referenced by `prefs.last_session_id` if it still exists in loaded projects. */
  get resumableSession(): SessionItem | null {
    const sid = this.prefs.last_session_id
    if (!sid) return null
    for (const list of this.sessionsByProject.values()) {
      const hit = list.find((s) => s.id === sid && !s.side_question)
      if (hit) return hit
    }
    return null
  }

  /** Reopens `prefs.last_session_id` in its project if still valid. */
  async resumeLastSession(): Promise<boolean> {
    const target = this.resumableSession
    if (!target) return false
    const pid = target.project_id ?? this.projectOf(target.id)
    if (pid && pid !== this.currentProjectId) {
      await this.selectProject(pid)
    }
    if (pid && this.requireFolder(pid, () => this.resumeLastSession())) return false
    const conv = await this.openSession(target.id)
    return conv !== null
  }

  /** The pinned conversations that still exist, most recently pinned first. */
  get pinnedSessions(): SessionItem[] {
    const version = this.getSnapshot()
    if (this.pinnedCache && this.pinnedCache.version === version) {
      return this.pinnedCache.list
    }
    const byId = new Map<string, SessionItem>()
    for (const list of this.sessionsByProject.values()) {
      for (const s of list) {
        if (!s.side_question) byId.set(s.id, s)
      }
    }
    const list = (this.prefs.pinned_sessions ?? []).flatMap((id) => byId.get(id) ?? [])
    this.pinnedCache = { version, list }
    return list
  }

  isPinned(sessionId: string): boolean {
    return (this.prefs.pinned_sessions ?? []).includes(sessionId)
  }

  /** Pins a conversation above the projects, or unpins it. Saved with the preferences. */
  togglePin(sessionId: string) {
    const pinned = this.prefs.pinned_sessions ?? []
    this.setPrefs({
      pinned_sessions: pinned.includes(sessionId)
        ? pinned.filter((id) => id !== sessionId)
        : [sessionId, ...pinned].slice(0, PINNED_MAX),
    })
  }

  toggleProjectCollapsed(projectId: string) {
    const next = new Set(this.collapsedProjects)
    if (next.has(projectId)) next.delete(projectId)
    else next.add(projectId)
    this.collapsedProjects = next
    this.emit()
  }

  private trackSideView(view: RightView) {
    if (view === 'home' || view === 'context' || view === 'browser') return
    if (!this.openSideViews.includes(view)) {
      this.openSideViews = [...this.openSideViews, view]
    }
  }

  setRightView(view: RightView) {
    if (view !== 'context') {
      this.lastSidePanelView = view
    }
    this.trackSideView(view)
    if (this.rightView === view) return
    this.rightView = view
    this.emit()
  }

  /** Opens the Review panel, optionally focused on the runs of one response and one file. */
  openChangesReview(target?: { runIds?: string[] | null; filePath?: string | null }) {
    this.changesFocusSeq += 1
    this.changesFocus = {
      runIds: target?.runIds ?? null,
      filePath: target?.filePath ?? null,
      seq: this.changesFocusSeq,
    }
    this.lastSidePanelView = 'changes'
    this.trackSideView('changes')
    this.rightView = 'changes'
    this.emit()
  }

  clearChangesFocus() {
    if (!this.changesFocus) return
    this.changesFocus = null
    this.emit()
  }

  closeSideView(view: Exclude<RightView, 'home' | 'context' | 'browser'>) {
    const next = this.openSideViews.filter((v) => v !== view)
    this.openSideViews = next
    if (view === 'side-question') this.activeSideQuestionId = null
    if (view === 'subagent') this.activeSubagentId = null
    if (this.rightView === view) {
      if (next.length > 0) {
        const fallback = next[next.length - 1]
        this.rightView = fallback
        this.lastSidePanelView = fallback
      } else if (browser.state.tabs.length > 0) {
        this.rightView = 'browser'
        this.lastSidePanelView = 'browser'
      } else {
        this.rightView = 'home'
        this.lastSidePanelView = 'home'
      }
    }
    this.emit()
  }

  attachImageToComposer(name: string, dataBase64: string) {
    this.pendingComposerImages = [
      ...this.pendingComposerImages,
      { id: crypto.randomUUID(), name, dataBase64 },
    ]
    this.emit()
  }

  takePendingComposerImages(): { id: string; name: string; dataBase64: string }[] {
    if (this.pendingComposerImages.length === 0) return []
    const items = this.pendingComposerImages
    this.pendingComposerImages = []
    this.emit()
    return items
  }

  /** Side-question forks belonging to the active conversation, newest first. */
  sideQuestionsForCurrent(): SessionItem[] {
    if (!this.currentProjectId || !this.currentSessionId) return EMPTY_SESSIONS
    const list = this.sessionsByProject.get(this.currentProjectId) ?? EMPTY_SESSIONS
    return list
      .filter((s) => s.side_question && s.parent_id === this.currentSessionId)
      .sort((a, b) => (b.updated_at || b.created_at) - (a.updated_at || a.created_at))
  }

  /** Opens a side-question session in the side panel without changing the main conversation. */
  async openSideQuestion(sessionId: string): Promise<void> {
    await this.openSession(sessionId, { reveal: 'never' })
    this.activeSideQuestionId = sessionId
    this.trackSideView('side-question')
    this.rightView = 'side-question'
    this.lastSidePanelView = 'side-question'
    this.emit()
  }

  /** Forks the current conversation into a side question, opens it, and optionally submits a prompt. */
  async createSideQuestion(initialPrompt?: string): Promise<string | null> {
    if (!this.currentSessionId) return null
    const trimmed = initialPrompt?.trim() ?? ''
    const title = trimmed ? trimmed.replace(/\s+/g, ' ').slice(0, 80) : null
    try {
      const item = await ipc.sessionForkSideQuestion(this.currentSessionId, title)
      const pid = item.project_id ?? this.currentProjectId
      if (pid) this.upsertSession(pid, item)
      await this.openSideQuestion(item.id)
      if (trimmed) {
        await this.command(item.id, {
          type: 'submit',
          prompt: { blocks: [{ kind: 'text', text: trimmed }] },
        })
      }
      return item.id
    } catch (e) {
      this.fail(e)
      return null
    }
  }

  /** Deletes a side-question session and returns to side panel home if it was active. */
  async deleteSideQuestion(sessionId: string): Promise<void> {
    await this.deleteSession(sessionId)
    if (this.activeSideQuestionId === sessionId) {
      this.activeSideQuestionId = null
      this.openSideViews = this.openSideViews.filter((v) => v !== 'side-question')
      this.rightView = 'home'
      this.lastSidePanelView = 'home'
      this.emit()
    }
  }

  /** Opens the sub-agents relay graph inside the side panel. */
  openSubagentGraph(): void {
    this.activeSubagentId = null
    this.trackSideView('subagent')
    this.rightView = 'subagent'
    this.lastSidePanelView = 'subagent'
    this.emit()
  }

  /** Opens a sub-agent inside the side panel. */
  openSubagentPanel(agentId: string): void {
    this.activeSubagentId = agentId
    this.trackSideView('subagent')
    this.rightView = 'subagent'
    this.lastSidePanelView = 'subagent'
    this.emit()
  }

  /** Opens the integrated browser inside the side panel, creating a tab if requested or needed. */
  async openSidePanelBrowser(url?: string, options?: { newTab?: boolean }): Promise<void> {
    this.rightView = 'browser'
    this.lastSidePanelView = 'browser'
    this.emit()
    const target = url?.trim()
    if (target) {
      await browser.createTab(target)
    } else if (options?.newTab || browser.state.tabs.length === 0) {
      await browser.createTab('https://www.google.com')
    }
    this.emit()
  }

  private setCurrentSessionId(next: string | null) {
    if (this.currentSessionId === next) return
    this.currentSessionId = next
    if (next && this.currentProjectId) {
      reader.adoptProjectTabs(this.currentProjectId, next)
    }
    this.activeSideQuestionId = null
    this.activeSubagentId = null
    this.openSideViews = this.openSideViews.filter((v) => v !== 'side-question' && v !== 'subagent')
    if (this.rightView === 'side-question' || this.rightView === 'subagent') {
      this.rightView = 'home'
      this.lastSidePanelView = 'home'
    }
  }

  bumpComposerFocus() {
    this.composerFocus += 1
    this.emit()
  }

  get current(): Conversation | null {
    return this.currentSessionId ? (this.conversations.get(this.currentSessionId) ?? null) : null
  }

  get sessions(): SessionItem[] {
    return this.currentProjectId ? (this.sessionsByProject.get(this.currentProjectId) ?? EMPTY_SESSIONS) : EMPTY_SESSIONS
  }

  /** Reloads the model catalog (after a provider/model edit). */
  async reloadModels() {
    try {
      this.models = await ipc.modelsList()
      this.info = await ipc.appInfo()
      this.emit()
    } catch (e) {
      this.fail(e)
    }
  }

  get hasProviders(): boolean {
    return this.models.length > 0
  }

  get hasActiveRuns(): boolean {
    for (const conv of this.conversations.values()) {
      if (conv.running) return true
    }
    for (const list of this.sessionsByProject.values()) {
      if (list.some((s) => s.running)) return true
    }
    return false
  }

  /** Model choice of a `provider/model` selection. */
  model(selection: string | null | undefined): ModelChoice | undefined {
    return this.models.find((m) => m.selection === selection)
  }

  /** The three most recently used models that are still configured and enabled. */
  get recentModels(): ModelChoice[] {
    return this.modelHistory.choices(this.models)
  }

  private async restoreModelHistory() {
    try {
      this.modelHistory.restoreUsage((await ipc.usageStats()).rows)
      this.emit()
    } catch {
      // The quick picker can still use the recorded runs or the current model.
    }
  }

  async init() {
    const turn = ++this.lifecycle
    try {
      const unsubscribe = await ipc.subscribeEvents((e) => this.onEvent(e))
      // Disposed meanwhile: a second subscription would deliver every event twice.
      if (turn !== this.lifecycle) {
        await unsubscribe()
        return
      }
      this.unsubscribe = unsubscribe
      void this.restoreModelHistory()
      const [info, prefs, projects, updateStatus] = await Promise.all([
        ipc.appInfo(),
        ipc.prefsGet().catch(() => ({ ...DEFAULT_PREFERENCES, language: currentLanguage() })),
        ipc.projectsList(),
        ipc.updateState().catch((): UpdateStatus => ({ phase: 'idle' })),
      ])
      this.info = info
      this.prefs = {
        ...DEFAULT_PREFERENCES,
        ...prefs,
        browser: {
          ...DEFAULT_PREFERENCES.browser,
          ...(prefs.browser ?? {}),
        },
      }
      this.updateStatus = updateStatus
      setLanguage(prefs.language)
      this.projects = projects
      // Drafts are created here, not while rendering (a state write in a derived is refused).
      for (const p of projects) this.ensureDraft(p.id)
      this.models = await ipc.modelsList().catch((e) => {
        this.fail(e)
        return []
      })
      this.emit()
      // Every project shows its conversations, a project whose folder is missing too.
      await Promise.all(projects.map((p) => this.refreshSessions(p.id)))
      const last =
        projects.find((p) => p.id === prefs.last_project_id && !p.missing) ?? projects.find((p) => p.chats)
      if (last) {
        await this.selectProject(last.id)
      }
    } catch (e) {
      this.startError = ipc.errorMessage(e)
    } finally {
      if (turn === this.lifecycle) {
        this.ready = true
        this.emit()
      }
    }
  }

  async dispose() {
    this.lifecycle += 1
    await this.unsubscribe?.()
    this.unsubscribe = null
  }

  fail(e: unknown) {
    this.lastError = { message: ipc.errorMessage(e), at: Date.now() }
    this.emit()
  }

  // ─── Preferences ──────────────────────────────────────────────────────────

  /** Updates preferences and saves them (debounced). */
  setPrefs(patch: Partial<Preferences>) {
    this.prefs = { ...this.prefs, ...patch }
    this.emit()
    if (this.prefsTimer) clearTimeout(this.prefsTimer)
    const snapshot = { ...this.prefs }
    this.prefsTimer = setTimeout(() => {
      ipc.prefsSet(snapshot).catch((e) => this.fail(e))
    }, 300)
  }

  /**
   * Turns the memory on or off, saved at once (not debounced): it applies from the
   * next run. `null` when saved, else the error.
   */
  async setMemoryEnabled(on: boolean): Promise<string | null> {
    if (this.prefsTimer) clearTimeout(this.prefsTimer)
    const next = { ...this.prefs, memory_enabled: on }
    try {
      await ipc.prefsSet({ ...next })
      this.prefs = next
      this.emit()
      return null
    } catch (e) {
      return ipc.errorMessage(e)
    }
  }

  // ─── Updates ──────────────────────────────────────────────────────────────

  async checkForUpdates(): Promise<UpdateStatus> {
    try {
      const next = await ipc.updateCheck()
      this.updateStatus = next
      this.emit()
      return next
    } catch (e) {
      const info =
        this.updateStatus.phase === 'available' ||
        this.updateStatus.phase === 'downloading' ||
        this.updateStatus.phase === 'ready' ||
        this.updateStatus.phase === 'error'
          ? (this.updateStatus.info ?? null)
          : null
      const errStatus: UpdateStatus = {
        phase: 'error',
        message: ipc.errorMessage(e),
        info,
      }
      this.updateStatus = errStatus
      this.emit()
      return errStatus
    }
  }

  async downloadUpdate(): Promise<UpdateStatus> {
    const next = await ipc.updateDownload()
    this.updateStatus = next
    this.emit()
    return next
  }

  async cancelUpdateDownload(): Promise<UpdateStatus> {
    const next = await ipc.updateCancel()
    this.updateStatus = next
    this.emit()
    return next
  }

  async ignoreUpdate(version: string): Promise<UpdateStatus> {
    const next = await ipc.updateIgnore(version)
    this.prefs = { ...this.prefs, skipped_update_version: version }
    this.updateStatus = next
    this.emit()
    return next
  }

  async installUpdate(): Promise<void> {
    await ipc.updateInstall()
  }

  /** The Computer Use choice, as the backend saved it (its own command saves it). */
  noteComputerUse(enabled: boolean) {
    this.prefs = { ...this.prefs, computer_use_enabled: enabled }
    this.emit()
  }

  /** The Computer Use cursor overlay choice, as the backend saved it. */
  noteComputerUseCursorOverlay(enabled: boolean) {
    this.prefs = { ...this.prefs, computer_use_cursor_overlay: enabled }
    this.emit()
  }

  // ─── Projects ─────────────────────────────────────────────────────────────

  /** Opens the Create Project dialog, optionally pre-filled with folders picked on disk. */
  openCreateProject(initialFolders: string[] = []) {
    const unique: string[] = []
    for (const folder of initialFolders) {
      const trimmed = folder.trim()
      if (trimmed && !unique.includes(trimmed)) unique.push(trimmed)
    }
    this.createProjectDialog = { open: true, initialFolders: unique }
    this.emit()
  }

  closeCreateProject() {
    if (!this.createProjectDialog.open && this.createProjectDialog.initialFolders.length === 0) return
    this.createProjectDialog = { open: false, initialFolders: [] }
    this.emit()
  }

  /** Creates a project with one or more folders and registers it locally. */
  async createProject(name: string | null, folders: string[]): Promise<Project | null> {
    try {
      const project = await ipc.projectCreate(name, folders)
      this.projects = [project, ...this.projects.filter((p) => p.id !== project.id)]
      this.ensureDraft(project.id)
      const nextCollapsed = new Set(this.collapsedProjects)
      nextCollapsed.delete(project.id)
      this.collapsedProjects = nextCollapsed
      this.createProjectDialog = { open: false, initialFolders: [] }
      this.emit()
      return project
    } catch (e) {
      this.fail(e)
      return null
    }
  }

  async removeProject(projectId: string): Promise<boolean> {
    try {
      await ipc.projectRemove(projectId)
      const removedSessionIds = new Set<string>()
      for (const s of this.sessionsByProject.get(projectId) ?? []) {
        removedSessionIds.add(s.id)
      }
      const nextConversations = new Map(this.conversations)
      for (const [sid, conv] of nextConversations) {
        if (conv.projectId === projectId || removedSessionIds.has(sid)) {
          removedSessionIds.add(sid)
          nextConversations.delete(sid)
        }
      }
      this.conversations = nextConversations
      if (removedSessionIds.size > 0) {
        const pinned = this.prefs.pinned_sessions ?? []
        const nextPinned = pinned.filter((id) => !removedSessionIds.has(id))
        if (nextPinned.length !== pinned.length) {
          this.setPrefs({ pinned_sessions: nextPinned })
        }
      }
      this.projects = this.projects.filter((p) => p.id !== projectId)
      const nextSessions = new Map(this.sessionsByProject)
      nextSessions.delete(projectId)
      this.sessionsByProject = nextSessions
      const nextCollapsed = new Set(this.collapsedProjects)
      nextCollapsed.delete(projectId)
      this.collapsedProjects = nextCollapsed
      this.drafts.delete(projectId)
      this.draftChoices.delete(projectId)
      if (this.currentProjectId === projectId) {
        this.currentProjectId = this.chatsProject?.id ?? null
        this.setCurrentSessionId(null)
      } else if (this.currentSessionId && removedSessionIds.has(this.currentSessionId)) {
        this.setCurrentSessionId(null)
      }
      if (this.prefs.last_session_id && removedSessionIds.has(this.prefs.last_session_id)) {
        this.setPrefs({ last_session_id: null })
      }
      this.emit()
      return true
    } catch (e) {
      this.fail(e)
      return false
    }
  }

  async renameProject(projectId: string, name: string): Promise<boolean> {
    try {
      const p = await ipc.projectRename(projectId, name)
      this.projects = this.projects.map((x) => (x.id === p.id ? p : x))
      this.emit()
      return true
    } catch (e) {
      this.fail(e)
      return false
    }
  }

  /**
   * Whether the project's folder is missing. When it is, the folder is asked for
   * (« Dossier de travail introuvable ») and `retry` runs once it is chosen.
   */
  requireFolder(projectId: string, retry: (() => Promise<unknown>) | null): boolean {
    const project = this.projects.find((p) => p.id === projectId)
    if (!project?.missing || project.chats) return false
    this.folderRequest = { projectId, retry }
    this.emit()
    return true
  }

  /**
   * « Choisir un dossier… »: the native picker, then the project moves there with
   * its conversations, and the waiting action runs. Cancelling the picker keeps
   * the request open; nothing else changes.
   */
  async chooseFolder(): Promise<boolean> {
    const request = this.folderRequest
    if (!request) return false
    const picked = await openDialog({ directory: true, multiple: false, title: t('app.chooseTheProjectFolder') })
    if (!picked || Array.isArray(picked)) return false
    try {
      const project = await ipc.projectRelocate(request.projectId, picked)
      this.projects = this.projects.map((p) => (p.id === project.id ? project : p))
      this.emit()
      await this.refreshSessions(project.id)
    } catch (e) {
      this.fail(e)
      return false
    }
    if (this.folderRequest === request) {
      this.folderRequest = null
      this.emit()
    }
    await request.retry?.()
    return true
  }

  /** Closes the folder request: the selection and the drafts stay as they are. */
  cancelFolderRequest() {
    if (this.folderRequest === null) return
    this.folderRequest = null
    this.emit()
  }

  /** Dismisses the quit confirmation prompt without quitting. */
  clearQuitPrompt() {
    if (this.quitPrompt === null) return
    this.quitPrompt = null
    this.emit()
  }

  /** Reloads the projects after a folder went missing; true when `projectId`'s folder is gone. */
  private async folderVanished(projectId: string): Promise<boolean> {
    try {
      const projects = await ipc.projectsList()
      this.projects = projects
      this.emit()
      return projects.some((p) => p.id === projectId && p.missing)
    } catch {
      return false
    }
  }

  async selectProject(projectId: string) {
    this.currentProjectId = projectId
    this.ensureDraft(projectId)
    if (this.current && this.current.projectId !== projectId) this.setCurrentSessionId(null)
    this.setPrefs({ last_project_id: projectId })
    await this.refreshSessions(projectId)
  }

  async refreshSessions(projectId = this.currentProjectId) {
    if (!projectId) return
    try {
      const sessions = await ipc.sessionsList(projectId)
      const next = new Map(this.sessionsByProject)
      next.set(projectId, sessions)
      this.sessionsByProject = next
      this.emit()
    } catch (e) {
      this.fail(e)
    }
  }

  // ─── Conversations ────────────────────────────────────────────────────────

  /**
   * « Nouvelle conversation »: shows the composer of a project (the current
   * one by default) with its draft. No session is opened here: the first
   * valid send does it through `startConversation`. Repeated calls keep the
   * same draft.
   */
  async newConversation(projectId = this.currentProjectId): Promise<void> {
    if (!projectId) return
    if (this.requireFolder(projectId, () => this.newConversation(projectId))) return
    if (projectId !== this.currentProjectId) {
      this.currentProjectId = projectId
      this.setPrefs({ last_project_id: projectId })
      void this.refreshSessions(projectId)
    }
    const leaving = this.current
    // The next conversation's model defaults to the one being left (if configured).
    if (leaving && leaving.projectId === projectId) {
      this.draftChoices.set(projectId, { model: leaving.model, reasoning: leaving.reasoning })
    }
    this.ensureDraft(projectId)
    this.setCurrentSessionId(null)
    this.composerFocus += 1
    this.emit()
  }

  private ensureDraft(projectId: string): Draft {
    const existing = this.drafts.get(projectId)
    if (existing) return existing
    const fresh: Draft = { text: '', attachments: [], skills: [] }
    this.drafts.set(projectId, fresh)
    return fresh
  }

  /** The local composer draft of a project (created on first use, then kept). */
  draftFor(projectId: string): Draft {
    return this.ensureDraft(projectId)
  }

  /** Updates a project's composer draft and notifies subscribers. */
  setProjectDraft(projectId: string, patch: Partial<Draft>) {
    const current = this.ensureDraft(projectId)
    this.drafts.set(projectId, { ...current, ...patch })
    this.emit()
  }

  /** Empties the draft of a project: called by the composer once its first submit succeeded. */
  clearProjectDraft(projectId: string) {
    this.drafts.set(projectId, { text: '', attachments: [], skills: [] })
    this.emit()
  }

  /**
   * Model of the next conversation of a project: its own draft choice if still
   * configured, else the last used model across the app, else the first configured.
   */
  draftModel(projectId: string): string | null {
    const chosen = this.draftChoices.get(projectId)?.model
    if (chosen && this.model(chosen)) return chosen
    return this.modelHistory.latest(this.models)?.model.selection ?? this.models[0]?.selection ?? null
  }

  /**
   * Effort of the next conversation of a project: the draft choice's effort when
   * its model is active, else the last effort used with the fallback model.
   */
  draftReasoning(projectId: string): string | null {
    const resolved = this.draftModel(projectId)
    const choice = this.draftChoices.get(projectId)
    if (choice && choice.model === resolved) return choice.reasoning
    const latest = this.modelHistory.latest(this.models)
    return latest && latest.model.selection === resolved ? latest.reasoning : null
  }

  setDraftModel(projectId: string, model: string, reasoning: string | null = null) {
    this.draftChoices.set(projectId, { model, reasoning })
    this.emit()
  }

  /**
   * Opens the session of a new conversation in the current project, which
   * takes over the project draft. This is the only path that creates a session
   * from the composer. Concurrent callers for one project share the same
   * creation; a conversation already shown for the project is returned as is.
   * The project draft is kept until `clearProjectDraft`. On failure the draft
   * is kept and the error is reported in `lastError`.
   */
  startConversation(model?: string, reasoning?: string): Promise<Conversation | null> {
    const projectId = this.currentProjectId
    if (!projectId) {
      this.fail(t('app.chooseAProjectToStartA'))
      return Promise.resolve(null)
    }
    // The draft is kept; once the folder is found, the composer gets the focus back to send it.
    if (
      this.requireFolder(projectId, async () => {
        this.composerFocus += 1
        this.emit()
      })
    ) {
      return Promise.resolve(null)
    }
    const pending = this.starting.get(projectId)
    if (pending) return pending
    const shown = this.current
    if (shown && shown.projectId === projectId) return Promise.resolve(shown)
    const creation = this.createConversation(projectId, model, reasoning).finally(() => {
      this.starting.delete(projectId)
    })
    this.starting.set(projectId, creation)
    return creation
  }

  private createConversation(projectId: string, model?: string, reasoning?: string): Promise<Conversation | null> {
    const selection = model ?? this.draftModel(projectId) ?? undefined
    const effort = model === undefined ? (reasoning ?? this.draftReasoning(projectId) ?? undefined) : reasoning
    return this.open(projectId, null, selection, effort, { draftFrom: this.draftFor(projectId), reveal: 'draft' })
  }

  /**
   * Reopens a stored session by id in its own registered project (`/resume
   * <id>`), through the desktop registry. Returns the refusal message.
   */
  async resumeSession(sessionId: string): Promise<string | null> {
    try {
      const item = await ipc.sessionLocate(sessionId)
      if (!item.project_id)
        return t('app.sessionBelongsToAFolderThat', { sessionId, value: item.working_dir ?? t('common.unknownFolder') })
      if (this.currentProjectId !== item.project_id) await this.selectProject(item.project_id)
      if (this.requireFolder(item.project_id, () => this.open(item.project_id!, sessionId))) return null
      const conv = await this.open(item.project_id, sessionId)
      return conv ? null : (this.lastError?.message ?? t('app.couldNotResume'))
    } catch (e) {
      return ipc.errorMessage(e)
    }
  }

  /** Opens (or shows the already open) stored conversation. */
  async openSession(sessionId: string, options: { reveal?: Reveal } = {}): Promise<Conversation | null> {
    const reveal = options.reveal ?? 'always'
    const existing = this.conversations.get(sessionId)
    if (existing) {
      if (reveal === 'always') this.show(existing)
      return existing
    }
    const projectId = this.projectOf(sessionId) ?? this.currentProjectId
    if (!projectId) return null
    if (this.requireFolder(projectId, () => this.openSession(sessionId, options))) return null
    return this.open(projectId, sessionId, undefined, undefined, { reveal })
  }

  private async open(
    projectId: string,
    sessionId: string | null,
    model?: string,
    reasoning?: string,
    options: OpenOptions = {},
  ): Promise<Conversation | null> {
    try {
      const opened = await ipc.sessionOpen({
        project_id: projectId,
        session_id: sessionId,
        model: model ?? null,
        reasoning: reasoning ?? null,
      })
      let conv = this.conversations.get(opened.session.id)
      if (!conv) {
        conv = new Conversation(opened, projectId)
        const draftFrom = options.draftFrom
        if (draftFrom) {
          conv.draft = {
            ...conv.draft,
            text: draftFrom.text,
            attachments: draftFrom.attachments.map((a) => ({ ...a })),
            skills: [...draftFrom.skills],
          }
        }
        const nextConversations = new Map(this.conversations)
        nextConversations.set(conv.sessionId, conv)
        this.conversations = nextConversations
        const c = conv
        ipc.sessionAgents(c.sessionId)
          .then((records) => c.hydrateAgents(records))
          .catch(() => {})
      }
      this.upsertSession(projectId, opened.session)
      if (this.revealed(projectId, options.reveal ?? 'always')) this.show(conv)
      this.emit()
      return conv
    } catch (e) {
      // The folder went missing since the projects were loaded: ask for it, then open again.
      if (isFolderMissing(e) && (await this.folderVanished(projectId))) {
        this.requireFolder(projectId, () => this.open(projectId, sessionId, model, reasoning, options))
        return null
      }
      this.fail(e)
      return null
    }
  }

  /** Whether a conversation of `projectId` that has just opened takes the view now. */
  private revealed(projectId: string, reveal: Reveal): boolean {
    if (reveal === 'always') return true
    if (reveal === 'never') return false
    // Still on the draft of this project: the user did not navigate away meanwhile.
    return this.currentProjectId === projectId && this.currentSessionId === null
  }

  private show(conv: Conversation) {
    if (conv.projectId) {
      this.currentProjectId = conv.projectId
      if (this.collapsedProjects.has(conv.projectId)) {
        const nextCollapsed = new Set(this.collapsedProjects)
        nextCollapsed.delete(conv.projectId)
        this.collapsedProjects = nextCollapsed
      }
    }
    this.setCurrentSessionId(conv.sessionId)
    this.setPrefs({ last_project_id: conv.projectId, last_session_id: conv.sessionId })
  }

  async renameSession(sessionId: string, title: string) {
    try {
      const item = await ipc.sessionRename(sessionId, title)
      this.onSessionUpdated(item)
    } catch (e) {
      this.fail(e)
    }
  }

  /** Copies the conversation into a fork of it, then shows the fork. */
  async forkSession(sessionId: string) {
    try {
      const item = await ipc.sessionFork(sessionId)
      this.onSessionUpdated(item)
      await this.openSession(item.id)
    } catch (e) {
      this.fail(e)
    }
  }

  /** Deletes after the caller's confirmation; closes the session first. */
  async deleteSession(sessionId: string): Promise<boolean> {
    try {
      await ipc.sessionDelete(sessionId)
      this.forget(sessionId)
      return true
    } catch (e) {
      this.fail(e)
      return false
    }
  }

  async closeSession(sessionId: string, cancel = false) {
    try {
      await ipc.sessionClose(sessionId, cancel)
      const nextConversations = new Map(this.conversations)
      nextConversations.delete(sessionId)
      this.conversations = nextConversations
      if (this.currentSessionId === sessionId) this.setCurrentSessionId(null)
    if (this.prefs.last_session_id === sessionId) this.setPrefs({ last_session_id: null })
      this.emit()
    } catch (e) {
      this.fail(e)
    }
  }

  search(query: string, allProjects = false): Promise<SessionSearchHit[]> {
    return ipc.sessionsSearch(allProjects ? null : this.currentProjectId, query)
  }

  /** The question timer of the preferences, as the engine takes it. */
  askTimer(): AskTimer {
    const t = this.prefs.ask_timer
    if (!t.enabled) return { mode: 'off' }
    return t.mode === 'custom' ? { mode: 'custom', seconds: t.seconds } : { mode: 'smart' }
  }

  /** Answers a question of `Ask` (a choice, a free text, or a skip). Returns the refusal. */
  answerQuestion(conv: Conversation, questionId: string, answer: QuestionAnswer): Promise<string | null> {
    return this.command(conv.sessionId, { type: 'answer_question', question_id: questionId, answer })
  }

  /**
   * « Enregistrer et relancer »: replaces a sent message with `text` (its
   * attachments kept) and runs the conversation again from it. Returns the
   * refusal message, or null once the engine accepted it.
   */
  async reviseMessage(conv: Conversation, item: UserItem, text: string): Promise<string | null> {
    if (conv.running) return t('app.aRunIsInProgressWait')
    let index: number | null
    let blocks: PromptBlock[]
    try {
      index = await conv.userIndexOf(item)
      blocks = await conv.revisedBlocks(item, text)
    } catch (e) {
      return ipc.errorMessage(e)
    }
    if (index === null) return t('app.thisMessageCantBeEditedReopen')
    if (blocks.length === 0) return t('app.theMessageIsEmpty')
    conv.revisingItemId = item.id
    const error = await this.command(conv.sessionId, {
      type: 'revise',
      user_index: index,
      original: item.text,
      prompt: { blocks },
    })
    if (error) conv.revisingItemId = null
    return error
  }

  /**
   * Sends an engine command to a session. `display` is the command as typed
   * (e.g. `/skill debug`) for the user message of a submit; it never reaches
   * the engine. Errors are returned, not thrown.
   */
  async command(sessionId: string, command: Command, display?: string | null): Promise<string | null> {
    // The label of a submit is pending from the call on: the run it starts can
    // announce itself before the call returns. A refusal takes it back.
    const submitted = command.type === 'submit' ? this.conversations.get(sessionId) : undefined
    submitted?.setPendingSubmitLabel(display || null)
    // Every message carries the question timer as set now: the engine keeps it
    // for the whole run the message starts.
    const sent: Command =
      command.type === 'submit' || command.type === 'revise'
        ? { ...command, prompt: { ...command.prompt, ask_timer: this.askTimer() } }
        : command
    try {
      await ipc.sessionCommand(sessionId, sent, display ?? null)
      return null
    } catch (e) {
      submitted?.setPendingSubmitLabel(null)
      return ipc.errorMessage(e)
    }
  }

  /**
   * Sets a session's permission policy. `asFirstDefault` also makes it the
   * policy new conversations start from, when none is chosen yet: a default
   * already chosen changes in the settings only. Errors are returned, not thrown.
   */
  async setPermissions(sessionId: string, policy: SessionPolicy, asFirstDefault = false): Promise<string | null> {
    const chosen = { ...policy, chosen: true }
    const refused = await this.command(sessionId, { type: 'set_permission_policy', policy: chosen })
    if (refused || !asFirstDefault) return refused
    try {
      const current = await ipc.permissionsDefaultGet()
      if (!current.policy) await ipc.permissionsDefaultSet(chosen)
      return null
    } catch (e) {
      return ipc.errorMessage(e)
    }
  }

  // ─── Events ───────────────────────────────────────────────────────────────

  private onEvent(e: DesktopEvent) {
    switch (e.kind) {
      case 'engine': {
        const env = e.envelope as Envelope
        const conversation = this.conversations.get(env.session_id)
        conversation?.apply(env)
        if (env.type === 'run_started' && !env.woken) {
          const selection = env.model.includes('/') ? env.model : conversation?.model
          if (selection && this.modelHistory.recordRun(selection, env.at, env.reasoning ?? null)) {
            this.emit()
          }
        } else if (env.type === 'model_changed') {
          const selection = env.model.includes('/') ? env.model : conversation?.model
          if (selection && this.modelHistory.recordRun(selection, env.at, env.reasoning ?? null)) {
            this.emit()
          }
        } else if (env.type === 'reasoning_changed') {
          const selection = env.model.includes('/') ? env.model : conversation?.model
          if (selection && this.modelHistory.recordRun(selection, env.at, env.requested ?? null)) {
            this.emit()
          }
        }
        if (env.type === 'run_finished' || env.type === 'run_started') {
          const pid = e.project_id ?? this.projectOf(env.session_id)
          if (pid) void this.refreshSessions(pid)
        }
        break
      }
      case 'session_state': {
        let changed = false
        const nextSessions = new Map(this.sessionsByProject)
        for (const [pid, list] of nextSessions) {
          const i = list.findIndex((s) => s.id === e.session_id)
          if (i >= 0) {
            const next = [...list]
            next[i] = { ...list[i], open: e.open, running: e.running }
            nextSessions.set(pid, next)
            changed = true
          }
        }
        if (changed) this.sessionsByProject = nextSessions
        if (!e.open && this.conversations.has(e.session_id)) {
          const nextConversations = new Map(this.conversations)
          nextConversations.delete(e.session_id)
          this.conversations = nextConversations
          changed = true
        }
        if (changed) this.emit()
        break
      }
      case 'session_updated':
        this.onSessionUpdated(e.session)
        break
      case 'session_deleted':
        this.forget(e.session_id)
        break
      case 'lagged': {
        const conv = this.conversations.get(e.session_id)
        if (conv?.projectId) {
          // The reopened conversation keeps its unsent draft, and takes the view only if it had it.
          const wasShown = this.currentSessionId === e.session_id
          const nextConversations = new Map(this.conversations)
          nextConversations.delete(e.session_id)
          this.conversations = nextConversations
          this.emit()
          void this.open(conv.projectId, e.session_id, undefined, undefined, {
            draftFrom: conv.draft,
            reveal: wasShown ? 'always' : 'never',
          })
        }
        break
      }
      case 'run_labeled':
        this.conversations.get(e.session_id)?.applyRunLabel(e.label)
        break
      case 'change_recorded':
        changeListeners.forEach((l) => l(e.record))
        break
      case 'update_state_changed':
        this.updateStatus = e.state
        if (this.quitPrompt?.updating && e.state.phase === 'error') {
          this.quitPrompt =
            this.quitPrompt.runs.length === 0 && this.quitPrompt.activeTerminals === 0
              ? null
              : { ...this.quitPrompt, updating: false }
        }
        this.emit()
        break
      case 'browser_state_changed':
        browser.applyState(e.state)
        break
      case 'quit_requested':
        this.quitPrompt = {
          runs: e.runs,
          activeTerminals: e.active_terminals,
          updating: e.updating,
        }
        this.emit()
        break
    }
  }

  private onSessionUpdated(item: SessionItem) {
    this.conversations.get(item.id)?.updateSession(item)
    const pid = item.project_id ?? this.projectOf(item.id)
    if (!pid) return
    const nextSessions = new Map(this.sessionsByProject)
    // A conversation moved to another project leaves the list of the one it was in.
    for (const [other, list] of nextSessions) {
      if (other !== pid && list.some((s) => s.id === item.id)) {
        nextSessions.set(
          other,
          list.filter((s) => s.id !== item.id),
        )
      }
    }
    this.sessionsByProject = nextSessions
    this.upsertSession(pid, item)
  }

  private upsertSession(projectId: string, item: SessionItem) {
    const list = this.sessionsByProject.get(projectId) ?? []
    const rest = list.filter((s) => s.id !== item.id)
    const next = new Map(this.sessionsByProject)
    next.set(
      projectId,
      [item, ...rest].sort((a, b) => b.updated_at - a.updated_at),
    )
    this.sessionsByProject = next
    this.emit()
  }

  private forget(sessionId: string) {
    const nextConversations = new Map(this.conversations)
    nextConversations.delete(sessionId)
    this.conversations = nextConversations
    // Deleted here or elsewhere (another window, the CLI): it leaves the pins too.
    if (this.isPinned(sessionId)) this.togglePin(sessionId)
    const nextSessions = new Map<string, SessionItem[]>()
    for (const [pid, list] of this.sessionsByProject) {
      nextSessions.set(
        pid,
        list.filter((s) => s.id !== sessionId),
      )
    }
    this.sessionsByProject = nextSessions
    if (this.currentSessionId === sessionId) this.setCurrentSessionId(null)
    if (this.prefs.last_session_id === sessionId) this.setPrefs({ last_session_id: null })
    if (this.activeSideQuestionId === sessionId) {
      this.activeSideQuestionId = null
      this.openSideViews = this.openSideViews.filter((v) => v !== 'side-question')
      if (this.rightView === 'side-question') {
        this.rightView = 'home'
        this.lastSidePanelView = 'home'
      }
    }
    this.emit()
  }

  private projectOf(sessionId: string): string | null {
    for (const [pid, list] of this.sessionsByProject)
      if (list.some((s) => s.id === sessionId)) return pid
    return this.conversations.get(sessionId)?.projectId ?? null
  }
}

type ChangeListener = (record: import('$lib/ipc/client').ChangeRecord) => void
const changeListeners = new Set<ChangeListener>()

/** Called for every new change-journal record; returns an unsubscribe. */
export function onChangeRecorded(listener: ChangeListener): () => void {
  changeListeners.add(listener)
  return () => changeListeners.delete(listener)
}

export const app = new AppStore()

// The reader reads the edit operations of each open conversation from its timeline.
reader.connect((sessionId) => app.conversations.get(sessionId)?.items ?? EMPTY_ITEMS)

export function useApp(): AppStore
export function useApp<T>(selector: (store: AppStore) => T, isEqual?: (a: T, b: T) => boolean): T
export function useApp<T>(selector?: (store: AppStore) => T, isEqual?: (a: T, b: T) => boolean): AppStore | T {
  if (selector) {
    return useStoreSelector(app, selector, isEqual)
  }
  useStoreVersion(app)
  return app
}

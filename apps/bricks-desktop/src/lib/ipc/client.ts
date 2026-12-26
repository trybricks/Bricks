// Typed client for the Bricks Desktop IPC commands (see
// src-tauri/src/lib.rs and contract.rs). Owner: orchestrator.
// Tauri maps the Rust `snake_case` arguments to `camelCase` keys.

import { Channel, invoke } from '@tauri-apps/api/core'
import type { AppInfo } from './bindings/AppInfo'
import type { BrowserBounds } from './bindings/BrowserBounds'
import type { BrowserDownload } from './bindings/BrowserDownload'
import type { BrowserState } from './bindings/BrowserState'
import type { ChangeJournalInfo } from './bindings/ChangeJournalInfo'
import type { ChangeRecord } from './bindings/ChangeRecord'
import type { DesktopEvent } from './bindings/DesktopEvent'
import type { FileDiff } from './bindings/FileDiff'
import type { GitArea } from './bindings/GitArea'
import type { GitCommit } from './bindings/GitCommit'
import type { GitStatus } from './bindings/GitStatus'
import type { IpcErrorCode } from './bindings/IpcErrorCode'
import type { MemoryDocument } from './bindings/MemoryDocument'
import type { MemoryOverview } from './bindings/MemoryOverview'
import type { MemoryScope } from './bindings/MemoryScope'
import type { MemoryStats } from './bindings/MemoryStats'
import type { OpenedSession } from './bindings/OpenedSession'
import type { OpenSessionRequest } from './bindings/OpenSessionRequest'
import type { Preferences } from './bindings/Preferences'
import type { Project } from './bindings/Project'
import type { PythonStatusInfo } from './bindings/PythonStatusInfo'
import type { PtyEvent } from './bindings/PtyEvent'
import type { PtyInfo } from './bindings/PtyInfo'
import type { PtyOpenRequest } from './bindings/PtyOpenRequest'
import type { AttachmentScope } from './bindings/AttachmentScope'
import type { AttachmentRef } from './bindings/AttachmentRef'
import type { AttachmentPreview } from './bindings/AttachmentPreview'
import type { ImportedAttachment } from './bindings/ImportedAttachment'
import type { ResolvedAttachment } from './bindings/ResolvedAttachment'
import type { SessionItem } from './bindings/SessionItem'
import type { SessionSearchHit } from './bindings/SessionSearchHit'
import type { KnownTool } from './bindings/KnownTool'
import type { PermissionsDefault } from './bindings/PermissionsDefault'
import type { ComputerUseStatus } from './bindings/ComputerUseStatus'
import type { ComputerUsePermission } from './bindings/ComputerUsePermission'
import type { UpdateMetadata } from './bindings/UpdateMetadata'
import type { UpdateStatus } from './bindings/UpdateStatus'
import type { WebSearchSettingsPatch } from './bindings/WebSearchSettingsPatch'
import type { WebSearchSettingsView } from './bindings/WebSearchSettingsView'
import type { Command, CompressionLevel, ModelChoice, SessionPolicy, Snapshot } from './engine'

export type { CompressionLevel }

export type * from './bindings/AppIcon'
export type * from './bindings/AskTimerMode'
export type * from './bindings/AskTimerPrefs'
export type * from './bindings/AppInfo'
export type * from './bindings/BrowserBounds'
export type * from './bindings/BrowserLinkTarget'
export type * from './bindings/BrowserPreferences'
export type * from './bindings/BrowserState'
export type * from './bindings/BrowserTabInfo'
export type * from './bindings/ChangeJournalInfo'
export type * from './bindings/ChangeRecord'
export type * from './bindings/ChangeFile'
export type * from './bindings/DesktopEvent'
export type * from './bindings/FileDiff'
export type * from './bindings/GitArea'
export type * from './bindings/GitCommit'
export type * from './bindings/GitEntry'
export type * from './bindings/GitStatus'
export type * from './bindings/HistoryBlock'
export type * from './bindings/HistoryMessage'
export type * from './bindings/HistoryRole'
export type * from './bindings/IpcErrorCode'
export type * from './bindings/MemoryDocument'
export type * from './bindings/MemoryOverview'
export type * from './bindings/MemoryScope'
export type * from './bindings/MemoryStats'
export type * from './bindings/RetiredMemory'
export type * from './bindings/OpenedSession'
export type * from './bindings/OpenSessionRequest'
export type * from './bindings/Preferences'
export type * from './bindings/Project'
export type * from './bindings/ProviderInfo'
export type * from './bindings/PythonState'
export type * from './bindings/PythonStatusInfo'
export type * from './bindings/PtyEvent'
export type * from './bindings/PtyInfo'
export type * from './bindings/PtyOpenRequest'
export type * from './bindings/SavedAttachment'
export type * from './bindings/AttachmentKind'
export type * from './bindings/AttachmentScope'
export type * from './bindings/AttachmentRef'
export type * from './bindings/AttachmentPreview'
export type * from './bindings/ImportedAttachment'
export type * from './bindings/ResolvedAttachment'
export type * from './bindings/SearchMatch'
export type * from './bindings/SessionItem'
export type * from './bindings/SessionSearchHit'
export type * from './bindings/Theme'
export type * from './bindings/UpdateMetadata'
export type * from './bindings/UpdateStatus'
export type * from './bindings/WebSearchProviderPatch'
export type * from './bindings/WebSearchProviderView'
export type * from './bindings/WebSearchSettingsPatch'
export type * from './bindings/WebSearchSettingsView'

/** A failed command, as the Rust side reports it. */
export class IpcError extends Error {
  constructor(
    readonly code: IpcErrorCode | 'transport',
    message: string,
  ) {
    super(message)
    this.name = 'IpcError'
  }
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(cmd, args)
  } catch (e) {
    if (e && typeof e === 'object' && 'code' in e && 'message' in e) {
      const err = e as { code: IpcErrorCode; message: string }
      throw new IpcError(err.code, err.message)
    }
    throw new IpcError('transport', String(e))
  }
}

/** Message to show for any thrown value. */
export function errorMessage(e: unknown): string {
  if (e instanceof Error) return e.message
  return String(e)
}

// ─── Application ─────────────────────────────────────────────────────────────

export const appInfo = () => call<AppInfo>('app_info')
/** Native OS file manager icon (Finder on macOS, File Explorer on Windows) as PNG data URL. */
export const fileManagerIcon = () => call<string | null>('file_manager_icon')
export const modelsList = () => call<ModelChoice[]>('models_list')
export const prefsGet = () => call<Preferences>('prefs_get')
export const prefsSet = (prefs: Preferences) => call<void>('prefs_set', { prefs })
/** Keeps the computer from sleeping, or lets it sleep again. */
export const keepAwakeSet = (active: boolean) => call<void>('keep_awake_set', { active })
/** Shows the light or the dark icon in the Dock (macOS). */
export const appIconShow = (dark: boolean) => call<void>('app_icon_show', { dark })
export const permissionsDefaultGet = () => call<PermissionsDefault>('permissions_default_get')
/** The tools a default permission rule can name. */
export const knownTools = () => call<KnownTool[]>('known_tools')
export const permissionsDefaultSet = (policy: SessionPolicy) =>
  call<void>('permissions_default_set', { policy })
export const webSearchSettingsGet = () => call<WebSearchSettingsView>('web_search_settings_get')
export const webSearchSettingsSet = (patch: WebSearchSettingsPatch) =>
  call<WebSearchSettingsView>('web_search_settings_set', { patch })
export const updateState = () => call<UpdateStatus>('update_state')
export const updateCheck = () => call<UpdateStatus>('update_check')
export const updateDownload = () => call<UpdateStatus>('update_download')
export const updateCancel = () => call<UpdateStatus>('update_cancel')
export const updateIgnore = (version: string) => call<UpdateStatus>('update_ignore', { version })
export const updateInstall = () => call<void>('update_install')

// ─── Managed Python runtime ──────────────────────────────────────────────────

export const pythonStatus = () => call<PythonStatusInfo>('python_status')
export const pythonInstall = () => call<PythonStatusInfo>('python_install')
export const pythonRemove = () => call<PythonStatusInfo>('python_remove')
export const pythonClearCache = () => call<PythonStatusInfo>('python_clear_cache')

// ─── Extensions: Computer Use ────────────────────────────────────────────────

export const computerUseStatus = () => call<ComputerUseStatus>('computer_use_status')
/** Records the choice and starts or stops Cua Driver; the status says how it went. */
export const computerUseSetEnabled = (enabled: boolean) =>
  call<ComputerUseStatus>('computer_use_set_enabled', { enabled })
/** Restarts the Cua Driver daemon and returns the updated status. */
export const computerUseRestart = () => call<ComputerUseStatus>('computer_use_restart')
/** Cleans duplicate LaunchServices registrations for Cua Driver without deleting files. */
export const computerUseFixDuplicates = () => call<ComputerUseStatus>('computer_use_fix_duplicates')
/** Records whether the animated agent cursor overlay is shown while Computer Use acts. */
export const computerUseSetCursorOverlay = (enabled: boolean) =>
  call<ComputerUseStatus>('computer_use_set_cursor_overlay', { enabled })
/** Requests the permission for Cua Driver and opens System Settings at its list. */
export const computerUseRequestPermission = (permission: ComputerUsePermission) =>
  call<void>('computer_use_request_permission', { permission })

/** Subscribes to every session's events. Returns an unsubscribe function. */
export async function subscribeEvents(
  handler: (event: DesktopEvent) => void,
): Promise<() => Promise<void>> {
  const channel = new Channel<DesktopEvent>()
  channel.onmessage = handler
  const id = await call<string>('events_subscribe', { channel })
  return () => call<void>('events_unsubscribe', { subscriptionId: id })
}

// ─── Projects ────────────────────────────────────────────────────────────────

export const projectsList = () => call<Project[]>('projects_list')
export const projectCreate = (name: string | null, folders: string[]) =>
  call<Project>('project_create', { name, folders })
export const projectRemove = (projectId: string) => call<void>('project_remove', { projectId })
export const projectRename = (projectId: string, name: string) =>
  call<Project>('project_rename', { projectId, name })
/** Moves a project to another folder; its conversations follow it. */
export const projectRelocate = (projectId: string, path: string) =>
  call<Project>('project_relocate', { projectId, path })

// ─── Memory ──────────────────────────────────────────────────────────────────

/** Stats of both memories and the stores of removed projects. */
export const memoryOverview = (projectId: string | null) =>
  call<MemoryOverview>('memory_overview', { projectId })
/** Reads the Markdown document of a memory scope. */
export const memoryRead = (scope: MemoryScope, projectId: string | null) =>
  call<MemoryDocument>('memory_read', { scope, projectId })
/** Saves the Markdown document of a memory scope (empty clears). */
export const memorySave = (scope: MemoryScope, projectId: string | null, content: string) =>
  call<MemoryDocument>('memory_save', { scope, projectId, content })
/** Clears a memory scope. */
export const memoryDelete = (scope: MemoryScope, projectId: string | null) =>
  call<void>('memory_delete', { scope, projectId })
export const memoryDeleteRetired = (projectId: string) =>
  call<void>('memory_delete_retired', { projectId })

// ─── Exports (SVG, code, PNG) ────────────────────────────────────────────────

/** Native save dialog for an SVG document: the path written, or null when cancelled. */
export const saveSvgFile = (defaultName: string, contents: string) =>
  call<string | null>('save_svg_file', { defaultName, contents })
/** The save dialog for a code block; `null` when it is cancelled. */
export const saveTextFile = (defaultName: string, contents: string) =>
  call<string | null>('save_text_file', { defaultName, contents })
/** The save dialog for a PNG image; `null` when it is cancelled. */
export const savePngFile = (defaultName: string, contents: Uint8Array) =>
  call<string | null>('save_png_file', { defaultName, contents: Array.from(contents) })

// ─── Conversations ───────────────────────────────────────────────────────────

export const sessionsList = (projectId: string) =>
  call<SessionItem[]>('sessions_list', { projectId })
export const sessionsSearch = (projectId: string | null, query: string) =>
  call<SessionSearchHit[]>('sessions_search', { projectId, query })
export const sessionOpen = (request: OpenSessionRequest) =>
  call<OpenedSession>('session_open', { request })
export const sessionClose = (sessionId: string, cancel = false) =>
  call<void>('session_close', { sessionId, cancel })
export const sessionRename = (sessionId: string, title: string) =>
  call<SessionItem>('session_rename', { sessionId, title })
export const sessionDelete = (sessionId: string) => call<void>('session_delete', { sessionId })
/** Copies the conversation into a new one, a fork of it. */
export const sessionFork = (sessionId: string) => call<SessionItem>('session_fork', { sessionId })
/** Forks a conversation into a hidden side-question session attached to its parent. */
export const sessionForkSideQuestion = (parentId: string, title?: string | null) =>
  call<SessionItem>('session_fork_side_question', { parentId, title: title ?? null })
/** `display`: the typed command of a submit (e.g. `/skill debug`), shown on its user message. */
export const sessionCommand = (sessionId: string, command: Command, display: string | null = null) =>
  call<void>('session_command', { sessionId, command, display })
export const sessionSnapshot = (sessionId: string) =>
  call<Snapshot>('session_snapshot', { sessionId })

// ─── Attachment copies (drafts, sessions) ────────────────────────────────────
// The desktop copies each attachment at import and keeps the copy under an
// opaque id. The interface never chooses a destination: it names drafts and
// sessions by id, and attachments by id. The type is found from the content.

/** Imports pasted bytes (base64) into `draftId`, or into a new draft when it is null. */
export const attachmentImportBytes = (draftId: string | null, name: string, dataBase64: string) =>
  call<ImportedAttachment>('attachment_import_bytes', { draftId, name, dataBase64 })
/** Imports the file at an absolute `path` into `draftId`, or into a new draft when it is null. */
export const attachmentImportPath = (draftId: string | null, path: string) =>
  call<ImportedAttachment>('attachment_import_path', { draftId, path })
/** Frees the copy of a draft. */
export const discardDraftAttachment = (draftId: string, attachmentId: string) =>
  call<void>('discard_draft_attachment', { draftId, attachmentId })
/** Removes a copy of a session, refused when a sent message refers to it. */
export const discardSessionAttachment = (sessionId: string, attachmentId: string) =>
  call<void>('discard_session_attachment', { sessionId, attachmentId })
/** Moves a draft's copies into the session, before its submit. */
export const promoteDraft = (draftId: string, sessionId: string) =>
  call<AttachmentRef[]>('promote_draft', { draftId, sessionId })
/** The image a tool call showed the model, as a data URL; null when it showed none. */
export const sessionToolImage = (sessionId: string, toolCallId: string) =>
  call<string | null>('session_tool_image', { sessionId, toolCallId })
/** The index of the user message a finished run answered (what `revise` names); null while unknown. */
export const sessionRunUserIndex = (sessionId: string, runId: string) =>
  call<number | null>('session_run_user_index', { sessionId, runId })
/** Number of files recorded in a run's undo checkpoint. */
export const sessionUndoCount = (sessionId: string, runId: string) =>
  call<number>('session_undo_count', { sessionId, runId })
export const sessionAttachmentPaths = (sessionId: string, attachmentIds: string[]) =>
  call<ResolvedAttachment[]>('session_attachment_paths', { sessionId, attachmentIds })
/** A copy for display: an image as a data URL, a text as its beginning. */
export const attachmentPreview = (scope: AttachmentScope, ownerId: string, attachmentId: string) =>
  call<AttachmentPreview>('attachment_preview', { scope, ownerId, attachmentId })

// ─── Change journal ──────────────────────────────────────────────────────────

export const changeLogList = (projectId: string, sessionId: string | null, limit?: number) =>
  call<ChangeRecord[]>('change_log_list', { projectId, sessionId, limit: limit ?? null })
export const changeLogDiff = (recordId: string, path: string) =>
  call<FileDiff>('change_log_diff', { recordId, path })
export const changeLogInfo = (projectId: string) =>
  call<ChangeJournalInfo>('change_log_info', { projectId })

// ─── Git ─────────────────────────────────────────────────────────────────────

export const gitStatus = (projectId: string) => call<GitStatus>('git_status', { projectId })
export const gitDiff = (projectId: string, path: string, area: GitArea) =>
  call<FileDiff>('git_diff', { projectId, path, area })
export const gitLog = (projectId: string, limit = 50, skip = 0) =>
  call<GitCommit[]>('git_log', { projectId, limit, skip })
export const gitShow = (projectId: string, rev: string) =>
  call<FileDiff[]>('git_show', { projectId, rev })

// ─── Terminal ────────────────────────────────────────────────────────────────

export async function ptyOpen(
  request: PtyOpenRequest,
  onEvent: (event: PtyEvent) => void,
): Promise<PtyInfo> {
  const channel = new Channel<PtyEvent>()
  channel.onmessage = onEvent
  return call<PtyInfo>('pty_open', { request, channel })
}
export const ptyWrite = (ptyId: string, data: string) => call<void>('pty_write', { ptyId, data })
export const ptyResize = (ptyId: string, cols: number, rows: number) =>
  call<void>('pty_resize', { ptyId, cols, rows })
export const ptyKill = (ptyId: string) => call<void>('pty_kill', { ptyId })

// ─── Paths ───────────────────────────────────────────────────────────────────

export const pathKind = (path: string) => call<'file' | 'folder' | 'missing'>('path_kind', { path })

// ─── slash commands and inspection ──────────────────────────────

export type * from './bindings/SlashCommandInfo'
export type * from './bindings/SlashAction'
export type * from './bindings/SlashPresent'
export type * from './bindings/SessionToolInfo'
export type * from './bindings/McpServerInfo'
export type * from './bindings/SessionConfigInfo'
export type * from './bindings/ConfigEntry'
import type { SlashCommandInfo } from './bindings/SlashCommandInfo'
import type { SlashAction } from './bindings/SlashAction'
import type { SessionToolInfo } from './bindings/SessionToolInfo'
import type { McpServerInfo } from './bindings/McpServerInfo'
import type { SessionConfigInfo } from './bindings/SessionConfigInfo'

export const slashCommands = () => call<SlashCommandInfo[]>('slash_commands')
/** Throws `IpcError` (`invalid`) with a French message for a bad line. */
export const slashParse = (line: string) => call<SlashAction>('slash_parse', { line })
export const sessionTools = (sessionId: string) =>
  call<SessionToolInfo[]>('session_tools', { sessionId })
export const sessionMcp = (sessionId: string) => call<McpServerInfo[]>('session_mcp', { sessionId })
export const sessionConfig = (sessionId: string) =>
  call<SessionConfigInfo>('session_config', { sessionId })
export const sessionLocate = (sessionId: string) =>
  call<SessionItem>('session_locate', { sessionId })
export const appQuit = () => call<void>('app_quit')
export const appRequestQuit = () => call<void>('app_request_quit')

export type * from './bindings/ProjectFileEntry'
import type { ProjectFileEntry } from './bindings/ProjectFileEntry'
/** `@` mentions: fuzzy-matched project files (best first). */
export const projectFiles = (projectId: string, query: string, limit = 50, refresh = false) =>
  call<ProjectFileEntry[]>('project_files', { projectId, query, limit, refresh })

// ─── provider/model editing ─────────────────────────────────────

export type * from './bindings/KnownTool'
export type * from './bindings/PermissionsDefault'
export type * from './bindings/ProvidersFile'
export type * from './bindings/ProviderView'
export type * from './bindings/ProviderTemplate'
export type * from './bindings/CatalogStateView'
export type * from './bindings/CatalogProviderView'
export type * from './bindings/CatalogModelView'
export type * from './bindings/CatalogPricingView'
export type * from './bindings/UsageStats'
export type * from './bindings/UsageRow'
export type * from './bindings/GoQuota'
export type * from './bindings/GoQuotaWindow'
export type * from './bindings/ModelView'
export type * from './bindings/ModelProfileView'
export type * from './bindings/ProviderPatch'
export type * from './bindings/ModelPatch'
export type * from './bindings/PricingView'
export type * from './bindings/PricingEdit'
import type { CatalogStateView } from './bindings/CatalogStateView'
import type { ProvidersFile } from './bindings/ProvidersFile'
import type { ProviderTemplate } from './bindings/ProviderTemplate'
import type { UsageStats } from './bindings/UsageStats'
import type { GoQuota } from './bindings/GoQuota'
import type { ProviderPatch } from './bindings/ProviderPatch'
import type { ModelPatch } from './bindings/ModelPatch'

/** The providers file as loaded (no secret). */
export const providersConfig = () => call<ProvidersFile>('providers_config')
/** Each write needs the `revision` read last; `conflict` if the file changed. */
export const providerUpdate = (providerId: string, patch: ProviderPatch, revision: string) =>
  call<ProvidersFile>('provider_update', { providerId, patch, revision })
export const modelUpdate = (providerId: string, modelId: string, patch: ModelPatch, revision: string) =>
  call<ProvidersFile>('model_update', { providerId, modelId, patch, revision })
export const providerDelete = (providerId: string, revision: string) =>
  call<ProvidersFile>('provider_delete', { providerId, revision })
/** Sends a short prompt to the model as configured; resolves with the reply time in milliseconds. */
export const modelTest = (providerId: string, modelId: string) => call<number>('model_test', { providerId, modelId })
export const modelDelete = (providerId: string, modelId: string, revision: string) =>
  call<ProvidersFile>('model_delete', { providerId, modelId, revision })
export const providerCreate = (providerId: string, patch: ProviderPatch, revision: string) =>
  call<ProvidersFile>('provider_create', { providerId, patch, revision })
export const modelCreate = (providerId: string, modelId: string, patch: ModelPatch, revision: string) =>
  call<ProvidersFile>('model_create', { providerId, modelId, patch, revision })
/** Writes 0 for every missing input, output and cache-read price, in one edit. */
export const providersFillMissingPrices = (revision: string) =>
  call<ProvidersFile>('providers_fill_missing_prices', { revision })
/** Curated models.dev snapshot + local cache state. */
export const catalogState = () => call<CatalogStateView>('catalog_state')
/** Manually refreshes models.dev into `<bricks_home>/catalog-cache.json`. */
export const catalogRefresh = () => call<CatalogStateView>('catalog_refresh')
/** The native provider templates in display order. */
export const providerTemplates = () => call<ProviderTemplate[]>('provider_templates')
/** Adds a template's provider with its selected (or all curated) models and the key. */
export const providerCreateFromTemplate = (
  templateId: string,
  apiKey: string | null,
  revision: string,
  selectedModelIds?: string[] | null,
) =>
  call<ProvidersFile>('provider_create_from_template', {
    templateId,
    apiKey,
    selectedModelIds: selectedModelIds ?? null,
    revision,
  })
/** Appends selected curated models from a native template to an existing provider. */
export const providerAddCatalogModels = (
  providerId: string,
  templateId: string,
  selectedModelIds: string[],
  revision: string,
) =>
  call<ProvidersFile>('provider_add_catalog_models', {
    providerId,
    templateId,
    selectedModelIds,
    revision,
  })
/** Daily usage per provider and model, from the usage ledger. */
export const usageStats = () => call<UsageStats>('usage_stats')
/** How much of OpenCode Go's limits the provider's key has used; null when unknown. */
export const usageGoQuota = (providerId: string) => call<GoQuota | null>('usage_go_quota', { providerId })

// ─── skills catalogue, reasoning profiles ──────────────

export type * from './bindings/ReasoningProfileEdit'
export type * from './bindings/SkillsCatalog'
export type * from './bindings/SkillSourceView'
export type * from './bindings/SkillChange'
export type * from './bindings/SkillProblem'
import type { SkillChange } from './bindings/SkillChange'
import type { SkillsCatalog } from './bindings/SkillsCatalog'

/** Settings: the skills of Bricks' store and the built-in ones. */
export const skillsCatalog = (projectId: string | null, query = '', page = 0, reload = false) =>
  call<SkillsCatalog>('skills_catalog', { projectId, query, page, reload })
/** Settings: writes a skill into the store. A refusal is `problem`, not a rejection. */
export const skillsCreate = (name: string, description: string, instructions: string) =>
  call<SkillChange>('skills_create', { name, description, instructions })
/** Settings: copies the skill folder `path` (chosen with the dialog) into the store. */
export const skillsImport = (path: string) => call<SkillChange>('skills_import', { path })
/** Settings: removes an installed skill, by name. */
export const skillsRemove = (name: string) => call<SkillChange>('skills_remove', { name })

/** Sub-agent instance records of an open session (engine `InstanceRecord[]`). */
export const sessionAgents = (sessionId: string) =>
  call<import('./engine').InstanceRecord[]>('session_agents', { sessionId })
/** Structured diff of a sub-agent's living workspace (or saved patch after kill). */
export const agentDiff = (sessionId: string, name: string) =>
  call<import('./engine').WorkspaceDiff>('agent_diff', { sessionId, name })

export type * from './bindings/RunLabel'
export type * from './bindings/RunRecord'
export type * from './bindings/RunFile'
export type * from './bindings/RunCommand'

// ─── Extensions & MCP servers ────────────────────────────────────────────────
import type { McpServersView } from './bindings/McpServersView'
import type { McpServerInput } from './bindings/McpServerInput'
import type { McpTestResult } from './bindings/McpTestResult'
import type { ExtensionInstallInput } from './bindings/ExtensionInstallInput'
import type { ExtensionInstallResult } from './bindings/ExtensionInstallResult'
import type { ExtensionResolveView } from './bindings/ExtensionResolveView'
import type { ExtensionSearchResultView } from './bindings/ExtensionSearchResultView'
export type { McpServersView, McpServerInput, McpTestResult }
export type { McpServerItem } from './bindings/McpServerItem'
export type * from './bindings/ExtensionAuthView'
export type * from './bindings/ExtensionEnvKeyView'
export type * from './bindings/ExtensionInstallInput'
export type * from './bindings/ExtensionInstallResult'
export type * from './bindings/ExtensionInstallStageEvent'
export type * from './bindings/ExtensionMcpPreviewView'
export type * from './bindings/ExtensionResolveView'
export type * from './bindings/ExtensionSearchHitView'
export type * from './bindings/ExtensionSearchResultView'
export type * from './bindings/ExtensionSkillPreviewView'

/** Your servers (~/.bricks/config.json) and those of the project `projectId`. */
export const mcpServers = (projectId: string | null) => call<McpServersView>('mcp_servers', { projectId })
export const mcpAdd = (input: McpServerInput, projectId: string | null) =>
  call<McpServersView>('mcp_add', { input, projectId })
export const mcpUpdate = (oldName: string, input: McpServerInput, projectId: string | null) =>
  call<McpServersView>('mcp_update', { oldName, input, projectId })
export const mcpRemove = (name: string, projectId: string | null) =>
  call<McpServersView>('mcp_remove', { name, projectId })
export const mcpSetEnabled = (name: string, enabled: boolean, projectId: string | null) =>
  call<McpServersView>('mcp_set_enabled', { name, enabled, projectId })
/** Approves or refuses a server the project declares, as declared now. */
export const mcpDecide = (projectId: string, name: string, approve: boolean) =>
  call<McpServersView>('mcp_decide', { projectId, name, approve })
/** The interface (MCP Apps) of a tool: its `ui://` resource and HTML. */
export const mcpAppLoad = (name: string, tool: string, projectId: string | null) =>
  call<import('./bindings/McpAppView').McpAppView>('mcp_app_load', { name, tool, projectId })
/** A call made by an interface, to a tool of its own server only. */
export const mcpAppCall = (name: string, tool: string, args: Record<string, unknown>, projectId: string | null) =>
  call<import('./bindings/McpAppCallResult').McpAppCallResult>('mcp_app_call', { name, tool, arguments: args, projectId })
/** Connects to a server and lists its tools. */
export const mcpTest = (name: string, projectId: string | null) => call<McpTestResult>('mcp_test', { name, projectId })
/** Runs OAuth 2.1 sign-in for an HTTP MCP server in the system browser. */
export const mcpSignIn = (name: string, projectId: string | null) =>
  call<McpTestResult>('mcp_sign_in', { name, projectId })
/** Signs out of an HTTP MCP server and removes its stored credentials. */
export const mcpSignOut = (name: string, projectId: string | null) =>
  call<McpServersView>('mcp_sign_out', { name, projectId })
/** Cancels an in-flight OAuth sign-in for an MCP server. */
export const mcpCancelSignIn = (name: string) => call<boolean>('mcp_cancel_sign_in', { name })
/** Searches checked extensions, skills, and the official MCP registry. */
export const extensionsSearch = (query: string, kind: 'mcp' | 'skill' | null) =>
  call<ExtensionSearchResultView>('extensions_search', { query, kind })
/** Resolves an extension reference into a verified install preview. */
export const extensionsResolve = (reference: string) =>
  call<ExtensionResolveView>('extensions_resolve', { reference })
/** Installs a resolved extension reference after checking its digest. */
export const extensionsInstall = (input: ExtensionInstallInput) =>
  call<ExtensionInstallResult>('extensions_install', { input })
/** Cancels an in-flight OAuth sign-in started by extension installation. */
export const extensionsCancelAuth = (key: string) => call<boolean>('extensions_cancel_auth', { key })

// ─── Integrated browser ──────────────────────────────────────────────────────

export const browserTabsState = () => call<BrowserState>('browser_tabs_state')
export const browserTabCreate = (url?: string | null) =>
  call<BrowserState>('browser_tab_create', { url: url ?? null })
export const browserTabClose = (tabId: string) => call<BrowserState>('browser_tab_close', { tabId })
export const browserTabActivate = (tabId: string) => call<BrowserState>('browser_tab_activate', { tabId })
export const browserNavigate = (url: string, tabId?: string | null) =>
  call<BrowserState>('browser_navigate', { tabId: tabId ?? null, url })
export const browserBack = (tabId?: string | null) =>
  call<BrowserState>('browser_back', { tabId: tabId ?? null })
export const browserForward = (tabId?: string | null) =>
  call<BrowserState>('browser_forward', { tabId: tabId ?? null })
export const browserReload = (tabId?: string | null) =>
  call<BrowserState>('browser_reload', { tabId: tabId ?? null })
export const browserOpenExternal = (tabId?: string | null) =>
  call<void>('browser_open_external', { tabId: tabId ?? null })
export const browserCaptureScreenshot = (tabId?: string | null) =>
  call<string>('browser_capture_screenshot', { tabId: tabId ?? null })
export const browserClearDownloads = () => call<BrowserState>('browser_clear_downloads')
export const browserRevealDownload = (path: string) => call<void>('browser_reveal_download', { path })
export type { BrowserDownload }
export const browserSetBounds = (bounds: BrowserBounds) =>
  call<void>('browser_set_bounds', {
    x: bounds.x,
    y: bounds.y,
    width: bounds.width,
    height: bounds.height,
  })
export const browserSetVisible = (visible: boolean) => call<BrowserState>('browser_set_visible', { visible })
export const browserAgentPause = () => call<BrowserState>('browser_agent_pause')
export const browserAgentResume = () => call<BrowserState>('browser_agent_resume')
export const browserDefaultDownloadDir = () => call<string>('browser_default_download_dir')
export const browserPickDownloadDir = () => call<string | null>('browser_pick_download_dir')

// UI and layout store: inspectors, pickers, settings visibility, sub-agent branch,
// and right side panel layout state. Owner: orchestrator.

import { ObservableStore, useStoreSelector, useStoreVersion } from './observable'

export type InspectorView =
  | 'help'
  | 'search'
  | 'memory'
  | 'context'
  | 'cost'
  | 'session'
  | 'sessions'
  | 'tools'
  | 'mcp'
  | 'config'
  | 'agents'
  | 'skills'
  | 'jobs'
  | 'changeset'
  | 'clear'

export interface InspectorState {
  view: InspectorView
  /** View options: `details` (context, cost), `query`, `changesetId`, `agentId`... */
  args: Record<string, string | boolean | undefined>
}

/** Pickers of the composer that a command can open. */
export type ComposerPicker = 'model' | 'effort' | 'mcp' | null

type SettingsBridge = (open: boolean, section?: string | null) => void
let settingsBridge: SettingsBridge | null = null

/** Connects `router` so `ui.openSettings()` / `ui.setSettingsOpen()` stay in sync without circular imports. */
export function registerSettingsBridge(bridge: SettingsBridge): void {
  settingsBridge = bridge
}

class UiStore extends ObservableStore {
  inspector: InspectorState | null = null
  /** The composer consumes this request from a slash command. */
  picker: ComposerPicker = null
  /** Whether settings are active. */
  settingsOpen = false
  /** The application update dialog. */
  updateDialogOpen = false
  /** The section the settings open on, taken (and reset) by SettingsPage. */
  settingsSection: string | null = null
  /** The sub-agent whose read-only branch is shown in the centre. */
  agentId: string | null = null

  /** Right agentic sidebar visibility (hidden by default to maximize reading width). */
  rightOpen = false
  /** Controlled overlay Sheet visibility for the right panel in < 1200px modes. */
  rightOverlayOpen = false
  /** Expanded mode for the active right panel view. */
  rightExpanded = false
  /** Subtle attention indicator on the right-sidebar toggle when closed. */
  rightAttention = false

  /** Opens settings, on `section` when given. */
  openSettings(section?: string) {
    this.settingsSection = section ?? null
    this.settingsOpen = true
    this.emit()
    settingsBridge?.(true, section ?? null)
  }

  setSettingsOpen(open: boolean) {
    if (this.settingsOpen === open) return
    this.settingsOpen = open
    if (!open) this.settingsSection = null
    this.emit()
    settingsBridge?.(open, null)
  }

  /** Internal helper used by `router` to sync settings flags without re-triggering the bridge. */
  syncSettingsState(open: boolean, section?: string | null) {
    const nextSection = open ? (section ?? this.settingsSection) : null
    if (this.settingsOpen === open && this.settingsSection === nextSection) return
    this.settingsOpen = open
    this.settingsSection = nextSection
    this.emit()
  }

  clearSettingsSection() {
    if (this.settingsSection === null) return
    this.settingsSection = null
    this.emit()
  }

  setUpdateDialogOpen(open: boolean) {
    if (this.updateDialogOpen === open) return
    this.updateDialogOpen = open
    this.emit()
  }

  setRightOpen(open: boolean) {
    if (this.rightOpen === open) return
    this.rightOpen = open
    if (open) this.rightAttention = false
    else this.rightExpanded = false
    this.emit()
  }

  setRightOverlayOpen(open: boolean) {
    if (this.rightOverlayOpen === open) return
    this.rightOverlayOpen = open
    if (open) this.rightAttention = false
    this.emit()
  }

  setRightExpanded(expanded: boolean) {
    if (this.rightExpanded === expanded) return
    this.rightExpanded = expanded
    if (expanded) {
      this.rightOpen = true
      this.rightAttention = false
    }
    this.emit()
  }

  setRightAttention(attention: boolean) {
    if (this.rightAttention === attention) return
    this.rightAttention = attention
    this.emit()
  }

  openRightPanel() {
    this.rightOpen = true
    this.rightOverlayOpen = true
    this.rightAttention = false
    this.emit()
  }

  hideRightPanel() {
    this.rightExpanded = false
    this.rightOpen = false
    this.rightOverlayOpen = false
    this.emit()
  }

  toggleRightPanel() {
    if (this.rightOpen) {
      this.hideRightPanel()
    } else {
      this.openRightPanel()
    }
  }

  toggleSideExpand() {
    const next = !this.rightExpanded
    this.rightExpanded = next
    if (next) {
      this.rightOpen = true
      this.rightAttention = false
    } else {
      this.rightOverlayOpen = true
    }
    this.emit()
  }

  openAgent(id: string) {
    if (this.agentId === id) return
    this.agentId = id
    this.emit()
  }

  closeAgent() {
    if (this.agentId === null) return
    this.agentId = null
    this.emit()
  }

  open(view: InspectorView, args: InspectorState['args'] = {}) {
    this.inspector = { view, args }
    this.emit()
  }

  close() {
    if (this.inspector === null) return
    this.inspector = null
    this.emit()
  }

  openPicker(p: Exclude<ComposerPicker, null>) {
    this.picker = p
    this.emit()
  }

  clearPicker() {
    if (this.picker === null) return
    this.picker = null
    this.emit()
  }
}

export const ui = new UiStore()

export function useUi(): UiStore
export function useUi<T>(selector: (store: UiStore) => T, isEqual?: (a: T, b: T) => boolean): T
export function useUi<T>(selector?: (store: UiStore) => T, isEqual?: (a: T, b: T) => boolean): UiStore | T {
  if (selector) {
    return useStoreSelector(ui, selector, isEqual)
  }
  useStoreVersion(ui)
  return ui
}

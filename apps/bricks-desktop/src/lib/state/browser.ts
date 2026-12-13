// Integrated browser state: tabs, active tab, native visibility, agent pause,
// and panel open requests triggered by backend browser automation.

import * as ipc from '$lib/ipc/client'
import type { BrowserBounds, BrowserState, BrowserTabInfo } from '$lib/ipc/client'
import { ObservableStore, useStoreSelector, useStoreVersion } from './observable'

export const EMPTY_BROWSER_STATE: BrowserState = {
  tabs: [],
  active_tab_id: null,
  visible: false,
  agent_paused: false,
  handoff_reason: null,
  panel_requested: false,
  downloads: [],
  state_seq: 0,
}

export class BrowserStore extends ObservableStore {
  state: BrowserState = { ...EMPTY_BROWSER_STATE }
  /** Incremented whenever backend state arrives with `panel_requested: true`. */
  openRequests = 0
  error: string | null = null
  private pendingCreates = 0

  get isCreatingTab(): boolean {
    return this.pendingCreates > 0
  }

  get activeTab(): BrowserTabInfo | null {
    if (this.state.active_tab_id) {
      const match = this.state.tabs.find((tab) => tab.id === this.state.active_tab_id)
      if (match) return match
    }
    return this.state.tabs[0] ?? null
  }

  applyState(next: BrowserState): void {
    const nextSeq = next.state_seq ?? 0
    const curSeq = this.state.state_seq ?? 0
    if (nextSeq > 0 && curSeq > 0 && nextSeq < curSeq) {
      return
    }
    this.state = next
    this.error = null
    if (next.panel_requested) {
      this.openRequests += 1
    }
    this.emit()
  }

  private fail(e: unknown): void {
    this.error = ipc.errorMessage(e)
    this.emit()
  }

  async refresh(): Promise<BrowserState | null> {
    try {
      const next = await ipc.browserTabsState()
      this.applyState(next)
      return next
    } catch (e) {
      this.fail(e)
      return null
    }
  }

  async createTab(url?: string | null): Promise<BrowserState | null> {
    this.pendingCreates += 1
    try {
      const next = await ipc.browserTabCreate(url)
      this.applyState(next)
      return next
    } catch (e) {
      this.fail(e)
      return null
    } finally {
      this.pendingCreates = Math.max(0, this.pendingCreates - 1)
    }
  }

  async closeTab(tabId: string): Promise<BrowserState | null> {
    try {
      const next = await ipc.browserTabClose(tabId)
      this.applyState(next)
      return next
    } catch (e) {
      this.fail(e)
      return null
    }
  }

  async activateTab(tabId: string): Promise<BrowserState | null> {
    try {
      const next = await ipc.browserTabActivate(tabId)
      this.applyState(next)
      return next
    } catch (e) {
      this.fail(e)
      return null
    }
  }

  async navigate(url: string, tabId?: string | null): Promise<BrowserState | null> {
    try {
      const next = await ipc.browserNavigate(url, tabId)
      this.applyState(next)
      return next
    } catch (e) {
      this.fail(e)
      return null
    }
  }

  async back(tabId?: string | null): Promise<BrowserState | null> {
    try {
      const next = await ipc.browserBack(tabId)
      this.applyState(next)
      return next
    } catch (e) {
      this.fail(e)
      return null
    }
  }

  async forward(tabId?: string | null): Promise<BrowserState | null> {
    try {
      const next = await ipc.browserForward(tabId)
      this.applyState(next)
      return next
    } catch (e) {
      this.fail(e)
      return null
    }
  }

  async reload(tabId?: string | null): Promise<BrowserState | null> {
    try {
      const next = await ipc.browserReload(tabId)
      this.applyState(next)
      return next
    } catch (e) {
      this.fail(e)
      return null
    }
  }

  async openExternal(tabId?: string | null): Promise<void> {
    try {
      await ipc.browserOpenExternal(tabId)
    } catch (e) {
      this.fail(e)
    }
  }

  async captureScreenshot(tabId?: string | null): Promise<string | null> {
    try {
      return await ipc.browserCaptureScreenshot(tabId)
    } catch (e) {
      this.fail(e)
      return null
    }
  }

  async clearDownloads(): Promise<BrowserState | null> {
    try {
      const next = await ipc.browserClearDownloads()
      this.applyState(next)
      return next
    } catch (e) {
      this.fail(e)
      return null
    }
  }

  async revealDownload(path: string): Promise<void> {
    try {
      await ipc.browserRevealDownload(path)
    } catch (e) {
      this.fail(e)
    }
  }

  async setBounds(bounds: BrowserBounds): Promise<void> {
    try {
      await ipc.browserSetBounds(bounds)
    } catch {
      // Bounds updates can race with window teardown or native view disposal.
    }
  }

  async setVisible(visible: boolean): Promise<BrowserState | null> {
    try {
      const next = await ipc.browserSetVisible(visible)
      this.applyState(next)
      return next
    } catch {
      return null
    }
  }

  async pauseAgent(): Promise<BrowserState | null> {
    try {
      const next = await ipc.browserAgentPause()
      this.applyState(next)
      return next
    } catch (e) {
      this.fail(e)
      return null
    }
  }

  async resumeAgent(): Promise<BrowserState | null> {
    try {
      const next = await ipc.browserAgentResume()
      this.applyState(next)
      return next
    } catch (e) {
      this.fail(e)
      return null
    }
  }
}

export const browser = new BrowserStore()

export function useBrowser(): BrowserStore
export function useBrowser<T>(selector: (store: BrowserStore) => T, isEqual?: (a: T, b: T) => boolean): T
export function useBrowser<T>(
  selector?: (store: BrowserStore) => T,
  isEqual?: (a: T, b: T) => boolean,
): BrowserStore | T {
  if (selector) {
    return useStoreSelector(browser, selector, isEqual)
  }
  useStoreVersion(browser)
  return browser
}

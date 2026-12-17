// Application router: manages the four top-level destinations (`home`, `sessions`,
// `session`, `settings`) and a unified back/forward history stack synchronized with
// `conversationHistory`, `ui`, and `prefs.last_session_id`.

import { app } from './app'
import { conversationHistory } from './history'
import { ObservableStore, useStoreSelector, useStoreVersion } from './observable'
import { registerSettingsBridge, ui } from './ui'

export type AppRoute = 'home' | 'sessions' | 'session' | 'settings'

export interface RouteStop {
  route: AppRoute
  sessionId: string | null
  settingsSection: string | null
}

const HISTORY_LIMIT = 100

function stopsEqual(a: RouteStop, b: RouteStop): boolean {
  return (
    a.route === b.route &&
    a.sessionId === b.sessionId &&
    (a.route !== 'settings' || a.settingsSection === b.settingsSection)
  )
}

class RouterStore extends ObservableStore {
  #stops: RouteStop[] = [{ route: 'home', sessionId: null, settingsSection: null }]
  #index = 0
  #navigating = false

  constructor() {
    super()
    registerSettingsBridge((open, section) => {
      if (this.#navigating) return
      if (open) {
        this.#pushStop({
          route: 'settings',
          sessionId: app.currentSessionId,
          settingsSection: section ?? null,
        })
      } else if (this.route === 'settings') {
        void this.closeSettings()
      }
    })
  }

  get currentStop(): RouteStop {
    return this.#stops[this.#index] ?? { route: 'home', sessionId: null, settingsSection: null }
  }

  get route(): AppRoute {
    return this.currentStop.route
  }

  get canGoBack(): boolean {
    return this.#index > 0
  }

  get canGoForward(): boolean {
    return this.#index < this.#stops.length - 1
  }

  get stops(): readonly RouteStop[] {
    return this.#stops
  }

  get index(): number {
    return this.#index
  }

  /** Resets the router to its initial Home stop (used in unit tests). */
  reset() {
    this.#stops = [{ route: 'home', sessionId: null, settingsSection: null }]
    this.#index = 0
    this.#navigating = false
    ui.syncSettingsState(false, null)
    this.emit()
  }

  #pushStop(stop: RouteStop) {
    const current = this.currentStop
    if (stopsEqual(current, stop)) return
    const kept = this.#stops.slice(0, this.#index + 1)
    kept.push(stop)
    const overflow = Math.max(0, kept.length - HISTORY_LIMIT)
    this.#stops = kept.slice(overflow)
    this.#index = this.#stops.length - 1
    this.emit()
  }

  openHome() {
    this.#navigating = true
    try {
      ui.syncSettingsState(false, null)
      this.#pushStop({ route: 'home', sessionId: null, settingsSection: null })
    } finally {
      this.#navigating = false
    }
  }

  openSessions() {
    this.#navigating = true
    try {
      ui.syncSettingsState(false, null)
      this.#pushStop({ route: 'sessions', sessionId: null, settingsSection: null })
    } finally {
      this.#navigating = false
    }
  }

  async openNewSession(projectId?: string): Promise<void> {
    this.#navigating = true
    try {
      ui.syncSettingsState(false, null)
      const targetProjectId = projectId ?? app.currentProjectId ?? app.chatsProject?.id ?? app.folders[0]?.id ?? null
      await app.newConversation(targetProjectId)
      // If `newConversation` was blocked by `requireFolder`, stay on current view.
      if (app.folderRequest) return
      this.#pushStop({ route: 'session', sessionId: null, settingsSection: null })
    } finally {
      this.#navigating = false
    }
  }

  async openSession(sessionId: string): Promise<boolean> {
    this.#navigating = true
    try {
      ui.syncSettingsState(false, null)
      const conv = await app.openSession(sessionId)
      if (!conv) return false
      conversationHistory.visit(conv.sessionId)
      this.#pushStop({ route: 'session', sessionId: conv.sessionId, settingsSection: null })
      return true
    } finally {
      this.#navigating = false
    }
  }

  async resumeLastSession(): Promise<boolean> {
    const target = app.resumableSession
    if (!target) return false
    this.#navigating = true
    try {
      ui.syncSettingsState(false, null)
      const ok = await app.resumeLastSession()
      if (!ok || !app.currentSessionId) return false
      conversationHistory.visit(app.currentSessionId)
      this.#pushStop({ route: 'session', sessionId: app.currentSessionId, settingsSection: null })
      return true
    } finally {
      this.#navigating = false
    }
  }

  openSettings(section?: string) {
    this.#navigating = true
    try {
      const nextSection = section ?? null
      ui.syncSettingsState(true, nextSection)
      this.#pushStop({ route: 'settings', sessionId: app.currentSessionId, settingsSection: nextSection })
    } finally {
      this.#navigating = false
    }
  }

  async closeSettings(): Promise<void> {
    if (this.route !== 'settings') {
      ui.syncSettingsState(false, null)
      return
    }
    if (this.canGoBack) {
      await this.back()
      return
    }
    this.openHome()
  }

  /**
   * Synchronizes the router when a session opens or is created outside router actions
   * (e.g. first submit in a blank session, `/resume`, or search result).
   */
  syncCurrentSession(sessionId: string | null) {
    if (this.#navigating || sessionId === null) return
    const current = this.currentStop
    if (current.route === 'session' && current.sessionId === sessionId) return
    if (current.route === 'session' && current.sessionId === null) {
      const next = [...this.#stops]
      next[this.#index] = { route: 'session', sessionId, settingsSection: null }
      this.#stops = next
      this.emit()
      return
    }
    if (current.route === 'settings') return
    this.#pushStop({ route: 'session', sessionId, settingsSection: null })
  }

  back() {
    return this.#go(-1)
  }

  forward() {
    return this.#go(1)
  }

  async #go(step: -1 | 1): Promise<void> {
    let target = this.#index + step
    this.#navigating = true
    try {
      while (target >= 0 && target < this.#stops.length) {
        const stop = this.#stops[target]
        if (stop.route === 'session') {
          if (stop.sessionId !== null) {
            const conv = await app.openSession(stop.sessionId)
            if (conv) {
              ui.syncSettingsState(false, null)
              this.#index = target
              conversationHistory.visit(conv.sessionId)
              this.emit()
              return
            }
            // Deleted or no longer openable: prune and keep stepping.
            const removed = target
            this.#stops = this.#stops.filter((_, i) => i !== removed)
            if (removed < this.#index) this.#index -= 1
            this.emit()
            if (step < 0) target = removed - 1
            continue
          }
          await app.newConversation()
          ui.syncSettingsState(false, null)
          this.#index = target
          this.emit()
          return
        }

        if (stop.route === 'settings') {
          ui.syncSettingsState(true, stop.settingsSection)
          this.#index = target
          this.emit()
          return
        }

        ui.syncSettingsState(false, null)
        this.#index = target
        this.emit()
        return
      }
    } finally {
      this.#navigating = false
    }
  }
}

export const router = new RouterStore()

export function useRouter(): RouterStore
export function useRouter<T>(selector: (store: RouterStore) => T, isEqual?: (a: T, b: T) => boolean): T
export function useRouter<T>(selector?: (store: RouterStore) => T, isEqual?: (a: T, b: T) => boolean): RouterStore | T {
  if (selector) {
    return useStoreSelector(router, selector, isEqual)
  }
  useStoreVersion(router)
  return router
}

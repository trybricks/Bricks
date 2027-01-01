import type { UsageRow } from '$lib/ipc/client'
import type { ModelChoice } from '$lib/ipc/engine'

const STORAGE_KEY = 'bricks.recent-models'

export interface RecentModelEntry {
  at: number
  reasoning: string | null
}

function readEntries(): Map<string, RecentModelEntry> {
  try {
    const raw = globalThis.localStorage?.getItem(STORAGE_KEY)
    const parsed: unknown = raw ? JSON.parse(raw) : null
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      const entries = new Map<string, RecentModelEntry>()
      for (const [selection, value] of Object.entries(parsed)) {
        if (!value || typeof value !== 'object' || Array.isArray(value)) continue
        const record = value as Record<string, unknown>
        const at = record.at
        const reasoning = record.reasoning
        if (typeof at !== 'number' || !Number.isFinite(at) || at <= 0) continue
        if (reasoning !== null && typeof reasoning !== 'string') continue
        entries.set(selection, { at, reasoning })
      }
      return entries
    }
  } catch {
    // A missing or unreadable cache does not affect the model catalogue.
  }
  return new Map()
}

export class RecentModels {
  readonly #entries = readEntries()

  #remember(selection: string, at: number, reasoning: string | null): boolean {
    if (!Number.isFinite(at) || at <= (this.#entries.get(selection)?.at ?? 0)) return false
    this.#entries.set(selection, { at, reasoning })
    return true
  }

  /** Historical usage only identifies the local day. Live runs keep precise times and effort. */
  restoreUsage(rows: readonly Pick<UsageRow, 'provider' | 'model' | 'date' | 'requests'>[]) {
    for (const row of rows) {
      if (row.requests > 0 && row.provider && row.model) {
        this.#remember(`${row.provider}/${row.model}`, Date.parse(`${row.date}T00:00:00`), null)
      }
    }
  }

  recordRun(selection: string, at: number, reasoning: string | null = null): boolean {
    if (!this.#remember(selection, at, reasoning)) return false
    try {
      globalThis.localStorage?.setItem(STORAGE_KEY, JSON.stringify(Object.fromEntries(this.#entries)))
    } catch {
      // The order still works for the life of this window.
    }
    return true
  }

  #ranked(catalog: readonly ModelChoice[]): { model: ModelChoice; at: number; reasoning: string | null }[] {
    return catalog
      .map((model) => {
        const entry = this.#entries.get(model.selection)
        return { model, at: entry?.at ?? 0, reasoning: entry?.reasoning ?? null }
      })
      .filter(({ at }) => at > 0)
      .sort((a, b) => b.at - a.at)
  }

  /** Most recently used configured model and its last effort (if still offered by that model). */
  latest(catalog: readonly ModelChoice[]): { model: ModelChoice; reasoning: string | null } | null {
    const top = this.#ranked(catalog)[0]
    if (!top) return null
    const reasoning =
      top.reasoning && top.model.profiles.some((p) => p.id === top.reasoning) ? top.reasoning : null
    return { model: top.model, reasoning }
  }

  choices(catalog: readonly ModelChoice[]): ModelChoice[] {
    return this.#ranked(catalog)
      .slice(0, 3)
      .map(({ model }) => model)
  }
}

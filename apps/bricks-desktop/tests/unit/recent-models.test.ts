import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ModelChoice } from '../../src/lib/ipc/engine'
import { RecentModels } from '../../src/lib/state/recent-models'

const pick = (selection: string, profiles: string[] = []): ModelChoice => ({
  selection,
  name: selection,
  provider: selection.split('/')[0],
  profiles: profiles.map((id) => ({ id, label: id })),
  default_profile: null,
  max_input_tokens: 100_000,
  input: ['text'],
  priced: false,
})

const catalog = ['a/chat', 'b/chat', 'c/chat', 'd/chat', 'new/chat'].map((s) => pick(s, ['low', 'high']))

function usage(provider: string, date: string) {
  return { provider, model: 'chat', date, requests: 1 }
}

describe('recent model choices', () => {
  const storage = new Map<string, string>()

  beforeEach(() => {
    storage.clear()
    vi.stubGlobal('localStorage', {
      getItem: (key: string) => storage.get(key) ?? null,
      setItem: (key: string, value: string) => storage.set(key, value),
    })
  })

  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('offers at most three used choices and excludes models removed from the catalogue', () => {
    const history = new RecentModels()
    expect(history.choices(catalog)).toEqual([])

    history.restoreUsage([
      usage('a', '2026-12-01'),
      usage('b', '2026-12-03'),
      usage('c', '2026-12-04'),
      usage('d', '2026-12-02'),
      usage('unavailable', '2026-12-05'),
    ])

    expect(history.choices(catalog).map((model) => model.selection)).toEqual(['c/chat', 'b/chat', 'd/chat'])
  })

  it('keeps exact run order across restarts and ignores an older event from another conversation', () => {
    const history = new RecentModels()
    history.recordRun('b/chat', Date.parse('2026-12-04T13:00:00'))
    history.recordRun('a/chat', Date.parse('2026-12-04T13:30:00'))
    expect(history.recordRun('a/chat', Date.parse('2026-12-04T12:00:00'))).toBe(false)

    const reopened = new RecentModels()
    reopened.restoreUsage([usage('a', '2026-12-04'), usage('b', '2026-12-04'), usage('c', '2026-12-04')])
    expect(reopened.choices(catalog).map((model) => model.selection)).toEqual(['a/chat', 'b/chat', 'c/chat'])
  })

  it('persists the reasoning effort of the latest used model and drops unsupported profiles', () => {
    const history = new RecentModels()
    history.recordRun('b/chat', Date.parse('2026-12-04T13:00:00'), 'low')
    history.recordRun('a/chat', Date.parse('2026-12-04T13:30:00'), 'high')

    const reopened = new RecentModels()
    expect(reopened.latest(catalog)).toEqual({ model: catalog[0], reasoning: 'high' })

    const narrowed = [pick('a/chat', ['low']), pick('b/chat', ['low'])]
    expect(reopened.latest(narrowed)).toEqual({ model: narrowed[0], reasoning: null })
  })
})

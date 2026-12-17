// @vitest-environment happy-dom
// Unit coverage for the integrated browser panel: DOM occlusion detection,
// BrowserStore state transitions / panel open requests, and TopBar browser toggle.

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createElement } from 'react'
import { flushReact, mountReact, renderHtml, tickReact, type MountedComponent } from './react-test-utils'
import { hasOccludingOverlay } from '../../src/lib/features/browser/overlayWatcher'
import { resolveOmniboxInput } from '../../src/lib/features/browser/omnibox'
import { browser, BrowserStore, EMPTY_BROWSER_STATE } from '../../src/lib/state/browser'
import type { BrowserState } from '../../src/lib/ipc/bindings/BrowserState'
import { setLanguage } from '$lib/i18n/i18n'
import { TooltipProvider } from '$lib/components/ui/tooltip'
import TopBar from '../../src/lib/layout/TopBar'
import BrowserPanel from '../../src/lib/features/browser/BrowserPanel'

const ipcMocks = vi.hoisted(() => ({
  invoke: vi.fn(),
}))

vi.mock('@tauri-apps/api/core', () => {
  class Channel {
    onmessage: ((event: unknown) => void) | null = null
  }
  return { Channel, invoke: (cmd: string, args?: unknown) => ipcMocks.invoke(cmd, args) }
})

vi.mock('@tauri-apps/api/dialog', () => ({ open: vi.fn() }))

function makeRect(left: number, top: number, width: number, height: number): DOMRect {
  return {
    x: left,
    y: top,
    left,
    top,
    width,
    height,
    right: left + width,
    bottom: top + height,
    toJSON: () => ({}),
  }
}

function visible(html: string): string {
  return html.replace(/<!--[^]*?-->/g, '').replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ').trim()
}

function icons(html: string): string[] {
  return [...html.matchAll(/<svg[^>]*class="([^"]*)"/g)].flatMap((m) =>
    m[1]
      .split(/\s+/)
      .filter((c) => c.startsWith('lucide-') && c !== 'lucide-icon')
      .map((c) => c.slice('lucide-'.length)),
  )
}

afterEach(() => {
  document.body.innerHTML = ''
})

describe('hasOccludingOverlay', () => {
  it('returns false when no overlay or flag is active', () => {
    const viewport = document.createElement('div')
    document.body.appendChild(viewport)
    expect(hasOccludingOverlay(viewport, false, false)).toBe(false)
  })

  it('returns true when settingsOpen or updateDialogOpen is true', () => {
    const viewport = document.createElement('div')
    document.body.appendChild(viewport)
    expect(hasOccludingOverlay(viewport, true, false)).toBe(true)
    expect(hasOccludingOverlay(viewport, false, true)).toBe(true)
  })

  it('returns true when an open dialog-overlay or alert-dialog-content is present', () => {
    const viewport = document.createElement('div')
    document.body.appendChild(viewport)

    const overlay = document.createElement('div')
    overlay.setAttribute('data-slot', 'dialog-overlay')
    overlay.setAttribute('data-state', 'open')
    document.body.appendChild(overlay)

    expect(hasOccludingOverlay(viewport, false, false)).toBe(true)

    overlay.setAttribute('data-state', 'closed')
    expect(hasOccludingOverlay(viewport, false, false)).toBe(false)

    const alertDialog = document.createElement('div')
    alertDialog.setAttribute('data-slot', 'alert-dialog-content')
    alertDialog.setAttribute('data-state', 'open')
    document.body.appendChild(alertDialog)

    expect(hasOccludingOverlay(viewport, false, false)).toBe(true)
  })

  it('treats a containing sheet as non-occluding and a foreign sheet as occluding', () => {
    const hostSheet = document.createElement('div')
    hostSheet.setAttribute('data-slot', 'sheet-content')
    hostSheet.setAttribute('data-state', 'open')
    const viewport = document.createElement('div')
    hostSheet.appendChild(viewport)
    document.body.appendChild(hostSheet)

    expect(hasOccludingOverlay(viewport, false, false)).toBe(false)

    const foreignSheet = document.createElement('div')
    foreignSheet.setAttribute('data-slot', 'sheet-content')
    foreignSheet.setAttribute('data-state', 'open')
    document.body.appendChild(foreignSheet)

    expect(hasOccludingOverlay(viewport, false, false)).toBe(true)
  })

  it('checks bounding-box intersection for open dropdown menus', () => {
    const viewport = document.createElement('div')
    viewport.getBoundingClientRect = () => makeRect(600, 80, 500, 700)
    document.body.appendChild(viewport)

    const menu = document.createElement('div')
    menu.setAttribute('data-slot', 'dropdown-menu-content')
    menu.setAttribute('data-state', 'open')
    menu.getBoundingClientRect = () => makeRect(40, 40, 200, 180)
    document.body.appendChild(menu)

    expect(hasOccludingOverlay(viewport, false, false)).toBe(false)

    menu.getBoundingClientRect = () => makeRect(550, 100, 200, 180)
    expect(hasOccludingOverlay(viewport, false, false)).toBe(true)

    // Conservative fallback when viewport element is unavailable.
    expect(hasOccludingOverlay(null, false, false)).toBe(true)
  })

  it('treats intersecting open tooltips and Sonner toasts as occluding', () => {
    const viewport = document.createElement('div')
    viewport.getBoundingClientRect = () => makeRect(600, 80, 500, 700)
    document.body.appendChild(viewport)

    const tooltip = document.createElement('div')
    tooltip.setAttribute('data-slot', 'tooltip-content')
    tooltip.setAttribute('data-state', 'open')
    tooltip.getBoundingClientRect = () => makeRect(620, 90, 120, 32)
    document.body.appendChild(tooltip)
    expect(hasOccludingOverlay(viewport, false, false)).toBe(true)

    tooltip.setAttribute('data-state', 'delayed-open')
    expect(hasOccludingOverlay(viewport, false, false)).toBe(true)

    tooltip.setAttribute('data-state', 'closed')
    expect(hasOccludingOverlay(viewport, false, false)).toBe(false)

    const toast = document.createElement('li')
    toast.setAttribute('data-sonner-toast', '')
    toast.getBoundingClientRect = () => makeRect(800, 700, 300, 60)
    document.body.appendChild(toast)
    expect(hasOccludingOverlay(viewport, false, false)).toBe(true)

    toast.getBoundingClientRect = () => makeRect(20, 700, 300, 60)
    expect(hasOccludingOverlay(viewport, false, false)).toBe(false)
  })
})

describe('BrowserStore', () => {
  const sampleState = (overrides: Partial<BrowserState> = {}): BrowserState => ({
    tabs: [
      {
        id: 'tab-1',
        label: 'browser-tab-1',
        url: 'https://example.com',
        title: 'Example',
        loading: false,
        can_go_back: false,
        can_go_forward: false,
        controlled_by_agent: null,
      },
    ],
    active_tab_id: 'tab-1',
    visible: true,
    agent_paused: false,
    handoff_reason: null,
    panel_requested: false,
    downloads: [],
    state_seq: 1,
    ...overrides,
  })

  it('defaults EMPTY_BROWSER_STATE handoff_reason to null', () => {
    expect(EMPTY_BROWSER_STATE.handoff_reason).toBeNull()
  })

  it('applies state updates and resolves activeTab', () => {
    const store = new BrowserStore()
    const listener = vi.fn()
    const unsubscribe = store.subscribe(listener)

    store.applyState(sampleState())

    expect(store.state.tabs).toHaveLength(1)
    expect(store.activeTab?.id).toBe('tab-1')
    expect(store.openRequests).toBe(0)
    expect(listener).toHaveBeenCalledTimes(1)

    unsubscribe()
  })

  it('bumps openRequests whenever panel_requested is true', () => {
    const store = new BrowserStore()

    store.applyState(sampleState({ panel_requested: false }))
    expect(store.openRequests).toBe(0)

    store.applyState(sampleState({ panel_requested: true }))
    expect(store.openRequests).toBe(1)

    store.applyState(sampleState({ panel_requested: false }))
    expect(store.openRequests).toBe(1)

    store.applyState(sampleState({ panel_requested: true, state_seq: 4 }))
    expect(store.openRequests).toBe(2)
  })

  it('ignores stale out-of-order snapshots with a lower state_seq', () => {
    const store = new BrowserStore()
    store.applyState(sampleState({ active_tab_id: 'tab-2', state_seq: 5 }))
    store.applyState(sampleState({ active_tab_id: 'tab-1', state_seq: 4 }))
    expect(store.state.active_tab_id).toBe('tab-2')
    expect(store.state.state_seq).toBe(5)
  })
})

describe('TopBar redesigned right controls', () => {
  it('renders only context, side panel, and conditional fullscreen toggles with zero visible text', () => {
    const html = renderHtml(TopBar, {
      onToggleLeft: () => {},
      onToggleContext: () => {},
      contextPressed: false,
      onToggleSideExpand: () => {},
      sideExpanded: false,
      onToggleRight: () => {},
      rightPressed: true,
    })

    const iconList = icons(html)
    expect(iconList).toContain('file-text')
    expect(iconList).toContain('maximize')
    expect(iconList).not.toContain('maximize-2')
    expect(iconList).toContain('panel-right-close')
    expect(iconList).not.toContain('globe')
    expect(html).toContain('aria-pressed="true"')
    const groupMatch = html.match(/<div[^>]*role="group"[^>]*>([\s\S]*?)<\/div><\/header>/)
    expect(groupMatch).not.toBeNull()
    expect(visible(groupMatch![1])).toBe('')
  })
})

describe('resolveOmniboxInput', () => {
  it('navigates directly for explicit URLs, domains, and loopback hosts', () => {
    expect(resolveOmniboxInput('https://github.com/AshlarAI/Bricks')).toBe(
      'https://github.com/AshlarAI/Bricks',
    )
    expect(resolveOmniboxInput('example.com')).toBe('https://example.com')
    expect(resolveOmniboxInput('docs.rs/tokio?q=select')).toBe('https://docs.rs/tokio?q=select')
    expect(resolveOmniboxInput('localhost:3000')).toBe('http://localhost:3000')
    expect(resolveOmniboxInput('127.0.0.1:8080/health')).toBe('http://127.0.0.1:8080/health')
    expect(resolveOmniboxInput('[::1]:5173')).toBe('http://[::1]:5173')
    expect(resolveOmniboxInput('about:blank')).toBe('about:blank')
  })

  it('turns plain words, phrases, and search operators into Google searches', () => {
    expect(resolveOmniboxInput('weather')).toBe('https://www.google.com/search?q=weather')
    expect(resolveOmniboxInput('rust tokio select')).toBe(
      'https://www.google.com/search?q=rust%20tokio%20select',
    )
    expect(resolveOmniboxInput('site:github.com bricks')).toBe(
      'https://www.google.com/search?q=site%3Agithub.com%20bricks',
    )
    expect(resolveOmniboxInput('site:github.com')).toBe(
      'https://www.google.com/search?q=site%3Agithub.com',
    )
    expect(resolveOmniboxInput('   ')).toBe('')
  })

  it('passes known dangerous schemes through so backend validation rejects them', () => {
    expect(resolveOmniboxInput('javascript:alert(1)')).toBe('javascript:alert(1)')
    expect(resolveOmniboxInput('file:///etc/passwd')).toBe('file:///etc/passwd')
    expect(resolveOmniboxInput('data:text/html,hi')).toBe('data:text/html,hi')
  })
})

describe('BrowserPanel handoff and agent banner', () => {
  let target: HTMLDivElement
  let mounted: MountedComponent<object> | null = null
  const originalResizeObserver = globalThis.ResizeObserver

  function BrowserPanelHarness() {
    return createElement(TooltipProvider, null, createElement(BrowserPanel))
  }

  const makeState = (overrides: Partial<BrowserState> = {}): BrowserState => ({
    tabs: [
      {
        id: 'tab-1',
        label: 'browser-tab-1',
        url: 'https://example.com',
        title: 'Example',
        loading: false,
        can_go_back: false,
        can_go_forward: false,
        controlled_by_agent: null,
      },
    ],
    active_tab_id: 'tab-1',
    visible: true,
    agent_paused: false,
    handoff_reason: null,
    panel_requested: false,
    downloads: [],
    state_seq: 100,
    ...overrides,
  })

  beforeEach(() => {
    setLanguage('en')
    ipcMocks.invoke.mockReset()
    ipcMocks.invoke.mockImplementation(async (cmd: string) => {
      if (cmd === 'browser_tabs_state') return browser.state
      if (cmd === 'browser_agent_resume') {
        return makeState({
          agent_paused: false,
          handoff_reason: null,
          state_seq: (browser.state.state_seq ?? 0) + 1,
        })
      }
      return makeState()
    })
    if (!globalThis.ResizeObserver) {
      globalThis.ResizeObserver = class {
        observe() {}
        unobserve() {}
        disconnect() {}
      } as unknown as typeof ResizeObserver
    }
    target = document.createElement('div')
    document.body.appendChild(target)
  })

  afterEach(() => {
    mounted?.unmount()
    mounted = null
    target.remove()
    browser.state = { ...EMPTY_BROWSER_STATE }
    setLanguage('fr')
    globalThis.ResizeObserver = originalResizeObserver
  })

  it('renders the handoff banner with reason and resume action when handoff_reason is set', async () => {
    const reason = 'Complete two-factor authentication to continue'
    browser.applyState(makeState({ handoff_reason: reason, agent_paused: true, state_seq: 101 }))

    mounted = mountReact(BrowserPanelHarness, { target })
    await tickReact()

    const alert = target.querySelector('[data-slot="alert"]')
    expect(alert).not.toBeNull()
    expect(alert?.textContent).toContain('Human handoff')
    expect(alert?.textContent).toContain(reason)

    flushReact(() => setLanguage('fr'))
    expect(alert?.textContent).toContain('Relais humain demandé')
    expect(alert?.textContent).toContain('Reprendre l’agent')

    const resumeButton = [...alert!.querySelectorAll('button')].find((b) =>
      b.textContent?.includes('Reprendre l’agent'),
    ) as HTMLButtonElement | undefined
    expect(resumeButton).toBeDefined()

    flushReact(() => resumeButton?.click())
    await tickReact()
    expect(ipcMocks.invoke).toHaveBeenCalledWith('browser_agent_resume', undefined)
    expect(target.querySelector('[data-slot="alert"]')).toBeNull()
  })

  it('shows the handoff banner even when agent_paused is false and controlled_by_agent is null', async () => {
    browser.applyState(
      makeState({
        handoff_reason: 'Solve the login prompt manually',
        agent_paused: false,
        state_seq: 102,
      }),
    )

    mounted = mountReact(BrowserPanelHarness, { target })
    await tickReact()

    const alert = target.querySelector('[data-slot="alert"]')
    expect(alert).not.toBeNull()
    expect(alert?.textContent).toContain('Human handoff')
    expect(alert?.textContent).toContain('Solve the login prompt manually')
  })

  it('preserves the compact agent banner when handoff_reason is null or empty', async () => {
    browser.applyState(
      makeState({
        handoff_reason: '',
        agent_paused: false,
        tabs: [
          {
            id: 'tab-1',
            label: 'browser-tab-1',
            url: 'https://example.com',
            title: 'Example',
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            controlled_by_agent: 'agent-1',
          },
        ],
        state_seq: 103,
      }),
    )

    mounted = mountReact(BrowserPanelHarness, { target })
    await tickReact()

    expect(target.querySelector('[data-slot="alert"]')).toBeNull()
    expect(target.textContent).toContain('Controlled by agent')
    expect(target.textContent).toContain('Pause agent')
    expect(target.textContent).not.toContain('Human handoff')
  })
})

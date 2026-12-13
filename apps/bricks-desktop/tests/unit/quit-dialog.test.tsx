// @vitest-environment happy-dom
// Unified quit/close confirmation: DesktopEvent::QuitRequested updates the app
// store, QuitDialog renders active runs, open terminals (1 vs N), or both in
// English and French, and root wiring lives in App.tsx while /quit calls appRequestQuit.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { flushReact, mountReact, tickReact, type MountedComponent } from './react-test-utils'
import type { QuitPrompt } from '../../src/lib/state/app'

const ipc = vi.hoisted(() => ({
  invoke: vi.fn(),
  channel: null as { onmessage: ((event: unknown) => void) | null } | null,
}))

vi.mock('@tauri-apps/api/core', () => {
  class Channel {
    onmessage: ((event: unknown) => void) | null = null
    constructor() {
      ipc.channel = this
    }
  }
  return { Channel, invoke: (cmd: string, args?: unknown) => ipc.invoke(cmd, args) }
})

vi.mock('@tauri-apps/api/dialog', () => ({ open: vi.fn() }))

type AppModule = typeof import('../../src/lib/state/app')
type QuitDialogModule = typeof import('../../src/lib/features/commands/QuitDialog')
type I18nModule = typeof import('$lib/i18n/i18n')

let app: AppModule['app']
let QuitDialog: QuitDialogModule['QuitDialog']
let setLanguage: I18nModule['setLanguage']

async function defaultInvoke(cmd: string): Promise<unknown> {
  switch (cmd) {
    case 'events_subscribe':
      return 'sub-1'
    case 'events_unsubscribe':
    case 'app_quit':
    case 'app_request_quit':
    case 'prefs_set':
      return undefined
    case 'app_info':
      return { version: 'test', platform: 'macos' }
    case 'prefs_get':
      return { theme: 'system', language: 'en', last_project_id: null, last_session_id: null }
    case 'projects_list':
    case 'models_list':
      return []
    case 'update_state':
      return { phase: 'idle' }
    default:
      return undefined
  }
}

describe('app store quit_requested handling', () => {
  beforeEach(async () => {
    vi.resetModules()
    ipc.channel = null
    ipc.invoke.mockReset()
    ipc.invoke.mockImplementation(defaultInvoke)
    ;({ app } = await import('../../src/lib/state/app'))
  })

  it('stores quitPrompt on quit_requested event, notifies subscribers, and clears on clearQuitPrompt', async () => {
    await app.init()
    expect(ipc.channel?.onmessage).toBeTypeOf('function')
    expect(app.quitPrompt).toBeNull()

    const listener = vi.fn()
    const unsub = app.subscribe(listener)

    ipc.channel?.onmessage?.({
      kind: 'quit_requested',
      runs: ['Build release', 'Fix tests'],
      active_terminals: 2,
      updating: false,
    })

    expect(app.quitPrompt).toEqual({
      runs: ['Build release', 'Fix tests'],
      activeTerminals: 2,
      updating: false,
    })
    expect(listener).toHaveBeenCalledTimes(1)

    app.clearQuitPrompt()
    expect(app.quitPrompt).toBeNull()
    expect(listener).toHaveBeenCalledTimes(2)

    // Calling clearQuitPrompt again when already null is a no-op.
    app.clearQuitPrompt()
    expect(listener).toHaveBeenCalledTimes(2)
    unsub()
  })
})

describe('QuitDialog rendering and actions', () => {
  let target: HTMLDivElement
  let mounted: MountedComponent<{ prompt: QuitPrompt | null; onClose: () => void }> | null = null

  beforeEach(async () => {
    vi.resetModules()
    ipc.invoke.mockReset()
    ipc.invoke.mockImplementation(defaultInvoke)
    ;({ setLanguage } = await import('$lib/i18n/i18n'))
    setLanguage('en')
    ;({ app } = await import('../../src/lib/state/app'))
    ;({ QuitDialog } = await import('../../src/lib/features/commands/QuitDialog'))
    target = document.createElement('div')
    document.body.appendChild(target)
  })

  afterEach(() => {
    mounted?.unmount()
    mounted = null
    target.remove()
    setLanguage('fr')
  })

  it('renders nothing in dialog when prompt is null', () => {
    mounted = mountReact(QuitDialog, { target, props: { prompt: null, onClose: () => {} } })
    expect(document.body.querySelector('[role="alertdialog"]')).toBeNull()
  })

  it('renders active runs only as a concise notice without listing conversation titles', () => {
    mounted = mountReact(QuitDialog, {
      target,
      props: { prompt: { runs: ['Refactor UI', ''], activeTerminals: 0, updating: false }, onClose: () => {} },
    })
    const dialog = document.body.querySelector('[role="alertdialog"]')
    expect(dialog).not.toBeNull()
    expect(dialog?.textContent).toContain('Quit Bricks?')
    expect(dialog?.textContent).toContain('A generation is running.')
    expect(dialog?.querySelector('ul')).toBeNull()

    flushReact(() => setLanguage('fr'))
    expect(dialog?.textContent).toContain('Quitter Bricks ?')
    expect(dialog?.textContent).toContain('Une génération est en cours.')
  })

  it('renders singular and plural open terminals alone in English and French', () => {
    mounted = mountReact(QuitDialog, {
      target,
      props: { prompt: { runs: [], activeTerminals: 1, updating: false }, onClose: () => {} },
    })
    expect(document.body.querySelector('[role="alertdialog"]')?.textContent).toContain('1 terminal is still open.')
    expect(document.body.querySelector('[role="alertdialog"] ul')).toBeNull()

    mounted.rerender({ prompt: { runs: [], activeTerminals: 3, updating: false } })
    expect(document.body.querySelector('[role="alertdialog"]')?.textContent).toContain('3 terminals are still open.')

    flushReact(() => setLanguage('fr'))
    expect(document.body.querySelector('[role="alertdialog"]')?.textContent).toContain('Quitter Bricks ?')
    expect(document.body.querySelector('[role="alertdialog"]')?.textContent).toContain('3 terminaux sont encore ouverts.')

    mounted.rerender({ prompt: { runs: [], activeTerminals: 1, updating: false } })
    expect(document.body.querySelector('[role="alertdialog"]')?.textContent).toContain('1 terminal est encore ouvert.')
  })

  it('renders combined runs and open terminals in English and French', () => {
    mounted = mountReact(QuitDialog, {
      target,
      props: { prompt: { runs: ['Agent task'], activeTerminals: 2, updating: false }, onClose: () => {} },
    })
    const dialog = document.body.querySelector('[role="alertdialog"]')
    expect(dialog?.textContent).toContain('A generation is running, and 2 terminals are still open.')
    expect(dialog?.querySelector('ul')).toBeNull()

    flushReact(() => setLanguage('fr'))
    expect(dialog?.textContent).toContain(
      'Une génération est en cours, et 2 terminaux sont encore ouverts.',
    )
  })

  it('renders update-in-progress notice without Quit action in English and French', () => {
    const onClose = vi.fn()
    mounted = mountReact(QuitDialog, {
      target,
      props: { prompt: { runs: [], activeTerminals: 0, updating: true }, onClose },
    })
    const dialog = document.body.querySelector('[role="alertdialog"]')
    expect(dialog?.textContent).toContain('An update is currently being installed.')
    const buttons = [...document.body.querySelectorAll('[role="alertdialog"] button')]
    expect(buttons.map((b) => b.textContent)).toEqual(['Stay'])

    flushReact(() => setLanguage('fr'))
    expect(dialog?.textContent).toContain('Une mise à jour est en cours d’installation.')
    expect(buttons.map((b) => b.textContent)).toEqual(['Rester'])

    flushReact(() => (buttons[0] as HTMLButtonElement).click())
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it('calls appQuit on Quit button click and onClose on Stay button click', async () => {
    const onClose = vi.fn()
    mounted = mountReact(QuitDialog, {
      target,
      props: { prompt: { runs: [], activeTerminals: 1, updating: false }, onClose },
    })
    const buttons = [...document.body.querySelectorAll('[role="alertdialog"] button')]
    const stayButton = buttons.find((b) => b.textContent === 'Stay') as HTMLButtonElement
    const quitButton = buttons.find((b) => b.textContent === 'Quit') as HTMLButtonElement
    expect(stayButton).toBeDefined()
    expect(quitButton).toBeDefined()

    flushReact(() => stayButton.click())
    expect(onClose).toHaveBeenCalledTimes(1)

    flushReact(() => quitButton.click())
    await tickReact()
    expect(ipc.invoke).toHaveBeenCalledWith('app_quit', undefined)
  })

  it('reports error and closes when appQuit fails', async () => {
    ipc.invoke.mockImplementation(async (cmd: string) => {
      if (cmd === 'app_quit') throw { code: 'io', message: 'quit failed' }
      return defaultInvoke(cmd)
    })
    const onClose = vi.fn()
    mounted = mountReact(QuitDialog, {
      target,
      props: { prompt: { runs: ['Run 1'], activeTerminals: 0, updating: false }, onClose },
    })
    const buttons = [...document.body.querySelectorAll('[role="alertdialog"] button')]
    const quitButton = buttons.find((b) => b.textContent === 'Quit') as HTMLButtonElement

    flushReact(() => quitButton.click())
    await tickReact()
    expect(app.lastError?.message).toBe('quit failed')
    expect(onClose).toHaveBeenCalled()
  })
})

describe('QuitDialog root wiring and Composer /quit delegation', () => {
  it('mounts QuitDialog at root in App.tsx and delegates /quit to appRequestQuit in Composer.tsx', () => {
    const appSource = readFileSync(resolve(import.meta.dirname, '../../src/App.tsx'), 'utf8')
    const composerSource = readFileSync(
      resolve(import.meta.dirname, '../../src/lib/features/composer/Composer.tsx'),
      'utf8',
    )
    const clientSource = readFileSync(resolve(import.meta.dirname, '../../src/lib/ipc/client.ts'), 'utf8')

    expect(clientSource).toContain("export const appRequestQuit = () => call<void>('app_request_quit')")
    expect(appSource).toContain('<QuitDialog prompt={quitPrompt} onClose={() => app.clearQuitPrompt()} />')
    expect(composerSource).toContain('await appRequestQuit()')
    expect(composerSource).not.toContain('QuitDialog')
    expect(composerSource).not.toContain('quitRuns')
  })
})

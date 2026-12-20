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

const dialogMocks = vi.hoisted(() => ({
  confirm: vi.fn(async (_message: string, _options?: unknown) => false),
  message: vi.fn(async (_message: string, _options?: unknown) => undefined),
}))

vi.mock('@tauri-apps/api/dialog', () => ({
  open: vi.fn(),
  confirm: (msg: string, opts?: unknown) => dialogMocks.confirm(msg, opts),
  message: (msg: string, opts?: unknown) => dialogMocks.message(msg, opts),
}))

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
    dialogMocks.confirm.mockReset()
    dialogMocks.confirm.mockResolvedValue(false)
    dialogMocks.message.mockReset()
    dialogMocks.message.mockResolvedValue(undefined)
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

  it('opens no native dialog when prompt is null', async () => {
    mounted = mountReact(QuitDialog, { target, props: { prompt: null, onClose: () => {} } })
    await tickReact()
    expect(dialogMocks.confirm).not.toHaveBeenCalled()
    expect(dialogMocks.message).not.toHaveBeenCalled()
    expect(document.body.querySelector('[role="alertdialog"]')).toBeNull()
  })

  it('opens native confirm for active runs in English and French', async () => {
    const onClose = vi.fn()
    mounted = mountReact(QuitDialog, {
      target,
      props: { prompt: { runs: ['Refactor UI', ''], activeTerminals: 0, updating: false }, onClose },
    })
    await tickReact()
    expect(dialogMocks.confirm).toHaveBeenCalledWith(
      'A generation is running.',
      expect.objectContaining({ title: 'Quit Bricks?', kind: 'warning', okLabel: 'Quit', cancelLabel: 'Stay' }),
    )
    expect(onClose).toHaveBeenCalledTimes(1)

    mounted.unmount()
    dialogMocks.confirm.mockClear()
    setLanguage('fr')
    mounted = mountReact(QuitDialog, {
      target,
      props: { prompt: { runs: ['Refactor UI'], activeTerminals: 0, updating: false }, onClose },
    })
    await tickReact()
    expect(dialogMocks.confirm).toHaveBeenCalledWith(
      'Une génération est en cours.',
      expect.objectContaining({ title: 'Quitter Bricks ?', kind: 'warning', okLabel: 'Quitter', cancelLabel: 'Rester' }),
    )
  })

  it('uses singular and plural messages for open terminals alone', async () => {
    mounted = mountReact(QuitDialog, {
      target,
      props: { prompt: { runs: [], activeTerminals: 1, updating: false }, onClose: () => {} },
    })
    await tickReact()
    expect(dialogMocks.confirm).toHaveBeenLastCalledWith(
      '1 terminal is still open.',
      expect.objectContaining({ title: 'Quit Bricks?' }),
    )

    mounted.unmount()
    mounted = mountReact(QuitDialog, {
      target,
      props: { prompt: { runs: [], activeTerminals: 3, updating: false }, onClose: () => {} },
    })
    await tickReact()
    expect(dialogMocks.confirm).toHaveBeenLastCalledWith(
      '3 terminals are still open.',
      expect.objectContaining({ title: 'Quit Bricks?' }),
    )

    mounted.unmount()
    setLanguage('fr')
    mounted = mountReact(QuitDialog, {
      target,
      props: { prompt: { runs: [], activeTerminals: 3, updating: false }, onClose: () => {} },
    })
    await tickReact()
    expect(dialogMocks.confirm).toHaveBeenLastCalledWith(
      '3 terminaux sont encore ouverts.',
      expect.objectContaining({ title: 'Quitter Bricks ?' }),
    )

    mounted.unmount()
    mounted = mountReact(QuitDialog, {
      target,
      props: { prompt: { runs: [], activeTerminals: 1, updating: false }, onClose: () => {} },
    })
    await tickReact()
    expect(dialogMocks.confirm).toHaveBeenLastCalledWith(
      '1 terminal est encore ouvert.',
      expect.objectContaining({ title: 'Quitter Bricks ?' }),
    )
  })

  it('combines runs and open terminals in English and French', async () => {
    mounted = mountReact(QuitDialog, {
      target,
      props: { prompt: { runs: ['Agent task'], activeTerminals: 2, updating: false }, onClose: () => {} },
    })
    await tickReact()
    expect(dialogMocks.confirm).toHaveBeenLastCalledWith(
      'A generation is running, and 2 terminals are still open.',
      expect.objectContaining({ title: 'Quit Bricks?' }),
    )

    mounted.unmount()
    setLanguage('fr')
    mounted = mountReact(QuitDialog, {
      target,
      props: { prompt: { runs: ['Agent task'], activeTerminals: 2, updating: false }, onClose: () => {} },
    })
    await tickReact()
    expect(dialogMocks.confirm).toHaveBeenLastCalledWith(
      'Une génération est en cours, et 2 terminaux sont encore ouverts.',
      expect.objectContaining({ title: 'Quitter Bricks ?' }),
    )
  })

  it('opens blocking native message without Quit action when updating', async () => {
    const onClose = vi.fn()
    mounted = mountReact(QuitDialog, {
      target,
      props: { prompt: { runs: [], activeTerminals: 0, updating: true }, onClose },
    })
    await tickReact()
    expect(dialogMocks.confirm).not.toHaveBeenCalled()
    expect(dialogMocks.message).toHaveBeenCalledWith(
      'An update is currently being installed. Please wait until it finishes before quitting.',
      expect.objectContaining({ title: 'Quit Bricks?', kind: 'warning', okLabel: 'Stay' }),
    )
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it('calls appQuit only when native confirm returns true and closes afterward', async () => {
    dialogMocks.confirm.mockResolvedValueOnce(false)
    const onClose = vi.fn()
    mounted = mountReact(QuitDialog, {
      target,
      props: { prompt: { runs: [], activeTerminals: 1, updating: false }, onClose },
    })
    await tickReact()
    expect(ipc.invoke).not.toHaveBeenCalledWith('app_quit', undefined)
    expect(onClose).toHaveBeenCalledTimes(1)

    mounted.unmount()
    dialogMocks.confirm.mockResolvedValueOnce(true)
    mounted = mountReact(QuitDialog, {
      target,
      props: { prompt: { runs: [], activeTerminals: 1, updating: false }, onClose },
    })
    await tickReact()
    expect(ipc.invoke).toHaveBeenCalledWith('app_quit', undefined)
    expect(onClose).toHaveBeenCalledTimes(2)
  })

  it('reports error and closes when appQuit fails', async () => {
    dialogMocks.confirm.mockResolvedValueOnce(true)
    ipc.invoke.mockImplementation(async (cmd: string) => {
      if (cmd === 'app_quit') throw { code: 'io', message: 'quit failed' }
      return defaultInvoke(cmd)
    })
    const onClose = vi.fn()
    mounted = mountReact(QuitDialog, {
      target,
      props: { prompt: { runs: ['Run 1'], activeTerminals: 0, updating: false }, onClose },
    })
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

// Root: wires the shell, router, global state, and the four main views (`home`, `sessions`, `session`, `settings`).
// Owner: orchestrator.
import { useCallback, useEffect, useRef, useState } from 'react'
import { AnimatePresence, motion } from 'motion/react'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { toast } from 'sonner'
import { t, useLanguage } from '$lib/i18n/i18n'
import { Toaster } from '$lib/components/ui/sonner'
import { TooltipProvider } from '$lib/components/ui/tooltip'
import AppShell from '$lib/layout/AppShell'
import TopBar from '$lib/layout/TopBar'
import WindowControls from '$lib/layout/WindowControls'
import EmptyState from '$lib/layout/EmptyState'
import StartSplash from '$lib/layout/StartSplash'
import { LAYOUT_DEFAULTS, LAYOUT_LIMITS } from '$lib/layout/constants'
import type { ShellLayout } from '$lib/layout/types'
import { blockReload } from '$lib/layout/reload'
import { installDropNavigationBlocker } from '$lib/layout/drop'
import { installZoomBlocker } from '$lib/layout/zoom'
import { initTheme, setTheme, theme, useTheme } from '$lib/theme/theme'
import { appIconShow, errorMessage, keepAwakeSet } from '$lib/ipc/client'
import { keepAwakeWanted } from '$lib/state/keepAwake'
import { app, useApp } from '$lib/state/app'
import { useConversation } from '$lib/state/conversation'
import { useBrowser } from '$lib/state/browser'
import { useReader } from '$lib/state/reader'
import { conversationHistory } from '$lib/state/history'
import { router, useRouter } from '$lib/state/router'
import { ui, useUi } from '$lib/state/ui'
import HomePage from '$lib/features/home/HomePage'
import SessionsPage from '$lib/features/sessions/SessionsPage'
import SessionPage from '$lib/features/conversation/SessionPage'
import SettingsPage from '$lib/features/settings/SettingsPage'
import RightSidebar from '$lib/features/sidepanel/RightSidebar'
import PlusMenu from '$lib/features/context/PlusMenu'
import UpdateDialog from '$lib/features/updates/UpdateDialog'
import FolderMissingDialog from '$lib/features/navigation/FolderMissingDialog'
import CreateProjectDialog from '$lib/features/projects/CreateProjectDialog'
import QuitDialog from '$lib/features/commands/QuitDialog'
import InspectorHost from '$lib/features/commands/InspectorHost'

/** Follows the window's full-screen state; a no-op outside Tauri. */
function watchFullscreen(onChange: (fullscreen: boolean) => void): Promise<() => void> {
  try {
    const appWindow = getCurrentWindow()
    let disposed = false
    let timers: number[] = []

    const clearTimers = () => {
      for (const id of timers) window.clearTimeout(id)
      timers = []
    }

    const sync = () => {
      appWindow.isFullscreen().then(
        (value) => {
          if (!disposed) onChange(value)
        },
        () => {},
      )
    }

    const scheduleSync = () => {
      if (disposed) return
      sync()
      clearTimers()
      for (const delay of [150, 450, 900]) {
        timers.push(window.setTimeout(sync, delay))
      }
    }

    scheduleSync()
    window.addEventListener('resize', scheduleSync)
    document.addEventListener('visibilitychange', scheduleSync)

    return Promise.all([
      appWindow.onResized(scheduleSync).catch(() => () => {}),
      appWindow.onFocusChanged(scheduleSync).catch(() => () => {}),
    ]).then(([unlistenResize, unlistenFocus]) => () => {
      disposed = true
      clearTimers()
      window.removeEventListener('resize', scheduleSync)
      document.removeEventListener('visibilitychange', scheduleSync)
      unlistenResize()
      unlistenFocus()
    })
  } catch {
    return Promise.resolve(() => {})
  }
}

export function App() {
  useLanguage()
  const { resolved: resolvedTheme } = useTheme()
  const route = useRouter((s) => s.route)

  const ready = useApp((s) => s.ready)
  const startError = useApp((s) => s.startError)
  const platform = useApp((s) => s.info?.platform)
  const appIcon = useApp((s) => s.prefs.app_icon)
  const keepAwakePref = useApp((s) => s.prefs.keep_awake)
  const hasActiveRuns = useApp((s) => s.hasActiveRuns)
  const currentSessionId = useApp((s) => s.currentSessionId)
  const current = useApp((s) => s.current)
  const rightView = useApp((s) => s.rightView)
  const lastError = useApp((s) => s.lastError)
  const quitPrompt = useApp((s) => s.quitPrompt)

  const currentKeepAwake = useConversation(current, (c) => c.keepAwake) ?? false
  const currentRunning = useConversation(current, (c) => c.running) ?? false
  const updateDialogOpen = useUi((s) => s.updateDialogOpen)
  const rightOpen = useUi((s) => s.rightOpen)
  const rightOverlayOpen = useUi((s) => s.rightOverlayOpen)
  const rightExpanded = useUi((s) => s.rightExpanded)

  const openRequests = useReader((s) => s.openRequests)
  const browserOpenRequests = useBrowser((s) => s.openRequests)

  const [rightWidth, setRightWidth] = useState<number>(LAYOUT_DEFAULTS.rightWidth)
  const [splashDone, setSplashDone] = useState(false)
  const [shellCleared, setShellCleared] = useState(false)
  // macOS draws its window buttons over the top bar, except in full screen.
  const [fullscreen, setFullscreen] = useState(false)
  const systemButtons = platform === 'macos' && !fullscreen
  const winControls = platform === 'windows' ? <WindowControls divider={false} /> : undefined

  // Production reload shortcut blocker.
  useEffect(() => {
    if (!import.meta.env.PROD) return
    window.addEventListener('keydown', blockReload)
    return () => window.removeEventListener('keydown', blockReload)
  }, [])

  // Disable webview zooming (pinch-to-zoom, Ctrl/Cmd+wheel, and zoom shortcuts).
  useEffect(() => installZoomBlocker(), [])

  useEffect(() => installDropNavigationBlocker(), [])

  // Startup lifecycle.
  const revealedRef = useRef(false)
  const revealWindow = useCallback(() => {
    if (revealedRef.current) return
    revealedRef.current = true
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        try {
          void getCurrentWindow().show().catch(() => {})
        } catch {
          // No-op outside Tauri.
        }
      })
    })
  }, [])

  useEffect(() => {
    const disposeTheme = initTheme(theme.mode)
    const unlistenResize = watchFullscreen(setFullscreen)
    const fallbackTimer = window.setTimeout(revealWindow, 500)
    void app.init().then(() => {
      const p = app.prefs
      setTheme(p.theme)
      setRightWidth(p.right_width)
    })
    return () => {
      window.clearTimeout(fallbackTimer)
      disposeTheme()
      void unlistenResize.then((unlisten) => unlisten())
      void app.dispose()
    }
  }, [revealWindow])

  useEffect(() => {
    if (ready) revealWindow()
  }, [ready, revealWindow])

  // Sync conversation history and router when a session opens or is created.
  useEffect(() => {
    conversationHistory.visit(currentSessionId)
    router.syncCurrentSession(currentSessionId)
  }, [currentSessionId])

  // The Dock icon: the chosen one, or the one of the mode on screen.
  useEffect(() => {
    if (!ready) return
    const dark = appIcon === 'dark' || (appIcon === 'aligned' && resolvedTheme === 'dark')
    appIconShow(dark).catch(() => {})
  }, [ready, appIcon, resolvedTheme])

  // Close sub-agent branch and reset right sidebar visibility when switching conversations.
  const branchSessionRef = useRef<string | null>(null)
  useEffect(() => {
    const id = current?.sessionId ?? null
    if (id !== branchSessionRef.current) {
      branchSessionRef.current = id
      ui.closeAgent()
      ui.hideRightPanel()
    }
  }, [current])

  // Keep computer awake while preference or an active run requests it.
  const keptAwakeRef = useRef(false)
  useEffect(() => {
    if (!ready) return
    const wanted = keepAwakeWanted(keepAwakePref, app.conversations.values())
    if (wanted === keptAwakeRef.current) return
    keptAwakeRef.current = wanted
    keepAwakeSet(wanted).catch((e) => {
      keptAwakeRef.current = !wanted
      toast.error(errorMessage(e))
    })
  }, [ready, keepAwakePref, hasActiveRuns, currentKeepAwake, currentRunning])

  useEffect(() => {
    if (lastError) toast.error(lastError.message)
  }, [lastError])

  // Reveal the right sidebar automatically when an active tool/agent view is selected.
  const isActiveSideView =
    rightView === 'changes' ||
    rightView === 'reader' ||
    rightView === 'terminal' ||
    rightView === 'browser' ||
    rightView === 'side-question' ||
    rightView === 'subagent'

  useEffect(() => {
    if (!isActiveSideView) return
    if (route === 'session') {
      ui.openRightPanel()
    } else {
      ui.setRightAttention(true)
    }
  }, [rightView, isActiveSideView, route])

  useEffect(() => {
    if (!rightOpen || !isActiveSideView) {
      ui.setRightExpanded(false)
    }
  }, [rightOpen, isActiveSideView])

  // Opening a file from a summary or edit shows the reader.
  useEffect(() => {
    if (openRequests > 0) {
      app.setRightView('reader')
      if (router.route === 'session') ui.openRightPanel()
      else ui.setRightAttention(true)
    }
  }, [openRequests])

  // Agent browser automation requests automatically reveal the Browser view.
  useEffect(() => {
    if (browserOpenRequests > 0) {
      app.setRightView('browser')
      if (router.route === 'session') ui.openRightPanel()
      else ui.setRightAttention(true)
    }
  }, [browserOpenRequests])

  const onLayoutChange = useCallback((l: ShellLayout) => {
    app.setPrefs({
      right_open: l.rightOpen,
      terminal_open: false,
      right_width: Math.round(l.rightWidth),
      terminal_ratio: l.terminalRatio,
    })
  }, [])

  const handleToggleRight = useCallback(() => {
    if (router.route !== 'session') return
    ui.toggleRightPanel()
  }, [])

  // Right-panel sidebar and conversation header controls (PlusMenu + panel toggle) belong
  // strictly to an active conversation route (new, resumed, or opened from Sessions).
  const showSessionControls = route === 'session'

  const centerView =
    route === 'home' ? (
      <HomePage />
    ) : route === 'sessions' ? (
      <SessionsPage />
    ) : route === 'settings' ? (
      <SettingsPage />
    ) : (
      <SessionPage />
    )

  const showSplash = !startError && (!ready || !splashDone)
  const handleSplashDone = useCallback(() => setSplashDone(true), [])

  const shellContent = startError ? (
    <div className="flex h-screen flex-col bg-background">
      {platform === 'windows' && (
        <div data-tauri-drag-region className="flex h-11 shrink-0 items-center justify-end pr-2">
          <WindowControls divider={false} />
        </div>
      )}
      <div className="grid flex-1 place-items-center p-6">
        <EmptyState title={t('app.bricksCouldNotStart')} description={startError} />
      </div>
    </div>
  ) : (
    <AppShell
      overlayTopbar={route === 'home'}
      rightOpen={showSessionControls && rightOpen}
      onRightOpenChange={(open) => ui.setRightOpen(open)}
      rightOverlayOpen={showSessionControls && rightOverlayOpen}
      onRightOverlayOpenChange={(open) => ui.setRightOverlayOpen(open)}
      rightExpanded={showSessionControls && rightExpanded}
      rightDivider={rightView !== 'context'}
      rightWidth={rightWidth}
      onRightWidthChange={setRightWidth}
      rightMaxWidth={LAYOUT_LIMITS.rightMax}
      onLayoutChange={onLayoutChange}
      topbar={(controls) => (
        <TopBar
          systemButtons={systemButtons}
          windowControls={winControls}
          rightPressed={controls.rightPressed}
          onToggleRight={showSessionControls ? handleToggleRight : undefined}
          trailing={showSessionControls ? <PlusMenu /> : null}
        />
      )}
      center={centerView}
      right={showSessionControls ? <RightSidebar /> : undefined}
    />
  )

  return (
    <TooltipProvider>
      {ready &&
        (shellCleared || startError ? (
          shellContent
        ) : (
          <motion.div
            className="h-screen w-full"
            initial={{ opacity: 0 }}
            animate={showSplash ? { opacity: 0 } : { opacity: 1 }}
            transition={{ duration: 0.45, ease: [0.22, 1, 0.36, 1] }}
            onAnimationComplete={() => {
              if (!showSplash) setShellCleared(true)
            }}
          >
            {shellContent}
          </motion.div>
        ))}
      <AnimatePresence>
        {showSplash && (
          <motion.div
            key="bricks-start-splash"
            exit={{ opacity: 0, scale: 1.03 }}
            transition={{ duration: 0.5, ease: [0.22, 1, 0.36, 1] }}
            className="fixed inset-0 z-50"
          >
            <StartSplash onReady={revealWindow} onSequenceDone={handleSplashDone} />
          </motion.div>
        )}
      </AnimatePresence>
      <UpdateDialog open={updateDialogOpen} onOpenChange={(open) => ui.setUpdateDialogOpen(open)} />
      <FolderMissingDialog />
      <CreateProjectDialog />
      <QuitDialog prompt={quitPrompt} onClose={() => app.clearQuitPrompt()} />
      <InspectorHost />
      <Toaster richColors />
    </TooltipProvider>
  )
}

export default App

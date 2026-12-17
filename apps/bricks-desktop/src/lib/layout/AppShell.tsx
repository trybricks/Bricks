import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react'
import {
  useGroupRef,
  type GroupImperativeHandle,
  type Layout,
  type LayoutChangedMeta,
} from 'react-resizable-panels'
import { useUi } from '$lib/state/ui'
import { t, useLanguage } from '$lib/i18n/i18n'
import { ResizableHandle, ResizablePanel, ResizablePanelGroup } from '$lib/components/ui/resizable'
import { Sheet, SheetContent, SheetTitle } from '$lib/components/ui/sheet'
import TopBar from './TopBar'
import {
  LAYOUT_DEFAULTS,
  LAYOUT_LIMITS,
  TERMINAL_RATIO,
  WIDE_BREAKPOINT,
  layoutModeFor,
} from './constants'
import { fitSidebars, toPercent, toPx } from './geometry'
import type { ShellControls, ShellLayout } from './types'
import { cn } from '$lib/utils'

/** Opening and closing the right side panel: 200 ms, linear. */
const SIDE_ANIMATION_MS = 200

export interface AppShellProps {
  /** @deprecated Left navigation column removed; kept optional for Wave 1 compat. */
  left?: ReactNode
  /** Main viewport column. Always mounted, so its state survives right-panel toggles. */
  center: ReactNode
  /** Right side panel column (inline at >= 1200px, Sheet overlay below). */
  right?: ReactNode
  /** Top bar. Receives the toggle controls; defaults to a plain TopBar with those toggles. */
  topbar?: (controls: ShellControls) => ReactNode
  /** @deprecated Left panel removed; kept optional for Wave 1 compat. */
  leftOpen?: boolean
  /** @deprecated Left panel removed; kept optional for Wave 1 compat. */
  onLeftOpenChange?: (open: boolean) => void
  /** User preference for right side panel visibility. Automatic collapses never change this. */
  rightOpen?: boolean
  onRightOpenChange?: (open: boolean) => void
  /** Controlled overlay Sheet visibility for the right panel in < 1200px modes. */
  rightOverlayOpen?: boolean
  onRightOverlayOpenChange?: (open: boolean) => void
  /** When true, the right side panel expands to replace the central area completely. */
  rightExpanded?: boolean
  /** When false, hides the visible 1px vertical divider between center and right panel. */
  rightDivider?: boolean
  /** @deprecated Left panel removed; kept optional for Wave 1 compat. */
  leftWidth?: number
  /** @deprecated Left panel removed; kept optional for Wave 1 compat. */
  onLeftWidthChange?: (width: number) => void
  /** Preferred inline width of the right panel, in px. */
  rightWidth?: number
  onRightWidthChange?: (width: number) => void
  /** Maximum inline width of the right panel, in px (defaults to `LAYOUT_LIMITS.rightMax`). */
  rightMaxWidth?: number
  /** Floats the top bar over `center` instead of reserving vertical flow space (used on Home with full-bleed Galaxy). */
  overlayTopbar?: boolean
  /** Called after the user resizes or toggles a pane (debounced ~300 ms). Not called for automatic changes. */
  onLayoutChange?: (layout: ShellLayout) => void
}

function applyLayout(group: GroupImperativeHandle | null, targets: Layout): void {
  if (!group) return
  const keys = Object.keys(targets)
  if (keys.length === 0) return
  try {
    const current = group.getLayout()
    const currentKeys = Object.keys(current)
    const same =
      currentKeys.length === keys.length &&
      keys.every((key) => key in current && Math.abs((current[key] ?? 0) - targets[key]) < 0.1)
    if (!same) group.setLayout(targets)
  } catch {
    // Panel mount/unmount mid-frame can throw before registration completes.
  }
}

export function AppShell({
  center,
  right,
  topbar,
  leftOpen: leftOpenProp = false,
  rightOpen: rightOpenProp,
  onRightOpenChange,
  rightOverlayOpen: rightOverlayOpenProp,
  onRightOverlayOpenChange,
  rightExpanded = false,
  rightDivider = true,
  leftWidth: leftWidthProp = LAYOUT_DEFAULTS.leftWidth,
  rightWidth: rightWidthProp,
  onRightWidthChange,
  rightMaxWidth = LAYOUT_LIMITS.rightMax,
  overlayTopbar = false,
  onLayoutChange,
}: AppShellProps) {
  useLanguage()
  const settingsOpen = useUi((s) => s.settingsOpen)

  const [internalRightOpen, setInternalRightOpen] = useState(false)
  const [internalRightWidth, setInternalRightWidth] = useState<number>(LAYOUT_DEFAULTS.rightWidth)

  const rightOpen = rightOpenProp ?? internalRightOpen
  const rightWidth = rightWidthProp ?? internalRightWidth

  const setRightOpen = useCallback(
    (next: boolean) => {
      if (rightOpenProp === undefined) setInternalRightOpen(next)
      onRightOpenChange?.(next)
    },
    [rightOpenProp, onRightOpenChange],
  )

  const setRightWidth = useCallback(
    (next: number) => {
      if (rightWidthProp === undefined) setInternalRightWidth(next)
      onRightWidthChange?.(next)
    },
    [rightWidthProp, onRightWidthChange],
  )

  // Measured width of the horizontal body, in px.
  const bodyRef = useRef<HTMLDivElement | null>(null)
  const [bodyWidth, setBodyWidth] = useState(0)
  const [viewportWidth, setViewportWidth] = useState(() =>
    typeof window !== 'undefined' ? window.innerWidth : WIDE_BREAKPOINT,
  )

  const hGroupRef = useGroupRef()

  useEffect(() => {
    const onResize = () => setViewportWidth(window.innerWidth)
    window.addEventListener('resize', onResize)
    return () => window.removeEventListener('resize', onResize)
  }, [])

  useEffect(() => {
    const bodyEl = bodyRef.current
    if (!bodyEl) return
    const observer = new ResizeObserver((entries) => {
      for (const entry of entries) {
        if (entry.target === bodyEl) setBodyWidth(entry.contentRect.width)
      }
    })
    setBodyWidth(bodyEl.clientWidth)
    observer.observe(bodyEl)
    return () => observer.disconnect()
  }, [])

  // Breakpoint: inline at >= 1200px, temporary Sheet overlay below (unless expanded).
  const mode = layoutModeFor(viewportWidth)
  const rightIsOverlay = mode !== 'wide' && !rightExpanded

  const [internalRightOverlay, setInternalRightOverlay] = useState(false)
  const rightOverlay = rightOverlayOpenProp ?? internalRightOverlay
  const rightOverlayRef = useRef(rightOverlay)
  rightOverlayRef.current = rightOverlay

  const rightOverlayControlledRef = useRef(rightOverlayOpenProp !== undefined)
  rightOverlayControlledRef.current = rightOverlayOpenProp !== undefined
  const onRightOverlayOpenChangeRef = useRef(onRightOverlayOpenChange)
  onRightOverlayOpenChangeRef.current = onRightOverlayOpenChange

  const setRightOverlay = useCallback((next: boolean | ((prev: boolean) => boolean)) => {
    const resolved = typeof next === 'function' ? next(rightOverlayRef.current) : next
    if (!rightOverlayControlledRef.current) setInternalRightOverlay(resolved)
    onRightOverlayOpenChangeRef.current?.(resolved)
  }, [])

  useEffect(() => {
    setRightOverlay(false)
  }, [mode, setRightOverlay])

  // Close temporary Sheet overlay when Settings opens so it never sits above Settings.
  useEffect(() => {
    if (settingsOpen) {
      setRightOverlay(false)
    }
  }, [settingsOpen, setRightOverlay])

  // Inline visibility: preference AND not forced into an overlay.
  const rightInline = Boolean(right) && rightOpen && !rightIsOverlay
  const rightMounted = Boolean(right) && !rightIsOverlay
  const expandedRight = Boolean(right) && rightOpen && rightExpanded

  /** True for one animation after the right panel opens or closes; dragging and window resizes stay immediate. */
  const [animating, setAnimating] = useState(false)
  const sidesSeenRef = useRef<string | null>(null)
  const animationTimerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)

  useEffect(() => {
    const sides = `${rightInline}:${expandedRight}`
    if (sidesSeenRef.current !== null && sidesSeenRef.current !== sides) {
      setAnimating(true)
      clearTimeout(animationTimerRef.current)
      animationTimerRef.current = setTimeout(() => setAnimating(false), SIDE_ANIMATION_MS + 60)
    }
    sidesSeenRef.current = sides
  }, [rightInline, expandedRight])

  useEffect(() => () => clearTimeout(animationTimerRef.current), [])

  // Horizontal geometry (px -> percentage).
  const effectiveRightMax =
    bodyWidth > 0 ? Math.max(rightMaxWidth, bodyWidth - LAYOUT_LIMITS.centerMin) : rightMaxWidth
  const sides = fitSidebars(
    bodyWidth,
    null,
    rightInline && !expandedRight ? rightWidth : null,
    effectiveRightMax,
  )
  const rightPct = expandedRight
    ? 100
    : bodyWidth > 0
      ? sides.right === null
        ? 0
        : toPercent(sides.right, bodyWidth)
      : rightInline
        ? 45
        : 0
  const centerPct = expandedRight ? 0 : Math.max(0, 100 - rightPct)
  const sideMinPct = bodyWidth > 0 ? Math.min(100, toPercent(LAYOUT_LIMITS.sideMin, bodyWidth)) : 0
  const centerMinPct = expandedRight
    ? 0
    : bodyWidth > 0
      ? Math.min(100, toPercent(LAYOUT_LIMITS.centerMin, bodyWidth))
      : 0
  const maxRightPx = Math.min(
    effectiveRightMax,
    Math.max(LAYOUT_LIMITS.sideMin, bodyWidth - LAYOUT_LIMITS.centerMin),
  )
  const rightMaxPct = expandedRight
    ? 100
    : bodyWidth > 0
      ? Math.min(100, toPercent(maxRightPx, bodyWidth))
      : 100

  useLayoutEffect(() => {
    if (bodyWidth <= 0) return
    const targets: Layout = {}
    targets['bricks-center'] = expandedRight ? 0 : centerPct
    if (rightMounted) targets['bricks-right'] = rightInline ? rightPct : 0
    applyLayout(hGroupRef.current, targets)
  }, [
    bodyWidth,
    rightMounted,
    rightInline,
    expandedRight,
    centerPct,
    rightPct,
    hGroupRef,
    animating,
  ])

  // Latest layout state ref for debounced change emission.
  const latestLayoutRef = useRef<ShellLayout>({
    leftOpen: leftOpenProp,
    rightOpen,
    terminalOpen: false,
    leftWidth: leftWidthProp,
    rightWidth,
    terminalRatio: TERMINAL_RATIO.fallback,
  })
  latestLayoutRef.current = {
    leftOpen: leftOpenProp,
    rightOpen,
    terminalOpen: false,
    leftWidth: leftWidthProp,
    rightWidth,
    terminalRatio: TERMINAL_RATIO.fallback,
  }

  const lastEmittedRef = useRef<string>(JSON.stringify(latestLayoutRef.current))
  const emitTimerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  const onLayoutChangeRef = useRef(onLayoutChange)
  onLayoutChangeRef.current = onLayoutChange

  const scheduleEmit = useCallback((override?: Partial<ShellLayout>) => {
    if (override) {
      latestLayoutRef.current = { ...latestLayoutRef.current, ...override }
    }
    clearTimeout(emitTimerRef.current)
    emitTimerRef.current = setTimeout(() => {
      const current = latestLayoutRef.current
      const key = JSON.stringify(current)
      if (key === lastEmittedRef.current) return
      lastEmittedRef.current = key
      onLayoutChangeRef.current?.(current)
    }, 300)
  }, [])

  useEffect(() => () => clearTimeout(emitTimerRef.current), [])

  // Focus restoration after dragging a handle.
  const focusBeforeDragRef = useRef<HTMLElement | null>(null)
  const onHandlePointerDown = useCallback(() => {
    const active = document.activeElement
    focusBeforeDragRef.current =
      active instanceof HTMLElement && !active.hasAttribute('data-separator') ? active : null
    const restore = () => {
      window.removeEventListener('pointerup', restore)
      window.removeEventListener('pointercancel', restore)
      const previous = focusBeforeDragRef.current
      focusBeforeDragRef.current = null
      if (previous && previous.isConnected) previous.focus({ preventScroll: true })
    }
    window.addEventListener('pointerup', restore, { once: true })
    window.addEventListener('pointercancel', restore, { once: true })
  }, [])

  const onHorizontalLayoutChanged = useCallback(
    (layout: Layout, meta: LayoutChangedMeta) => {
      if (bodyWidth <= 0 || !meta.isUserInteraction || expandedRight) return
      const next: Partial<ShellLayout> = {}
      if (rightMounted && rightInline) {
        const size = layout['bricks-right'] ?? 0
        if (size > 0) {
          const px = toPx(size, bodyWidth)
          setRightWidth(px)
          next.rightWidth = px
        }
      }
      scheduleEmit(next)
    },
    [bodyWidth, rightMounted, rightInline, expandedRight, setRightWidth, scheduleEmit],
  )

  const toggleRight = useCallback(() => {
    if (rightIsOverlay) {
      setRightOverlay((v) => !v)
    } else {
      const next = !rightOpen
      setRightOpen(next)
      scheduleEmit({ rightOpen: next })
    }
  }, [rightIsOverlay, rightOpen, setRightOpen, setRightOverlay, scheduleEmit])

  const rightPaneWidth = expandedRight
    ? Math.max(0, bodyWidth)
    : rightInline
      ? (sides.right ?? rightWidth)
      : 0

  const controls: ShellControls = useMemo(
    () => ({
      leftPressed: false,
      rightPressed: rightIsOverlay ? rightOverlay : rightOpen,
      rightPaneWidth: rightPaneWidth > 0 ? Math.round(rightPaneWidth) : 0,
      onToggleLeft: undefined,
      onToggleRight: right ? toggleRight : undefined,
    }),
    [rightIsOverlay, rightOverlay, rightOpen, rightPaneWidth, right, toggleRight],
  )

  return (
    <>
      <div className="relative flex h-screen min-h-0 w-full flex-col overflow-hidden bg-background text-foreground">
        <h1 className="sr-only">Bricks</h1>
        <div
          className={cn(
            'z-20 shrink-0',
            overlayTopbar ? 'pointer-events-none absolute inset-x-0 top-0 [&>*]:pointer-events-auto' : 'relative',
          )}
        >
          {topbar ? topbar(controls) : <TopBar {...controls} />}
        </div>

        <div className="min-h-0 flex-1">
          <div ref={bodyRef} className="h-full w-full">
            <ResizablePanelGroup
              orientation="horizontal"
              groupRef={hGroupRef}
              onLayoutChanged={onHorizontalLayoutChanged}
              className="flex h-full w-full"
              data-animating={animating ? '' : undefined}
            >
              <ResizablePanel
                id="bricks-center"
                defaultSize={`${centerPct}%`}
                minSize={`${centerMinPct}%`}
                collapsible={expandedRight || animating}
                collapsedSize="0%"
              >
                <div
                  inert={expandedRight}
                  className={cn(
                    'flex h-full min-w-0 flex-col overflow-clip',
                    expandedRight && 'hidden',
                  )}
                >
                  <main
                    aria-label={t('common.conversation')}
                    className="flex h-full min-h-0 min-w-0 flex-col overflow-clip"
                  >
                    {center}
                  </main>
                </div>
              </ResizablePanel>

              {rightMounted && right && (
                <>
                  {rightInline && !expandedRight && (
                    <ResizableHandle
                      className={
                        rightDivider
                          ? 'w-px bg-border-subtle transition-colors hover:bg-border-strong'
                          : 'w-px bg-transparent'
                      }
                      aria-label={t('layout.resizeTheRightPanel')}
                      onPointerDown={onHandlePointerDown}
                    />
                  )}
                  <ResizablePanel
                    id="bricks-right"
                    defaultSize={`${rightInline ? rightPct : 0}%`}
                    minSize={rightInline ? `${sideMinPct}%` : '0%'}
                    maxSize={`${rightMaxPct}%`}
                    collapsible={animating || !rightInline}
                    collapsedSize="0%"
                  >
                    {/* While it closes, the panel keeps its width and slides out: nothing in it reflows or stays visible. */}
                    <div className="flex h-full min-h-0 justify-end overflow-clip">
                      <aside
                        aria-label={t('common.context')}
                        inert={!rightInline}
                        className="flex h-full min-h-0 w-full min-w-0 shrink-0 flex-col overflow-clip bg-background text-foreground"
                        style={{ minWidth: rightInline ? undefined : `${sides.right ?? rightWidth}px` }}
                      >
                        {right}
                      </aside>
                    </div>
                  </ResizablePanel>
                </>
              )}
            </ResizablePanelGroup>
          </div>
        </div>
      </div>

      {right && rightIsOverlay && (
        <Sheet open={rightOverlay} onOpenChange={setRightOverlay}>
          <SheetContent
            side="right"
            showCloseButton={false}
            className="gap-0 p-0 data-[side=right]:sm:max-w-none"
            style={{ width: `min(${rightWidth}px, 92vw)` }}
          >
            <SheetTitle className="sr-only">{t('layout.rightPanel')}</SheetTitle>
            <aside aria-label={t('common.context')} className="flex h-full min-h-0 flex-col overflow-clip">
              {right}
            </aside>
          </SheetContent>
        </Sheet>
      )}
    </>
  )
}

export default AppShell

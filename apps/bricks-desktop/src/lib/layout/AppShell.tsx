import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react'
import { useGroupRef, type GroupImperativeHandle, type Layout, type LayoutChangedMeta } from 'react-resizable-panels'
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
import {
  fitSidebars,
  toPercent,
  toPx,
} from './geometry'
import type { ShellControls, ShellLayout } from './types'

/** Opening and closing a side panel: the duration of shadcn's sidebar (200 ms, linear). */
const SIDE_ANIMATION_MS = 200

export interface AppShellProps {
  /** Left navigation column (inline at >= 1000px, Sheet below). */
  left?: ReactNode
  /** Conversation column. Always mounted, so its state survives panel toggles. */
  center: ReactNode
  /** Right side panel column (inline at >= 1200px, Sheet below). */
  right?: ReactNode
  /** Top bar. Receives the toggle controls; defaults to a plain TopBar with those toggles. */
  topbar?: (controls: ShellControls) => ReactNode
  /** User preferences. Automatic collapses never change these. */
  leftOpen?: boolean
  onLeftOpenChange?: (open: boolean) => void
  rightOpen?: boolean
  onRightOpenChange?: (open: boolean) => void
  /** Controlled overlay Sheet visibility for the right panel in < 1200px modes. */
  rightOverlayOpen?: boolean
  onRightOverlayOpenChange?: (open: boolean) => void
  /** When true, the right side panel expands to replace the central chat area completely. */
  rightExpanded?: boolean
  /** When false, hides the visible 1px divider between center and right panel (used for Context). */
  rightDivider?: boolean
  /** Preferred inline widths, in px. */
  leftWidth?: number
  onLeftWidthChange?: (width: number) => void
  rightWidth?: number
  onRightWidthChange?: (width: number) => void
  /** Maximum inline width of the right panel, in px (defaults to `LAYOUT_LIMITS.rightMax`). */
  rightMaxWidth?: number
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
  left,
  center,
  right,
  topbar,
  leftOpen: leftOpenProp,
  onLeftOpenChange,
  rightOpen: rightOpenProp,
  onRightOpenChange,
  rightOverlayOpen: rightOverlayOpenProp,
  onRightOverlayOpenChange,
  rightExpanded = false,
  rightDivider = true,
  leftWidth: leftWidthProp,
  onLeftWidthChange,
  rightWidth: rightWidthProp,
  onRightWidthChange,
  rightMaxWidth = LAYOUT_LIMITS.rightMax,
  onLayoutChange,
}: AppShellProps) {
  useLanguage()
  const settingsOpen = useUi((s) => s.settingsOpen)

  const [internalLeftOpen, setInternalLeftOpen] = useState(true)
  const [internalRightOpen, setInternalRightOpen] = useState(true)
  const [internalLeftWidth, setInternalLeftWidth] = useState<number>(LAYOUT_DEFAULTS.leftWidth)
  const [internalRightWidth, setInternalRightWidth] = useState<number>(LAYOUT_DEFAULTS.rightWidth)

  const leftOpen = leftOpenProp ?? internalLeftOpen
  const rightOpen = rightOpenProp ?? internalRightOpen
  const leftWidth = leftWidthProp ?? internalLeftWidth
  const rightWidth = rightWidthProp ?? internalRightWidth

  const setLeftOpen = useCallback(
    (next: boolean) => {
      if (leftOpenProp === undefined) setInternalLeftOpen(next)
      onLeftOpenChange?.(next)
    },
    [leftOpenProp, onLeftOpenChange],
  )

  const setRightOpen = useCallback(
    (next: boolean) => {
      if (rightOpenProp === undefined) setInternalRightOpen(next)
      onRightOpenChange?.(next)
    },
    [rightOpenProp, onRightOpenChange],
  )

  const setLeftWidth = useCallback(
    (next: number) => {
      if (leftWidthProp === undefined) setInternalLeftWidth(next)
      onLeftWidthChange?.(next)
    },
    [leftWidthProp, onLeftWidthChange],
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

  // Breakpoints. Viewport width decides the layout mode; it never writes preferences.
  const mode = layoutModeFor(viewportWidth)
  const leftIsOverlay = mode === 'narrow'
  const rightIsOverlay = mode !== 'wide' && !rightExpanded

  // Temporary Sheets opened by the user in overlay modes. Closed on every breakpoint change.
  const [leftOverlay, setLeftOverlay] = useState(false)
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
    setLeftOverlay(false)
    setRightOverlay(false)
  }, [mode, setRightOverlay])

  // The settings page covers the window: a Sheet left open would stay above it.
  useEffect(() => {
    if (settingsOpen) {
      setLeftOverlay(false)
      setRightOverlay(false)
    }
  }, [settingsOpen, setRightOverlay])

  // Inline visibility: preference AND not forced into an overlay.
  const leftInline = Boolean(left) && leftOpen && !leftIsOverlay
  const rightInline = Boolean(right) && rightOpen && !rightIsOverlay
  const leftMounted = Boolean(left) && !leftIsOverlay
  const rightMounted = Boolean(right) && !rightIsOverlay
  const expandedRight = Boolean(right) && rightOpen && rightExpanded

  /** True for one animation after a side opens or closes; dragging and window resizes stay immediate. */
  const [animating, setAnimating] = useState(false)
  const sidesSeenRef = useRef<string | null>(null)
  const animationTimerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)

  useEffect(() => {
    const sides = `${leftInline}:${rightInline}:${expandedRight}`
    if (sidesSeenRef.current !== null && sidesSeenRef.current !== sides) {
      setAnimating(true)
      clearTimeout(animationTimerRef.current)
      animationTimerRef.current = setTimeout(() => setAnimating(false), SIDE_ANIMATION_MS + 60)
    }
    sidesSeenRef.current = sides
  }, [leftInline, rightInline, expandedRight])

  useEffect(() => () => clearTimeout(animationTimerRef.current), [])

  // Horizontal geometry (px -> percentage).
  const effectiveRightMax =
    bodyWidth > 0
      ? Math.max(rightMaxWidth, bodyWidth - LAYOUT_LIMITS.centerMin - (leftInline ? leftWidth : 0))
      : rightMaxWidth
  const sides = fitSidebars(
    bodyWidth,
    leftInline ? leftWidth : null,
    rightInline && !expandedRight ? rightWidth : null,
    effectiveRightMax,
  )
  const leftPct = bodyWidth > 0 ? (sides.left === null ? 0 : toPercent(sides.left, bodyWidth)) : leftInline ? 18 : 0
  const rightPct = expandedRight
    ? Math.max(0, 100 - leftPct)
    : bodyWidth > 0
      ? sides.right === null
        ? 0
        : toPercent(sides.right, bodyWidth)
      : rightInline
        ? 45
        : 0
  const centerPct = expandedRight ? 0 : Math.max(0, 100 - leftPct - rightPct)
  const sideMinPct = bodyWidth > 0 ? Math.min(100, toPercent(LAYOUT_LIMITS.sideMin, bodyWidth)) : 0
  const centerMinPct = expandedRight
    ? 0
    : bodyWidth > 0
      ? Math.min(100, toPercent(LAYOUT_LIMITS.centerMin, bodyWidth))
      : 0
  const maxSidePx = (other: number | null, limit: number = LAYOUT_LIMITS.sideMax) =>
    Math.min(limit, Math.max(LAYOUT_LIMITS.sideMin, bodyWidth - LAYOUT_LIMITS.centerMin - (other ?? 0)))
  const leftMaxPct = bodyWidth > 0 ? Math.min(100, toPercent(maxSidePx(expandedRight ? 0 : sides.right), bodyWidth)) : 100
  const rightMaxPct = expandedRight
    ? 100
    : bodyWidth > 0
      ? Math.min(100, toPercent(maxSidePx(sides.left, effectiveRightMax), bodyWidth))
      : 100

  useLayoutEffect(() => {
    if (bodyWidth <= 0) return
    const targets: Layout = {}
    if (leftMounted) targets['bricks-left'] = leftInline ? leftPct : 0
    targets['bricks-center'] = expandedRight ? 0 : centerPct
    if (rightMounted) targets['bricks-right'] = rightInline ? rightPct : 0
    applyLayout(hGroupRef.current, targets)
  }, [
    bodyWidth,
    leftMounted,
    rightMounted,
    leftInline,
    rightInline,
    expandedRight,
    leftPct,
    centerPct,
    rightPct,
    hGroupRef,
    animating,
  ])

  // Latest layout state ref for debounced change emission.
  const latestLayoutRef = useRef<ShellLayout>({
    leftOpen,
    rightOpen,
    terminalOpen: false,
    leftWidth,
    rightWidth,
    terminalRatio: TERMINAL_RATIO.fallback,
  })
  latestLayoutRef.current = {
    leftOpen,
    rightOpen,
    terminalOpen: false,
    leftWidth,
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
      if (leftMounted && leftInline) {
        const size = layout['bricks-left'] ?? 0
        if (size > 0) {
          const px = toPx(size, bodyWidth)
          setLeftWidth(px)
          next.leftWidth = px
        }
      }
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
    [
      bodyWidth,
      leftMounted,
      leftInline,
      rightMounted,
      rightInline,
      expandedRight,
      setLeftWidth,
      setRightWidth,
      scheduleEmit,
    ],
  )

  const toggleLeft = useCallback(() => {
    if (leftIsOverlay) {
      setLeftOverlay((v) => !v)
    } else {
      const next = !leftOpen
      setLeftOpen(next)
      scheduleEmit({ leftOpen: next })
    }
  }, [leftIsOverlay, leftOpen, setLeftOpen, scheduleEmit])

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
    ? Math.max(0, bodyWidth - (sides.left ?? 0))
    : rightInline
      ? (sides.right ?? rightWidth)
      : 0

  const controls: ShellControls = useMemo(
    () => ({
      leftPressed: leftIsOverlay ? leftOverlay : leftOpen,
      rightPressed: rightIsOverlay ? rightOverlay : rightOpen,
      rightPaneWidth: rightPaneWidth > 0 ? Math.round(rightPaneWidth) : 0,
      onToggleLeft: left ? toggleLeft : undefined,
      onToggleRight: right ? toggleRight : undefined,
    }),
    [
      leftIsOverlay,
      leftOverlay,
      leftOpen,
      rightIsOverlay,
      rightOverlay,
      rightOpen,
      rightPaneWidth,
      left,
      right,
      toggleLeft,
      toggleRight,
    ],
  )

  return (
    <>
      <div className="flex h-dvh min-h-0 w-full flex-col overflow-clip bg-sidebar text-foreground">
        <h1 className="sr-only">Bricks</h1>
        {topbar ? topbar(controls) : <TopBar {...controls} />}

        {/* The frame (top bar and left panel) shares one colour; the conversation and the right panel
            sit on one rounded surface inset in it, separated by a crisp 1px dark hairline. */}
        <div
          className={`min-h-0 flex-1 pr-2 pb-2 transition-[padding] duration-200 ease-linear ${!(leftInline && left) ? 'pl-2' : ''}`}
        >
          <div ref={bodyRef} className="h-full w-full">
            <ResizablePanelGroup
              orientation="horizontal"
              groupRef={hGroupRef}
              onLayoutChanged={onHorizontalLayoutChanged}
              className="flex h-full w-full"
              data-animating={animating ? '' : undefined}
            >
              {leftMounted && left && (
                <>
                  <ResizablePanel
                    id="bricks-left"
                    defaultSize={`${leftInline ? leftPct : 0}%`}
                    minSize={leftInline ? `${sideMinPct}%` : '0%'}
                    maxSize={`${leftMaxPct}%`}
                    collapsible={animating || !leftInline}
                    collapsedSize="0%"
                  >
                    <div
                      className="flex h-full min-h-0 min-w-0 flex-col overflow-clip bg-sidebar text-sidebar-foreground"
                      inert={!leftInline}
                      style={{ minWidth: leftInline ? undefined : `${sides.left ?? leftWidth}px` }}
                    >
                      {left}
                    </div>
                  </ResizablePanel>
                  {leftInline && !expandedRight && (
                    <ResizableHandle
                      className="bg-transparent"
                      aria-label={t('layout.resizeTheLeftPanel')}
                      onPointerDown={onHandlePointerDown}
                    />
                  )}
                </>
              )}

              <ResizablePanel
                id="bricks-center"
                defaultSize={`${centerPct}%`}
                minSize={`${centerMinPct}%`}
                collapsible={expandedRight || animating}
                collapsedSize="0%"
              >
                <div
                  inert={expandedRight}
                  className={`flex h-full min-w-0 flex-col overflow-clip border-y border-l border-border-subtle bg-background ${
                    expandedRight
                      ? 'hidden'
                      : rightInline && right
                        ? 'rounded-l-xl'
                        : 'rounded-xl border-r'
                  }`}
                >
                  <main aria-label={t('common.conversation')} className="flex h-full min-h-0 min-w-0 flex-col overflow-clip bg-background">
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
                          ? 'w-px border-y border-border-subtle bg-black/25 hover:bg-black/50 dark:bg-black/90 dark:hover:bg-white/30'
                          : 'border-y border-border-subtle bg-background'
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
                        className={`flex h-full min-h-0 w-full min-w-0 shrink-0 flex-col overflow-clip border-y border-r border-border-subtle bg-background text-foreground ${
                          expandedRight ? 'rounded-xl border-l' : 'rounded-r-xl'
                        }`}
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

      {left && leftIsOverlay && (
        <Sheet open={leftOverlay} onOpenChange={setLeftOverlay}>
          <SheetContent side="left" showCloseButton={false} className="gap-0 p-0" style={{ width: 'min(20rem, 88vw)' }}>
            <SheetTitle className="sr-only">{t('layout.leftPanel')}</SheetTitle>
            <div className="flex h-full min-h-0 flex-col overflow-clip">{left}</div>
          </SheetContent>
        </Sheet>
      )}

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

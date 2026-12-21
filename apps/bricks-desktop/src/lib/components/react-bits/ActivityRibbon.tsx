import * as React from 'react'
import { animate, motion, useReducedMotion } from 'motion/react'
import { cn } from '$lib/utils'
import './ActivityRibbon.css'

export interface ActivityRibbonPoint {
  date: string
  label: string
  value: number
  secondaryLabel?: string
}

export interface ActivityRibbonProps {
  data: ActivityRibbonPoint[]
  height?: number
  color?: string
  unitLabel?: string
  ariaLabel?: string
  formatValue?: (value: number) => string
  formatDelta?: (ratio: number) => string
  showDelta?: boolean
  className?: string
}

function RollingNumber({
  value,
  format,
}: {
  value: number
  format: (value: number) => string
}) {
  const prefersReducedMotion = useReducedMotion()
  const [display, setDisplay] = React.useState(value)
  const prevRef = React.useRef(value)

  React.useEffect(() => {
    const from = prevRef.current
    prevRef.current = value
    if (prefersReducedMotion || from === value) {
      setDisplay(value)
      return
    }
    const controls = animate(from, value, {
      duration: 0.35,
      ease: [0.22, 1, 0.36, 1],
      onUpdate: (latest) => setDisplay(latest),
    })
    return () => controls.stop()
  }, [value, prefersReducedMotion])

  return <>{format(Math.round(display))}</>
}

function buildSmoothPath(coords: Array<{ x: number; y: number }>): string {
  if (coords.length === 0) return ''
  if (coords.length === 1) return `M ${coords[0].x} ${coords[0].y}`
  let path = `M ${coords[0].x} ${coords[0].y}`
  for (let i = 0; i < coords.length - 1; i++) {
    const p0 = coords[Math.max(0, i - 1)]
    const p1 = coords[i]
    const p2 = coords[i + 1]
    const p3 = coords[Math.min(coords.length - 1, i + 2)]
    const cp1x = p1.x + (p2.x - p0.x) / 6
    const cp1y = p1.y + (p2.y - p0.y) / 6
    const cp2x = p2.x - (p3.x - p1.x) / 6
    const cp2y = p2.y - (p3.y - p1.y) / 6
    path += ` C ${cp1x} ${cp1y}, ${cp2x} ${cp2y}, ${p2.x} ${p2.y}`
  }
  return path
}

export function ActivityRibbon({
  data,
  height = 192,
  color = 'var(--chart-1)',
  unitLabel,
  ariaLabel,
  formatValue = (v) => String(Math.round(v)),
  formatDelta = (r) => `${r > 0 ? '+' : ''}${Math.round(r * 100)}%`,
  showDelta = true,
  className,
}: ActivityRibbonProps) {
  const prefersReducedMotion = useReducedMotion()
  const gradientId = React.useId().replace(/:/g, '')
  const stageRef = React.useRef<HTMLDivElement | null>(null)
  const [activeIndex, setActiveIndex] = React.useState<number | null>(null)
  const [width, setWidth] = React.useState(640)

  React.useEffect(() => {
    const el = stageRef.current
    if (!el) return
    const update = () => {
      const next = el.clientWidth
      if (next > 0) setWidth(next)
    }
    update()
    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(update)
    observer.observe(el)
    return () => observer.disconnect()
  }, [])

  const padX = 8
  const padY = 14
  const plotW = Math.max(1, width - padX * 2)
  const plotH = Math.max(1, height - padY * 2)

  const maxVal = React.useMemo(
    () => Math.max(1, ...data.map((d) => d.value)),
    [data],
  )
  const totalValue = React.useMemo(
    () => data.reduce((sum, d) => sum + d.value, 0),
    [data],
  )

  const delta = React.useMemo(() => {
    if (data.length < 2) return null
    const mid = Math.floor(data.length / 2)
    const first = data.slice(0, mid).reduce((sum, d) => sum + d.value, 0)
    const second = data.slice(mid).reduce((sum, d) => sum + d.value, 0)
    if (first === 0) return second > 0 ? 1 : 0
    return (second - first) / first
  }, [data])

  const coords = React.useMemo(() => {
    if (data.length === 0) return []
    const step = data.length > 1 ? plotW / (data.length - 1) : 0
    return data.map((point, index) => {
      const x = data.length === 1 ? width / 2 : padX + step * index
      const ratio = Math.max(0, Math.min(1, point.value / maxVal))
      const y = padY + plotH * (1 - ratio)
      return { x, y }
    })
  }, [data, maxVal, padX, padY, plotH, plotW, width])

  const linePath = React.useMemo(() => buildSmoothPath(coords), [coords])
  const areaPath = React.useMemo(() => {
    if (coords.length === 0) return ''
    const baselineY = padY + plotH
    const first = coords[0]
    const last = coords[coords.length - 1]
    return `${linePath} L ${last.x} ${baselineY} L ${first.x} ${baselineY} Z`
  }, [coords, linePath, padY, plotH])

  const activePoint = activeIndex !== null ? data[activeIndex] ?? null : null
  const activeCoord = activeIndex !== null ? coords[activeIndex] ?? null : null

  const updateFromClientX = (clientX: number) => {
    const el = stageRef.current
    if (!el || data.length === 0) return
    const rect = el.getBoundingClientRect()
    const rel = Math.max(0, Math.min(plotW, clientX - rect.left - padX))
    const ratio = plotW > 0 ? rel / plotW : 0
    const idx = Math.round(ratio * (data.length - 1))
    setActiveIndex(Math.max(0, Math.min(data.length - 1, idx)))
  }

  const handleKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (data.length === 0) return
    if (event.key === 'ArrowRight') {
      event.preventDefault()
      setActiveIndex((prev) => (prev === null ? 0 : Math.min(data.length - 1, prev + 1)))
    } else if (event.key === 'ArrowLeft') {
      event.preventDefault()
      setActiveIndex((prev) =>
        prev === null ? data.length - 1 : Math.max(0, prev - 1),
      )
    } else if (event.key === 'Home') {
      event.preventDefault()
      setActiveIndex(0)
    } else if (event.key === 'End') {
      event.preventDefault()
      setActiveIndex(data.length - 1)
    } else if (event.key === 'Escape') {
      setActiveIndex(null)
    }
  }

  const axisLabels = React.useMemo(() => {
    if (data.length === 0) return []
    if (data.length <= 7) return data.map((d) => d.label)
    const step = Math.max(1, Math.floor((data.length - 1) / 5))
    const picked: string[] = []
    for (let i = 0; i < data.length; i += step) picked.push(data[i].label)
    const last = data[data.length - 1].label
    if (picked[picked.length - 1] !== last) picked.push(last)
    return picked
  }, [data])

  const shownValue = activePoint ? activePoint.value : totalValue
  const trend = delta === null || delta === 0 ? 'flat' : delta > 0 ? 'up' : 'down'

  const tooltipStyle: React.CSSProperties | undefined = activeCoord
    ? activeCoord.x > width * 0.62
      ? { right: Math.max(4, width - activeCoord.x + 12) }
      : { left: Math.max(4, activeCoord.x + 12) }
    : undefined

  return (
    <div className={cn('activity-ribbon', className)}>
      <div className="activity-ribbon-header">
        <div className="activity-ribbon-summary">
          <span className="activity-ribbon-value">
            <RollingNumber value={shownValue} format={formatValue} />
          </span>
          {unitLabel ? <span className="activity-ribbon-unit">{unitLabel}</span> : null}
          {showDelta && delta !== null && !activePoint ? (
            <span className="activity-ribbon-delta" data-trend={trend}>
              {formatDelta(delta)}
            </span>
          ) : null}
        </div>
        <div className="activity-ribbon-meta">
          {activePoint ? (
            <span>{activePoint.label}</span>
          ) : data.length > 0 ? (
            <span>
              {data[0].label} – {data[data.length - 1].label}
            </span>
          ) : null}
        </div>
      </div>

      <div
        ref={stageRef}
        className="activity-ribbon-stage"
        style={{ height }}
        role="slider"
        tabIndex={0}
        aria-label={ariaLabel}
        aria-valuemin={0}
        aria-valuemax={Math.max(0, data.length - 1)}
        aria-valuenow={activeIndex ?? Math.max(0, data.length - 1)}
        aria-valuetext={
          activePoint
            ? `${activePoint.label}: ${formatValue(activePoint.value)}`
            : formatValue(totalValue)
        }
        onPointerMove={(e) => updateFromClientX(e.clientX)}
        onPointerDown={(e) => updateFromClientX(e.clientX)}
        onPointerLeave={() => setActiveIndex(null)}
        onBlur={() => setActiveIndex(null)}
        onKeyDown={handleKeyDown}
      >
        <svg
          className="activity-ribbon-svg"
          viewBox={`0 0 ${width} ${height}`}
          preserveAspectRatio="none"
          aria-hidden="true"
        >
          <defs>
            <linearGradient id={gradientId} x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor={color} stopOpacity="0.30" />
              <stop offset="100%" stopColor={color} stopOpacity="0.02" />
            </linearGradient>
          </defs>

          {[0.25, 0.5, 0.75, 1].map((t) => {
            const y = padY + plotH * t
            return (
              <line
                key={t}
                x1={padX}
                x2={width - padX}
                y1={y}
                y2={y}
                className="activity-ribbon-grid"
              />
            )
          })}

          {areaPath ? (
            <motion.path
              d={areaPath}
              fill={`url(#${gradientId})`}
              initial={prefersReducedMotion ? false : { opacity: 0 }}
              animate={{ opacity: 1 }}
              transition={{ duration: 0.35, ease: 'easeOut' }}
            />
          ) : null}

          {linePath ? (
            <motion.path
              d={linePath}
              className="activity-ribbon-line"
              stroke={color}
              strokeWidth={2}
              initial={prefersReducedMotion ? false : { pathLength: 0, opacity: 0.5 }}
              animate={{ pathLength: 1, opacity: 1 }}
              transition={{ duration: 0.5, ease: [0.22, 1, 0.36, 1] }}
            />
          ) : null}

          {activeCoord ? (
            <>
              <line
                x1={activeCoord.x}
                x2={activeCoord.x}
                y1={padY}
                y2={padY + plotH}
                className="activity-ribbon-crosshair"
              />
              <circle
                cx={activeCoord.x}
                cy={activeCoord.y}
                r={5}
                fill={color}
                className="activity-ribbon-dot"
              />
            </>
          ) : null}
        </svg>

        {activePoint && activeCoord ? (
          <div className="activity-ribbon-tooltip" style={tooltipStyle}>
            <span className="activity-ribbon-tooltip-date">{activePoint.label}</span>
            <span className="activity-ribbon-tooltip-value">
              {formatValue(activePoint.value)}
            </span>
            {activePoint.secondaryLabel ? (
              <span className="activity-ribbon-tooltip-sub">{activePoint.secondaryLabel}</span>
            ) : null}
          </div>
        ) : null}
      </div>

      {axisLabels.length > 0 ? (
        <div className="activity-ribbon-axis" aria-hidden="true">
          {axisLabels.map((label, i) => (
            <span key={`${label}-${i}`}>{label}</span>
          ))}
        </div>
      ) : null}
    </div>
  )
}

export default ActivityRibbon

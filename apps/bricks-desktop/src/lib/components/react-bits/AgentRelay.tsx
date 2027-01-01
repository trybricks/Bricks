// Hub-and-spoke sub-agent relay diagram adapted from React Bits `<AgentRelay />`
// for Bricks theme tokens, lucide-react icons, shimmer status text, and direct
// branch navigation on agent name click.
import {
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent,
  type ReactNode,
} from 'react'
import { ChevronRightIcon } from 'lucide-react'
import { cn } from '$lib/utils'
import './AgentRelay.css'

const SEGMENTS = [0.36, 0.22, 0.11, 0.04] as const

export interface RelayAgent {
  id: string
  name: string
  status?: string
  running?: boolean
  icon?: ReactNode
  color?: string
  disabled?: boolean
  hasUnappliedChanges?: boolean
}

export interface AgentRelayProps {
  agents: readonly RelayAgent[]
  value?: string | null
  defaultValue?: string
  onChange?: (id: string) => void
  onOpen?: (id: string) => void
  hubIcon?: ReactNode
  label?: string
  spacing?: number
  duration?: number
  colored?: boolean
  disabled?: boolean
  ariaLabel?: string
  openLabel?: (name: string) => string
  unappliedLabel?: string
  className?: string
}

export function AgentRelay({
  agents,
  value,
  defaultValue,
  onChange,
  onOpen,
  hubIcon,
  label = 'Main',
  spacing = 12,
  duration = 680,
  colored = true,
  disabled = false,
  ariaLabel = 'Sub-agents',
  openLabel,
  unappliedLabel,
  className = '',
}: AgentRelayProps) {
  const available = agents.filter((a) => !a.disabled)
  const [local, setLocal] = useState<string | undefined>(defaultValue ?? available[0]?.id)
  const selected = agents.find((a) => a.id === (value ?? local)) ?? available[0]
  const refs = useRef<(HTMLButtonElement | null)[]>([])
  const pulseRef = useRef<SVGGElement | null>(null)
  const hubRef = useRef<HTMLSpanElement | null>(null)
  const targetRef = useRef<HTMLSpanElement | null>(null)
  const speedRef = useRef(duration)

  useEffect(() => {
    speedRef.current = duration
  }, [duration])

  useEffect(() => {
    if (
      !selected ||
      !pulseRef.current ||
      !hubRef.current ||
      !targetRef.current ||
      !speedRef.current ||
      typeof window === 'undefined' ||
      typeof hubRef.current.animate !== 'function' ||
      typeof targetRef.current.animate !== 'function' ||
      (typeof window.matchMedia === 'function' &&
        window.matchMedia('(prefers-reduced-motion: reduce)').matches)
    ) {
      return
    }
    const ms = Math.max(100, speedRef.current)
    const trail = Array.from(pulseRef.current.children).flatMap((node, i) => {
      if (typeof node.animate !== 'function') return []
      const len = SEGMENTS[i] ?? 0.1
      return [node.animate(
        [
          { strokeDashoffset: String(0.08 + len), opacity: 0 },
          { strokeDashoffset: String(len - 0.31), opacity: 1, offset: 0.26 },
          { strokeDashoffset: String(len - 0.94), opacity: 1, offset: 0.72 },
          { strokeDashoffset: String(len - 1.42), opacity: 0 },
        ],
        { duration: ms, easing: 'cubic-bezier(.36,0,.26,1)' },
      )]
    })
    const hubBounce = hubRef.current.animate(
      [
        { transform: 'scale(1)' },
        { transform: 'scale(0.9)', offset: 0.25 },
        { transform: 'scale(1.06)', offset: 0.58 },
        { transform: 'scale(1)' },
      ],
      { duration: ms * 0.72, easing: 'cubic-bezier(.2,.82,.22,1)' },
    )
    const arrival = targetRef.current.animate(
      [
        { transform: 'scale(1)' },
        { transform: 'scale(0.9)', offset: 0.28 },
        { transform: 'scale(1.08)', offset: 0.58 },
        { transform: 'scale(1)' },
      ],
      { delay: ms * 0.5, duration: ms * 0.62 },
    )
    return () => {
      for (const anim of trail) anim.cancel()
      hubBounce.cancel()
      arrival.cancel()
    }
  }, [selected?.id])

  if (agents.length === 0) return null

  const choose = (agent: RelayAgent) => {
    if (disabled || agent.disabled || selected?.id === agent.id) return
    if (value === undefined) setLocal(agent.id)
    onChange?.(agent.id)
  }

  const gap = Math.max(0, spacing)
  const height = 54
  const step = height + gap
  const total = agents.length * step - gap
  const wire = (i: number) => {
    const y = i * step + height / 2
    return `M0 ${total / 2} C68 ${total / 2} 52 ${y} 120 ${y}`
  }
  const selectedIndex = selected ? agents.indexOf(selected) : -1
  const d = selectedIndex >= 0 ? wire(selectedIndex) : ''

  const styleFor = (agent: RelayAgent | undefined): CSSProperties =>
    ({ '--ar-tint': colored && agent?.color ? agent.color : 'var(--ar-fg)' }) as CSSProperties

  const handleRadioKeyDown = (e: KeyboardEvent<HTMLButtonElement>, agent: RelayAgent) => {
    const keys = ['ArrowDown', 'ArrowRight', 'ArrowUp', 'ArrowLeft', 'Home', 'End']
    if (!keys.includes(e.key)) return
    e.preventDefault()
    const delta = keys.indexOf(e.key) < 2 ? 1 : -1
    const idx = available.indexOf(agent)
    const next =
      e.key === 'Home'
        ? available[0]
        : e.key === 'End'
          ? available[available.length - 1]
          : available[(idx + delta + available.length) % available.length]
    if (!next) return
    refs.current[agents.indexOf(next)]?.focus()
    choose(next)
  }

  return (
    <div
      className={cn('agent-relay', className)}
      style={styleFor(selected)}
      role="radiogroup"
      aria-label={ariaLabel}
      aria-disabled={disabled}
    >
      <div className="agent-relay__source">
        <span className="agent-relay__hub" ref={hubRef} aria-hidden="true">
          {hubIcon}
        </span>
        {label && <span className="agent-relay__label">{label}</span>}
      </div>

      <svg
        className="agent-relay__wires"
        viewBox={`0 0 120 ${total}`}
        style={{ height: total }}
        preserveAspectRatio="none"
        aria-hidden="true"
        fill="none"
      >
        {agents.map((a, i) => (
          <path
            key={a.id}
            d={wire(i)}
            stroke="currentColor"
            opacity="0.14"
            strokeWidth="1.4"
            vectorEffect="non-scaling-stroke"
          />
        ))}
        {selected && d && (
          <g stroke="var(--ar-tint)" strokeWidth="1.6" strokeLinecap="round">
            <path d={d} opacity="0.82" vectorEffect="non-scaling-stroke" />
            <g ref={pulseRef}>
              {SEGMENTS.map((len, i) => (
                <path
                  key={len}
                  d={d}
                  pathLength="1"
                  stroke={i === 3 ? 'var(--ar-fg)' : undefined}
                  strokeOpacity={i === 3 ? 0.92 : 0.34 + i * 0.24}
                  strokeWidth={4 - i * 0.62}
                  strokeDasharray={`${len} 2`}
                  strokeDashoffset="0.45"
                  opacity="0"
                  vectorEffect="non-scaling-stroke"
                />
              ))}
            </g>
          </g>
        )}
      </svg>

      <div className="agent-relay__list" style={{ gap }}>
        {agents.map((a, i) => {
          const active = selected?.id === a.id
          const isDisabled = Boolean(disabled || a.disabled)
          return (
            <div
              key={a.id}
              data-selected={active ? 'true' : 'false'}
              data-disabled={isDisabled ? 'true' : undefined}
              className="agent-relay__option"
              style={{ ...styleFor(a), height }}
            >
              <button
                ref={(node) => {
                  refs.current[i] = node
                }}
                type="button"
                role="radio"
                aria-checked={active}
                aria-label={a.status ? `${a.name} (${a.status})` : a.name}
                disabled={isDisabled}
                tabIndex={!isDisabled && (active || (selected?.disabled && available[0] === a)) ? 0 : -1}
                className="agent-relay__select-hit"
                onClick={() => choose(a)}
                onKeyDown={(e) => handleRadioKeyDown(e, a)}
              />
              <span className="agent-relay__mark" ref={active ? targetRef : undefined} aria-hidden="true">
                {a.icon}
              </span>
              <span className="agent-relay__body">
                {onOpen ? (
                  <button
                    type="button"
                    data-agent-open=""
                    disabled={isDisabled}
                    className="agent-relay__name"
                    aria-label={openLabel ? openLabel(a.name) : a.name}
                    title={openLabel ? openLabel(a.name) : a.name}
                    onClick={() => {
                      if (isDisabled) return
                      if (value === undefined) setLocal(a.id)
                      onOpen(a.id)
                    }}
                  >
                    <span className="agent-relay__name-text">{a.name}</span>
                    <ChevronRightIcon className="agent-relay__chevron" aria-hidden="true" />
                  </button>
                ) : (
                  <span className="agent-relay__name-text text-[13px] leading-[18px] font-medium">
                    {a.name}
                  </span>
                )}
                {a.status && (
                  <span
                    className={cn(
                      'agent-relay__status',
                      a.running && 'shimmer font-medium',
                    )}
                  >
                    {a.status}
                  </span>
                )}
              </span>
              <span className="agent-relay__indicators">
                {a.hasUnappliedChanges && (
                  <span
                    role="img"
                    aria-label={unappliedLabel}
                    title={unappliedLabel}
                    className="size-2 shrink-0 rounded-full bg-warning"
                  />
                )}
                <span className="agent-relay__indicator" aria-hidden="true" />
              </span>
            </div>
          )
        })}
      </div>
    </div>
  )
}

export default AgentRelay

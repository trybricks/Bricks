// The composer's context ring, left of the model select: occupation of the
// next request over the input budget (the same figures as the context card).
// Click opens the interactive React Bits ContextMeter breakdown panel.
import { useEffect, useRef, useState } from 'react'
import { t, useLanguage } from '$lib/i18n/i18n'
import { Popover, PopoverContent, PopoverTrigger } from '$lib/components/ui/popover'
import { ContextMeter, type ContextItem } from '$lib/components/react-bits/ContextMeter'
import { useConversation, type Conversation } from '$lib/state/conversation'
import { cacheHitRate, contextGauge, contextShares, formatPercent, gaugeLine } from './contextView'

// Circle of radius 6.5 in a 16×16 box drawn at 14 px, 2.2 stroke, in a 28 px
// button. The fill starts at noon, clockwise.
const R = 6.5
const CIRCUMFERENCE = 2 * Math.PI * R

export interface ContextGaugeProps {
  conversation: Conversation | null
}

export function ContextGauge({ conversation }: ContextGaugeProps) {
  useLanguage()
  const [open, setOpen] = useState(false)
  const closeTimer = useRef<number | null>(null)
  const context = useConversation(conversation, (c) => c.context) ?? null
  const contextStale = useConversation(conversation, (c) => c.contextStale) ?? false

  const clearCloseTimer = () => {
    if (closeTimer.current !== null) {
      window.clearTimeout(closeTimer.current)
      closeTimer.current = null
    }
  }

  const openPanel = () => {
    clearCloseTimer()
    setOpen(true)
  }

  const scheduleClose = () => {
    clearCloseTimer()
    closeTimer.current = window.setTimeout(() => {
      closeTimer.current = null
      setOpen(false)
    }, 200)
  }

  useEffect(() => clearCloseTimer, [])

  const gauge = contextGauge(context, contextStale)
  const shares = contextShares(context, contextStale)
  const cache = cacheHitRate(context)
  const value = gaugeLine(gauge)
  const dash = gauge.ratio === null ? 0 : gauge.ratio * CIRCUMFERENCE
  const label =
    gauge.percent === null ? t('context.inputContextUnknown') : t('context.inputContext', { value })

  const items: ContextItem[] = shares
    ? shares.map((part) => ({
        label: part.label,
        tokens: part.tokens,
      }))
    : gauge.used !== null && gauge.used > 0
      ? [{ label: t('context.inputContext2'), tokens: gauge.used }]
      : []

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        className="inline-flex size-control-md shrink-0 items-center justify-center rounded-full border border-border bg-card text-muted-foreground hover:bg-element-hover hover:text-foreground data-[state=open]:border-border-strong data-[state=open]:bg-element-selected focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
        aria-label={label}
        title={label}
        onPointerEnter={openPanel}
        onPointerLeave={scheduleClose}
        onFocus={openPanel}
      >
        <svg viewBox="0 0 16 16" className="size-3.5 -rotate-90" aria-hidden="true">
          <circle cx="8" cy="8" r={R} fill="none" stroke="currentColor" strokeOpacity="0.22" strokeWidth="2.2" />
          {gauge.ratio !== null && (
            <circle
              cx="8"
              cy="8"
              r={R}
              fill="none"
              stroke="currentColor"
              strokeWidth="2.2"
              strokeLinecap="round"
              strokeDasharray={`${dash} ${CIRCUMFERENCE}`}
            />
          )}
        </svg>
      </PopoverTrigger>
      <PopoverContent
        side="top"
        align="end"
        sideOffset={8}
        onPointerEnter={openPanel}
        onPointerLeave={scheduleClose}
        onOpenAutoFocus={(e) => e.preventDefault()}
        className="w-auto overflow-hidden rounded-[22px] border bg-popover p-0 text-popover-foreground shadow-float"
      >
        <ContextMeter
          embedded
          title={t('context.inputContext2')}
          limit={gauge.total ?? 0}
          items={items}
          segments={48}
          showRemaining={false}
          width={320}
          radius={22}
          labels={{
            tokens: t('usage.tokensUnit'),
          }}
          footer={
            <div className="flex items-baseline justify-between gap-3 border-t border-border-subtle px-2.5 pt-2 pb-1 text-xs">
              <span className="text-muted-foreground">{t('context.averageCacheRate')}</span>
              <span className="font-mono tabular-nums text-foreground">
                {cache === null ? '—' : formatPercent(cache)}
              </span>
            </div>
          }
        />
      </PopoverContent>
    </Popover>
  )
}

export default ContextGauge

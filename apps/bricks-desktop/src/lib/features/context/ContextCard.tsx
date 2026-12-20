// The context occupation of the shown conversation, displayed with the
// official non-interactive React Bits SloshGauge tank and its source breakdown.
import { t, useLanguage } from '$lib/i18n/i18n'
import { useConversation, type Conversation } from '$lib/state/conversation'
import { SloshGauge } from '$lib/components/react-bits/SloshGauge'
import { useTheme } from '$lib/theme/theme'
import SectionCard from '$lib/layout/SectionCard'
import { cn } from '$lib/utils'
import { contextGauge, contextShares, formatPercent, formatShort, type ContextSource } from './contextView'

// Graduated monochrome steps so every source stays legible in both light and dark modes.
const COLOR: Record<ContextSource, string> = {
  conversation: 'bg-foreground',
  tool_results: 'bg-foreground/65',
  tool_definitions: 'bg-foreground/40',
  instructions: 'bg-foreground/22',
  other: 'bg-foreground/15',
}

export interface ContextCardProps {
  conversation: Conversation
}

export function ContextCard({ conversation }: ContextCardProps) {
  useLanguage()
  const { resolved } = useTheme()
  const status = useConversation(conversation, (c) => c.context) ?? null
  const stale = useConversation(conversation, (c) => c.contextStale) ?? false

  const gauge = contextGauge(status, stale)
  const shares = contextShares(status, stale)
  const percent = gauge.percent === null ? 0 : Math.min(100, Math.max(0, Math.round(gauge.percent)))
  const figures = `${gauge.used === null ? '—' : formatShort(gauge.used)} / ${gauge.total === null ? '—' : formatShort(gauge.total)}`
  const free = shares && gauge.used !== null && gauge.total !== null ? Math.max(0, gauge.total - gauge.used) : null

  const glassColor = resolved === 'light' ? '#ececef' : '#1d1d20'
  const liquidColor =
    gauge.ratio !== null && gauge.ratio >= 0.9
      ? '#d94848'
      : gauge.ratio !== null && gauge.ratio >= 0.75
        ? '#d99326'
        : '#e2efff'

  return (
    <SectionCard title={t('common.context')}>
      <div className="flex items-stretch gap-3.5">
        <SloshGauge
          value={percent}
          interactive={false}
          showValue={gauge.percent !== null}
          liquidColor={liquidColor}
          glassColor={glassColor}
          width={96}
          height={180}
          radius={22}
          ticks={5}
          viscosity={0.35}
          tilt={0.3}
          splash={0.2}
          unit="%"
          ariaLabel={t('context.contextUsed')}
          className="shrink-0"
        />

        <div className="flex min-w-0 flex-1 flex-col justify-between py-1">
          <div className="flex flex-col gap-0.5">
            <span className="text-caption text-muted-foreground">{t('context.contextUsed')}</span>
            <span className="font-mono text-sm font-medium tabular-nums text-foreground">{figures}</span>
          </div>

          {shares && (
            <ul className="mt-3 flex flex-col gap-1.5 text-xs" aria-label={t('context.contextBreakdown')}>
              {shares.map((part) => (
                <li key={part.source} className="flex min-w-0 items-center gap-1.5">
                  <span aria-hidden="true" className={cn('size-2 shrink-0 rounded-sm', COLOR[part.source])} />
                  <span className="min-w-0 flex-1 truncate text-foreground" title={part.label}>
                    {part.label}
                  </span>
                  <span className="shrink-0 font-mono tabular-nums text-muted-foreground">
                    {formatPercent(part.share * 100)}
                  </span>
                </li>
              ))}
              {free !== null && (
                <li className="flex min-w-0 items-center gap-1.5 pt-0.5">
                  <span aria-hidden="true" className="size-2 shrink-0 rounded-sm border border-border-strong bg-muted" />
                  <span className="min-w-0 flex-1 truncate text-muted-foreground">{t('context.freeSpace')}</span>
                  <span className="shrink-0 font-mono tabular-nums text-muted-foreground">{formatShort(free)}</span>
                </li>
              )}
            </ul>
          )}
        </div>
      </div>
    </SectionCard>
  )
}

export default ContextCard

// « Consommation »: what the model responses consumed, from the usage ledger, for every
// provider or one. Figures, a year of activity, tokens per day and per model over 7 or 30
// days, and for OpenCode Go the share of its limits the key has used.
import { Fragment, useCallback, useEffect, useRef, useState } from 'react'
import { TriangleAlertIcon } from 'lucide-react'
import { RefreshCWIcon, useIconHover, type RefreshCWIconHandle } from '$lib/components/icons'
import {
  ContributionGraph,
  ContributionGraphBlock,
  ContributionGraphCalendar,
  ContributionGraphFooter,
  type Activity,
} from '$lib/components/kibo-ui/contribution-graph'
import { ActivityRibbon, type ActivityRibbonPoint } from '$lib/components/react-bits/ActivityRibbon'
import { Alert, AlertDescription } from '$lib/components/ui/alert'
import { Button } from '$lib/components/ui/button'
import {
  Card,
  CardContent,
  CardDescription,
  CardFooter,
  CardHeader,
  CardTitle,
} from '$lib/components/ui/card'
import { Empty, EmptyHeader, EmptyTitle } from '$lib/components/ui/empty'
import { Progress } from '$lib/components/ui/progress'
import { Select, SelectContent, SelectItem, SelectTrigger } from '$lib/components/ui/select'
import { Separator } from '$lib/components/ui/separator'
import { ToggleGroup, ToggleGroupItem } from '$lib/components/ui/toggle-group'
import {
  Tooltip,
  TooltipContent,
  TooltipProvider,
  TooltipTrigger,
} from '$lib/components/ui/tooltip'
import { formatUsd } from '$lib/features/inspect/format'
import { dateTimeFormat, localeTag, numberFormat, t, useLanguage } from '$lib/i18n/i18n'
import type { GoQuota } from '$lib/ipc/bindings/GoQuota'
import type { ProviderView } from '$lib/ipc/bindings/ProviderView'
import type { UsageRow } from '$lib/ipc/bindings/UsageRow'
import { errorMessage, providersConfig, usageGoQuota, usageStats } from '$lib/ipc/client'
import { cn } from '$lib/utils'
import ProviderLogo from './ProviderLogo'
import { displayName } from './models'
import {
  ALL_PROVIDERS,
  OTHER,
  activityGrid,
  compactCount,
  dailySeries,
  forProvider,
  fromKey,
  inRange,
  modelShares,
  providerChoices,
  tokensByDay,
  totals,
  type GridMode,
} from './usage'

const ALL_SENTINEL = '__all__'
const MONOCHROME_SERIES = [
  'color-mix(in oklch, var(--foreground) 96%, transparent)',
  'color-mix(in oklch, var(--foreground) 72%, transparent)',
  'color-mix(in oklch, var(--foreground) 50%, transparent)',
  'color-mix(in oklch, var(--foreground) 32%, transparent)',
  'color-mix(in oklch, var(--foreground) 16%, transparent)',
]

const isGoProvider = (id: string, list: ProviderView[]) => {
  const p = list.find((x) => x.id === id)
  return !!p && /^https:\/\/opencode\.ai\/(inference|zen)\/go(\/|$)/i.test(p.endpoint.trim())
}

export function UsageSettings() {
  useLanguage()
  const [rows, setRows] = useState<UsageRow[] | null>(null)
  const [providers, setProviders] = useState<ProviderView[]>([])
  const [error, setError] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)
  const [provider, setProvider] = useState(ALL_PROVIDERS)
  const [mode, setMode] = useState<GridMode>('daily')
  const [range, setRange] = useState('7')
  const [quota, setQuota] = useState<GoQuota | null>(null)
  const refreshHover = useIconHover<RefreshCWIconHandle>()

  const providerRef = useRef(provider)
  providerRef.current = provider
  const providersRef = useRef(providers)
  providersRef.current = providers

  /** The Go limits of the chosen provider; a late answer for another one is dropped. */
  const pick = useCallback(async (id: string, list: ProviderView[] = providersRef.current) => {
    setQuota(null)
    if (!isGoProvider(id, list)) return
    const answer = await usageGoQuota(id).catch(() => null)
    if (providerRef.current === id) setQuota(answer)
  }, [])

  const load = useCallback(async () => {
    setLoading(true)
    try {
      const [stats, file] = await Promise.all([
        usageStats(),
        providersConfig().catch(() => null),
      ])
      const nextProviders = file?.providers ?? []
      setRows(stats.rows)
      setProviders(nextProviders)
      providersRef.current = nextProviders
      setError(null)
      void pick(providerRef.current, nextProviders)
    } catch (e) {
      setError(errorMessage(e))
    } finally {
      setLoading(false)
    }
  }, [pick])

  useEffect(() => {
    void load()
  }, [load])

  const locale = localeTag()
  const count = (n: number) => compactCount(n, locale)
  const choices = providerChoices(
    rows ?? [],
    providers.map((p) => p.id),
  )
  const nameOf = (id: string) => {
    const p = providers.find((x) => x.id === id)
    return p ? displayName(p.name, p.id) : id
  }
  const logoOf = (id: string) => providers.find((p) => p.id === id)?.logo ?? null

  const mine = forProvider(rows ?? [], provider)
  const sums = totals(mine)
  const grid = activityGrid(mine, mode)
  const days = Number(range)
  const ranged = inRange(mine, days)
  const shares = modelShares(ranged)
  const points = dailySeries(ranged, shares, days)
  const rangeTokens = shares.reduce((sum, s) => sum + s.tokens, 0)

  /** Series keys safe in CSS variable names, styled in monochrome shades. */
  const series = shares.map((s, i) => ({
    key: `m${i}`,
    share: s,
    label: s.key === OTHER ? t('usage.other') : s.model,
    color: MONOCHROME_SERIES[i] ?? MONOCHROME_SERIES[MONOCHROME_SERIES.length - 1],
  }))
  const isGo = isGoProvider(provider, providers)
  const rangeLabel = range === '7' ? t('usage.last7') : t('usage.last30')

  const dayLabel = (key: string) =>
    dateTimeFormat({ day: 'numeric', month: 'short' }).format(fromKey(key))
  const monthNames = Array.from({ length: 12 }, (_, i) =>
    dateTimeFormat({ month: 'short' }).format(new Date(2026, i, 1)),
  )
  const activityData: Activity[] = grid.flat().map((cell) => ({
    date: cell.day,
    count: cell.tokens,
    level: cell.level,
    future: cell.future,
  }))
  const startDay = grid[0]?.[0]?.day ?? ''
  const yearTokens = [...tokensByDay(mine)].reduce(
    (sum, [day, value]) => (day >= startDay ? sum + value : sum),
    0,
  )

  const ribbonData: ActivityRibbonPoint[] = points.map((p) => {
    const date = String(p.date)
    let total = 0
    let topLabel: string | undefined
    let topVal = 0
    for (const s of series) {
      const val = Number(p[s.share.key] ?? 0)
      total += val
      if (val > topVal) {
        topVal = val
        topLabel = s.label
      }
    }
    return {
      date,
      label: dayLabel(date),
      value: total,
      secondaryLabel: topLabel,
    }
  })

  const deltaFormat = numberFormat({
    style: 'percent',
    maximumFractionDigits: 0,
    signDisplay: 'exceptZero',
  })

  const percent = numberFormat({ style: 'percent', maximumFractionDigits: 0 })
  const share = numberFormat({ style: 'percent', maximumFractionDigits: 1 })

  /** The figures row, left to right. */
  const figures = [
    { label: t('usage.totalTokens'), value: count(sums.tokens), title: undefined },
    {
      label: t('usage.peakDay'),
      value: count(sums.peakTokens),
      title: sums.peakDay ? dayLabel(sums.peakDay) : undefined,
    },
    {
      label: t('usage.cost'),
      value: `${formatUsd(sums.costUsd)}${sums.unpriced > 0 ? '+' : ''}`,
      title: sums.unpriced > 0 ? t('usage.unpriced', { count: sums.unpriced }) : undefined,
    },
    {
      label: t('usage.currentStreak'),
      value: t('usage.days', { count: sums.currentStreak }),
      title: undefined,
    },
    {
      label: t('usage.longestStreak'),
      value: t('usage.days', { count: sums.longestStreak }),
      title: undefined,
    },
  ]

  const resets = (iso: string | null) =>
    iso
      ? dateTimeFormat({ weekday: 'short', hour: '2-digit', minute: '2-digit' }).format(
          new Date(iso),
        )
      : null

  return (
    <div className="flex w-full min-w-0 flex-col gap-6">
      <div className="flex flex-wrap items-center justify-end gap-2 px-1">
        <div className="flex items-center gap-2">
          <Select
            value={provider === ALL_PROVIDERS ? ALL_SENTINEL : provider}
            onValueChange={(value) => {
              const id = value === ALL_SENTINEL ? ALL_PROVIDERS : value
              setProvider(id)
              providerRef.current = id
              void pick(id)
            }}
          >
            <SelectTrigger size="sm" className="min-w-44 bg-card/75">
              {provider === ALL_PROVIDERS ? (
                t('usage.allProviders')
              ) : (
                <span className="flex min-w-0 items-center gap-2">
                  <ProviderLogo logo={logoOf(provider)} className="size-4" />
                  <span className="truncate">{nameOf(provider)}</span>
                </span>
              )}
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ALL_SENTINEL}>{t('usage.allProviders')}</SelectItem>
              {choices.map((id) => (
                <SelectItem key={id} value={id}>
                  <ProviderLogo logo={logoOf(id)} className="size-4" />
                  {nameOf(id)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Button
            variant="outline"
            size="icon-sm"
            aria-label={t('common.refresh')}
            onMouseEnter={refreshHover.onMouseEnter}
            onMouseLeave={refreshHover.onMouseLeave}
            onClick={() => void load()}
            disabled={loading}
          >
            <RefreshCWIcon ref={refreshHover.ref} className={cn(loading && 'animate-spin')} />
          </Button>
        </div>
      </div>

      {error && (
        <Alert variant="destructive" className="rounded-2xl">
          <TriangleAlertIcon aria-hidden="true" />
          <AlertDescription>{t('usage.couldNotRead', { error })}</AlertDescription>
        </Alert>
      )}

      {rows && (
        <>
          <div className="flex rounded-2xl border border-border bg-card/75 py-4 shadow-xs">
            {figures.map((figure, index) => (
              <Fragment key={figure.label}>
                {index > 0 && (
                  <Separator orientation="vertical" className="h-auto self-stretch bg-border-subtle/70" />
                )}
                <div
                  className="flex min-w-0 flex-1 flex-col items-center gap-1 px-3 text-center"
                  title={figure.title}
                >
                  <span className="text-lg font-semibold tracking-tight text-foreground tabular-nums">
                    {figure.value}
                  </span>
                  <span className="text-xs text-muted-foreground">{figure.label}</span>
                </div>
              </Fragment>
            ))}
          </div>

          {isGo && quota && (
            <Card className="gap-3 rounded-2xl border-border bg-card/75 py-4 shadow-xs">
              <CardHeader className="px-5">
                <CardTitle className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
                  {t('usage.goLimits')}
                </CardTitle>
              </CardHeader>
              <CardContent className="grid gap-4 px-5 sm:grid-cols-3">
                {quota.windows.map((w) => {
                  const resetLabel = resets(w.resets_at)
                  return (
                    <div key={w.id} className="flex flex-col gap-1.5">
                      <div className="flex items-baseline justify-between gap-2 text-xs">
                        <span className="text-foreground">
                          {w.id === 'rolling'
                            ? t('usage.window.rolling')
                            : w.id === 'weekly'
                              ? t('usage.window.weekly')
                              : t('usage.window.monthly')}
                        </span>
                        <span className="text-muted-foreground tabular-nums">
                          {percent.format(w.percent / 100)}
                        </span>
                      </div>
                      <Progress value={w.percent} max={100} />
                      {resetLabel && (
                        <span className="text-xs text-muted-foreground">
                          {t('usage.resetsAt', { when: resetLabel })}
                        </span>
                      )}
                    </div>
                  )
                })}
              </CardContent>
            </Card>
          )}

          <Card className="gap-3 rounded-2xl border-border bg-card/75 py-4 shadow-xs">
            <CardHeader className="flex flex-row items-center justify-between gap-2 px-5">
              <CardTitle className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
                {t('usage.activity')}
              </CardTitle>
              <ToggleGroup
                type="single"
                size="sm"
                variant="outline"
                value={mode}
                onValueChange={(v) => {
                  if (v) setMode(v as GridMode)
                }}
              >
                <ToggleGroupItem value="daily">{t('usage.daily')}</ToggleGroupItem>
                <ToggleGroupItem value="weekly">{t('usage.weekly')}</ToggleGroupItem>
                <ToggleGroupItem value="cumulative">{t('usage.cumulative')}</ToggleGroupItem>
              </ToggleGroup>
            </CardHeader>
            <CardContent className="px-5">
              <TooltipProvider delayDuration={0}>
                <ContributionGraph
                  data={activityData}
                  labels={{
                    months: monthNames,
                    legend: { less: t('usage.less'), more: t('usage.more') },
                  }}
                >
                  <ContributionGraphCalendar ariaLabel={t('usage.activity')}>
                    {({ activity, dayIndex, weekIndex }) =>
                      activity.future ? (
                        <ContributionGraphBlock
                          activity={activity}
                          dayIndex={dayIndex}
                          weekIndex={weekIndex}
                        />
                      ) : (
                        <Tooltip>
                          <TooltipTrigger asChild>
                            <g>
                              <ContributionGraphBlock
                                activity={activity}
                                className="cursor-pointer"
                                dayIndex={dayIndex}
                                weekIndex={weekIndex}
                              />
                            </g>
                          </TooltipTrigger>
                          <TooltipContent>
                            <p className="font-semibold">{dayLabel(activity.date)}</p>
                            <p>{t('usage.tokensCount', { amount: count(activity.count) })}</p>
                          </TooltipContent>
                        </Tooltip>
                      )
                    }
                  </ContributionGraphCalendar>
                  <ContributionGraphFooter
                    totalLabel={
                      <span className="tabular-nums">
                        {t('usage.tokensCount', { amount: count(yearTokens) })}
                      </span>
                    }
                  />
                </ContributionGraph>
              </TooltipProvider>
            </CardContent>
          </Card>

          <div className="flex flex-col gap-4">
            <div className="flex items-center justify-between gap-2 px-1">
              <h4 className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
                {t('usage.range')}
              </h4>
              <ToggleGroup
                type="single"
                size="sm"
                variant="outline"
                value={range}
                onValueChange={(v) => {
                  if (v) setRange(v)
                }}
              >
                <ToggleGroupItem value="7">{t('usage.last7')}</ToggleGroupItem>
                <ToggleGroupItem value="30">{t('usage.last30')}</ToggleGroupItem>
              </ToggleGroup>
            </div>

            <Card className="gap-4 rounded-2xl border-border bg-card/75 py-5 shadow-xs">
              <CardHeader className="px-5">
                <CardTitle className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
                  {t('usage.dailyTokens')}
                </CardTitle>
                <CardDescription className="text-xs text-muted-foreground/85">{rangeLabel}</CardDescription>
              </CardHeader>
              <CardContent className="px-5">
                {rangeTokens === 0 ? (
                  <Empty className="h-40 rounded-xl border border-dashed border-border-subtle bg-muted/20">
                    <EmptyHeader>
                      <EmptyTitle>{t('usage.noData')}</EmptyTitle>
                    </EmptyHeader>
                  </Empty>
                ) : (
                  <ActivityRibbon
                    data={ribbonData}
                    height={220}
                    color="var(--chart-1)"
                    unitLabel={t('usage.tokensUnit')}
                    ariaLabel={t('usage.dailyTokens')}
                    formatValue={count}
                    formatDelta={(r) => deltaFormat.format(r)}
                  />
                )}
              </CardContent>
            </Card>

            <Card className="flex flex-col gap-4 rounded-2xl border-border bg-card/75 py-5 shadow-xs">
              <CardHeader className="items-center px-5 pb-0 text-center">
                <CardTitle className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
                  {t('usage.byModel')}
                </CardTitle>
                <CardDescription className="text-xs text-muted-foreground/85">{rangeLabel}</CardDescription>
              </CardHeader>
              {rangeTokens === 0 ? (
                <CardContent className="px-5">
                  <Empty className="h-40 rounded-xl border border-dashed border-border-subtle bg-muted/20">
                    <EmptyHeader>
                      <EmptyTitle>{t('usage.noData')}</EmptyTitle>
                    </EmptyHeader>
                  </Empty>
                </CardContent>
              ) : (
                <>
                  <CardContent className="flex flex-col gap-3 px-5 pb-1">
                    <div className="flex items-baseline justify-center gap-2">
                      <span className="text-3xl font-bold tracking-tight text-foreground tabular-nums">
                        {count(rangeTokens)}
                      </span>
                      <span className="text-sm text-muted-foreground">{t('usage.tokensUnit')}</span>
                    </div>
                    <div
                      className="flex h-3 w-full overflow-hidden rounded-full bg-muted"
                      role="img"
                      aria-label={t('usage.byModel')}
                    >
                      {series.map((s) => (
                        <div
                          key={s.key}
                          title={`${s.label}: ${share.format(s.share.tokens / rangeTokens)}`}
                          style={{
                            width: `${(s.share.tokens / rangeTokens) * 100}%`,
                            backgroundColor: s.color,
                          }}
                        />
                      ))}
                    </div>
                  </CardContent>
                  <CardFooter className="flex-col items-stretch px-5 text-ui">
                    <div className="flex flex-col divide-y divide-border-subtle/70 border-t border-border-subtle/70 pt-1">
                      {series.map((s) => (
                        <div
                          key={s.key}
                          className="flex items-center gap-2.5 py-2 leading-none first:pt-2.5 last:pb-0"
                          title={t('usage.requests', { count: s.share.requests })}
                        >
                          <span
                            className="size-2.5 shrink-0 rounded-[2px]"
                            style={{ backgroundColor: s.color }}
                            aria-hidden="true"
                          />
                          <span className="min-w-0 flex-1 truncate font-medium">{s.label}</span>
                          <span className="text-muted-foreground tabular-nums">
                            {count(s.share.tokens)}
                          </span>
                          <span className="w-12 text-right text-muted-foreground tabular-nums">
                            {share.format(s.share.tokens / rangeTokens)}
                          </span>
                        </div>
                      ))}
                    </div>
                  </CardFooter>
                </>
              )}
            </Card>
          </div>
        </>
      )}
    </div>
  )
}

export default UsageSettings

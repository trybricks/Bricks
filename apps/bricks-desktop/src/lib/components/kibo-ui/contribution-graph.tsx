import {
  createContext,
  useContext,
  useMemo,
  type CSSProperties,
  type HTMLAttributes,
  type ReactNode,
} from 'react'
import { cn } from '$lib/utils'

export type Activity = {
  date: string
  count: number
  level: number
  /** Days after today: rendered blank and non-interactive. */
  future?: boolean
}

type ContributionGraphLabels = {
  months?: string[]
  totalCount?: string
  legend?: {
    less?: string
    more?: string
  }
}

type ContributionGraphContextValue = {
  data: Activity[]
  weeks: (Activity | undefined)[][]
  blockMargin: number
  blockRadius: number
  blockSize: number
  fontSize: number
  labels: ContributionGraphLabels
  labelHeight: number
  maxLevel: number
  totalCount: number
  weekCount: number
  year: number
  width: number
  height: number
}

const ContributionGraphContext = createContext<ContributionGraphContextValue | null>(null)

function useContributionGraph() {
  const ctx = useContext(ContributionGraphContext)
  if (!ctx) {
    throw new Error('ContributionGraph components must be used within a ContributionGraph')
  }
  return ctx
}

const DEFAULT_MONTH_LABELS = [
  'Jan',
  'Feb',
  'Mar',
  'Apr',
  'May',
  'Jun',
  'Jul',
  'Aug',
  'Sep',
  'Oct',
  'Nov',
  'Dec',
]

function parseIsoDate(date: string): Date {
  const [y, m, d] = date.split('-').map(Number)
  return new Date(y, m - 1, d)
}

function formatIsoDate(date: Date): string {
  const y = date.getFullYear()
  const m = String(date.getMonth() + 1).padStart(2, '0')
  const d = String(date.getDate()).padStart(2, '0')
  return `${y}-${m}-${d}`
}

function addDays(date: Date, days: number): Date {
  return new Date(date.getFullYear(), date.getMonth(), date.getDate() + days)
}

function groupByWeeks(activities: Activity[], weekStart: 0 | 1): (Activity | undefined)[][] {
  if (activities.length === 0) return []
  const sorted = [...activities].sort((a, b) => a.date.localeCompare(b.date))
  const byDate = new Map(sorted.map((item) => [item.date, item]))
  const firstDate = parseIsoDate(sorted[0].date)
  const lastDate = parseIsoDate(sorted[sorted.length - 1].date)

  const startOffset = (firstDate.getDay() - weekStart + 7) % 7
  const calendarStart = addDays(firstDate, -startOffset)
  const endOffset = (6 - ((lastDate.getDay() - weekStart + 7) % 7) + 7) % 7
  const calendarEnd = addDays(lastDate, endOffset)

  const weeks: (Activity | undefined)[][] = []
  let cursor = calendarStart
  while (cursor <= calendarEnd) {
    const week: (Activity | undefined)[] = []
    for (let d = 0; d < 7; d++) {
      week.push(byDate.get(formatIsoDate(cursor)))
      cursor = addDays(cursor, 1)
    }
    weeks.push(week)
  }
  return weeks
}

type MonthLabel = {
  weekIndex: number
  label: string
}

function getMonthLabels(weeks: (Activity | undefined)[][], monthNames: string[]): MonthLabel[] {
  const labels: MonthLabel[] = []
  let lastMonthKey = ''
  let lastLabelWeek = -3
  weeks.forEach((week, weekIndex) => {
    const firstActivity = week.find(Boolean)
    if (!firstActivity) return
    const monthKey = firstActivity.date.slice(0, 7)
    if (monthKey === lastMonthKey) return
    lastMonthKey = monthKey
    if (weekIndex - lastLabelWeek < 3) return
    const monthIndex = Number(firstActivity.date.slice(5, 7)) - 1
    labels.push({ weekIndex, label: monthNames[monthIndex] ?? DEFAULT_MONTH_LABELS[monthIndex] ?? '' })
    lastLabelWeek = weekIndex
  })
  return labels
}

const LEVEL_CLASSES: Record<number, string> = {
  0: 'fill-foreground/[0.06] dark:fill-foreground/[0.08]',
  1: 'fill-foreground/[0.20] dark:fill-foreground/[0.24]',
  2: 'fill-foreground/[0.38] dark:fill-foreground/[0.44]',
  3: 'fill-foreground/[0.62] dark:fill-foreground/[0.68]',
  4: 'fill-foreground/[0.88] dark:fill-foreground/[0.94]',
}

export type ContributionGraphProps = HTMLAttributes<HTMLDivElement> & {
  data: Activity[]
  blockMargin?: number
  blockRadius?: number
  blockSize?: number
  fontSize?: number
  labels?: ContributionGraphLabels
  maxLevel?: number
  style?: CSSProperties
  totalCount?: number
  weekStart?: 0 | 1
  children: ReactNode
}

export function ContributionGraph({
  data,
  blockMargin = 4,
  blockRadius = 2,
  blockSize = 12,
  fontSize = 12,
  labels: labelsProp,
  maxLevel = 4,
  style,
  totalCount: totalCountProp,
  weekStart = 1,
  className,
  children,
  ...props
}: ContributionGraphProps) {
  const weeks = useMemo(() => groupByWeeks(data, weekStart), [data, weekStart])
  const weekCount = weeks.length
  const labelHeight = fontSize + 8
  const width = weekCount > 0 ? weekCount * (blockSize + blockMargin) - blockMargin : 0
  const height = labelHeight + 7 * (blockSize + blockMargin) - blockMargin
  const totalCount = useMemo(
    () => totalCountProp ?? data.reduce((sum, item) => sum + item.count, 0),
    [data, totalCountProp],
  )
  const year = useMemo(() => {
    const last = data[data.length - 1]
    return last ? Number(last.date.slice(0, 4)) : new Date().getFullYear()
  }, [data])

  const value = useMemo<ContributionGraphContextValue>(
    () => ({
      data,
      weeks,
      blockMargin,
      blockRadius,
      blockSize,
      fontSize,
      labels: labelsProp ?? {},
      labelHeight,
      maxLevel,
      totalCount,
      weekCount,
      year,
      width,
      height,
    }),
    [data, weeks, blockMargin, blockRadius, blockSize, fontSize, labelsProp, labelHeight, maxLevel, totalCount, weekCount, year, width, height],
  )

  return (
    <ContributionGraphContext.Provider value={value}>
      <div
        className={cn('flex w-full min-w-0 flex-col gap-2', className)}
        style={{ fontSize, ...style }}
        {...props}
      >
        {children}
      </div>
    </ContributionGraphContext.Provider>
  )
}

export type ContributionGraphBlockProps = {
  activity: Activity
  dayIndex: number
  weekIndex: number
  className?: string
}

export function ContributionGraphBlock({
  activity,
  dayIndex,
  weekIndex,
  className,
}: ContributionGraphBlockProps) {
  const { blockMargin, blockRadius, blockSize, maxLevel } = useContributionGraph()
  const level = Math.max(0, Math.min(maxLevel, activity.level))
  const fillClass = activity.future
    ? 'fill-transparent'
    : (LEVEL_CLASSES[level] ?? LEVEL_CLASSES[4])

  return (
    <rect
      className={cn(fillClass, className)}
      data-date={activity.date}
      data-level={activity.future ? undefined : level}
      height={blockSize}
      rx={blockRadius}
      ry={blockRadius}
      width={blockSize}
      x={(blockSize + blockMargin) * weekIndex}
      y={(blockSize + blockMargin) * dayIndex}
    />
  )
}

export type ContributionGraphCalendarProps = Omit<HTMLAttributes<HTMLDivElement>, 'children'> & {
  hideMonthLabels?: boolean
  ariaLabel?: string
  children: (props: { activity: Activity; dayIndex: number; weekIndex: number }) => ReactNode
}

export function ContributionGraphCalendar({
  hideMonthLabels = false,
  ariaLabel,
  className,
  children,
  ...props
}: ContributionGraphCalendarProps) {
  const { weeks, blockMargin, blockSize, fontSize, labels, labelHeight, width, height } =
    useContributionGraph()
  const monthNames = labels.months ?? DEFAULT_MONTH_LABELS
  const monthLabels = useMemo(() => getMonthLabels(weeks, monthNames), [weeks, monthNames])
  const offsetY = hideMonthLabels ? 0 : labelHeight
  const viewBoxHeight = hideMonthLabels ? height - labelHeight : height

  if (weeks.length === 0) return null

  return (
    <div className={cn('w-full min-w-0 overflow-hidden', className)} {...props}>
      <svg
        className="block h-auto w-full overflow-visible"
        role="img"
        aria-label={ariaLabel}
        viewBox={`0 0 ${width} ${viewBoxHeight}`}
      >
        {!hideMonthLabels && (
          <g className="fill-muted-foreground" style={{ fontSize }}>
            {monthLabels.map(({ weekIndex, label }) => (
              <text
                key={`${weekIndex}-${label}`}
                dominantBaseline="hanging"
                x={(blockSize + blockMargin) * weekIndex}
                y={0}
              >
                {label}
              </text>
            ))}
          </g>
        )}
        <g transform={`translate(0, ${offsetY})`}>
          {weeks.map((week, weekIndex) =>
            week.map((activity, dayIndex) => {
              if (!activity) return null
              return (
                <g key={activity.date}>
                  {children({ activity, dayIndex, weekIndex })}
                </g>
              )
            }),
          )}
        </g>
      </svg>
    </div>
  )
}

export type ContributionGraphFooterProps = HTMLAttributes<HTMLDivElement> & {
  totalLabel?: ReactNode
}

export function ContributionGraphFooter({
  className,
  totalLabel,
  children,
  ...props
}: ContributionGraphFooterProps) {
  const { maxLevel, labels, blockSize, blockRadius } = useContributionGraph()
  const lessLabel = labels.legend?.less ?? 'Less'
  const moreLabel = labels.legend?.more ?? 'More'

  return (
    <div
      className={cn(
        'flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground',
        className,
      )}
      {...props}
    >
      {children ?? (
        <>
          <div>{totalLabel ?? null}</div>
          <div className="flex items-center gap-1.5">
            <span>{lessLabel}</span>
            <div className="flex items-center gap-1" aria-hidden="true">
              {Array.from({ length: maxLevel + 1 }, (_, level) => (
                <svg key={level} width={blockSize} height={blockSize}>
                  <rect
                    className={LEVEL_CLASSES[level] ?? LEVEL_CLASSES[4]}
                    data-level={level}
                    height={blockSize}
                    rx={blockRadius}
                    ry={blockRadius}
                    width={blockSize}
                  />
                </svg>
              ))}
            </div>
            <span>{moreLabel}</span>
          </div>
        </>
      )}
    </div>
  )
}

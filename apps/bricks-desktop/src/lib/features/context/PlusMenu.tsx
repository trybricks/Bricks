// « Plus »: quick monochrome tiles (Context, Usage, Memory) and inspector access
// for the shown conversation, from the top bar.
import { useCallback, useState } from 'react'
import { EllipsisVerticalIcon } from 'lucide-react'
import { DropdownMenu as DropdownMenuPrimitive } from 'radix-ui'
import { t, useLanguage } from '$lib/i18n/i18n'
import { buttonVariants } from '$lib/components/ui/button'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '$lib/components/ui/dropdown-menu'
import { Switch } from '$lib/components/ui/switch'
import { commandIcon } from '$lib/features/commands/command-visuals'
import { consumedTokens } from '$lib/features/inspect/format'
import * as ipc from '$lib/ipc/client'
import { useApp } from '$lib/state/app'
import { useConversation } from '$lib/state/conversation'
import { useRouter } from '$lib/state/router'
import { ui, type InspectorView } from '$lib/state/ui'
import { cn } from '$lib/utils'
import { ADK_ACCESS_GROUPS } from './adkAccess'
import { contextGauge } from './contextView'

const TILE_VIEWS = new Set<InspectorView>(['context', 'cost', 'memory'])

/** Whole-integer `k` formatting: 0–499 -> `0k`, 500–1499 -> `1k`, 26400 -> `26k`. */
export function formatUsageK(tokens: number): string {
  const safe = Number.isFinite(tokens) && tokens > 0 ? tokens : 0
  return `${Math.round(safe / 1000)}k`
}

export function PlusMenu() {
  useLanguage()
  const current = useApp((s) => s.current)
  const memoryEnabled = useApp((s) => s.prefs.memory_enabled)
  const route = useRouter((s) => s.route)
  const keepAwake = useConversation(current, (c) => c.keepAwake) ?? false
  const contextStatus = useConversation(current, (c) => c.context) ?? null
  const contextStale = useConversation(current, (c) => c.contextStale) ?? false
  const usageTotal = useConversation(current, (c) => c.usageTotalFull) ?? null

  const [memoryLines, setMemoryLines] = useState<number | null>(null)

  const refreshMemoryMeta = useCallback(() => {
    void ipc
      .memoryOverview()
      .then((overview) => setMemoryLines(overview.global.lines))
      .catch(() => setMemoryLines(null))
  }, [])

  // The menu opens inspectors that read the shown conversation: none without one.
  const enabled = current !== null && route === 'session'

  const gauge = contextGauge(contextStatus, contextStale)
  const contextLabel = gauge.percent === null ? '—' : `${Math.round(gauge.percent)}%`
  const usageLabel = formatUsageK(consumedTokens(usageTotal))
  const memoryLabel = !memoryEnabled
    ? t('context.memoryOff')
    : memoryLines === null
      ? '—'
      : memoryLines === 0
        ? t('settings.memoryEmpty')
        : t('webPreview.lines', { count: memoryLines })

  const allItems = ADK_ACCESS_GROUPS.flatMap((group) => group.items)
  const tileItems = ['context', 'cost', 'memory']
    .map((view) => allItems.find((item) => item.view === view))
    .filter((item): item is NonNullable<typeof item> => Boolean(item))
  const listItems = allItems.filter((item) => !TILE_VIEWS.has(item.view))

  const tileMeta: Record<string, string> = {
    context: contextLabel,
    cost: usageLabel,
    memory: memoryLabel,
  }

  function setKeepAwake(on: boolean) {
    current?.setKeepAwake(on)
  }

  return (
    <DropdownMenu
      onOpenChange={(open) => {
        if (open) refreshMemoryMeta()
      }}
    >
      <DropdownMenuTrigger
        className={cn(
          buttonVariants({ variant: 'ghost', size: 'icon-sm' }),
          'rounded-full text-muted-foreground hover:text-foreground',
        )}
        disabled={!enabled}
        aria-label={t('context.more')}
        title={t('context.more')}
      >
        <EllipsisVerticalIcon aria-hidden="true" />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-72 rounded-2xl p-1.5">
        <div className="grid grid-cols-3 gap-1 p-1">
          {tileItems.map((item) => {
            const Icon = commandIcon(item.view)
            return (
              <DropdownMenuItem
                key={item.view}
                onSelect={() => ui.open(item.view)}
                className="flex flex-col items-start gap-1 rounded-xl border border-border-subtle bg-background px-2.5 py-2 focus:bg-element-hover"
              >
                <Icon className="size-3.5 text-muted-foreground" aria-hidden="true" />
                <span className="truncate text-xs font-medium text-foreground">{item.label}</span>
                <span className="text-xs text-muted-foreground tabular-nums">
                  {tileMeta[item.view] ?? '—'}
                </span>
              </DropdownMenuItem>
            )
          })}
        </div>

        <DropdownMenuSeparator />

        <DropdownMenuGroup>
          <DropdownMenuLabel>{t('common.conversation')}</DropdownMenuLabel>
          {listItems.map((item) => {
            const Icon = commandIcon(item.view)
            return (
              <DropdownMenuItem key={item.view} onSelect={() => ui.open(item.view)}>
                <Icon aria-hidden="true" />
                <span>{item.label}</span>
              </DropdownMenuItem>
            )
          })}
        </DropdownMenuGroup>

        <DropdownMenuSeparator />

        <DropdownMenuPrimitive.CheckboxItem
          checked={keepAwake}
          onCheckedChange={(checked) => setKeepAwake(checked === true)}
          onSelect={(e) => e.preventDefault()}
          className="flex cursor-default items-center gap-3 rounded-lg px-2 py-1.5 outline-hidden select-none focus:bg-element-hover focus:text-foreground"
        >
          <span className="flex min-w-0 flex-1 flex-col">
            <span className="text-sm">{t('common.keepTheComputerAwake')}</span>
            <span className="text-xs text-muted-foreground">{t('context.onlyForThisSession')}</span>
          </span>
          {/* The settings' Switch, as the item's picture: the item itself is the control. */}
          <Switch checked={keepAwake} tabIndex={-1} aria-hidden="true" className="pointer-events-none" />
        </DropdownMenuPrimitive.CheckboxItem>
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

export default PlusMenu

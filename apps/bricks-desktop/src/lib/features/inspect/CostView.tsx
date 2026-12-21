// Session consumption and cost (`/cost`, `/usage`, `details`). Figures come from
// the engine's usage events; nothing is priced or counted again here.
import { useEffect, useId, useState } from 'react'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import { t, useLanguage } from '$lib/i18n/i18n'
import type { InspectorState } from '$lib/state/ui'
import type { Usage } from '$lib/ipc/engine'
import * as ipc from '$lib/ipc/client'
import { useApp } from '$lib/state/app'
import { useConversation } from '$lib/state/conversation'
import { Button } from '$lib/components/ui/button'
import { Skeleton } from '$lib/components/ui/skeleton'
import {
  consumedTokens,
  costCell,
  costOf,
  formatClock,
  formatInt,
  formatUsd,
  shortText,
} from './format'

export function CostView({ args }: { args: InspectorState['args'] }) {
  useLanguage()
  const uid = useId()
  const conv = useApp((s) => s.current)
  useConversation(conv)
  const sessionId = conv?.sessionId ?? null

  const [showDetails, setShowDetails] = useState(() => args.details === true || args.details === 'true')

  /** Totals read from the snapshot when the view opens (used until a live usage arrives). */
  const [openedUsage, setOpenedUsage] = useState<Usage | null>(null)
  const [loaded, setLoaded] = useState(false)
  const [loadError, setLoadError] = useState<string | null>(null)

  useEffect(() => {
    if (!sessionId) {
      setOpenedUsage(null)
      setLoadError(null)
      setLoaded(true)
      return
    }
    let cancelled = false
    setLoaded(false)
    setLoadError(null)
    ipc
      .sessionSnapshot(sessionId)
      .then(
        (snap) => {
          if (cancelled) return
          setOpenedUsage(snap.usage)
        },
        (e: unknown) => {
          if (cancelled) return
          setLoadError(ipc.errorMessage(e))
        },
      )
      .finally(() => {
        if (!cancelled) setLoaded(true)
      })
    return () => {
      cancelled = true
    }
  }, [sessionId])

  const live = Boolean(conv?.usageTotalFull)
  const total: Usage | null = conv?.usageTotalFull ?? openedUsage
  const consumed = consumedTokens(total) > 0
  const cost = costOf(total)
  const requests = conv?.context?.totals ?? null
  const runRows = conv ? [...conv.runUsages.entries()] : []
  const turns = conv?.turnUsages ?? []

  function runPrompt(runId: string | undefined): string {
    if (!runId) return '—'
    const prompt = conv?.runs.get(runId)?.prompt
    return prompt ? shortText(prompt, 60) : t('inspect.questionUnavailable')
  }

  return (
    <ScrollArea className="min-h-0 flex-1" viewportClass="max-h-[calc(85vh-3.5rem)]">
      <div className="flex min-w-0 flex-col">
        <section aria-labelledby={`${uid}-session`}>
        <div className="flex items-center justify-between gap-2 border-b border-border-subtle px-5 py-2.5">
          <h3 id={`${uid}-session`} className="text-caption font-medium text-muted-foreground">
            {t('common.session')}
          </h3>
          <Button
            variant="ghost"
            size="compact"
            aria-expanded={showDetails}
            onClick={() => setShowDetails((prev) => !prev)}
          >
            {showDetails ? t('inspect.hideTheDetails') : t('inspect.viewTheDetailsPerAnswer')}
          </Button>
        </div>

        <div className="px-5 py-2">
          {!loaded && !live ? (
            <Skeleton className="my-2 h-24 w-full" />
          ) : !total || !consumed ? (
            <p className="py-3 text-ui text-muted-foreground">{t('inspect.noUsageObserved')}</p>
          ) : (
            <dl className="divide-y divide-border-subtle text-ui">
              <div className="flex items-baseline justify-between gap-4 py-2">
                <dt className="text-muted-foreground">{t('inspect.requests')}</dt>
                <dd className="text-right tabular-nums">
                  {requests ? formatInt(requests.requests) : '—'}
                  {requests && requests.compaction_requests > 0 && (
                    <span className="ml-1.5 text-caption text-muted-foreground">
                      {t('inspect.includingForCompaction', {
                        compactionRequests: formatInt(requests.compaction_requests),
                      })}
                    </span>
                  )}
                  {requests && requests.requests_without_usage > 0 && (
                    <span className="ml-1.5 text-caption text-muted-foreground">
                      {t('inspect.withoutTokenCount', {
                        requestsWithoutUsage: formatInt(requests.requests_without_usage),
                      })}
                    </span>
                  )}
                </dd>
              </div>

              <div className="flex items-baseline justify-between gap-4 py-2">
                <dt className="text-muted-foreground">{t('common.enter')}</dt>
                <dd className="font-mono text-compact tabular-nums">
                  {t('common.tokens', { tokens: formatInt(total.input_tokens) })}
                </dd>
              </div>

              <div className="flex items-baseline justify-between gap-4 py-2">
                <dt className="text-muted-foreground">{t('common.output')}</dt>
                <dd className="font-mono text-compact tabular-nums">
                  {t('common.tokens', { tokens: formatInt(total.output_tokens) })}
                </dd>
              </div>

              <div className="flex items-baseline justify-between gap-4 py-2">
                <dt className="text-muted-foreground">{t('inspect.includingReasoning')}</dt>
                <dd className="font-mono text-compact tabular-nums">
                  {t('common.tokens', { tokens: formatInt(total.output_token_details.reasoning_tokens) })}
                </dd>
              </div>

              <div className="flex items-baseline justify-between gap-4 py-2">
                <dt className="text-muted-foreground">{t('inspect.cacheRead')}</dt>
                <dd className="font-mono text-compact tabular-nums">
                  {t('common.tokens', { tokens: formatInt(total.input_token_details.cache_read_tokens) })}
                </dd>
              </div>

              <div className="flex items-baseline justify-between gap-4 py-2">
                <dt className="text-muted-foreground">{t('inspect.cacheWrite')}</dt>
                <dd className="font-mono text-compact tabular-nums">
                  {t('common.tokens', { tokens: formatInt(total.input_token_details.cache_write_tokens) })}
                </dd>
              </div>

              <div className="flex items-baseline justify-between gap-4 py-2">
                <dt className="text-muted-foreground">{t('inspect.total')}</dt>
                <dd className="font-mono text-compact tabular-nums">
                  {t('common.tokens', { tokens: formatInt(consumedTokens(total)) })}
                </dd>
              </div>

              <div className="flex items-baseline justify-between gap-4 py-2">
                <dt className="text-muted-foreground">{t('inspect.cost')}</dt>
                <dd className="font-mono text-compact font-semibold tabular-nums">
                  {cost.kind === 'exact' ? (
                    <span>{formatUsd(cost.usd)}</span>
                  ) : cost.kind === 'partial' ? (
                    <span>{t('inspect.atLeast', { usd: formatUsd(cost.usd) })}</span>
                  ) : (
                    <span className="font-sans font-normal text-muted-foreground">
                      {t('inspect.unknownCostNoPricingConfigured')}
                    </span>
                  )}
                </dd>
              </div>
            </dl>
          )}
          {loadError && !total && (
            <p role="alert" className="pb-2 text-ui text-destructive">
              {t('inspect.couldNotReloadTheTotals', { loadError })}
            </p>
          )}
        </div>
      </section>

      <section className="flex flex-col gap-3 border-t border-border-subtle px-5 py-4" aria-labelledby={`${uid}-runs`}>
        <h3 id={`${uid}-runs`} className="text-caption font-medium text-muted-foreground">
          {t('inspect.perTurnRootRun')}
        </h3>
        {runRows.length === 0 ? (
          <p className="text-ui text-muted-foreground">{t('inspect.noTurnCounted')}</p>
        ) : (
          runRows.map(([rootId, ru]) => (
            <div key={rootId} className="flex min-w-0 flex-col gap-2 rounded-xl border border-border-subtle bg-surface p-3.5">
              <p className="text-ui text-pretty">
                <span className="text-muted-foreground">{t('inspect.turn')}</span> {runPrompt(rootId)}
              </p>
              <ScrollArea orientation="horizontal">
                <table className="w-full min-w-[22rem] text-xs tabular-nums">
                  <thead>
                    <tr className="text-muted-foreground">
                      <th scope="col" className="py-1 text-left font-normal">
                        <span className="sr-only">{t('inspect.measure')}</span>
                      </th>
                      <th scope="col" className="py-1 text-right font-normal">
                        {t('inspect.own')}
                      </th>
                      <th scope="col" className="py-1 text-right font-normal">
                        {t('common.subAgents')}
                      </th>
                      <th scope="col" className="py-1 text-right font-normal">
                        {t('inspect.turnTotal')}
                      </th>
                    </tr>
                  </thead>
                  <tbody>
                    <tr className="border-t border-border-subtle">
                      <th scope="row" className="py-1 text-left font-normal text-muted-foreground">
                        {t('common.enter')}
                      </th>
                      <td className="py-1 text-right">{formatInt(ru.own.input_tokens)}</td>
                      <td className="py-1 text-right">{formatInt(ru.descendants.input_tokens)}</td>
                      <td className="py-1 text-right">{formatInt(ru.total.input_tokens)}</td>
                    </tr>
                    <tr className="border-t border-border-subtle">
                      <th scope="row" className="py-1 text-left font-normal text-muted-foreground">
                        {t('common.output')}
                      </th>
                      <td className="py-1 text-right">{formatInt(ru.own.output_tokens)}</td>
                      <td className="py-1 text-right">{formatInt(ru.descendants.output_tokens)}</td>
                      <td className="py-1 text-right">{formatInt(ru.total.output_tokens)}</td>
                    </tr>
                    <tr className="border-t border-border-subtle">
                      <th scope="row" className="py-1 text-left font-normal text-muted-foreground">
                        {t('inspect.total')}
                      </th>
                      <td className="py-1 text-right">{formatInt(consumedTokens(ru.own))}</td>
                      <td className="py-1 text-right">{formatInt(consumedTokens(ru.descendants))}</td>
                      <td className="py-1 text-right">{formatInt(consumedTokens(ru.total))}</td>
                    </tr>
                    <tr className="border-t border-border-subtle">
                      <th scope="row" className="py-1 text-left font-normal text-muted-foreground">
                        {t('inspect.cost')}
                      </th>
                      <td className="py-1 text-right">{costCell(costOf(ru.own))}</td>
                      <td className="py-1 text-right">{costCell(costOf(ru.descendants))}</td>
                      <td className="py-1 text-right font-medium text-foreground">{costCell(costOf(ru.total))}</td>
                    </tr>
                  </tbody>
                </table>
              </ScrollArea>
              {!ru.final_total && (
                <p className="text-xs text-pretty text-muted-foreground">
                  {t('inspect.provisionalTotal', { count: ru.pending_agents })}
                </p>
              )}
            </div>
          ))
        )}
      </section>

      {showDetails && (
        <section className="flex flex-col gap-2 border-t border-border-subtle px-5 py-4" aria-labelledby={`${uid}-turns`}>
          <h3 id={`${uid}-turns`} className="text-caption font-medium text-muted-foreground">
            {t('inspect.perAnswer')}
          </h3>
          {turns.length === 0 ? (
            <p className="text-ui text-pretty text-muted-foreground">
              {t('inspect.noAnswerReceivedSinceTheSession')}
            </p>
          ) : (
            <>
              <ScrollArea orientation="horizontal">
                <table className="w-full min-w-[32rem] text-xs tabular-nums">
                  <thead>
                    <tr className="text-muted-foreground">
                      <th scope="col" className="py-1 text-left font-normal">
                        #
                      </th>
                      <th scope="col" className="py-1 text-left font-normal">
                        {t('inspect.time')}
                      </th>
                      <th scope="col" className="py-1 text-left font-normal">
                        {t('inspect.turn2')}
                      </th>
                      <th scope="col" className="py-1 text-right font-normal">
                        {t('common.enter')}
                      </th>
                      <th scope="col" className="py-1 text-right font-normal">
                        {t('common.output')}
                      </th>
                      <th scope="col" className="py-1 text-right font-normal">
                        {t('inspect.cacheRead2')}
                      </th>
                      <th scope="col" className="py-1 text-right font-normal">
                        {t('inspect.cost')}
                      </th>
                    </tr>
                  </thead>
                  <tbody>
                    {turns.map((turn, i) => (
                      <tr key={i} className="border-t border-border-subtle">
                        <td className="py-1.5 text-muted-foreground">{i + 1}</td>
                        <td className="py-1.5">{formatClock(turn.at)}</td>
                        <td className="max-w-[12rem] truncate py-1.5" title={runPrompt(turn.runId)}>
                          {runPrompt(turn.runId)}
                        </td>
                        <td className="py-1.5 text-right">{formatInt(turn.usage.input_tokens)}</td>
                        <td className="py-1.5 text-right">{formatInt(turn.usage.output_tokens)}</td>
                        <td className="py-1.5 text-right">{formatInt(turn.usage.input_token_details.cache_read_tokens)}</td>
                        <td className="py-1.5 text-right">{costCell(costOf(turn.usage))}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </ScrollArea>
              <p className="text-caption text-pretty text-muted-foreground">
                {t('inspect.answersShown', { count: turns.length })}
              </p>
            </>
          )}
        </section>
      )}
      </div>
    </ScrollArea>
  )
}

export default CostView

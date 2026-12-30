// One model of a provider: serving provider logo (matching the chat picker), clean display name,
// context badge, colored modality badges, ephemeral test readout, edit/delete, and enable switch.
// Clicking the name expands Nom API, Contexte, Coût ($), and Effort inline.
import { useId, useState } from 'react'
import {
  CircleCheckIcon,
  CircleXIcon,
  PencilIcon,
  PlugIcon,
  TrashIcon,
} from 'lucide-react'
import { Badge } from '$lib/components/ui/badge'
import { Button } from '$lib/components/ui/button'
import { Item, ItemActions, ItemContent, ItemFooter, ItemTitle } from '$lib/components/ui/item'
import { Spinner } from '$lib/components/ui/spinner'
import { Switch } from '$lib/components/ui/switch'
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '$lib/components/ui/tooltip'
import { localeTag, t, useLanguage } from '$lib/i18n/i18n'
import type { CatalogModelView } from '$lib/ipc/bindings/CatalogModelView'
import type { ModelView } from '$lib/ipc/bindings/ModelView'
import { cn } from '$lib/utils'
import { formatPrice } from './format'
import ModalityBadges from './ModalityBadges'
import ProviderLogo from './ProviderLogo'
import { displayName, profileLabel } from './models'
import { compactCount } from './usage'

/** Where the last test of the model stands. */
export type ModelTest =
  | { state: 'running' }
  | { state: 'passed'; ms: number }
  | { state: 'failed'; error: string }

export interface ModelRowProps {
  model: ModelView
  catalogModel?: CatalogModelView | null
  providerLogo?: string | null
  providerName?: string | null
  /** True in the flat "all models" view to show the serving provider name and right-aligned price. */
  showProvider?: boolean
  /** Active (ephemeral) test feedback shown briefly beside the plug icon. */
  test: ModelTest | null
  /** Last completed test kept strictly for the hover tooltip. */
  lastTest?: ModelTest | null
  busy?: boolean
  onTest: () => void
  onEdit: () => void
  onDelete: () => void
  onToggle: (enabled: boolean) => void
}

function compactPriceNumber(value: string | null | undefined): string {
  if (value == null || value.trim() === '') return '—'
  return formatPrice(value).replace(/^\$/, '')
}

function compactCostTriple(model: ModelView): string {
  if (!model.pricing) return t('settings.notProvided')
  return `${compactPriceNumber(model.pricing.input)}/${compactPriceNumber(model.pricing.output)}/${compactPriceNumber(model.pricing.cache_read)}`
}

export function ModelRow({
  model,
  catalogModel = null,
  providerLogo = null,
  providerName = null,
  showProvider = false,
  test,
  lastTest = null,
  busy = false,
  onTest,
  onEdit,
  onDelete,
  onToggle,
}: ModelRowProps) {
  useLanguage()
  const uid = useId()
  const detailId = `${uid}-detail`
  const title = displayName(model.name, model.id)
  const context = model.max_input_tokens
  const [expanded, setExpanded] = useState(false)
  // Always display the serving provider's logo, matching catalog.ts / chat ModelSelect.
  const rowLogo = providerLogo ?? catalogModel?.lab_logo ?? null
  const locale = localeTag()
  const tooltipTest = test ?? lastTest

  // Show the serving provider only in the flat "all models" view (never the creator lab name).
  const secondaryLabel = showProvider && providerName ? providerName : null

  return (
    <Item size="sm" className={cn('flex-wrap gap-y-2 px-4 py-2.5', !model.enabled && 'opacity-60')}>
      <ItemContent className="min-w-0 flex-1">
        <ItemTitle className="w-full min-w-0 gap-2.5">
          {rowLogo && (
            <span className="flex size-7 shrink-0 items-center justify-center rounded-lg border border-border-subtle bg-secondary">
              <ProviderLogo logo={rowLogo} className="size-4" />
            </span>
          )}
          <button
            type="button"
            className="min-w-0 truncate rounded-sm text-left text-ui font-medium text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
            title={title}
            aria-expanded={expanded}
            aria-controls={expanded ? detailId : undefined}
            onClick={() => setExpanded((prev) => !prev)}
          >
            {title}
          </button>
          {secondaryLabel && (
            <span className="shrink-0 text-xs font-normal text-muted-foreground">
              · {secondaryLabel}
            </span>
          )}
        </ItemTitle>
      </ItemContent>

      <div className="flex shrink-0 items-center gap-2">
        <Badge
          variant="outline"
          className="shrink-0 whitespace-nowrap font-normal text-muted-foreground tabular-nums"
          title={t('settings.contextTokens', { count: context })}
        >
          {compactCount(context, locale)}
        </Badge>
        <div className="hidden items-center md:flex">
          <ModalityBadges
            input={model.input_modalities}
            output={model.output_modalities}
          />
        </div>
        {showProvider && (
          <span className="hidden w-24 shrink-0 text-right text-xs text-muted-foreground tabular-nums lg:inline-block">
            {model.pricing
              ? `${formatPrice(model.pricing.input)} / ${formatPrice(model.pricing.output)}`
              : '—'}
          </span>
        )}
      </div>

      <ItemActions className="gap-1">
        {test?.state === 'passed' && (
          <span className="text-xs font-medium text-success tabular-nums transition-opacity duration-300">
            {test.ms} ms
          </span>
        )}
        {test?.state === 'failed' && (
          <span className="max-w-28 truncate text-xs font-medium text-destructive transition-opacity duration-300">
            {test.error}
          </span>
        )}

        <TooltipProvider delayDuration={0}>
          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                variant="ghost"
                size="icon-sm"
                className={cn(
                  'text-muted-foreground',
                  test?.state === 'passed' && 'text-success',
                  test?.state === 'failed' && 'text-destructive',
                )}
                aria-label={t('settings.testModel', { title })}
                disabled={test?.state === 'running'}
                onClick={onTest}
              >
                {test?.state === 'running' ? (
                  <Spinner />
                ) : test?.state === 'passed' ? (
                  <CircleCheckIcon />
                ) : test?.state === 'failed' ? (
                  <CircleXIcon />
                ) : (
                  <PlugIcon />
                )}
              </Button>
            </TooltipTrigger>
            <TooltipContent className="max-w-sm">
              {tooltipTest?.state === 'passed'
                ? t('settings.testLastPassed', { ms: tooltipTest.ms })
                : tooltipTest?.state === 'failed'
                  ? t('settings.testLastFailed', { error: tooltipTest.error })
                  : t('settings.testModel', { title })}
            </TooltipContent>
          </Tooltip>

          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                variant="ghost"
                size="icon-sm"
                className="text-muted-foreground"
                aria-label={t('settings.editModel', { id: title })}
                onClick={onEdit}
              >
                <PencilIcon />
              </Button>
            </TooltipTrigger>
            <TooltipContent>{t('settings.editTheModel')}</TooltipContent>
          </Tooltip>

          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                variant="ghost"
                size="icon-sm"
                className="text-muted-foreground hover:text-destructive"
                aria-label={t('settings.deleteModel', { title })}
                onClick={onDelete}
              >
                <TrashIcon />
              </Button>
            </TooltipTrigger>
            <TooltipContent>{t('settings.deleteTheModel')}</TooltipContent>
          </Tooltip>
        </TooltipProvider>

        <Switch
          checked={model.enabled}
          onCheckedChange={onToggle}
          disabled={busy}
          aria-label={t('settings.enableModel', { title })}
        />
      </ItemActions>

      {expanded && (
        <ItemFooter className="basis-full border-t border-border-subtle/70 pt-3">
          <dl
            id={detailId}
            className="grid w-full grid-cols-2 gap-x-4 gap-y-2.5 pl-9 text-xs sm:grid-cols-4"
          >
            <div className="col-span-2 sm:col-span-1">
              <dt className="text-muted-foreground">{t('settings.apiName')}</dt>
              <dd className="mt-0.5 font-mono break-all text-foreground">{model.api_model}</dd>
            </div>

            <div>
              <dt className="text-muted-foreground">{t('common.context')}</dt>
              <dd className="mt-0.5 text-foreground tabular-nums">
                {compactCount(model.max_input_tokens, locale)} / {compactCount(model.max_output_tokens, locale)}
              </dd>
            </div>

            <div>
              <dt className="text-muted-foreground">{t('settings.costUsd')}</dt>
              <dd className="mt-0.5 text-foreground tabular-nums">
                {compactCostTriple(model)}
              </dd>
            </div>

            <div>
              <dt className="text-muted-foreground">{t('sessionInfo.effort')}</dt>
              <dd className="mt-0.5 text-foreground">
                {model.profiles.length === 0
                  ? t('settings.none')
                  : model.profiles.map(profileLabel).join(', ')}
              </dd>
            </div>
          </dl>
        </ItemFooter>
      )}
    </Item>
  )
}

export default ModelRow

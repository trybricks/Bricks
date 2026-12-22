// Edits a permission policy: the mode in one click, and for Choose an effect per group and
// per tool. Every change is handed to `onchange` as a whole policy; the caller saves it and
// passes the policy in force back.
import { ChevronRightIcon, Undo2Icon } from 'lucide-react'
import { t, useLanguage } from '$lib/i18n/i18n'
import { Badge } from '$lib/components/ui/badge'
import { Button } from '$lib/components/ui/button'
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '$lib/components/ui/collapsible'
import { ToggleGroup, ToggleGroupItem } from '$lib/components/ui/toggle-group'
import { cn } from '$lib/utils'
import type { RuleEffect, SessionPolicy } from '$lib/ipc/engine'
import {
  EFFECT_OPTIONS,
  GROUP_ROWS,
  MODE_OPTIONS,
  isPermissionMode,
  isRuleEffect,
  toolRows,
  withGroup,
  withMode,
  withTool,
  type PolicyTool,
} from './policy'

export interface PolicyEditorProps {
  policy: SessionPolicy
  /** The tools a rule of their own can be given. */
  tools: readonly PolicyTool[]
  disabled?: boolean
  onchange: (policy: SessionPolicy) => void
}

function EffectToggle({
  own,
  inherited,
  label,
  disabled,
  onPick,
}: {
  own: RuleEffect | null
  /** The effect in force without a rule of its own, shown dimmed. */
  inherited?: RuleEffect | null
  label: string
  disabled: boolean
  onPick: (next: RuleEffect) => void
}) {
  const shown = own ?? inherited ?? null
  return (
    <ToggleGroup
      type="single"
      size="sm"
      variant="outline"
      value={shown ?? ''}
      // Pressing the effect shown sends an empty value: an inherited one
      // becomes the rule, the rule in force stays.
      onValueChange={(next) => {
        const picked = next || (own === null ? shown : null)
        if (isRuleEffect(picked)) onPick(picked)
      }}
      disabled={disabled}
      aria-label={label}
      className="shrink-0"
    >
      {EFFECT_OPTIONS.map(({ value, label: name, icon: Icon }) => (
        <ToggleGroupItem
          key={value}
          value={value}
          aria-label={name}
          title={name}
          className={cn(own === null && 'data-[state=on]:bg-accent/50 data-[state=on]:text-muted-foreground')}
        >
          <Icon aria-hidden="true" />
        </ToggleGroupItem>
      ))}
    </ToggleGroup>
  )
}

export function PolicyEditor({ policy, tools, disabled = false, onchange }: PolicyEditorProps) {
  useLanguage()

  const mode = policy.chosen ? policy.mode : null
  const rows = toolRows(policy, tools)
  const ownRules = rows.filter((row) => row.own !== null).length

  return (
    <div className="flex flex-col gap-4">
      <ToggleGroup
        type="single"
        variant="outline"
        value={mode ?? ''}
        onValueChange={(next) => isPermissionMode(next) && onchange(withMode(policy, next))}
        disabled={disabled}
        aria-label={t('permissions.mode')}
      >
        {MODE_OPTIONS.map(({ value, label, icon: Icon, recommended }) => (
          <ToggleGroupItem key={value} value={value} className="px-4">
            <Icon aria-hidden="true" />
            {label}
            {recommended && (
              <span className="font-normal text-muted-foreground">{t('permissions.recommended')}</span>
            )}
          </ToggleGroupItem>
        ))}
      </ToggleGroup>

      {mode === 'choose' && (
        <>
          <ul className="flex flex-col gap-2">
            {GROUP_ROWS.map((row) => (
              <li key={row.key} className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1.5">
                <span className="text-sm">{row.label}</span>
                <EffectToggle
                  own={policy.rules[row.key]}
                  label={row.label}
                  disabled={disabled}
                  onPick={(next) => onchange(withGroup(policy, row.key, next))}
                />
              </li>
            ))}
          </ul>

          <Collapsible className="flex flex-col gap-2">
            <CollapsibleTrigger asChild>
              <Button variant="ghost" size="sm" className="group/tools -ml-2 self-start">
                <ChevronRightIcon
                  className="transition-transform group-data-[state=open]/tools:rotate-90"
                  aria-hidden="true"
                />
                {t('permissions.perTool')}
                {ownRules > 0 && <Badge variant="secondary">{ownRules}</Badge>}
              </Button>
            </CollapsibleTrigger>
            <CollapsibleContent className="flex flex-col gap-3">
              <ul className="flex flex-col gap-2">
                {rows.map((row) => (
                  <li
                    key={row.name}
                    className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1.5"
                  >
                    <span className="min-w-0 font-mono text-xs break-all">{row.name}</span>
                    <div className="flex items-center gap-2">
                      {row.own !== null && (
                        <Button
                          size="icon"
                          variant="ghost"
                          className="size-8"
                          aria-label={t('permissions.removeTheRuleFor', { name: row.name })}
                          title={t('permissions.removeTheRuleFor', { name: row.name })}
                          disabled={disabled}
                          onClick={() => onchange(withTool(policy, row.name, null))}
                        >
                          <Undo2Icon aria-hidden="true" />
                        </Button>
                      )}
                      <EffectToggle
                        own={row.own}
                        inherited={row.inherited}
                        label={row.name}
                        disabled={disabled}
                        onPick={(next) => onchange(withTool(policy, row.name, next))}
                      />
                    </div>
                  </li>
                ))}
              </ul>
            </CollapsibleContent>
          </Collapsible>
        </>
      )}
    </div>
  )
}

export default PolicyEditor

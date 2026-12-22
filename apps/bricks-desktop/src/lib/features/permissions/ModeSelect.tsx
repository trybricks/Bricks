// The permission mode of the conversation, one click away under the composer. It changes this
// conversation only; Choose opens the configuration, where its rules are edited.
import { useState } from 'react'
import { ChevronDownIcon, PencilIcon, ShieldIcon } from 'lucide-react'
import { t, useLanguage } from '$lib/i18n/i18n'
import { Button } from '$lib/components/ui/button'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '$lib/components/ui/dropdown-menu'
import { app } from '$lib/state/app'
import { useConversation, type Conversation } from '$lib/state/conversation'
import { ui } from '$lib/state/ui'
import { MODE_OPTIONS, isPermissionMode, modeLabel, withMode } from './policy'

export interface ModeSelectProps {
  conversation: Conversation | null
  onError: (message: string | null) => void
}

export function ModeSelect({ conversation, onError }: ModeSelectProps) {
  useLanguage()
  const policy = useConversation(conversation, (c) => c.permissions)?.policy ?? null
  const [sending, setSending] = useState(false)

  if (!conversation || !policy) return null

  const ModeIcon = MODE_OPTIONS.find((o) => policy.chosen && o.value === policy.mode)?.icon ?? ShieldIcon

  async function choose(next: string) {
    if (!conversation || !policy || sending || !isPermissionMode(next)) return
    setSending(true)
    const refusal = await app.setPermissions(conversation.sessionId, withMode(policy, next))
    setSending(false)
    onError(refusal)
    if (!refusal && next === 'choose') ui.open('config')
  }

  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button
          variant="ghost"
          size="sm"
          disabled={sending}
          className="shrink-0 gap-1.5 px-2 text-ui font-normal"
          aria-label={t('permissions.modeOfThisConversation', { mode: modeLabel(policy) })}
        >
          <ModeIcon className="size-3.5 text-muted-foreground" aria-hidden="true" />
          {modeLabel(policy)}
          <ChevronDownIcon className="size-3.5 text-muted-foreground" aria-hidden="true" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent side="top" align="start" className="w-80">
        <DropdownMenuLabel>{t('permissions.thisConversation')}</DropdownMenuLabel>
        <DropdownMenuRadioGroup
          value={policy.chosen ? policy.mode : ''}
          onValueChange={(next) => void choose(next)}
        >
          {MODE_OPTIONS.map((option) => (
            <DropdownMenuRadioItem key={option.value} value={option.value}>
              <option.icon className="mt-0.5 self-start text-muted-foreground" aria-hidden="true" />
              <span className="flex min-w-0 flex-col">
                <span className="font-medium">
                  {option.label}
                  {option.recommended && (
                    <span className="font-normal text-muted-foreground"> {t('permissions.recommended')}</span>
                  )}
                </span>
                <span className="text-xs text-pretty text-muted-foreground">{option.detail}</span>
              </span>
            </DropdownMenuRadioItem>
          ))}
        </DropdownMenuRadioGroup>
        {policy.chosen && policy.mode === 'choose' && (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuItem onSelect={() => ui.open('config')}>
              <PencilIcon aria-hidden="true" />
              {t('permissions.editTheRules')}
            </DropdownMenuItem>
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

export default ModeSelect

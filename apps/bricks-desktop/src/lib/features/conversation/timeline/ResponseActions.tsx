// The actions of a complete response: copy its Markdown, fork the conversation,
// and show when the answer finished.
import { useEffect, useRef, useState } from 'react'
import { CheckIcon, GitForkIcon } from 'lucide-react'
import { CopyIcon, useIconHover, type CopyIconHandle } from '$lib/components/icons'
import { localeTag, t, useLanguage } from '$lib/i18n/i18n'
import { MessageFooter } from '$lib/components/ui/message'
import { TooltipProvider } from '$lib/components/ui/tooltip'
import { useClock } from '$lib/features/navigation/clock'
import { shortRelativeDate } from '$lib/features/navigation/format'
import { app } from '$lib/state/app'
import MessageAction from './MessageAction'

export interface ResponseActionsProps {
  text: string
  sessionId: string
  finishedAt?: number | null
}

export function ResponseActions({ text, sessionId, finishedAt = null }: ResponseActionsProps) {
  useLanguage()
  const now = useClock()
  const [copied, setCopied] = useState(false)
  const [forking, setForking] = useState(false)
  const [copyError, setCopyError] = useState<string | null>(null)
  const copyHover = useIconHover<CopyIconHandle>()
  const timerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  useEffect(() => () => clearTimeout(timerRef.current), [])

  async function copy() {
    try {
      await navigator.clipboard.writeText(text)
      setCopyError(null)
      setCopied(true)
      clearTimeout(timerRef.current)
      timerRef.current = setTimeout(() => setCopied(false), 2000)
    } catch (e) {
      setCopied(false)
      setCopyError(e instanceof Error ? e.message : String(e))
    }
  }

  async function fork() {
    if (!sessionId || forking) return
    setForking(true)
    try {
      await app.forkSession(sessionId)
    } finally {
      setForking(false)
    }
  }

  return (
    <TooltipProvider delayDuration={400}>
      <MessageFooter className="mt-1 gap-0.5 px-0 py-0.5">
        <MessageAction
          label={t('common.copy')}
          onclick={() => void copy()}
          onMouseEnter={copyHover.onMouseEnter}
          onMouseLeave={copyHover.onMouseLeave}
        >
          {copied ? <CheckIcon aria-hidden="true" /> : <CopyIcon ref={copyHover.ref} aria-hidden="true" />}
        </MessageAction>
        {sessionId && (
          <MessageAction
            label={t('navigation.fork')}
            disabled={forking}
            onclick={() => void fork()}
          >
            <GitForkIcon aria-hidden="true" />
          </MessageAction>
        )}
        {finishedAt !== null && Number.isFinite(finishedAt) && (
          <time
            dateTime={new Date(finishedAt).toISOString()}
            title={new Date(finishedAt).toLocaleString(localeTag())}
            className="ml-1 text-caption tabular-nums text-muted-foreground"
          >
            {shortRelativeDate(finishedAt, now)}
          </time>
        )}
        {copyError && (
          <p className="ml-2 font-normal text-destructive" role="alert">
            {t('conversation.couldNotCopy', { copyError })}
          </p>
        )}
      </MessageFooter>
    </TooltipProvider>
  )
}

export default ResponseActions

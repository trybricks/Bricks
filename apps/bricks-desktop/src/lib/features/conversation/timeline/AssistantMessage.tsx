import { useCallback, useEffect, useMemo, useState } from 'react'
import { toast } from 'sonner'
import { t, useLanguage } from '$lib/i18n/i18n'
import * as Trace from '$lib/components/ui/trace'
import { formatWorked } from '../runend'
import { useConversation, type AssistantItem, type Conversation } from '$lib/state/conversation'
import { webSearchSources } from '../markdown/citations'
import { reader } from '$lib/state/reader'
import { useThrottledValue } from '../throttled'
import { isAbsoluteFilePath } from '../markdown/fileref-parse'
import type { FileReference } from '../markdown/types'
import MarkdownView from '../markdown/MarkdownView'

/**
 * `reasoning`: only the reasoning, among the steps of the run; `answer`: only
 * the text, when it is the run's answer (its reasoning stays with the steps).
 */
export type Part = 'all' | 'reasoning' | 'answer'

export interface AssistantMessageProps {
  item: AssistantItem
  conversation?: Conversation
  part?: Part
}

const EMPTY_OUTPUTS: readonly string[] = []

function sameStrings(a: readonly string[], b: readonly string[]): boolean {
  if (a === b) return true
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i += 1) {
    if (a[i] !== b[i]) return false
  }
  return true
}

export function AssistantMessage({ item, conversation, part = 'all' }: AssistantMessageProps) {
  useLanguage()
  const liveConversation =
    conversation && typeof conversation.subscribe === 'function' ? conversation : null
  const subscribedItem = useConversation(liveConversation, (c) =>
    c.items.find((e): e is AssistantItem => e.kind === 'assistant' && e.id === item.id),
  )
  const currentItem = subscribedItem ?? item

  const subscribedOutputs = useConversation(
    liveConversation,
    (c) =>
      c.items.flatMap((i) =>
        i.kind === 'tool' && i.name === 'WebSearch' && i.output ? [i.output] : [],
      ),
    sameStrings,
  )
  const fallbackOutputs =
    !liveConversation && conversation?.items
      ? conversation.items.flatMap((i) =>
          i.kind === 'tool' && i.name === 'WebSearch' && i.output ? [i.output] : [],
        )
      : EMPTY_OUTPUTS
  const outputs = liveConversation ? (subscribedOutputs ?? EMPTY_OUTPUTS) : fallbackOutputs

  /** What the conversation's web searches returned: the cards of the reply's links show it. */
  const sources = useMemo(() => webSearchSources(outputs), [outputs])

  /** The person's own choice; until then the reasoning is open while it streams. */
  const [reasoningOpen, setReasoningOpen] = useState<boolean | undefined>(undefined)
  /** Error of the last link or file reference that could not be opened; cleared by the next successful open. */
  const [linkError, setLinkError] = useState<string | null>(null)
  // The source follows incoming chunks every frame (16 ms); the streaming reveal
  // clock smooths word-by-word pacing on screen and reconciles on completion.
  const throttled = useThrottledValue(currentItem.text, currentItem.streaming, 16)

  // The length in front makes the prefixes of two messages never prefixes of
  // each other, so their heading and note ids cannot collide.
  const safeId = currentItem.id.toLowerCase().replace(/[^a-z0-9-]/g, '-')
  const idPrefix = `m${safeId.length}-${safeId}`

  const hasReasoning = part !== 'answer' && currentItem.thinking.trim().length > 0
  const hasText = part !== 'reasoning'
  /** The model is still reasoning: the message streams and no answer text has come yet. */
  const thinkingNow = currentItem.streaming && currentItem.text.trim().length === 0
  const throttledThinking = useThrottledValue(currentItem.thinking, thinkingNow, 16)
  /** Live elapsed seconds while thinking; ticks only while `thinkingNow` and `thinkingStartedAt` are active. */
  const thinkingStartedAt = currentItem.thinkingStartedAt
  const [thinkingElapsedMs, setThinkingElapsedMs] = useState(0)
  useEffect(() => {
    if (!thinkingNow || thinkingStartedAt === undefined) {
      setThinkingElapsedMs(0)
      return
    }
    const update = () => setThinkingElapsedMs(Math.max(0, Date.now() - thinkingStartedAt))
    update()
    const timer = window.setInterval(update, 1000)
    return () => window.clearInterval(timer)
  }, [thinkingNow, thinkingStartedAt])
  /** Sub-agent branches keep reasoning collapsed by default while allowing manual open. */
  const isSubAgentBranch = conversation?.ownAgentId != null
  /** « Réfléchit depuis 4s » while it lasts, then « A réfléchi pendant 5s » when it was followed live. */
  const thinkingLabel = (() => {
    if (thinkingNow) {
      const elapsed =
        thinkingStartedAt !== undefined && thinkingElapsedMs >= 1000
          ? formatWorked(thinkingElapsedMs)
          : null
      return elapsed ? t('conversation.thinkingFor', { value: elapsed }) : t('conversation.thinking')
    }
    const lasted =
      currentItem.thinkingMs !== undefined ? formatWorked(Math.max(1000, currentItem.thinkingMs)) : null
    return lasted ? t('conversation.thoughtFor', { value: lasted }) : t('conversation.thought')
  })()

  const projectId = conversation?.projectId
  const sessionId = conversation?.sessionId ?? null
  const openFile = useCallback(
    (ref: FileReference) => {
      if (!projectId && !isAbsoluteFilePath(ref.path)) {
        setLinkError(t('conversation.thisConversationIsntAttachedToAny'))
        return
      }
      setLinkError(null)
      void reader
        .openIfReadable({
          sessionId,
          projectId: projectId ?? null,
          path: ref.path,
          line: ref.line ?? null,
          endLine: ref.endLine ?? null,
        })
        .then((result) => {
          if (!result.ok) {
            toast.error(result.error)
          }
        })
    },
    [sessionId, projectId],
  )

  return (
    <article className="flex min-w-0 flex-col gap-1.5" aria-busy={currentItem.streaming}>
      {hasReasoning && (
        <Trace.Root>
          {/* Open while the model reasons in the main thread, folded by default in sub-agent branches; the person's own toggle wins. */}
          <Trace.Collapsible
            open={reasoningOpen ?? (isSubAgentBranch ? false : thinkingNow)}
            onOpenChange={setReasoningOpen}
          >
            <Trace.CollapsibleTrigger>
              <Trace.Line status={thinkingNow ? 'running' : undefined} className="text-sm tabular-nums">
                <Trace.Title>{thinkingLabel}</Trace.Title>
              </Trace.Line>
            </Trace.CollapsibleTrigger>
            <Trace.CollapsibleContent className="max-h-64 overflow-y-auto">
              <MarkdownView
                source={thinkingNow ? throttledThinking : currentItem.thinking}
                streaming={thinkingNow}
                idPrefix={`${idPrefix}-thinking`}
                onFile={openFile}
                onLinkResult={setLinkError}
                className="text-xs leading-relaxed text-muted-foreground"
              />
            </Trace.CollapsibleContent>
          </Trace.Collapsible>
        </Trace.Root>
      )}

      {!hasText ? null : currentItem.text ? (
        <MarkdownView
          source={currentItem.streaming ? throttled : currentItem.text}
          streaming={currentItem.streaming}
          idPrefix={idPrefix}
          onFile={openFile}
          onLinkResult={setLinkError}
          sources={sources}
        />
      ) : null}

      {linkError && (
        <p className="text-xs break-words text-destructive" role="alert">
          {t('conversation.theLinkCouldNotBeOpened', { linkError })}
        </p>
      )}
    </article>
  )
}

export default AssistantMessage

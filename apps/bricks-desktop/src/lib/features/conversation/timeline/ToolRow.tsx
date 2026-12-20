// One tool call as a trace line: what it does (« Exécute cargo test ») or did
// (« A exécuté cargo test »), its tool icon, and its output folded under it.
// The files it changed stay shown under the line.
import { useState } from 'react'
import * as CodeBlock from '$lib/components/ui/code-block'
import { Dotm3x3_20 } from '$lib/components/ui/dotm-3x3-20'
import * as Trace from '$lib/components/ui/trace'
import { t, useLanguage } from '$lib/i18n/i18n'
import {
  useConversation,
  type Conversation,
  type EditItem,
  type QuestionItem,
  type ToolItem,
} from '$lib/state/conversation'
import { formatBytes, formatToolName, isRecord, prettyJson } from '../format'
import { isShellTool } from '../operations'
import EditRow from './EditRow'
import ToolImage from './ToolImage'
import { TOOL_LINE_LABEL, toolLineState } from './toolLine'
import { toolIcon } from './toolIcons'

export interface ToolRowProps {
  item: ToolItem
  conversation: Conversation
  compact?: boolean
}

/** Lines of output shown at most; the rest stays in the reader and the context. */
const MAX_LINES = 400
// An image the call showed the model: `Read` of an image (its result names it, after the
// report header a reopened history keeps), `ViewImage` in former conversations, or an MCP
// tool result whose rendered text includes `[image image/<type>, <bytes> bytes]`.
const READ_IMAGE = /^(?:[^\n]*\[Read\][^\n]*\n)?Image .+: image\/(?:png|jpeg|gif|webp)/
const MCP_IMAGE = /\[image image\/(?:png|jpeg|gif|webp), \d+ bytes\]/

const EMPTY_EDITS: readonly EditItem[] = []
const EMPTY_QUESTIONS: readonly QuestionItem[] = []

function clipLines(text: string): string {
  const trimmed = text.replace(/\n+$/, '')
  if (!trimmed.trim()) return ''
  const lines = trimmed.split('\n')
  return lines.length > MAX_LINES ? `${lines.slice(0, MAX_LINES).join('\n')}\n…` : trimmed
}

function detailInputFor(
  name: string,
  input: unknown,
  streamingInput?: string,
): { labelKey: 'conversation.toolCommand' | 'conversation.toolInput'; code: string } | null {
  if (name === 'Agent') return null
  if (isShellTool(name) && isRecord(input) && typeof input.command === 'string') {
    const command = clipLines(input.command)
    if (command) return { labelKey: 'conversation.toolCommand', code: command }
  }
  if (typeof input === 'string') {
    const code = clipLines(input)
    if (code) return { labelKey: 'conversation.toolInput', code }
  } else if (isRecord(input) && Object.keys(input).length > 0) {
    const code = clipLines(prettyJson(input))
    if (code) return { labelKey: 'conversation.toolInput', code }
  } else if (Array.isArray(input) && input.length > 0) {
    const code = clipLines(prettyJson(input))
    if (code) return { labelKey: 'conversation.toolInput', code }
  }
  if (streamingInput) {
    const code = clipLines(streamingInput)
    if (code) return { labelKey: 'conversation.toolInput', code }
  }
  return null
}

function sameArray<T>(a: readonly T[], b: readonly T[]): boolean {
  if (a === b) return true
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i += 1) {
    if (!Object.is(a[i], b[i])) return false
  }
  return true
}

export function ToolRow({ item, conversation, compact = false }: ToolRowProps) {
  useLanguage()
  const liveConversation =
    conversation && typeof conversation.subscribe === 'function' ? conversation : null

  const subscribedItem = useConversation(liveConversation, (c) =>
    c.items.find((entry): entry is ToolItem => entry.kind === 'tool' && entry.id === item.id),
  )
  const currentItem = subscribedItem ?? item

  /** The run that made the call was cancelled: its unfinished calls are interruptions. */
  const subscribedInterrupted = useConversation(
    liveConversation,
    (c) => c.run(currentItem.runId)?.outcome === 'cancelled',
  )
  const interrupted = liveConversation
    ? (subscribedInterrupted ?? false)
    : (conversation?.run?.(currentItem.runId)?.outcome === 'cancelled')

  const subscribedEdits = useConversation(
    liveConversation,
    (c) =>
      c.items.filter(
        (entry): entry is EditItem =>
          entry.kind === 'edit' &&
          entry.toolCallId === currentItem.toolCallId &&
          entry.runId === currentItem.runId &&
          (entry.agentId ?? null) === c.ownAgentId,
      ),
    sameArray,
  )
  const edits = liveConversation
    ? (subscribedEdits ?? EMPTY_EDITS)
    : (conversation?.items?.filter(
        (entry): entry is EditItem =>
          entry.kind === 'edit' &&
          entry.toolCallId === currentItem.toolCallId &&
          entry.runId === currentItem.runId &&
          (entry.agentId ?? null) === conversation.ownAgentId,
      ) ?? EMPTY_EDITS)

  /** The questions of an `Ask` call: once all are closed, the line counts the answers. */
  const subscribedQuestions = useConversation(
    liveConversation,
    (c) =>
      currentItem.name === 'Ask'
        ? c.items.filter(
            (entry): entry is QuestionItem =>
              entry.kind === 'question' && entry.question.tool_call_id === currentItem.toolCallId,
          )
        : EMPTY_QUESTIONS,
    sameArray,
  )
  const questions = liveConversation
    ? (subscribedQuestions ?? EMPTY_QUESTIONS)
    : currentItem.name === 'Ask'
      ? (conversation?.items?.filter(
          (entry): entry is QuestionItem =>
            entry.kind === 'question' && entry.question.tool_call_id === currentItem.toolCallId,
        ) ?? EMPTY_QUESTIONS)
      : EMPTY_QUESTIONS

  // Folded until the person opens it.
  const [open, setOpen] = useState(false)

  const closed = questions.length > 0 && questions.every((q) => q.outcome)
  const answered = questions.filter(
    (q) => q.outcome?.state === 'chosen' || q.outcome?.state === 'other',
  ).length
  /** A question closed by a cancelled run: the call failed. */
  const cancelled = questions.some(
    (q) => q.outcome?.state === 'skipped' && q.outcome.reason === 'cancelled',
  )
  const lineState = cancelled ? 'failed' : toolLineState(currentItem, interrupted)
  const status =
    lineState === 'running' ? 'running' : lineState === 'failed' ? 'error' : undefined
  const Icon = toolIcon(currentItem.name)
  const title = formatToolName(currentItem.name)
  const streamingBytes = currentItem.streamingBytes ?? 0
  const streamingSize = streamingBytes > 0 ? formatBytes(streamingBytes) : t('catalog.b', { n: 0 })
  const showsImage =
    currentItem.status === 'ok' &&
    (currentItem.name === 'ViewImage' ||
      (currentItem.name === 'Read' && READ_IMAGE.test(currentItem.output ?? '')) ||
      (currentItem.name.startsWith('mcp__') && MCP_IMAGE.test(currentItem.output ?? '')))
  const detailInput = detailInputFor(currentItem.name, currentItem.input, currentItem.streamingInput)
  const output = currentItem.name === 'Agent' || showsImage ? '' : clipLines(currentItem.output ?? '')
  const hasDetail = detailInput !== null || output !== ''

  const line = (
    <Trace.Line status={status} className={compact ? 'gap-1.5 text-xs' : undefined}>
      <Trace.Icon
        className={compact ? 'size-3.5 [&_svg:not([class*="size-"])]:size-3.5' : undefined}
      >
        <Icon />
      </Trace.Icon>
      <Trace.Title title={title !== currentItem.name ? currentItem.name : undefined}>
        {title}
      </Trace.Title>
      {currentItem.inputStreaming && lineState === 'running' && (
        <Trace.Description>
          {t('conversation.toolStreamingStats', {
            count: currentItem.streamingLines ?? 0,
            size: streamingSize,
          })}
        </Trace.Description>
      )}
      {lineState === 'running' && (
        <Dotm3x3_20 dotSize={2.5} cellPadding={1} ariaLabel="" className="shrink-0 text-info" />
      )}
      {closed && (
        <Trace.Description>
          {answered}/{questions.length}
        </Trace.Description>
      )}
      {lineState === 'failed' || lineState === 'interrupted' ? (
        <Trace.Description>{TOOL_LINE_LABEL[lineState]}</Trace.Description>
      ) : (
        <span className="sr-only">{TOOL_LINE_LABEL[lineState]}</span>
      )}
    </Trace.Line>
  )

  return (
    <>
      <div className="flex min-w-0 flex-col gap-1">
        {hasDetail ? (
          <Trace.Collapsible open={open} onOpenChange={setOpen}>
            <Trace.CollapsibleTrigger>{line}</Trace.CollapsibleTrigger>
            <Trace.CollapsibleContent className="flex min-w-0 flex-col gap-2">
              {detailInput && (
                <div className="flex min-w-0 flex-col gap-1">
                  <span className="text-[11px] font-medium text-muted-foreground">
                    {t(detailInput.labelKey)}
                  </span>
                  <CodeBlock.Root size="sm">
                    <CodeBlock.Content wrap className="max-h-64" code={detailInput.code} />
                  </CodeBlock.Root>
                </div>
              )}
              {output && (
                <div className="flex min-w-0 flex-col gap-1">
                  {detailInput && (
                    <span className="text-[11px] font-medium text-muted-foreground">
                      {t('conversation.toolOutput')}
                    </span>
                  )}
                  <CodeBlock.Root
                    size="sm"
                    variant={lineState === 'failed' ? 'destructive' : 'default'}
                  >
                    <CodeBlock.Content wrap className="max-h-64" code={output} />
                  </CodeBlock.Root>
                </div>
              )}
            </Trace.CollapsibleContent>
          </Trace.Collapsible>
        ) : (
          <div className="flex min-w-0">{line}</div>
        )}
        {edits.length > 0 && (
          <div className="flex min-w-0 flex-col gap-0.5 pl-6">
            {edits.map((edit) => (
              <EditRow key={edit.id} item={edit} conversation={conversation} />
            ))}
          </div>
        )}
      </div>
      {showsImage && <ToolImage item={currentItem} conversation={conversation} />}
    </>
  )
}

export default ToolRow

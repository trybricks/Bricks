// One tool call as a minimal trace line: uniform UI font and size across the
// whole line, with color separating the verb, target, metadata, and diff stats.
// Terminal commands show only their description (no verb). Single-file edits
// show their FileIcon and DiffStat inline instead of repeating an EditRow below.
import { useEffect, useState } from 'react'
import * as CodeBlock from '$lib/components/ui/code-block'
import * as Trace from '$lib/components/ui/trace'
import { canHighlightText, codeLanguages, useCodeLanguagesVersion } from '$lib/code-highlight'
import { highlightSync, type HighlightedLine } from '$lib/highlighter'
import { t, useLanguage } from '$lib/i18n/i18n'
import FileIcon from '$lib/features/file-icons/FileIcon'
import DiffStat from '$lib/layout/DiffStat'
import {
  useConversation,
  type Conversation,
  type EditFile,
  type EditItem,
  type QuestionItem,
  type ToolItem,
} from '$lib/state/conversation'
import { cn } from '$lib/utils'
import { basename, formatToolName, isRecord, prettyJson } from '../format'
import { isShellTool } from '../operations'
import ExtensionCard from '$lib/features/extensions/ExtensionCard'
import EditRow from './EditRow'
import ToolImage from './ToolImage'
import { TOOL_LINE_LABEL, commandTitle, extractPartialFilePath, toolLineState } from './toolLine'

export interface ToolRowProps {
  item: ToolItem
  conversation: Conversation
  compact?: boolean
}

/** Lines of output shown at most; the rest stays in the reader and the context. */
const MAX_LINES = 400
const READ_IMAGE = /^(?:[^\n]*\[Read\][^\n]*\n)?Image .+: image\/(?:png|jpeg|gif|webp)/
const MCP_IMAGE = /\[image image\/(?:png|jpeg|gif|webp), \d+ bytes\]/
const WEB_SEARCH_HIT = /^\[S\d+\] /gm

const EMPTY_EDITS: readonly EditItem[] = []
const EMPTY_QUESTIONS: readonly QuestionItem[] = []

function clipLines(text: string): string {
  const trimmed = text.replace(/\n+$/, '')
  if (!trimmed.trim()) return ''
  const lines = trimmed.split('\n')
  return lines.length > MAX_LINES ? `${lines.slice(0, MAX_LINES).join('\n')}\n…` : trimmed
}

function stringField(input: unknown, keys: string[]): string | null {
  if (!isRecord(input)) return null
  for (const key of keys) {
    const value = input[key]
    if (typeof value === 'string' && value.trim() !== '') {
      return value.trim().replace(/\s+/g, ' ')
    }
  }
  return null
}

function numberField(input: unknown, key: string): number | null {
  if (!isRecord(input)) return null
  const value = input[key]
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? Math.trunc(value) : null
}

function cleanWebTarget(raw: string): string {
  try {
    const url = new URL(raw)
    const host = url.hostname.replace(/^www\./, '')
    const path = url.pathname === '/' ? '' : url.pathname
    return `${host}${path}`
  } catch {
    return raw
  }
}

function lineRangeLabel(path: string, input: unknown): string | null {
  // PDFs intentionally omit page ranges in the minimal timeline.
  if (path.toLowerCase().endsWith('.pdf')) return null
  const offset = numberField(input, 'offset')
  const limit = numberField(input, 'limit')
  if (offset === null && limit === null) return null
  const start = offset === null || offset === 0 ? 1 : offset
  if (limit === null || limit <= 0) return `#L${start}`
  const end = start + limit - 1
  return end > start ? `#L${start}-${end}` : `#L${start}`
}

function countWebSearchResults(output: string | undefined): number | null {
  if (!output) return null
  const matches = output.match(WEB_SEARCH_HIT)
  return matches ? matches.length : null
}

function shortWorkingDir(dir: string): string {
  const normalized = dir.trim().replace(/\\/g, '/').replace(/\/+$/, '')
  if (!normalized) return ''
  const homeMatch = normalized.match(/^\/(?:Users|home)\/[^/]+(?:\/(.*))?$/)
  if (homeMatch) return homeMatch[1] ? `~/${homeMatch[1]}` : '~'
  return normalized
}

interface DetailInput {
  kind: 'shell' | 'json' | 'text'
  language: string | null
  code: string
}

function detailInputFor(
  name: string,
  input: unknown,
  streamingInput?: string,
): DetailInput | null {
  if (name === 'Agent') return null
  if (isShellTool(name) && isRecord(input) && typeof input.command === 'string') {
    const command = clipLines(input.command)
    if (command) {
      return {
        kind: 'shell',
        language: name === 'PowerShell' ? 'powershell' : 'bash',
        code: command,
      }
    }
  }
  if (typeof input === 'string') {
    const code = clipLines(input)
    if (code) return { kind: 'text', language: null, code }
  } else if (isRecord(input) && Object.keys(input).length > 0) {
    const code = clipLines(prettyJson(input))
    if (code) return { kind: 'json', language: 'json', code }
  } else if (Array.isArray(input) && input.length > 0) {
    const code = clipLines(prettyJson(input))
    if (code) return { kind: 'json', language: 'json', code }
  }
  if (streamingInput) {
    const code = clipLines(streamingInput)
    if (code) return { kind: 'text', language: null, code }
  }
  return null
}

function ToolDetailCard({
  detailInput,
  output,
  workingDir,
  failed,
}: {
  detailInput: DetailInput | null
  output: string
  workingDir: string
  failed: boolean
}) {
  useCodeLanguagesVersion()
  const lang = detailInput?.language ?? null
  const shouldHighlight = Boolean(detailInput && lang && canHighlightText(detailInput.code))
  const highlighted: HighlightedLine[] | null =
    shouldHighlight && detailInput && lang ? highlightSync(detailInput.code, lang) : null

  useEffect(() => {
    if (shouldHighlight && lang && highlighted === null) {
      codeLanguages.request(lang)
    }
  }, [shouldHighlight, lang, highlighted])

  const cwd = detailInput?.kind === 'shell' ? shortWorkingDir(workingDir) : ''
  const promptPrefix = detailInput?.kind === 'shell' ? (cwd ? `${cwd} $ ` : '$ ') : null

  const inputLines: HighlightedLine[] = detailInput
    ? highlighted ?? detailInput.code.split('\n')
    : []

  return (
    <CodeBlock.Root
      size="sm"
      variant={failed ? 'destructive' : 'default'}
      data-slot="tool-detail-card"
      className="rounded-xl border-border bg-card"
    >
      {detailInput && (
        <CodeBlock.Content
          wrap
          className="max-h-64 bg-muted/50 px-3 py-2.5 text-code-foreground"
        >
          {inputLines.map((line, index) => (
            <CodeBlock.Line
              key={index}
              className="mx-0 px-0 whitespace-pre-wrap break-words"
            >
              {index === 0 && promptPrefix && (
                <span className="select-none text-muted-foreground">{promptPrefix}</span>
              )}
              {typeof line === 'string' ? (
                line || '\n'
              ) : line.length > 0 ? (
                line.map((token, ti) => (
                  <span key={ti} className={token.class} style={token.style ? parseInlineStyle(token.style) : undefined}>
                    {token.content}
                  </span>
                ))
              ) : (
                '\n'
              )}
            </CodeBlock.Line>
          ))}
        </CodeBlock.Content>
      )}
      {output && (
        <CodeBlock.Content
          wrap
          code={output}
          className={cn(
            'max-h-64 bg-card px-3 py-2.5',
            detailInput && (failed ? 'border-t border-destructive/25' : 'border-t border-border'),
            failed ? 'text-destructive' : 'text-foreground',
          )}
        />
      )}
    </CodeBlock.Root>
  )
}

function parseInlineStyle(style: string): React.CSSProperties {
  const out: Record<string, string> = {}
  for (const part of style.split(';')) {
    const colon = part.indexOf(':')
    if (colon === -1) continue
    const key = part.slice(0, colon).trim()
    const val = part.slice(colon + 1).trim()
    if (!key || !val) continue
    out[key.startsWith('--') ? key : key.replace(/-([a-z])/g, (_, ch: string) => ch.toUpperCase())] = val
  }
  return out as React.CSSProperties
}

function sameArray<T>(a: readonly T[], b: readonly T[]): boolean {
  if (a === b) return true
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i += 1) {
    if (!Object.is(a[i], b[i])) return false
  }
  return true
}

interface LinePresentation {
  verb: string | null
  filePath: string | null
  target: string | null
  meta: string | null
  inlineDiff: { additions: number; deletions: number } | null
  showNestedEdits: boolean
}

function fileVerb(kind: EditFile['kind'], running: boolean): string {
  switch (kind) {
    case 'create':
      return t(running ? 'conversation.verbCreating' : 'conversation.verbCreated')
    case 'delete':
      return t(running ? 'conversation.verbDeleting' : 'conversation.verbDeleted')
    default:
      return t(running ? 'conversation.verbEditing' : 'conversation.verbEdited')
  }
}

function presentTool(
  item: ToolItem,
  running: boolean,
  edits: readonly EditItem[],
  showsImage: boolean,
  closedQuestions: boolean,
  answeredQuestions: number,
  totalQuestions: number,
): LinePresentation {
  const { name, input, streamingInput } = item
  const allFiles = edits.flatMap((edit) => edit.files)
  const fileFromInput =
    stringField(input, ['file_path', 'path', 'notebook_path']) ??
    (streamingInput ? extractPartialFilePath(streamingInput) : null)

  // Shell commands: description only (no verb). Job actions keep their concise verb.
  if (isShellTool(name)) {
    const action = stringField(input, ['action'])
    if (action === 'list' || action === 'status' || action === 'output' || action === 'wait') {
      return {
        verb: t(running ? 'conversation.verbChecking' : 'conversation.verbChecked'),
        filePath: null,
        target: action === 'list' ? t('conversation.toolJobsTarget') : stringField(input, ['job_id']),
        meta: null,
        inlineDiff: null,
        showNestedEdits: false,
      }
    }
    if (action === 'stop') {
      return {
        verb: t(running ? 'conversation.verbStopping' : 'conversation.verbStopped'),
        filePath: null,
        target: stringField(input, ['job_id']),
        meta: null,
        inlineDiff: null,
        showNestedEdits: false,
      }
    }
    return {
      verb: null,
      filePath: null,
      target: commandTitle(input, streamingInput) ?? formatToolName(name),
      meta: null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name === 'Job') {
    const action = stringField(input, ['action'])
    const verb =
      action === 'stop'
        ? t(running ? 'conversation.verbStopping' : 'conversation.verbStopped')
        : t(running ? 'conversation.verbChecking' : 'conversation.verbChecked')
    return {
      verb,
      filePath: null,
      target: action === 'list' ? t('conversation.toolJobsTarget') : stringField(input, ['job_id']),
      meta: null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name === 'ViewImage' || (name === 'Read' && showsImage)) {
    return {
      verb: t(running ? 'conversation.verbInspecting' : 'conversation.verbInspected'),
      filePath: null,
      target: fileFromInput ? basename(fileFromInput) : name,
      meta: null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name === 'Read') {
    return {
      verb: t(running ? 'conversation.verbReading' : 'conversation.verbRead'),
      filePath: fileFromInput,
      target: fileFromInput ? basename(fileFromInput) : 'Read',
      meta: fileFromInput ? lineRangeLabel(fileFromInput, input) : null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name === 'DocBuild') {
    const path = allFiles[0]?.path ?? fileFromInput
    return {
      verb: t(running ? 'conversation.verbGenerating' : 'conversation.verbGenerated'),
      filePath: path,
      target: path ? basename(path) : 'DocBuild',
      meta: null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name === 'Write' || name === 'Edit' || name === 'MultiEdit' || name === 'NotebookEdit' || name === 'apply_patch') {
    if (allFiles.length === 1) {
      const file = allFiles[0]
      return {
        verb: fileVerb(file.kind, running),
        filePath: file.path,
        target: basename(file.path),
        meta: file.binary ? t('common.binary') : null,
        inlineDiff: file.binary ? null : { additions: file.added, deletions: file.removed },
        showNestedEdits: false,
      }
    }
    if (allFiles.length > 1) {
      const countable = allFiles.every((f) => !f.binary)
      const additions = allFiles.reduce((sum, f) => sum + f.added, 0)
      const deletions = allFiles.reduce((sum, f) => sum + f.removed, 0)
      return {
        verb:
          name === 'apply_patch'
            ? t(running ? 'conversation.verbPatching' : 'conversation.verbPatched')
            : t(running ? 'conversation.verbEditing' : 'conversation.verbEdited'),
        filePath: null,
        target: t('common.fileCount', { count: allFiles.length }),
        meta: null,
        inlineDiff: countable ? { additions, deletions } : null,
        showNestedEdits: true,
      }
    }
    const defaultVerb =
      name === 'Write'
        ? t(running ? 'conversation.verbCreating' : 'conversation.verbCreated')
        : name === 'apply_patch'
          ? t(running ? 'conversation.verbPatching' : 'conversation.verbPatched')
          : t(running ? 'conversation.verbEditing' : 'conversation.verbEdited')
    return {
      verb: defaultVerb,
      filePath: fileFromInput,
      target: fileFromInput ? basename(fileFromInput) : name,
      meta: null,
      inlineDiff: null,
      showNestedEdits: edits.length > 0,
    }
  }

  if (name === 'Search') {
    return {
      verb: t(running ? 'conversation.verbSearching' : 'conversation.verbSearched'),
      filePath: null,
      target: stringField(input, ['pattern', 'query']) ?? 'Search',
      meta: null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name === 'WebSearch') {
    const count = running ? null : countWebSearchResults(item.output)
    return {
      verb: t(running ? 'conversation.verbSearching' : 'conversation.verbSearched'),
      filePath: null,
      target: stringField(input, ['query']) ?? 'WebSearch',
      meta: count !== null ? t('conversation.webSearchResults', { count }) : null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name === 'WebFetch') {
    const url = stringField(input, ['url'])
    const target = url ? cleanWebTarget(url) : (stringField(input, ['doc']) ?? 'WebFetch')
    return {
      verb: t(running ? 'conversation.verbFetching' : 'conversation.verbFetched'),
      filePath: null,
      target,
      meta: null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name === 'CodeStats') {
    const rawPath = stringField(input, ['path', 'file_path'])
    return {
      verb: 'CodeStats',
      filePath: null,
      target: rawPath,
      meta: null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name === 'LSP') {
    return {
      verb: t(running ? 'conversation.verbInspecting' : 'conversation.verbInspected'),
      filePath: null,
      target: stringField(input, ['symbol']) ?? (fileFromInput ? basename(fileFromInput) : stringField(input, ['operation'])),
      meta: null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name === 'Browser') {
    return {
      verb: null,
      filePath: null,
      target: commandTitle(input, streamingInput) ?? formatToolName(name),
      meta: null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name === 'browser_use') {
    return {
      verb: null,
      filePath: null,
      target: stringField(input, ['task']) ?? formatToolName(name),
      meta: null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name === 'Agent' || name === 'Managent') {
    return {
      verb: t(running ? 'conversation.verbStarting' : 'conversation.verbStarted'),
      filePath: null,
      target: stringField(input, ['name', 'agent_id', 'profile']),
      meta: null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name === 'Messagent') {
    return {
      verb: t(running ? 'conversation.verbMessaging' : 'conversation.verbMessaged'),
      filePath: null,
      target: stringField(input, ['to', 'recipient', 'agent_id']),
      meta: null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name === 'Ask') {
    return {
      verb: 'Ask',
      filePath: null,
      target: null,
      meta: closedQuestions ? `${answeredQuestions}/${totalQuestions}` : null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name === 'TodoWrite') {
    return {
      verb: t(running ? 'conversation.verbUpdatingPlan' : 'conversation.verbUpdatedPlan'),
      filePath: null,
      target: null,
      meta: null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name === 'Skill') {
    return {
      verb: t(running ? 'conversation.verbLoading' : 'conversation.verbLoaded'),
      filePath: null,
      target: stringField(input, ['skill', 'name']),
      meta: null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name === 'McpTools' || name === 'LoadTools') {
    const rawNames = isRecord(input) && Array.isArray(input.names)
      ? input.names.filter((v): v is string => typeof v === 'string').join(', ')
      : stringField(input, ['name', 'query'])
    return {
      verb: t(running ? 'conversation.verbLoading' : 'conversation.verbLoaded'),
      filePath: null,
      target: rawNames || name,
      meta: null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name === 'read_session_history') {
    return {
      verb: t(running ? 'conversation.verbFetching' : 'conversation.verbFetched'),
      filePath: null,
      target: stringField(input, ['title', 'query', 'session_id']),
      meta: null,
      inlineDiff: null,
      showNestedEdits: false,
    }
  }

  if (name.startsWith('mcp__computer-use__')) {
    const action = name.slice('mcp__computer-use__'.length)
    if (action === 'apps') {
      return {
        verb: t(running ? 'conversation.verbOpening' : 'conversation.verbOpened'),
        filePath: null,
        target: stringField(input, ['launch', 'app', 'bundle_id', 'window']),
        meta: null,
        inlineDiff: null,
        showNestedEdits: false,
      }
    }
    if (action.startsWith('browser_')) {
      const url = stringField(input, ['url'])
      return {
        verb: t(running ? 'conversation.verbOpening' : 'conversation.verbOpened'),
        filePath: null,
        target: url ? cleanWebTarget(url) : action.slice('browser_'.length),
        meta: null,
        inlineDiff: null,
        showNestedEdits: false,
      }
    }
    if (action === 'computer') {
      const summary =
        isRecord(input) && Array.isArray(input.actions)
          ? input.actions
              .map((step) => {
                if (!isRecord(step)) return null
                if (typeof step.tool === 'string') return step.tool
                return Object.keys(step).find((k) => k !== 'wait_for' && k !== 'expect' && isRecord(step[k])) ?? null
              })
              .filter((v): v is string => Boolean(v))
              .slice(0, 4)
              .join(' → ')
          : null
      return {
        verb: t(running ? 'conversation.verbRunning' : 'conversation.verbRan'),
        filePath: null,
        target: summary || action,
        meta: null,
        inlineDiff: null,
        showNestedEdits: false,
      }
    }
  }

  return {
    verb: formatToolName(name),
    filePath: null,
    target: null,
    meta: null,
    inlineDiff: null,
    showNestedEdits: edits.length > 0,
  }
}

export function ToolRow({ item, conversation, compact = false }: ToolRowProps) {
  useLanguage()
  const liveConversation =
    conversation && typeof conversation.subscribe === 'function' ? conversation : null

  const subscribedItem = useConversation(liveConversation, (c) =>
    c.items.find((entry): entry is ToolItem => entry.kind === 'tool' && entry.id === item.id),
  )
  const currentItem = subscribedItem ?? item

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

  const subscribedWorkingDir = useConversation(liveConversation, (c) => c.workingDir)
  const workingDir = liveConversation ? (subscribedWorkingDir ?? '') : (conversation?.workingDir ?? '')

  const [open, setOpen] = useState(false)

  if (
    currentItem.name === 'Extensions' &&
    isRecord(currentItem.input) &&
    currentItem.input.action === 'propose' &&
    typeof currentItem.input.reference === 'string'
  ) {
    return (
      <ExtensionCard
        reference={currentItem.input.reference}
        reason={typeof currentItem.input.reason === 'string' ? currentItem.input.reason : null}
        inConversation
      />
    )
  }

  const closed = questions.length > 0 && questions.every((q) => q.outcome)
  const answered = questions.filter((q) => q.outcome?.state === 'answered').length
  const cancelled = questions.some(
    (q) => q.outcome?.state === 'skipped' && q.outcome.reason === 'cancelled',
  )
  const lineState = cancelled ? 'failed' : toolLineState(currentItem, interrupted)
  const running = lineState === 'running'
  const failed = lineState === 'failed'
  const isInterrupted = lineState === 'interrupted'
  const status = running ? 'running' : undefined

  const showsImage =
    currentItem.status === 'ok' &&
    (currentItem.name === 'ViewImage' ||
      (currentItem.name === 'Read' && READ_IMAGE.test(currentItem.output ?? '')) ||
      (currentItem.name.startsWith('mcp__') && MCP_IMAGE.test(currentItem.output ?? '')))

  const presented = presentTool(
    currentItem,
    running,
    edits,
    showsImage,
    closed,
    answered,
    questions.length,
  )

  const detailInput = detailInputFor(currentItem.name, currentItem.input, currentItem.streamingInput)
  const output = currentItem.name === 'Agent' || showsImage ? '' : clipLines(currentItem.output ?? '')
  const hasDetail = detailInput !== null || output !== ''
  const tooltip = currentItem.name !== presented.target ? currentItem.name : undefined

  const line = (
    <Trace.Line
      status={status}
      className={cn(
        'text-sm tabular-nums',
        compact ? 'gap-1.5' : 'gap-2',
        isInterrupted && 'opacity-65',
      )}
    >
      {presented.verb && (
        <span
          data-slot={presented.target ? undefined : 'trace-title'}
          className={cn(
            'shrink-0',
            failed ? 'text-destructive' : 'text-muted-foreground',
            running && !presented.target && 'shimmer',
          )}
          title={!presented.target ? tooltip : undefined}
        >
          {presented.verb}
        </span>
      )}
      {presented.filePath && <FileIcon path={presented.filePath} />}
      {presented.target && (
        <Trace.Title
          title={tooltip}
          className={cn(
            failed
              ? 'text-destructive'
              : isInterrupted
                ? 'text-muted-foreground'
                : 'text-foreground',
          )}
        >
          {presented.target}
        </Trace.Title>
      )}
      {presented.meta && (
        <span className="shrink-0 text-muted-foreground">{presented.meta}</span>
      )}
      {presented.inlineDiff && (
        <DiffStat
          plain
          additions={presented.inlineDiff.additions}
          deletions={presented.inlineDiff.deletions}
          className="shrink-0"
        />
      )}
      {failed || isInterrupted ? (
        <span className={cn('shrink-0', failed ? 'text-destructive' : 'text-muted-foreground')}>
          {TOOL_LINE_LABEL[lineState]}
        </span>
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
            <Trace.CollapsibleContent>
              {open && (
                <ToolDetailCard
                  detailInput={detailInput}
                  output={output}
                  workingDir={workingDir}
                  failed={failed}
                />
              )}
            </Trace.CollapsibleContent>
          </Trace.Collapsible>
        ) : (
          <div className="flex min-w-0">{line}</div>
        )}
        {presented.showNestedEdits && edits.length > 0 && (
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

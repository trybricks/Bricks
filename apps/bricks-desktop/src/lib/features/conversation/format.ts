// Display helpers for the conversation timeline. Pure functions only.
import { t, numberFormat } from '$lib/i18n/i18n'
import type { ChangeKind, DecidedBy, RunOutcome, Termination } from '$lib/ipc/engine'

const decimalFormat = numberFormat({ maximumFractionDigits: 1 })
const integerFormat = numberFormat()

const SHELL_TOOLS = new Set(['Bash', 'bash', 'Shell', 'PowerShell'])
// `Edit` may carry `edits` (several replacements in one call): its summary is still the path.
// `MultiEdit` and `NotebookEdit` are historical names of earlier calls: kept as
// recorded so old conversations still show their path, never offered as tools.
const PATH_TOOLS = new Set(['Read', 'ViewImage', 'Write', 'Edit', 'MultiEdit', 'NotebookEdit', 'DocBuild'])

export const OUTCOME_LABEL: Record<RunOutcome, string> = {
  get succeeded() { return t('common.finished') },
  get incomplete() { return t('common.incomplete') },
  get failed() { return t('common.failed') },
  get cancelled() { return t('common.cancelled') },
}

/** What still runs, on one line: the sub-agents, the background jobs, or both together. */
export function runningLabel(agents: number, jobs: number): string {
  if (jobs === 0) return t('conversation.agentsRunning', { count: agents })
  if (agents === 0) return t('conversation.jobsRunning', { count: jobs })
  return t('conversation.agentsAndJobsRunning', { count: agents + jobs })
}

export const DECIDED_BY_LABEL: Record<DecidedBy, string> = {
  get user() { return t('conversation.byYou') },
  get non_interactive() { return t('conversation.nonInteractiveMode') },
  get cancelled() { return t('conversation.cancelled') },
}

export const CHANGE_KIND_LABEL: Record<ChangeKind, string> = {
  get create() { return t('common.created') },
  get modify() { return t('common.modified') },
  get delete() { return t('common.deleted') },
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

export function oneLine(text: string): string {
  return text.replace(/\s+/g, ' ').trim()
}

export function truncate(text: string, max: number): string {
  return text.length > max ? `${text.slice(0, Math.max(0, max - 1))}…` : text
}

export function safeJson(value: unknown): string {
  try {
    return JSON.stringify(value) ?? String(value)
  } catch {
    return '[valeur non affichable]'
  }
}

/** Pretty JSON for the detail views (never throws). */
export function prettyJson(value: unknown): string {
  try {
    return JSON.stringify(value, null, 2) ?? String(value)
  } catch {
    return '[valeur non affichable]'
  }
}

const COMPUTER_USE_PREFIX = 'mcp__computer-use__'

/** Human-readable tool name for MCP tools (`mcp__<server>__<tool>`), unchanged otherwise. */
export function formatToolName(name: string): string {
  if (!name.startsWith('mcp__')) return name
  const rest = name.slice(5)
  const sep = rest.indexOf('__')
  if (sep <= 0) return name
  const server = rest.slice(0, sep)
  const tool = rest.slice(sep + 2)
  if (!tool) return name
  return server === 'computer-use' ? `Computer Use · ${tool}` : `${server} · ${tool}`
}

function firstString(obj: Record<string, unknown>, keys: string[]): string | null {
  for (const key of keys) {
    const v = obj[key]
    if (typeof v === 'string' && v.length > 0) return v
  }
  return null
}

function stepActionName(step: Record<string, unknown>): string | null {
  if (typeof step.tool === 'string' && step.tool.length > 0) return step.tool
  for (const [key, val] of Object.entries(step)) {
    if (key !== 'wait_for' && key !== 'expect' && isRecord(val)) return key
  }
  return null
}

function formatAppWindow(obj: Record<string, unknown>): string | null {
  const app = firstString(obj, ['app', 'bundle_id'])
  const win = firstString(obj, ['window'])
  const parts = [app, win].filter((v): v is string => Boolean(v)).map((v) => truncate(oneLine(v), 40))
  return parts.length > 0 ? parts.join(' — ') : null
}

function summarizeComputerUseInput(action: string, input: Record<string, unknown>): string | null {
  if (action === 'apps') {
    const launch = firstString(input, ['launch'])
    if (launch) return truncate(oneLine(launch), 160)
    if (typeof input.select === 'number') return `pid ${input.select}`
    return null
  }

  if (action === 'computer' && Array.isArray(input.actions)) {
    const names = input.actions
      .map((step) => (isRecord(step) ? stepActionName(step) : null))
      .filter((name): name is string => Boolean(name))
    const countLabel = t('conversation.stepCount', { count: input.actions.length })
    const preview = names.slice(0, 4).join(' → ') + (names.length > 4 ? ' → …' : '')
    return truncate([countLabel, preview].filter(Boolean).join(' · '), 160)
  }

  // Kept for historical get_window_state screenshots tested in tool-image-render.test.ts.
  if (action === 'get_window_state') {
    return formatAppWindow(input)
  }

  return null
}

/** One-line summary of a tool input: the command, the path, or the first keys. */
export function summarizeInput(name: string, input: unknown): string {
  if (input === undefined || input === null) return ''
  if (typeof input === 'string') return truncate(oneLine(input), 160)
  if (!isRecord(input)) return truncate(oneLine(safeJson(input)), 160)
  if (SHELL_TOOLS.has(name)) {
    if (typeof input.command === 'string') {
      return truncate(oneLine(input.command), 160)
    }
    const action = typeof input.action === 'string' ? input.action : null
    if (action === 'list') return 'list'
    if (action === 'status' || action === 'output' || action === 'wait' || action === 'stop') {
      const jobId = firstString(input, ['job_id'])
      return truncate(jobId ? `${action} ${jobId}` : action, 160)
    }
  }
  if (PATH_TOOLS.has(name)) {
    const path = firstString(input, ['file_path', 'path', 'notebook_path'])
    if (path) return truncate(path, 160)
  }
  if (name.startsWith(COMPUTER_USE_PREFIX)) {
    const cuSummary = summarizeComputerUseInput(name.slice(COMPUTER_USE_PREFIX.length), input)
    if (cuSummary !== null) return cuSummary
  }
  const parts = Object.entries(input)
    .slice(0, 3)
    .map(([key, value]) => `${key}: ${typeof value === 'string' ? oneLine(value) : safeJson(value)}`)
  return truncate(parts.join(' · '), 160)
}

export function formatDuration(ms: number | undefined): string {
  if (ms === undefined || !Number.isFinite(ms) || ms < 0) return '—'
  if (ms < 1000) return `${Math.round(ms)}ms`
  const total = Math.floor(ms / 1000)
  const hours = Math.floor(total / 3600)
  const minutes = Math.floor((total % 3600) / 60)
  const seconds = total % 60
  return [hours && `${hours}h`, minutes && `${minutes}m`, (seconds || total === 0) && `${seconds}s`]
    .filter(Boolean).join(' ')
}

/** A run's elapsed time from its largest unit down to seconds: `1h 1m 32s`, `2d 0h 4m 9s`. */
export function formatElapsed(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000))
  const units: [number, string][] = [
    [Math.floor(total / 86_400), t('conversation.dayShort')],
    [Math.floor((total % 86_400) / 3600), 'h'],
    [Math.floor((total % 3600) / 60), 'm'],
    [total % 60, 's'],
  ]
  const first = units.findIndex(([value]) => value > 0)
  return units
    .slice(first === -1 ? 3 : first)
    .map(([value, unit]) => `${value}${unit}`)
    .join(' ')
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return ''
  const units = [t('conversation.byte'), t('conversation.kb'), t('conversation.mb'), t('conversation.gb')]
  let value = bytes
  let unit = 0
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024
    unit += 1
  }
  const digits = unit === 0 ? integerFormat : decimalFormat
  return `${digits.format(value)} ${units[unit]}`
}

export function basename(path: string): string {
  const parts = path.split(/[\\/]/)
  return parts[parts.length - 1] || path
}

/** What an attachment is, in one word: « Dossier », or the file's extension (« PDF »). */
export function attachmentKind(kind: string, name: string): string {
  if (kind === 'folder') return t('common.folder')
  const dot = name.lastIndexOf('.')
  return dot > 0 && dot < name.length - 1 ? name.slice(dot + 1).toUpperCase() : ''
}

function numberField(value: Termination, key: string): number | null {
  const v = (value as Record<string, unknown>)[key]
  return typeof v === 'number' ? v : null
}

/** Human reason for a run that did not complete normally, or null. */
export function terminationLabel(termination: Termination | undefined): string | null {
  if (!termination) return null
  switch (termination.kind) {
    case 'completed':
      return null
    case 'output_truncated': {
      const n = numberField(termination, 'continuations')
      return n === null ? t('conversation.outputTruncated') : t('conversation.outputTruncatedAfterContinuation', { count: n })
    }
    case 'no_progress': {
      const n = numberField(termination, 'repeats')
      return n === null ? t('conversation.noProgressDetected') : t('conversation.noProgressDetectedRepetitions', { n })
    }
    default:
      // A kind of an earlier version: interrupted, never a success.
      return t('common.interruptedEndOldSession')
  }
}

export type InlineTokenKind = 'browser' | 'skill' | 'command'

export type ComposerSegment =
  | { kind: 'text'; text: string }
  | { kind: 'token'; tokenType: InlineTokenKind; name: string }

export interface CaretSlashMatch {
  query: string
  /** Number of characters in `/query` to delete backward from the caret. */
  length: number
}

const ZERO_WIDTH_RE = /\u200B/g

/**
 * Matches a `/query` token right before the caret when `/` is at the start of
 * input or immediately preceded by whitespace.
 */
export function slashTokenBeforeCaret(textBeforeCaret: string): CaretSlashMatch | null {
  const match = /(?:^|\s)(\/([^\s]*))$/.exec(textBeforeCaret)
  if (!match) return null
  const token = match[1]
  const query = match[2] ?? ''
  return { query, length: token.length }
}

/** Normalizes segments by coalescing adjacent text nodes and dropping empty text nodes. */
export function normalizeSegments(raw: readonly ComposerSegment[]): ComposerSegment[] {
  const out: ComposerSegment[] = []
  for (const seg of raw) {
    if (seg.kind === 'token') {
      out.push(seg)
      continue
    }
    const clean = seg.text.replace(ZERO_WIDTH_RE, '')
    if (!clean) continue
    const prev = out[out.length - 1]
    if (prev && prev.kind === 'text') {
      prev.text += clean
    } else {
      out.push({ kind: 'text', text: clean })
    }
  }
  return out
}

/**
 * Derives draft metadata from inline segments:
 * - `plainText`: all text segments concatenated (plus skill names for inline prompt grammar)
 * - `skills`: unique selected skill names in appearance order
 * - `browser`: whether a `browser` inline token is present
 * - `browserTask`: prompt text for `/browser` when `browser` token is present
 * - `commandLine`: serialized `/cmd args` line when an inline command token is present
 * - `hasCommandToken`: true when a non-browser inline command token is present
 * - `isEmpty`: true when no non-whitespace text and no tokens are present
 */
export function summarizeSegments(raw: readonly ComposerSegment[]): {
  plainText: string
  skills: string[]
  browser: boolean
  browserTask: string
  commandLine: string | null
  hasCommandToken: boolean
  isEmpty: boolean
} {
  const segments = normalizeSegments(raw)
  const skills: string[] = []
  let browser = false
  let commandName: string | null = null
  const plainParts: string[] = []
  const taskParts: string[] = []
  const cmdArgParts: string[] = []
  let rawTextOnly = ''

  for (const seg of segments) {
    if (seg.kind === 'text') {
      rawTextOnly += seg.text
      plainParts.push(seg.text)
      taskParts.push(seg.text)
      cmdArgParts.push(seg.text)
      continue
    }
    if (seg.tokenType === 'browser') {
      browser = true
      continue
    }
    if (seg.tokenType === 'command') {
      if (commandName === null) {
        commandName = seg.name
      } else {
        cmdArgParts.push(seg.name)
      }
      continue
    }
    if (!skills.includes(seg.name)) skills.push(seg.name)
    plainParts.push(seg.name)
    taskParts.push(seg.name)
    cmdArgParts.push(seg.name)
  }

  const plainText = plainParts.join('')
  const browserTask = taskParts.join('').replace(/[ \t]+/g, ' ').trim()
  const cmdArgs = cmdArgParts.join('').replace(/[ \t]+/g, ' ').trim()
  const commandLine = commandName ? (cmdArgs ? `/${commandName} ${cmdArgs}` : `/${commandName}`) : null
  const isEmpty =
    segments.length === 0 ||
    (rawTextOnly.trim() === '' && !browser && commandName === null && skills.length === 0)

  return {
    plainText,
    skills,
    browser,
    browserTask,
    commandLine,
    hasCommandToken: commandName !== null,
    isEmpty,
  }
}

/** Builds a clean `ComposerSegment[]` array when syncing from external draft fields. */
export function segmentsFromDraftFields(
  text: string,
  skills: readonly string[],
  browser: boolean,
  explicitSegments?: readonly ComposerSegment[],
): ComposerSegment[] {
  if (explicitSegments) return normalizeSegments(explicitSegments)
  const out: ComposerSegment[] = []
  if (text) out.push({ kind: 'text', text })
  if (browser) {
    if (out.length > 0) out.push({ kind: 'text', text: ' ' })
    out.push({ kind: 'token', tokenType: 'browser', name: 'browser' })
  }
  for (const name of skills) {
    if (out.length > 0) out.push({ kind: 'text', text: ' ' })
    out.push({ kind: 'token', tokenType: 'skill', name })
  }
  return normalizeSegments(out)
}

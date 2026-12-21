// Pure classifier for shell commands. Determines whether a command is a
// read-only exploration step, a verification/build/test step, or a general
// command. No React or i18n imports.

import { basename } from '../format'

export type ShellActionKind = 'read' | 'search' | 'list' | 'verify' | 'run'

export interface ShellClassification {
  kind: ShellActionKind
  target?: string
  toolLabel?: string
}

interface ParsedStage {
  tokens: string[]
  hasRealRedirect: boolean
  hasSubshell: boolean
}

interface ParsedChain {
  segments: ParsedStage[][]
  hasUnsafeSyntax: boolean
}

const READ_COMMANDS = new Set([
  'cat',
  'head',
  'tail',
  'nl',
  'bat',
  'less',
  'wc',
  'file',
  'stat',
  'get-content',
])

const SEARCH_COMMANDS = new Set([
  'rg',
  'grep',
  'egrep',
  'fgrep',
  'ag',
  'ack',
  'select-string',
])

const LIST_COMMANDS = new Set([
  'ls',
  'dir',
  'tree',
  'fd',
  'pwd',
  'which',
  'type',
  'whereis',
  'get-childitem',
  'test-path',
])

const WRAPPER_SEGMENTS = new Set(['cd', 'pushd', 'popd'])
const VERIFY_CARGO_SUBCOMMANDS = new Set(['check', 'test', 'nextest', 'clippy', 'build', 'doc'])
const VERIFY_EXEC_TOOLS = new Set(['tsc', 'vitest', 'jest', 'eslint', 'playwright', 'mocha'])
const VERIFY_DIRECT_TOOLS = new Set(['vitest', 'jest', 'pytest', 'mypy', 'tsc', 'eslint'])
const VERIFY_GO_SUBCOMMANDS = new Set(['test', 'vet', 'build'])
const VERIFY_MAKE_TARGETS = new Set(['test', 'check', 'build'])
const FIND_MUTATING_FLAGS = new Set([
  '-exec',
  '-execdir',
  '-ok',
  '-okdir',
  '-delete',
  '-fprint',
  '-fprintf',
  '-fls',
  '-fprint0',
])
const FIND_FILTER_FLAGS = new Set([
  '-name',
  '-iname',
  '-path',
  '-ipath',
  '-regex',
  '-iregex',
  '-wholename',
])
const FD_MUTATING_FLAGS = new Set(['-x', '--exec', '-X', '--exec-batch'])
const GIT_BRANCH_MUTATING_FLAGS = new Set([
  '-d',
  '-D',
  '--delete',
  '-m',
  '-M',
  '--move',
  '-c',
  '-C',
  '--copy',
  '-f',
  '--force',
  '--set-upstream-to',
  '-u',
  '--unset-upstream',
  '--edit-description',
])
const GIT_BRANCH_VALUE_FLAGS = new Set([
  '--contains',
  '--no-contains',
  '--merged',
  '--no-merged',
  '--points-at',
  '--format',
  '--sort',
  '--color',
  '--column',
])
const ESLINT_MUTATING_FLAGS = new Set(['--fix'])
const RUFF_MUTATING_FLAGS = new Set(['--fix', '--fix-only'])
const CARGO_CLIPPY_MUTATING_FLAGS = new Set(['--fix', '--allow-dirty', '--allow-staged'])
const ENV_ASSIGN_RE = /^[A-Za-z_][A-Za-z0-9_]*=/
const NULL_TARGETS = new Set(['/dev/null', 'nul', '$null'])
const ESCAPABLE_UNQUOTED = new Set([
  ' ',
  '\t',
  '\n',
  '"',
  "'",
  '\\',
  '|',
  '&',
  ';',
  '>',
  '<',
  '(',
  ')',
  '$',
  '`',
])

function isNullDevice(token: string): boolean {
  return NULL_TARGETS.has(token.toLowerCase())
}

function isVerifyScript(name: string): boolean {
  const lower = name.toLowerCase()
  return (
    lower === 'check' ||
    lower === 'build' ||
    lower === 'lint' ||
    lower === 'typecheck' ||
    lower === 'type-check' ||
    lower === 'types' ||
    lower.startsWith('test')
  )
}

function isWhitespace(ch: string): boolean {
  return ch === ' ' || ch === '\t' || ch === '\r'
}

/**
 * Splits a shell command into chain segments (`&&`, `||`, `;`, newline) and
 * pipeline stages (`|`), respecting single/double quotes and backslash escapes.
 * Tracks harmless redirections vs real file redirections and subshells.
 */
function parseShellChain(command: string): ParsedChain {
  const segments: ParsedStage[][] = []
  let currentStages: ParsedStage[] = []
  let currentTokens: string[] = []
  let currentWord = ''
  let inWord = false
  let quote: "'" | '"' | null = null
  let hasRealRedirect = false
  let hasSubshell = false
  let hasUnsafeSyntax = false

  const flushWord = () => {
    if (inWord) {
      currentTokens.push(currentWord)
      currentWord = ''
      inWord = false
    }
  }

  const flushStage = () => {
    flushWord()
    if (currentTokens.length > 0 || hasRealRedirect || hasSubshell) {
      currentStages.push({ tokens: currentTokens, hasRealRedirect, hasSubshell })
    }
    currentTokens = []
    hasRealRedirect = false
    hasSubshell = false
  }

  const flushSegment = () => {
    flushStage()
    if (currentStages.length > 0) {
      segments.push(currentStages)
    }
    currentStages = []
  }

  const readRedirectTarget = (start: number): { target: string; next: number } => {
    let idx = start
    while (idx < command.length && isWhitespace(command[idx])) idx += 1
    let target = ''
    let q: "'" | '"' | null = null
    while (idx < command.length) {
      const ch = command[idx]
      if (q) {
        if (ch === q) {
          q = null
          idx += 1
          continue
        }
        if (q === '"' && ch === '\\' && idx + 1 < command.length) {
          target += command[idx + 1]
          idx += 2
          continue
        }
        target += ch
        idx += 1
        continue
      }
      if (ch === "'" || ch === '"') {
        q = ch
        idx += 1
        continue
      }
      if (
        isWhitespace(ch) ||
        ch === '|' ||
        ch === '&' ||
        ch === ';' ||
        ch === '\n' ||
        ch === '>' ||
        ch === '<'
      ) {
        break
      }
      target += ch
      idx += 1
    }
    return { target, next: idx }
  }

  let i = 0
  while (i < command.length) {
    const ch = command[i]

    if (quote === "'") {
      if (ch === "'") {
        quote = null
      } else {
        currentWord += ch
      }
      i += 1
      continue
    }

    if (quote === '"') {
      if (ch === '\\' && i + 1 < command.length) {
        const next = command[i + 1]
        if (next === '"' || next === '\\' || next === '$' || next === '`') {
          currentWord += next
          i += 2
          continue
        }
      }
      if (ch === '"') {
        quote = null
        i += 1
        continue
      }
      if (ch === '`' || (ch === '$' && command[i + 1] === '(')) {
        hasSubshell = true
      }
      currentWord += ch
      i += 1
      continue
    }

    // Outside quotes.
    if (ch === '\\' && i + 1 < command.length) {
      const next = command[i + 1]
      if (ESCAPABLE_UNQUOTED.has(next)) {
        inWord = true
        currentWord += next
        i += 2
        continue
      }
    }

    if (ch === "'" || ch === '"') {
      quote = ch
      inWord = true
      i += 1
      continue
    }

    if (ch === '`' || (ch === '$' && command[i + 1] === '(')) {
      hasSubshell = true
      inWord = true
      currentWord += ch
      i += 1
      continue
    }

    // Subshell grouping parens outside quotes.
    if (ch === '(' || ch === ')') {
      hasUnsafeSyntax = true
      i += 1
      continue
    }

    if (isWhitespace(ch)) {
      flushWord()
      i += 1
      continue
    }

    if (ch === '\n' || ch === ';') {
      flushSegment()
      i += 1
      continue
    }

    if (ch === '&') {
      if (command[i + 1] === '&') {
        flushSegment()
        i += 2
        continue
      }
      if (command[i + 1] === '>') {
        // &>/dev/null or &>>/dev/null
        const skipLen = command[i + 2] === '>' ? 3 : 2
        flushWord()
        const { target, next } = readRedirectTarget(i + skipLen)
        if (!isNullDevice(target)) {
          hasRealRedirect = true
        }
        i = next
        continue
      }
      // Background execution (&).
      hasUnsafeSyntax = true
      flushSegment()
      i += 1
      continue
    }

    if (ch === '|') {
      if (command[i + 1] === '|') {
        flushSegment()
        i += 2
        continue
      }
      flushStage()
      i += 1
      continue
    }

    // Heredoc / here-string.
    if (ch === '<' && command[i + 1] === '<') {
      hasRealRedirect = true
      flushWord()
      i += 2
      continue
    }

    // Descriptor redirections: 2>&1, 1>&2, 2>/dev/null, 1>/dev/null, 2>>file, 1>>file
    if ((ch === '1' || ch === '2') && !inWord && command[i + 1] === '>') {
      const rest = command.slice(i)
      if (rest.startsWith('2>&1') || rest.startsWith('1>&2')) {
        const after = command[i + 4]
        if (after === undefined || isWhitespace(after) || after === '|' || after === '&' || after === ';' || after === '\n') {
          i += 4
          continue
        }
      }
      const skipLen = command[i + 2] === '>' ? 3 : 2
      const { target, next } = readRedirectTarget(i + skipLen)
      if (!isNullDevice(target)) {
        hasRealRedirect = true
      }
      i = next
      continue
    }

    // Generic redirections: >&2, >&1, >/dev/null, >file, >>file
    if (ch === '>') {
      const rest = command.slice(i)
      if (rest.startsWith('>&1') || rest.startsWith('>&2')) {
        const after = command[i + 3]
        if (after === undefined || isWhitespace(after) || after === '|' || after === '&' || after === ';' || after === '\n') {
          flushWord()
          i += 3
          continue
        }
      }
      const skipLen = command[i + 1] === '>' ? 2 : 1
      flushWord()
      const { target, next } = readRedirectTarget(i + skipLen)
      if (!isNullDevice(target)) {
        hasRealRedirect = true
      }
      i = next
      continue
    }

    inWord = true
    currentWord += ch
    i += 1
  }

  if (quote !== null) {
    hasUnsafeSyntax = true
  }

  flushSegment()
  return { segments, hasUnsafeSyntax }
}

/** Strips harmless leading wrappers (`env`, `VAR=val`, `command`, `time`, `nice`). */
function stripWrappers(tokens: string[]): string[] {
  let i = 0
  while (i < tokens.length) {
    const tok = tokens[i]
    if (ENV_ASSIGN_RE.test(tok)) {
      i += 1
      continue
    }
    if (tok === 'env') {
      i += 1
      while (i < tokens.length) {
        const arg = tokens[i]
        if (ENV_ASSIGN_RE.test(arg) || arg === '-i' || arg === '-0' || arg === '--ignore-environment') {
          i += 1
          continue
        }
        if (arg === '-u' || arg === '--unset' || arg === '-C' || arg === '--chdir') {
          i += 2
          continue
        }
        if (arg.startsWith('--unset=') || arg.startsWith('--chdir=')) {
          i += 1
          continue
        }
        if (arg === '--') {
          i += 1
          break
        }
        break
      }
      continue
    }
    if (tok === 'command') {
      // `command -v` / `command -V` inspects commands like `which`.
      if (tokens[i + 1] === '-v' || tokens[i + 1] === '-V') {
        return tokens.slice(i)
      }
      i += 1
      while (i < tokens.length && (tokens[i] === '-p' || tokens[i] === '--')) {
        const isEnd = tokens[i] === '--'
        i += 1
        if (isEnd) break
      }
      continue
    }
    if (tok === 'time') {
      i += 1
      while (i < tokens.length && tokens[i] === '-p') i += 1
      continue
    }
    if (tok === 'nice') {
      i += 1
      while (i < tokens.length) {
        const arg = tokens[i]
        if (arg === '-n' || arg === '--adjustment') {
          i += 2
          continue
        }
        if (arg.startsWith('--adjustment=') || /^-\d+$/.test(arg)) {
          i += 1
          continue
        }
        break
      }
      continue
    }
    if (tok === 'noglob') {
      i += 1
      continue
    }
    break
  }
  return tokens.slice(i)
}

function commandName(token: string): string {
  return basename(token).toLowerCase().replace(/\.exe$/, '')
}

function hasMutatingFlag(args: string[], flags: Set<string>): boolean {
  for (const arg of args) {
    if (arg === '--') break
    if (flags.has(arg)) return true
    for (const flag of flags) {
      if (arg.startsWith(`${flag}=`)) return true
    }
  }
  return false
}

const TRIVIAL_SEPARATOR_COMMANDS = new Set(['pwd', 'echo', 'printf'])

function isTrivialSeparatorSegment(stages: ParsedStage[]): boolean {
  if (stages.length !== 1) return false
  const stage = stages[0]
  if (stage.hasRealRedirect || stage.hasSubshell) return false
  const tokens = stripWrappers(stage.tokens)
  if (tokens.length === 0) return false
  return TRIVIAL_SEPARATOR_COMMANDS.has(commandName(tokens[0]))
}

function isWrapperSegment(stages: ParsedStage[]): boolean {
  if (stages.length !== 1) return false
  const stage = stages[0]
  if (stage.hasRealRedirect || stage.hasSubshell) return false
  const tokens = stripWrappers(stage.tokens)
  if (tokens.length === 0) return true
  return WRAPPER_SEGMENTS.has(commandName(tokens[0]))
}

function skipSedRegex(script: string, start: number, delim: string): number {
  let i = start
  while (i < script.length) {
    const ch = script[i]
    if (ch === '\\') {
      i += 2
      continue
    }
    if (ch === delim) {
      return i + 1
    }
    i += 1
  }
  return script.length
}

function sedScriptIsMutating(script: string): boolean {
  let i = 0
  const len = script.length

  while (i < len) {
    while (i < len) {
      const ch = script[i]
      if (ch === ' ' || ch === '\t' || ch === '\n' || ch === '\r' || ch === ';' || ch === '{' || ch === '}') {
        i += 1
        continue
      }
      if (ch === '#') {
        while (i < len && script[i] !== '\n') i += 1
        continue
      }
      break
    }
    if (i >= len) break

    while (i < len) {
      const ch = script[i]
      if (ch === ' ' || ch === '\t') {
        i += 1
        continue
      }
      if (ch === '/') {
        i = skipSedRegex(script, i + 1, '/')
        continue
      }
      if (ch === '\\' && i + 1 < len) {
        i = skipSedRegex(script, i + 2, script[i + 1])
        continue
      }
      if ((ch >= '0' && ch <= '9') || ch === '$' || ch === ',' || ch === '~' || ch === '+' || ch === '!') {
        i += 1
        continue
      }
      break
    }
    if (i >= len) break

    const cmd = script[i]
    if (cmd === ';' || cmd === '{' || cmd === '}' || cmd === '\n' || cmd === '\r') {
      i += 1
      continue
    }
    if (cmd === 'w' || cmd === 'W' || cmd === 'e') {
      return true
    }
    i += 1

    if (cmd === 's' && i < len) {
      const delim = script[i]
      i = skipSedRegex(script, i + 1, delim)
      i = skipSedRegex(script, i, delim)
      while (i < len && script[i] !== ';' && script[i] !== '\n' && script[i] !== '\r' && script[i] !== '}') {
        const flag = script[i]
        if (flag === 'w' || flag === 'W' || flag === 'e' || flag === '#') {
          return true
        }
        i += 1
      }
      continue
    }
    if (cmd === 'y' && i < len) {
      const delim = script[i]
      i = skipSedRegex(script, i + 1, delim)
      i = skipSedRegex(script, i, delim)
      continue
    }
    if (cmd === 'a' || cmd === 'i' || cmd === 'c' || cmd === 'r' || cmd === 'R') {
      while (i < len && script[i] !== '\n') {
        if (script[i] === '\\' && script[i + 1] === '\n') {
          i += 2
          continue
        }
        i += 1
      }
      continue
    }
    while (i < len && script[i] !== ';' && script[i] !== '\n' && script[i] !== '\r' && script[i] !== '}') {
      i += 1
    }
  }

  return false
}

function sedIsMutating(args: string[]): boolean {
  let expectExpr = false
  let hasScript = false
  let afterDoubleDash = false
  for (const arg of args) {
    if (expectExpr) {
      expectExpr = false
      hasScript = true
      if (sedScriptIsMutating(arg)) return true
      continue
    }
    if (!afterDoubleDash) {
      if (arg === '--') {
        afterDoubleDash = true
        continue
      }
      if (arg === '-f' || arg === '--file' || arg.startsWith('--file=')) {
        return true
      }
      if (arg === '-e' || arg === '--expression') {
        expectExpr = true
        continue
      }
      if (arg.startsWith('--expression=')) {
        hasScript = true
        if (sedScriptIsMutating(arg.slice('--expression='.length))) return true
        continue
      }
      if (arg === '-i' || arg === '--in-place' || arg.startsWith('--in-place=')) {
        return true
      }
      if (arg.startsWith('-') && arg.length > 1 && !arg.startsWith('--')) {
        for (let k = 1; k < arg.length; k += 1) {
          const ch = arg[k]
          if (ch === 'i' || ch === 'f') return true
          if (ch === 'e') {
            if (k + 1 < arg.length) {
              hasScript = true
              if (sedScriptIsMutating(arg.slice(k + 1))) return true
            } else {
              expectExpr = true
            }
            break
          }
        }
        continue
      }
    }
    if (!hasScript) {
      hasScript = true
      if (sedScriptIsMutating(arg)) return true
    }
  }
  return false
}

function firstPositionalAfterFlags(
  args: string[],
  valueFlags: Set<string>,
  skipFirstPositional = false,
): string | undefined {
  let skipped = false
  let afterDoubleDash = false
  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i]
    if (!afterDoubleDash) {
      if (arg === '--') {
        afterDoubleDash = true
        continue
      }
      if (valueFlags.has(arg)) {
        i += 1
        continue
      }
      if (arg.startsWith('-') && arg !== '-') {
        continue
      }
    }
    if (skipFirstPositional && !skipped) {
      skipped = true
      continue
    }
    return arg
  }
  return undefined
}

const READ_VALUE_FLAGS: Record<string, Set<string>> = {
  head: new Set(['-n', '-c', '--lines', '--bytes']),
  tail: new Set(['-n', '-c', '--lines', '--bytes']),
  bat: new Set(['-l', '-r', '--language', '--line-range', '--theme', '--style']),
  nl: new Set(['-b', '-d', '-i', '-n', '-s', '-v', '-w']),
  file: new Set(['-m', '-F', '-f']),
  stat: new Set(['-c', '-f', '--format', '--printf']),
}
const EMPTY_FLAGS = new Set<string>()

function extractReadTarget(cmd: string, args: string[]): string | undefined {
  if (cmd === 'sed') {
    let hasScript = false
    let afterDoubleDash = false
    for (let i = 0; i < args.length; i += 1) {
      const arg = args[i]
      if (!afterDoubleDash) {
        if (arg === '--') {
          afterDoubleDash = true
          continue
        }
        if (arg === '-e' || arg === '-f' || arg === '--expression' || arg === '--file') {
          i += 1
          hasScript = true
          continue
        }
        if (arg.startsWith('--expression=') || arg.startsWith('--file=')) {
          hasScript = true
          continue
        }
        if (arg.startsWith('-') && arg !== '-') {
          continue
        }
      }
      if (!hasScript) {
        hasScript = true
        continue
      }
      return basename(arg)
    }
    return undefined
  }
  if (cmd === 'get-content') {
    const valueFlags = new Set(['-head', '-tail', '-totalcount', '-encoding', '-delimiter', '-include', '-exclude', '-filter'])
    let afterDoubleDash = false
    for (let i = 0; i < args.length; i += 1) {
      const arg = args[i]
      if (!afterDoubleDash) {
        if (arg === '--') {
          afterDoubleDash = true
          continue
        }
        if (valueFlags.has(arg.toLowerCase())) {
          i += 1
          continue
        }
        if (arg.startsWith('-') && arg !== '-') {
          continue
        }
      }
      return basename(arg)
    }
    return undefined
  }
  const valueFlags = READ_VALUE_FLAGS[cmd] ?? EMPTY_FLAGS
  const file = firstPositionalAfterFlags(args, valueFlags)
  return file ? basename(file) : undefined
}

function extractSearchTarget(cmd: string, args: string[]): string | undefined {
  if (cmd === 'select-string') {
    for (let i = 0; i < args.length; i += 1) {
      if (args[i].toLowerCase() === '-pattern' && args[i + 1]) {
        return args[i + 1]
      }
    }
    return firstPositionalAfterFlags(args, new Set(['-Path', '-path', '-Include', '-include', '-Exclude', '-exclude', '-Context', '-context']))
  }
  for (let i = 0; i < args.length; i += 1) {
    if ((args[i] === '-e' || args[i] === '--regexp') && args[i + 1]) {
      return args[i + 1]
    }
  }
  const valueFlags = new Set([
    '-A',
    '-B',
    '-C',
    '-m',
    '-g',
    '-t',
    '-T',
    '-j',
    '--glob',
    '--type',
    '--type-not',
    '--max-count',
    '--max-depth',
    '--context',
    '--after-context',
    '--before-context',
    '--include',
    '--exclude',
    '--exclude-dir',
    '--file',
    '-f',
  ])
  return firstPositionalAfterFlags(args, valueFlags)
}

function classifyFind(args: string[]): ShellClassification {
  for (const arg of args) {
    if (FIND_MUTATING_FLAGS.has(arg)) {
      return { kind: 'run', toolLabel: 'find' }
    }
  }
  let filterTarget: string | undefined
  for (let i = 0; i < args.length; i += 1) {
    if (FIND_FILTER_FLAGS.has(args[i])) {
      if (!filterTarget && args[i + 1]) filterTarget = args[i + 1]
      return { kind: 'search', target: filterTarget, toolLabel: 'find' }
    }
  }
  const dir = args.find((a) => !a.startsWith('-'))
  return { kind: 'list', target: dir ? basename(dir) : undefined, toolLabel: 'find' }
}

function classifyGit(args: string[]): ShellClassification {
  let i = 0
  while (i < args.length) {
    const arg = args[i]
    if (arg === '-c' || (arg.startsWith('-c') && !arg.startsWith('--'))) {
      return { kind: 'run', toolLabel: 'git' }
    }
    if (arg === '-C' || arg === '--git-dir' || arg === '--work-tree' || arg === '--namespace') {
      i += 2
      continue
    }
    if (
      arg.startsWith('--git-dir=') ||
      arg.startsWith('--work-tree=') ||
      arg === '--no-pager' ||
      arg === '-P' ||
      arg === '--paginate' ||
      arg === '--bare' ||
      arg === '--no-optional-locks'
    ) {
      i += 1
      continue
    }
    break
  }
  const sub = args[i]
  const rest = args.slice(i + 1)
  if (!sub) return { kind: 'run', toolLabel: 'git' }

  if (sub === 'show' || sub === 'diff' || sub === 'log') {
    const dashDash = rest.indexOf('--')
    const flags = dashDash >= 0 ? rest.slice(0, dashDash) : rest
    if (
      flags.some(
        (a) => a === '--output' || a.startsWith('--output=') || a === '-o' || a === '--ext-diff',
      )
    ) {
      return { kind: 'run', toolLabel: `git ${sub}` }
    }
    const file = dashDash >= 0 && rest[dashDash + 1] ? basename(rest[dashDash + 1]) : undefined
    return { kind: 'read', target: file ?? `git ${sub}`, toolLabel: `git ${sub}` }
  }
  if (sub === 'grep') {
    const pattern = extractSearchTarget('grep', rest)
    return { kind: 'search', target: pattern ?? 'git grep', toolLabel: 'git grep' }
  }
  if (sub === 'status' || sub === 'ls-files') {
    return { kind: 'list', target: `git ${sub}`, toolLabel: `git ${sub}` }
  }
  if (sub === 'branch') {
    let listMode = false
    for (let j = 0; j < rest.length; j += 1) {
      const arg = rest[j]
      if (GIT_BRANCH_MUTATING_FLAGS.has(arg)) {
        return { kind: 'run', toolLabel: 'git branch' }
      }
      if (
        arg.startsWith('--set-upstream-to=') ||
        arg.startsWith('--delete=') ||
        arg === '--list' ||
        arg === '-l'
      ) {
        if (arg === '--list' || arg === '-l') {
          listMode = true
          continue
        }
        return { kind: 'run', toolLabel: 'git branch' }
      }
      if (GIT_BRANCH_VALUE_FLAGS.has(arg)) {
        j += 1
        continue
      }
      if (arg.startsWith('-')) {
        // Short option cluster containing mutating flags (e.g., `-d`, `-D`, `-m`, `-M`, `-c`, `-C`, `-f`, `-u`).
        if (!arg.startsWith('--') && /[dDmMcCfu]/.test(arg)) {
          return { kind: 'run', toolLabel: 'git branch' }
        }
        continue
      }
      // A non-flag positional argument outside `--list` creates a branch.
      if (!listMode) {
        return { kind: 'run', toolLabel: 'git branch' }
      }
    }
    return { kind: 'list', target: 'git branch', toolLabel: 'git branch' }
  }
  return { kind: 'run', toolLabel: `git ${sub}` }
}

function classifyPackageExec(toolLabel: string, args: string[]): ShellClassification {
  let i = 0
  while (i < args.length) {
    const arg = args[i]
    if (arg === '-c' || arg === '--call' || arg.startsWith('--call=')) {
      return { kind: 'run', toolLabel }
    }
    if (arg === '-p' || arg === '--package') {
      i += 2
      continue
    }
    if (arg === '-y' || arg === '--yes' || arg === '--no-install' || arg === '--no' || arg === '--') {
      i += 1
      if (arg === '--') break
      continue
    }
    if (arg.startsWith('-')) {
      i += 1
      continue
    }
    break
  }
  const tool = args[i]
  if (!tool) return { kind: 'run', toolLabel }
  const toolName = commandName(tool).replace(/^@[^/]+\//, '')
  const toolArgs = args.slice(i + 1)
  if (VERIFY_EXEC_TOOLS.has(toolName)) {
    if (toolName === 'eslint' && hasMutatingFlag(toolArgs, ESLINT_MUTATING_FLAGS)) {
      return { kind: 'run', toolLabel }
    }
    return { kind: 'verify', target: `${toolLabel} ${toolName}`, toolLabel }
  }
  return { kind: 'run', toolLabel }
}

function classifyPnpm(args: string[]): ShellClassification {
  let i = 0
  while (i < args.length) {
    const arg = args[i]
    if (arg === '--filter' || arg === '-F' || arg === '--dir' || arg === '-C' || arg === '--reporter' || arg === '--loglevel') {
      i += 2
      continue
    }
    if (
      arg.startsWith('--filter=') ||
      arg.startsWith('--dir=') ||
      arg.startsWith('--config.') ||
      arg.startsWith('--reporter=') ||
      arg.startsWith('--loglevel=') ||
      arg === '-r' ||
      arg === '--recursive' ||
      arg === '-w' ||
      arg === '--workspace-root' ||
      arg === '--if-present' ||
      arg === '-s' ||
      arg === '--silent' ||
      arg === '--stream' ||
      arg === '--parallel' ||
      arg === '--no-bail' ||
      arg === '--offline' ||
      arg === '--prefer-offline'
    ) {
      i += 1
      continue
    }
    break
  }
  const sub = args[i]
  const rest = args.slice(i + 1)
  if (!sub) return { kind: 'run', toolLabel: 'pnpm' }
  if (sub === 'exec') {
    return classifyPackageExec('pnpm exec', rest)
  }
  if (sub === 'run') {
    const script = rest[0]
    if (script && isVerifyScript(script)) {
      return { kind: 'verify', target: `pnpm ${script}`, toolLabel: 'pnpm' }
    }
    return { kind: 'run', toolLabel: 'pnpm' }
  }
  if (isVerifyScript(sub)) {
    return { kind: 'verify', target: `pnpm ${sub}`, toolLabel: 'pnpm' }
  }
  return { kind: 'run', toolLabel: 'pnpm' }
}

function classifyNpm(args: string[]): ShellClassification {
  let i = 0
  while (i < args.length) {
    const arg = args[i]
    if (arg === '--prefix' || arg === '-C' || arg === '--workspace' || arg === '-w' || arg === '--loglevel') {
      i += 2
      continue
    }
    if (
      arg.startsWith('--prefix=') ||
      arg.startsWith('--workspace=') ||
      arg.startsWith('--loglevel=') ||
      arg === '--silent' ||
      arg === '-s' ||
      arg === '--if-present' ||
      arg === '--workspaces'
    ) {
      i += 1
      continue
    }
    break
  }
  const sub = args[i]
  const rest = args.slice(i + 1)
  if (!sub) return { kind: 'run', toolLabel: 'npm' }
  if (sub === 'test' || sub === 't' || sub === 'tst') {
    return { kind: 'verify', target: 'npm test', toolLabel: 'npm' }
  }
  if (sub === 'exec') {
    return classifyPackageExec('npm exec', rest)
  }
  if (sub === 'run' || sub === 'run-script') {
    const script = rest[0]
    if (script && isVerifyScript(script)) {
      return { kind: 'verify', target: `npm run ${script}`, toolLabel: 'npm' }
    }
    return { kind: 'run', toolLabel: 'npm' }
  }
  return { kind: 'run', toolLabel: 'npm' }
}

function classifyYarnOrBun(tool: 'yarn' | 'bun', args: string[]): ShellClassification {
  let i = 0
  while (i < args.length) {
    const arg = args[i]
    if (arg === '--cwd' || arg === '-C' || arg === '--workspace') {
      i += 2
      continue
    }
    if (arg.startsWith('--cwd=') || arg === '--silent' || arg === '-s') {
      i += 1
      continue
    }
    break
  }
  const sub = args[i]
  const rest = args.slice(i + 1)
  if (!sub) return { kind: 'run', toolLabel: tool }
  if (tool === 'yarn' && sub === 'workspace') {
    // Skip workspace package name and classify the nested command.
    return classifyYarnOrBun('yarn', rest.slice(1))
  }
  if (tool === 'bun' && (sub === 'x' || sub === 'exec')) {
    return classifyPackageExec('bun x', rest)
  }
  if (sub === 'run') {
    const script = rest[0]
    if (script && isVerifyScript(script)) {
      return { kind: 'verify', target: `${tool} ${script}`, toolLabel: tool }
    }
    return { kind: 'run', toolLabel: tool }
  }
  if (isVerifyScript(sub)) {
    return { kind: 'verify', target: `${tool} ${sub}`, toolLabel: tool }
  }
  return { kind: 'run', toolLabel: tool }
}

function classifyStage(stage: ParsedStage): ShellClassification {
  if (stage.hasRealRedirect || stage.hasSubshell) {
    return { kind: 'run' }
  }
  const tokens = stripWrappers(stage.tokens)
  if (tokens.length === 0) {
    return { kind: 'run' }
  }
  const rawCmd = tokens[0]
  const cmd = commandName(rawCmd)
  const args = tokens.slice(1)

  if (cmd === 'tee') {
    return { kind: 'run', toolLabel: 'tee' }
  }
  if (cmd === 'command' && (args[0] === '-v' || args[0] === '-V')) {
    return { kind: 'list', target: args[1], toolLabel: 'command -v' }
  }
  if (cmd === 'sed') {
    if (sedIsMutating(args)) {
      return { kind: 'run', toolLabel: 'sed' }
    }
    return { kind: 'read', target: extractReadTarget(cmd, args), toolLabel: 'sed' }
  }
  if (READ_COMMANDS.has(cmd)) {
    return { kind: 'read', target: extractReadTarget(cmd, args), toolLabel: rawCmd }
  }
  if (SEARCH_COMMANDS.has(cmd)) {
    return { kind: 'search', target: extractSearchTarget(cmd, args), toolLabel: rawCmd }
  }
  if (cmd === 'find') {
    return classifyFind(args)
  }
  if (cmd === 'fd') {
    if (args.some((a) => FD_MUTATING_FLAGS.has(a))) {
      return { kind: 'run', toolLabel: 'fd' }
    }
    const target = firstPositionalAfterFlags(args, new Set(['-e', '-t', '-E', '-d', '--extension', '--type', '--exclude', '--max-depth']))
    return { kind: 'list', target, toolLabel: 'fd' }
  }
  if (LIST_COMMANDS.has(cmd)) {
    let dir: string | undefined
    if (cmd === 'pwd') {
      dir = undefined
    } else if (cmd === 'tree') {
      dir = firstPositionalAfterFlags(args, new Set(['-L', '-I', '-P', '--ignore']))
    } else if (cmd === 'get-childitem' || cmd === 'test-path') {
      const idx = args.findIndex((a) => a.toLowerCase() === '-path')
      dir =
        idx >= 0 && args[idx + 1]
          ? args[idx + 1]
          : firstPositionalAfterFlags(
              args,
              new Set(['-Filter', '-filter', '-Include', '-include', '-Exclude', '-exclude', '-Depth', '-depth']),
            )
    } else {
      dir = firstPositionalAfterFlags(args, new Set(['-I', '--ignore']))
    }
    return { kind: 'list', target: dir ? basename(dir) : undefined, toolLabel: rawCmd }
  }
  if (cmd === 'git') {
    return classifyGit(args)
  }
  if (cmd === 'cargo') {
    const subIdx = args.findIndex((a) => !a.startsWith('+') && !a.startsWith('-'))
    const sub = subIdx >= 0 ? args[subIdx] : undefined
    if (sub && VERIFY_CARGO_SUBCOMMANDS.has(sub)) {
      if (sub === 'clippy' && hasMutatingFlag(args.slice(subIdx + 1), CARGO_CLIPPY_MUTATING_FLAGS)) {
        return { kind: 'run', toolLabel: 'cargo' }
      }
      return { kind: 'verify', target: `cargo ${sub}`, toolLabel: 'cargo' }
    }
    return { kind: 'run', toolLabel: 'cargo' }
  }
  if (cmd === 'npm') {
    return classifyNpm(args)
  }
  if (cmd === 'pnpm') {
    return classifyPnpm(args)
  }
  if (cmd === 'yarn' || cmd === 'bun') {
    return classifyYarnOrBun(cmd, args)
  }
  if (cmd === 'npx' || cmd === 'bunx') {
    return classifyPackageExec(cmd, args)
  }
  if (VERIFY_DIRECT_TOOLS.has(cmd)) {
    if (cmd === 'eslint' && hasMutatingFlag(args, ESLINT_MUTATING_FLAGS)) {
      return { kind: 'run', toolLabel: cmd }
    }
    return { kind: 'verify', target: cmd, toolLabel: cmd }
  }
  if (cmd === 'ruff' && args[0] === 'check') {
    if (hasMutatingFlag(args.slice(1), RUFF_MUTATING_FLAGS)) {
      return { kind: 'run', toolLabel: 'ruff' }
    }
    return { kind: 'verify', target: 'ruff check', toolLabel: 'ruff' }
  }
  if (cmd === 'go' && args[0] && VERIFY_GO_SUBCOMMANDS.has(args[0])) {
    return { kind: 'verify', target: `go ${args[0]}`, toolLabel: 'go' }
  }
  if (cmd === 'make' && args[0] && VERIFY_MAKE_TARGETS.has(args[0])) {
    return { kind: 'verify', target: `make ${args[0]}`, toolLabel: 'make' }
  }
  if ((cmd === 'python' || cmd === 'python3') && args[0] === '-m' && args[1] === 'pytest') {
    return { kind: 'verify', target: `${cmd} -m pytest`, toolLabel: cmd }
  }

  return { kind: 'run', toolLabel: rawCmd }
}

function isExplorationKind(kind: ShellActionKind): boolean {
  return kind === 'read' || kind === 'search' || kind === 'list'
}

const EXPLORATION_PRIORITY: Record<'search' | 'read' | 'list', number> = {
  search: 3,
  read: 2,
  list: 1,
}

function pickExploration(items: ShellClassification[]): ShellClassification {
  let best = items[0]
  for (let i = 1; i < items.length; i += 1) {
    const candidate = items[i]
    const bestPrio = EXPLORATION_PRIORITY[best.kind as 'search' | 'read' | 'list'] ?? 0
    const candPrio = EXPLORATION_PRIORITY[candidate.kind as 'search' | 'read' | 'list'] ?? 0
    if (candPrio > bestPrio) {
      best = candidate
    }
  }
  return best
}

function classifyPipeline(stages: ParsedStage[]): ShellClassification {
  const results = stages.map(classifyStage)
  if (results.length === 0) return { kind: 'run' }
  if (results.length === 1) return results[0]
  if (results.some((r) => r.kind === 'run')) {
    return { kind: 'run' }
  }
  if (results.every((r) => r.kind === 'verify')) {
    return results[0]
  }
  // A verify command piped into read-only filters (e.g. `cargo test 2>&1 | tail -n 40`).
  if (results[0].kind === 'verify' && results.slice(1).every((r) => isExplorationKind(r.kind))) {
    return results[0]
  }
  if (results.every((r) => isExplorationKind(r.kind))) {
    return pickExploration(results)
  }
  return { kind: 'run' }
}

/**
 * Classifies a shell command into `read`, `search`, `list`, `verify`, or `run`.
 * Mixed chains containing `run` fall back to `run`.
 */
export function classifyShellCommand(command: string): ShellClassification {
  const trimmed = command.trim()
  if (!trimmed) return { kind: 'run' }

  const parsed = parseShellChain(trimmed)
  if (parsed.hasUnsafeSyntax || parsed.segments.length === 0) {
    return { kind: 'run' }
  }

  const meaningful = parsed.segments.filter((stages) => !isWrapperSegment(stages))
  if (meaningful.length === 0) {
    const firstTokens = stripWrappers(parsed.segments[0][0]?.tokens ?? [])
    const toolLabel = firstTokens[0] ? commandName(firstTokens[0]) : undefined
    return toolLabel ? { kind: 'run', toolLabel } : { kind: 'run' }
  }

  const core = meaningful.filter((stages) => !isTrivialSeparatorSegment(stages))
  const effective = core.length > 0 ? core : meaningful
  const results = effective.map(classifyPipeline)
  if (results.length === 1) return results[0]
  if (results.some((r) => r.kind === 'run')) {
    return { kind: 'run' }
  }
  if (results.every((r) => r.kind === 'verify')) {
    return results[0]
  }
  if (results.every((r) => isExplorationKind(r.kind))) {
    return pickExploration(results)
  }
  return { kind: 'run' }
}

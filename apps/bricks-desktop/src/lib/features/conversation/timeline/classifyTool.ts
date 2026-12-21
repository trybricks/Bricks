// Pure classifier for Bricks tool calls into timeline activity categories.
// Reuses existing shell helpers and record/path helpers. No React or i18n imports.

import { basename, isRecord } from '../format'
import { isShellCommand, isShellTool } from '../operations'
import { classifyShellCommand, type ShellClassification } from './classifyShell'

export type ActivityCategory =
  | 'exploration'
  | 'edit'
  | 'computer'
  | 'verify'
  | 'run'
  | 'standalone'

export type ToolActionKind =
  | 'read'
  | 'search'
  | 'list'
  | 'fetch'
  | 'inspect'
  | 'edit'
  | 'computer'
  | 'browser'
  | 'verify'
  | 'run'
  | 'standalone'

export interface ToolClassification {
  category: ActivityCategory
  action: ToolActionKind
  groupable: boolean
  target?: string
  shell?: ShellClassification
}

const COMPUTER_USE_PREFIX = 'mcp__computer-use__'
const EDIT_TOOLS = new Set([
  'Write',
  'Edit',
  'MultiEdit',
  'apply_patch',
  'NotebookEdit',
  'DocBuild',
])
const STANDALONE_TOOLS = new Set([
  'Ask',
  'TodoWrite',
  'Skill',
  'LoadTools',
  'Agent',
  'Managent',
  'Messagent',
  'Job',
])

function stringField(input: unknown, keys: string[]): string | undefined {
  if (!isRecord(input)) return undefined
  for (const key of keys) {
    const value = input[key]
    if (typeof value === 'string' && value.trim() !== '') {
      return value.trim().replace(/\s+/g, ' ')
    }
  }
  return undefined
}

function pathTarget(input: unknown): string | undefined {
  const path = stringField(input, ['file_path', 'path', 'notebook_path'])
  return path ? basename(path) : undefined
}

/** Classifies a tool invocation by its Bricks tool name and input payload. */
export function classifyTool(name: string, input: unknown): ToolClassification {
  // Shell commands: delegate classification to the shell command parser.
  if (isShellCommand(name, input)) {
    const command = stringField(input, ['command']) ?? ''
    const shell = classifyShellCommand(command)
    if (shell.kind === 'read' || shell.kind === 'search' || shell.kind === 'list') {
      return {
        category: 'exploration',
        action: shell.kind,
        groupable: true,
        target: shell.target,
        shell,
      }
    }
    if (shell.kind === 'verify') {
      return {
        category: 'verify',
        action: 'verify',
        groupable: true,
        target: shell.target,
        shell,
      }
    }
    return {
      category: 'run',
      action: 'run',
      groupable: false,
      target: shell.target,
      shell,
    }
  }

  // Non-command shell actions (background job inspection/control: list, status, output, wait, stop).
  if (isShellTool(name)) {
    return {
      category: 'standalone',
      action: 'standalone',
      groupable: false,
    }
  }

  // Exploration tools.
  if (name === 'Read' || name === 'ViewImage') {
    return {
      category: 'exploration',
      action: 'read',
      groupable: true,
      target: pathTarget(input),
    }
  }
  if (name === 'Search') {
    return {
      category: 'exploration',
      action: 'search',
      groupable: true,
      target: stringField(input, ['pattern', 'query']),
    }
  }
  if (name === 'CodeStats') {
    return {
      category: 'exploration',
      action: 'inspect',
      groupable: true,
      target: pathTarget(input),
    }
  }
  if (name === 'LSP') {
    return {
      category: 'exploration',
      action: 'inspect',
      groupable: true,
      target: stringField(input, ['symbol', 'operation']) ?? pathTarget(input),
    }
  }
  if (name === 'WebSearch') {
    return {
      category: 'exploration',
      action: 'fetch',
      groupable: true,
      target: stringField(input, ['query']),
    }
  }
  if (name === 'WebFetch') {
    return {
      category: 'exploration',
      action: 'fetch',
      groupable: true,
      target: stringField(input, ['url']),
    }
  }

  // Edit tools.
  if (EDIT_TOOLS.has(name)) {
    return {
      category: 'edit',
      action: 'edit',
      groupable: true,
      target: pathTarget(input),
    }
  }

  // Computer use & browser tools.
  if (name.startsWith(COMPUTER_USE_PREFIX)) {
    const action = name.slice(COMPUTER_USE_PREFIX.length)
    const isBrowser = action.startsWith('browser_') || action === 'page'
    return {
      category: 'computer',
      action: isBrowser ? 'browser' : 'computer',
      groupable: true,
      target: stringField(input, ['url', 'app', 'bundle_id', 'window']),
    }
  }
  if (name === 'Browser' || name === 'browser_use' || name.startsWith('browser_')) {
    return {
      category: 'computer',
      action: 'browser',
      groupable: true,
      target: stringField(input, ['url', 'query']),
    }
  }

  // Explicit standalone tools and any unknown/custom MCP tools.
  if (STANDALONE_TOOLS.has(name)) {
    return {
      category: 'standalone',
      action: 'standalone',
      groupable: false,
    }
  }

  return {
    category: 'standalone',
    action: 'standalone',
    groupable: false,
  }
}

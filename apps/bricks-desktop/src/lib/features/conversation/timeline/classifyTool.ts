// Pure classifier for Bricks tool calls into timeline activity categories.
// A command always keeps its own line: its description says what it does.
// No React or i18n imports.

import { basename, isRecord } from '../format'

export type ActivityCategory =
  | 'exploration'
  | 'edit'
  | 'computer'
  | 'standalone'

export type ToolActionKind =
  | 'read'
  | 'search'
  | 'fetch'
  | 'inspect'
  | 'edit'
  | 'computer'
  | 'browser'
  | 'standalone'

export interface ToolClassification {
  category: ActivityCategory
  action: ToolActionKind
  groupable: boolean
  target?: string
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
    const selectTarget =
      isRecord(input) && typeof input.select === 'number' ? `pid ${input.select}` : undefined
    return {
      category: 'computer',
      action: isBrowser ? 'browser' : 'computer',
      groupable: true,
      target:
        stringField(input, ['url', 'launch', 'app', 'bundle_id', 'window']) ?? selectTarget,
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

  // Commands, delegation, plan and unknown/custom MCP tools.
  return {
    category: 'standalone',
    action: 'standalone',
    groupable: false,
  }
}

import { describe, expect, it } from 'vitest'
import type {
  AssistantItem,
  EditItem,
  TimelineItem,
  ToolItem,
} from '../../src/lib/state/conversation'
import {
  groupActivities,
  type ActivityGroup,
} from '../../src/lib/features/conversation/timeline/groupActivities'

function tool(
  id: string,
  name: string,
  input: unknown,
  overrides: Partial<ToolItem> = {},
): ToolItem {
  return {
    kind: 'tool',
    id,
    toolCallId: `call-${id}`,
    runId: 'run-1',
    name,
    input,
    status: 'ok',
    ...overrides,
  }
}

function edit(
  id: string,
  toolCallId: string,
  files: EditItem['files'],
  overrides: Partial<EditItem> = {},
): EditItem {
  return {
    kind: 'edit',
    id,
    runId: 'run-1',
    toolCallId,
    tool: 'Edit',
    files,
    ...overrides,
  }
}

function thinking(id: string, text = 'Thinking...', streaming = false): AssistantItem {
  return {
    kind: 'assistant',
    id,
    runId: 'run-1',
    text: '',
    thinking: text,
    streaming,
  }
}

function assistantText(id: string, text: string): AssistantItem {
  return {
    kind: 'assistant',
    id,
    runId: 'run-1',
    text,
    thinking: '',
    streaming: false,
  }
}

function expectActivity(entry: ReturnType<typeof groupActivities>[number]): ActivityGroup {
  expect(entry.kind).toBe('activity')
  if (entry.kind !== 'activity') {
    throw new Error(`Expected activity group, got ${entry.kind}`)
  }
  return entry
}

describe('groupActivities', () => {
  it('groups consecutive exploration tools including exploration shell commands', () => {
    const items: TimelineItem[] = [
      tool('t1', 'Read', { file_path: 'src/a.ts' }),
      tool('t2', 'Search', { pattern: 'foo' }),
      tool('t3', 'CodeStats', { path: 'src' }),
      tool('t4', 'Bash', { command: 'rg bar src' }),
      tool('t5', 'Bash', { command: 'cat src/b.ts' }),
      tool('t6', 'Bash', { command: 'ls src' }),
    ]

    const grouped = groupActivities(items)
    expect(grouped).toHaveLength(1)
    const group = expectActivity(grouped[0])
    expect(group.category).toBe('exploration')
    expect(group.key).toBe('activity-exploration-call-t1')
    expect(group.summary.toolCount).toBe(6)
    expect(group.summary.readCount).toBe(2)
    expect(group.summary.searchCount).toBe(2)
    expect(group.summary.listCount).toBe(1)
    expect(group.summary.inspectCount).toBe(1)
    expect(group.summary.state).toBe('ok')
    expect(group.summary.editSummary).toBeNull()
    expect(group.summary.testCounts).toBeNull()
    expect(group.summary.hasImages).toBe(false)
    expect(group.summary.failedCount).toBe(0)
    expect(group.summary.interruptedCount).toBe(0)
    expect('durationMs' in group).toBe(false)
    expect('durationMs' in group.summary).toBe(false)
  })

  it('aggregates linked EditItem diff stats, deduplicates files, and suppresses standalone edits', () => {
    const items: TimelineItem[] = [
      tool('e1', 'Edit', { file_path: 'src/a.ts' }),
      edit('ed1', 'call-e1', [
        { path: 'src/a.ts', absolute: '/repo/src/a.ts', kind: 'modify', added: 100, removed: 40 },
      ]),
      tool('e2', 'Edit', { file_path: 'src/a.ts' }),
      edit('ed2', 'call-e2', [
        { path: 'src/a.ts', absolute: '/repo/src/a.ts', kind: 'modify', added: 24, removed: 46 },
      ]),
    ]

    const grouped = groupActivities(items)
    expect(grouped).toHaveLength(1)
    const group = expectActivity(grouped[0])
    expect(group.category).toBe('edit')
    expect(group.edits).toHaveLength(2)
    expect(group.summary.editSummary).toEqual({
      fileCount: 1,
      operationCount: 2,
      additions: 124,
      deletions: 86,
      hasBinary: false,
      files: ['a.ts'],
    })
  })

  it('sets additions and deletions to null when any linked file is binary', () => {
    const items: TimelineItem[] = [
      tool('e1', 'Edit', { file_path: 'src/a.ts' }),
      edit('ed1', 'call-e1', [
        { path: 'src/a.ts', absolute: '/repo/src/a.ts', kind: 'modify', added: 10, removed: 2 },
      ]),
      tool('e2', 'Write', { file_path: 'assets/logo.png' }),
      edit('ed2', 'call-e2', [
        {
          path: 'assets/logo.png',
          absolute: '/repo/assets/logo.png',
          kind: 'create',
          added: 0,
          removed: 0,
          binary: true,
        },
      ]),
    ]

    const group = expectActivity(groupActivities(items)[0])
    expect(group.summary.editSummary).toEqual({
      fileCount: 2,
      operationCount: 2,
      additions: null,
      deletions: null,
      hasBinary: true,
      files: ['a.ts', 'logo.png'],
    })
  })

  it('keeps foreign-agent and orphan EditItems as single entries and flushes groups', () => {
    const foreignEdit = edit(
      'ed-foreign',
      'call-e1',
      [{ path: 'src/a.ts', kind: 'modify', added: 5, removed: 1 }],
      { agentId: 'sub-1' },
    )
    const orphanEdit = edit('ed-orphan', 'missing-call', [
      { path: 'src/b.ts', kind: 'modify', added: 3, removed: 0 },
    ])
    const items: TimelineItem[] = [
      tool('e1', 'Edit', { file_path: 'src/a.ts' }),
      foreignEdit,
      tool('e2', 'Edit', { file_path: 'src/b.ts' }),
      orphanEdit,
      tool('e3', 'Edit', { file_path: 'src/c.ts' }),
    ]

    const grouped = groupActivities(items, { ownAgentId: null })
    expect(grouped.map((entry) => entry.kind)).toEqual([
      'single',
      'single',
      'single',
      'single',
      'single',
    ])
    expect(grouped.map((entry) => entry.key)).toEqual([
      'e1',
      'ed-foreign',
      'e2',
      'ed-orphan',
      'e3',
    ])
  })

  it('links EditItems matching options.ownAgentId', () => {
    const items: TimelineItem[] = [
      tool('e1', 'Edit', { file_path: 'src/a.ts' }),
      edit(
        'ed1',
        'call-e1',
        [{ path: 'src/a.ts', kind: 'modify', added: 7, removed: 2 }],
        { agentId: 'sub-1' },
      ),
      tool('e2', 'Edit', { file_path: 'src/b.ts' }),
      edit(
        'ed2',
        'call-e2',
        [{ path: 'src/b.ts', kind: 'modify', added: 3, removed: 1 }],
        { agentId: 'sub-1' },
      ),
    ]

    const grouped = groupActivities(items, { ownAgentId: 'sub-1' })
    expect(grouped).toHaveLength(1)
    const group = expectActivity(grouped[0])
    expect(group.summary.editSummary?.additions).toBe(10)
    expect(group.summary.editSummary?.deletions).toBe(3)
  })

  it('bridges interleaved thinking-only assistant items and never swallows trailing ones', () => {
    const items: TimelineItem[] = [
      tool('c1', 'mcp__computer-use__click', { app: 'Notes' }),
      thinking('th1', 'Checking the window state'),
      tool('c2', 'mcp__computer-use__browser_navigate', { url: 'https://example.com' }),
      thinking('th2', 'Thinking about what to click next', true),
    ]

    const grouped = groupActivities(items)
    expect(grouped).toHaveLength(2)
    const group = expectActivity(grouped[0])
    expect(group.category).toBe('computer')
    expect(group.steps.map((s) => s.kind)).toEqual(['tool', 'reasoning', 'tool'])
    expect(group.summary.computerCount).toBe(1)
    expect(group.summary.browserCount).toBe(1)
    expect(grouped[1]).toEqual({ kind: 'single', key: 'th2', item: items[3] })
  })

  it('keeps single tools as single entries (and preserves interleaved reasoning)', () => {
    const items: TimelineItem[] = [
      tool('r1', 'Read', { file_path: 'src/a.ts' }),
      thinking('th1', 'Still thinking'),
      assistantText('a1', 'Done.'),
    ]

    const grouped = groupActivities(items)
    expect(grouped.map((entry) => entry.kind)).toEqual(['single', 'single', 'single'])
    expect(grouped.map((entry) => entry.key)).toEqual(['r1', 'th1', 'a1'])
  })

  it('flushes groups on Ask, Agent, approval, question, assistant text, and generic Bash', () => {
    const items: TimelineItem[] = [
      tool('r1', 'Read', { file_path: 'a.ts' }),
      tool('r2', 'Read', { file_path: 'b.ts' }),
      tool('ask1', 'Ask', { question: 'Proceed?' }),
      tool('r3', 'Read', { file_path: 'c.ts' }),
      tool('r4', 'Read', { file_path: 'd.ts' }),
      tool('ag1', 'Agent', { task: 'helper' }),
      tool('r5', 'Read', { file_path: 'e.ts' }),
      tool('r6', 'Read', { file_path: 'f.ts' }),
      {
        kind: 'approval',
        id: 'app1',
        runId: 'run-1',
        approval: {
          id: 'ap-1',
          tool: 'Bash',
          input: {},
          tool_call_id: 'call-x',
          reason: 'danger',
        } as never,
      },
      tool('r7', 'Read', { file_path: 'g.ts' }),
      tool('r8', 'Read', { file_path: 'h.ts' }),
      {
        kind: 'question',
        id: 'q1',
        runId: 'run-1',
        question: { id: 'qq-1', tool_call_id: 'call-ask1', prompt: 'Pick one', options: [] } as never,
      },
      tool('r9', 'Read', { file_path: 'i.ts' }),
      tool('r10', 'Read', { file_path: 'j.ts' }),
      assistantText('txt1', 'Intermediate update'),
      tool('r11', 'Read', { file_path: 'k.ts' }),
      tool('r12', 'Read', { file_path: 'l.ts' }),
      tool('sh1', 'Bash', { command: 'rm -rf tmp' }),
      tool('r13', 'Read', { file_path: 'm.ts' }),
      tool('r14', 'Read', { file_path: 'n.ts' }),
    ]

    const grouped = groupActivities(items)
    expect(grouped.map((entry) => entry.kind)).toEqual([
      'activity',
      'single',
      'activity',
      'single',
      'activity',
      'single',
      'activity',
      'single',
      'activity',
      'single',
      'activity',
      'single',
      'activity',
    ])
  })

  it('aggregates testCounts on verify groups', () => {
    const items: TimelineItem[] = [
      tool('v1', 'Bash', { command: 'cargo test -p a' }, {
        output: 'test result: ok. 12 passed; 0 failed; 0 ignored',
      }),
      tool('v2', 'Bash', { command: 'cargo test -p b' }, {
        output: 'test result: FAILED. 8 passed; 2 failed; 0 ignored',
        status: 'error',
      }),
    ]

    const group = expectActivity(groupActivities(items)[0])
    expect(group.category).toBe('verify')
    expect(group.summary.verifyCount).toBe(2)
    expect(group.summary.failedCount).toBe(1)
    expect(group.summary.state).toBe('error')
    expect(group.summary.testCounts).toEqual({
      framework: 'cargo test',
      passed: 20,
      failed: 2,
    })
  })

  it('keeps the latest testCounts when verify outputs mix frameworks', () => {
    const items: TimelineItem[] = [
      tool('v1', 'Bash', { command: 'cargo test' }, {
        output: 'test result: ok. 5 passed; 0 failed; 0 ignored',
      }),
      tool('v2', 'Bash', { command: 'npx vitest run' }, {
        output: ' Tests  14 passed (14)\n',
      }),
    ]

    const group = expectActivity(groupActivities(items)[0])
    expect(group.summary.testCounts).toEqual({
      framework: 'vitest',
      passed: 14,
      failed: 0,
    })
  })

  it('keeps group key stable while streaming appends another compatible tool', () => {
    const t1 = tool('r1', 'Read', { file_path: 'a.ts' })
    const t2 = tool('r2', 'Read', { file_path: 'b.ts' }, { status: 'running' })
    const t3 = tool('r3', 'Search', { pattern: 'x' }, { status: 'running' })

    const before = expectActivity(groupActivities([t1, t2])[0])
    const after = expectActivity(groupActivities([t1, { ...t2, status: 'ok' }, t3])[0])
    expect(after.key).toBe(before.key)
    expect(before.summary.state).toBe('running')
    expect(after.summary.state).toBe('running')
  })

  it('groups historical edit tools cleanly without durationMs or EditItem', () => {
    const items: TimelineItem[] = [
      tool('e1', 'Edit', { file_path: 'src/a.ts' }),
      tool('e2', 'Write', { file_path: 'src/b.ts' }),
    ]

    const group = expectActivity(groupActivities(items)[0])
    expect(group.category).toBe('edit')
    expect(group.edits).toHaveLength(0)
    expect(group.summary.editSummary).toEqual({
      fileCount: 2,
      operationCount: 2,
      additions: null,
      deletions: null,
      hasBinary: false,
      files: ['a.ts', 'b.ts'],
    })
  })

  it('detects images in Read, ViewImage, and MCP tool outputs', () => {
    const readImg = groupActivities([
      tool('r1', 'Read', { file_path: 'pic.png' }, {
        output: 'Image pic.png: image/png (1234 bytes)',
      }),
      tool('r2', 'Read', { file_path: 'notes.md' }, { output: 'hello' }),
    ])
    expect(expectActivity(readImg[0]).summary.hasImages).toBe(true)

    const viewImg = groupActivities([
      tool('v1', 'ViewImage', { file_path: 'pic.png' }),
      tool('v2', 'Read', { file_path: 'notes.md' }),
    ])
    expect(expectActivity(viewImg[0]).summary.hasImages).toBe(true)

    const mcpImg = groupActivities([
      tool('c1', 'mcp__computer-use__get_desktop_state', {}, {
        output: 'ok [image image/png, 2048 bytes]',
      }),
      tool('c2', 'mcp__computer-use__click', { app: 'Finder' }),
    ])
    expect(expectActivity(mcpImg[0]).summary.hasImages).toBe(true)
  })

  it('keeps diff stats strictly from linked EditItems while counting all edit operations', () => {
    const items: TimelineItem[] = [
      tool('e1', 'Edit', { file_path: 'src/a.ts' }),
      edit('ed1', 'call-e1', [
        { path: 'src/a.ts', absolute: '/repo/src/a.ts', kind: 'modify', added: 10, removed: 4 },
      ]),
      tool('e2', 'Write', { file_path: 'src/b.ts' }),
    ]

    const group = expectActivity(groupActivities(items)[0])
    expect(group.summary.editSummary).toEqual({
      fileCount: 1,
      operationCount: 2,
      additions: 10,
      deletions: 4,
      hasBinary: false,
      files: ['a.ts'],
    })
  })

  it('treats cancelled tools without output or duration as interrupted rather than failed', () => {
    const items: TimelineItem[] = [
      tool('r1', 'Read', { file_path: 'a.ts' }, { status: 'ok' }),
      tool('r2', 'Read', { file_path: 'b.ts' }, { status: 'error' }),
    ]

    const group = expectActivity(groupActivities(items, { interrupted: true })[0])
    expect(group.summary.failedCount).toBe(0)
    expect(group.summary.interruptedCount).toBe(1)
    expect(group.summary.state).toBe('interrupted')
  })

  it('exposes no duration fields on ActivityGroup, ActivitySummary, or ActivityEditSummary', () => {
    const items: TimelineItem[] = [
      tool('e1', 'Edit', { file_path: 'a.ts' }, { durationMs: 120 }),
      edit('ed1', 'call-e1', [{ path: 'a.ts', kind: 'modify', added: 1, removed: 1 }]),
      tool('e2', 'Edit', { file_path: 'b.ts' }, { durationMs: 340 }),
      edit('ed2', 'call-e2', [{ path: 'b.ts', kind: 'modify', added: 2, removed: 0 }]),
    ]
    const group = expectActivity(groupActivities(items)[0])
    const allKeys = [
      ...Object.keys(group),
      ...Object.keys(group.summary),
      ...Object.keys(group.summary.editSummary ?? {}),
    ]
    expect(allKeys.some((k) => k.toLowerCase().includes('duration'))).toBe(false)
  })
})

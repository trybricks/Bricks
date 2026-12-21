import { describe, expect, it } from 'vitest'
import { classifyTool } from '../../src/lib/features/conversation/timeline/classifyTool'

describe('classifyTool', () => {
  describe('exploration tools', () => {
    it.each([
      ['Read', { file_path: 'src/lib/app.ts' }, 'read', 'app.ts'],
      ['ViewImage', { path: 'assets/screen.png' }, 'read', 'screen.png'],
      ['Search', { pattern: 'groupActivities' }, 'search', 'groupActivities'],
      ['CodeStats', { path: 'src/lib' }, 'inspect', 'lib'],
      ['LSP', { operation: 'hover', symbol: 'ActivityGroup' }, 'inspect', 'ActivityGroup'],
      ['WebSearch', { query: 'vitest config' }, 'fetch', 'vitest config'],
      ['WebFetch', { url: 'https://example.com' }, 'fetch', 'https://example.com'],
    ])('classifies %s as exploration/%s', (name, input, action, target) => {
      const result = classifyTool(name, input)
      expect(result).toEqual({
        category: 'exploration',
        action,
        groupable: true,
        target,
      })
    })
  })

  describe('edit tools', () => {
    it.each([
      ['Write', { file_path: 'src/new.ts' }, 'new.ts'],
      ['Edit', { file_path: 'src/a.ts' }, 'a.ts'],
      ['MultiEdit', { file_path: 'src/b.ts' }, 'b.ts'],
      ['apply_patch', { path: 'src/c.ts' }, 'c.ts'],
      ['NotebookEdit', { notebook_path: 'nb/demo.ipynb' }, 'demo.ipynb'],
      ['DocBuild', { file_path: 'docs/report.pdf' }, 'report.pdf'],
    ])('classifies %s as edit', (name, input, target) => {
      const result = classifyTool(name, input)
      expect(result).toEqual({
        category: 'edit',
        action: 'edit',
        groupable: true,
        target,
      })
    })
  })

  describe('shell tools', () => {
    it('classifies exploration shell commands as groupable exploration', () => {
      const rg = classifyTool('Bash', { command: 'rg ActivityGroup src' })
      expect(rg.category).toBe('exploration')
      expect(rg.action).toBe('search')
      expect(rg.groupable).toBe(true)
      expect(rg.target).toBe('ActivityGroup')

      const cat = classifyTool('PowerShell', { command: 'Get-Content src\\app.ts' })
      expect(cat.category).toBe('exploration')
      expect(cat.action).toBe('read')
      expect(cat.groupable).toBe(true)
      expect(cat.target).toBe('app.ts')
    })

    it('classifies verify shell commands as groupable verify', () => {
      const result = classifyTool('Bash', { command: 'cargo nextest run --workspace' })
      expect(result.category).toBe('verify')
      expect(result.action).toBe('verify')
      expect(result.groupable).toBe(true)
      expect(result.target).toBe('cargo nextest')
    })

    it('classifies general shell commands as non-groupable run', () => {
      const result = classifyTool('Bash', { command: 'rm -rf dist' })
      expect(result.category).toBe('run')
      expect(result.action).toBe('run')
      expect(result.groupable).toBe(false)
    })

    it.each(['list', 'status', 'output', 'wait', 'stop'])(
      'classifies shell job action "%s" as standalone',
      (action) => {
        const result = classifyTool('Bash', { action, job_id: 'job-1' })
        expect(result).toEqual({
          category: 'standalone',
          action: 'standalone',
          groupable: false,
        })
      },
    )
  })

  describe('computer and browser tools', () => {
    it('classifies computer-use desktop tools as computer', () => {
      const click = classifyTool('mcp__computer-use__click', { app: 'Finder' })
      expect(click).toEqual({
        category: 'computer',
        action: 'computer',
        groupable: true,
        target: 'Finder',
      })

      const tree = classifyTool('mcp__computer-use__get_accessibility_tree', {})
      expect(tree.category).toBe('computer')
      expect(tree.action).toBe('computer')
      expect(tree.groupable).toBe(true)
    })

    it('classifies browser and computer-use browser tools as browser', () => {
      expect(
        classifyTool('mcp__computer-use__browser_navigate', { url: 'https://example.com' }),
      ).toEqual({
        category: 'computer',
        action: 'browser',
        groupable: true,
        target: 'https://example.com',
      })
      expect(classifyTool('mcp__computer-use__page', { url: 'https://example.com' }).action).toBe(
        'browser',
      )
      expect(classifyTool('Browser', { url: 'https://example.com' }).action).toBe('browser')
      expect(classifyTool('browser_use', { query: 'open docs' }).category).toBe('computer')
      expect(classifyTool('browser_click', {}).action).toBe('browser')
    })
  })

  describe('standalone and unknown tools', () => {
    it.each([
      'Ask',
      'TodoWrite',
      'Skill',
      'LoadTools',
      'Agent',
      'Managent',
      'Messagent',
      'Job',
      'mcp__github__create_issue',
      'UnknownTool',
    ])('classifies %s as non-groupable standalone', (name) => {
      expect(classifyTool(name, {})).toEqual({
        category: 'standalone',
        action: 'standalone',
        groupable: false,
      })
    })
  })
})

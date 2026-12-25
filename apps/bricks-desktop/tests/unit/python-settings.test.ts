import { describe, expect, it } from 'vitest'
import { pythonDescription, PythonSettingsGroup } from '../../src/lib/features/settings/ApplicationSettings'
import { setLanguage } from '../../src/lib/i18n/i18n'
import { renderHtml } from './react-test-utils'

describe('PythonSettingsGroup', () => {
  it('formats all four runtime states without hard-coded download sizes', () => {
    setLanguage('en')
    const absent = pythonDescription({
      available: true,
      state: 'absent',
      version: '3.14.11',
      reason: null,
      cache_bytes: 0,
    })
    expect(absent).toBe('Not installed yet. It installs itself with the first script.')
    expect(absent).not.toMatch(/\b(MB|MiB|GB|GiB)\b/)

    const installing = pythonDescription({
      available: true,
      state: 'installing',
      version: '3.14.11',
      reason: null,
      cache_bytes: 0,
    })
    expect(installing).toBe('Downloading Python 3.14.11…')
    expect(installing).not.toMatch(/\b(MB|MiB|GB|GiB)\b/)

    expect(
      pythonDescription({
        available: true,
        state: 'ready',
        version: '3.14.11',
        reason: null,
        cache_bytes: 1024,
      }),
    ).toBe('3.14.11, installed')

    expect(
      pythonDescription({
        available: true,
        state: 'failed',
        version: '3.14.11',
        reason: 'network timeout',
        cache_bytes: 0,
      }),
    ).toBe('Download failed: network timeout')

    expect(
      pythonDescription({
        available: false,
        state: 'absent',
        version: '3.14.11',
        reason: null,
        cache_bytes: 0,
      }),
    ).toBe('Unavailable in this build.')
  })

  it('keeps the Python settings section translated in French and renders the two approved rows', () => {
    setLanguage('fr')
    expect(
      pythonDescription({
        available: true,
        state: 'absent',
        version: '3.14.11',
        reason: null,
        cache_bytes: 0,
      }),
    ).toBe('Pas encore installé. Il s’installe automatiquement au premier script.')

    const html = renderHtml(PythonSettingsGroup, {})
    expect(html).toContain('Python')
    expect(html).toContain('Bricks Python')
    expect(html).toContain('Cache des paquets')
    setLanguage('en')
  })
})

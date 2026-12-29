// @vitest-environment happy-dom
import { act, createElement, createRef, useState } from 'react'
import { afterEach, describe, expect, it } from 'vitest'
import type { Editor } from '@tiptap/core'
import type { EditorView } from '@tiptap/pm/view'
import { TextSelection } from '@tiptap/pm/state'
import {
  InlineComposerEditor,
  serializeDocToSegments,
  type InlineComposerHandle,
} from '../../src/lib/features/composer/InlineComposerEditor'
import { t } from '../../src/lib/i18n/i18n'
import { clipboardMarkdown } from '../../src/lib/features/composer/markdown-editing'
import { formatDraft } from '../../src/lib/features/composer/draft-format'
import type { ComposerSegment } from '../../src/lib/features/composer/inline-tokens'
import { mountReact } from './react-test-utils'

const modKey = () => {
  const isMac = /Mac|iP(hone|[oa]d)/.test(navigator.platform)
  return isMac ? { metaKey: true } : { ctrlKey: true }
}

function pmView(editorEl: HTMLElement): EditorView {
  const withEditor = editorEl as HTMLElement & { editor?: Editor }
  const view = withEditor.editor?.view
  if (!view) throw new Error('ProseMirror EditorView not found on editor element')
  return view
}

describe('Markdown in the composer', () => {
  let cleanup: (() => void) | undefined
  afterEach(() => {
    cleanup?.()
    cleanup = undefined
  })

  function setup() {
    const target = document.createElement('div')
    document.body.append(target)
    let source: ComposerSegment[] = []
    let pushExternal: ((next: ComposerSegment[]) => void) | null = null
    const ref = createRef<InlineComposerHandle>()

    function Harness() {
      const [segs, setSegs] = useState<ComposerSegment[]>([])
      pushExternal = (next) => {
        source = next
        setSegs(next)
      }
      return createElement(InlineComposerEditor, {
        ref,
        segments: segs,
        placeholder: 'Message',
        ariaLabel: 'Message',
        onSegmentsChange: (next) => {
          source = next
          setSegs(next)
        },
      })
    }

    const { unmount } = mountReact(Harness, { target, props: {} })
    cleanup = () => { unmount(); target.remove() }
    const editor = target.querySelector('[contenteditable="true"]') as HTMLElement
    const view = pmView(editor)
    return {
      editor,
      view,
      source: () => source,
      ref,
      setDraft(value: string) {
        const next: ComposerSegment[] = value ? [{ kind: 'text', text: value }] : []
        pushExternal?.(next)
      },
      focusEnd() {
        editor.focus()
        const tr = view.state.tr.setSelection(TextSelection.atEnd(view.state.doc))
        view.dispatch(tr)
      },
      insertText(text: string) {
        editor.focus()
        const { from, to } = view.state.selection
        view.dispatch(view.state.tr.insertText(text, from, to))
      },
      selectText(needle: string) {
        editor.focus()
        const full = view.state.doc.textBetween(0, view.state.doc.content.size, '\n', ' ')
        const start = full.indexOf(needle)
        if (start === -1) throw new Error(`Text not found: ${needle}`)
        ref.current?.setCaretOffset(start)
        const from = view.state.selection.from
        ref.current?.setCaretOffset(start + needle.length)
        const to = view.state.selection.to
        view.dispatch(view.state.tr.setSelection(TextSelection.create(view.state.doc, from, to)))
      },
      serialize() {
        return serializeDocToSegments(view.state.doc)
      },
    }
  }

  it('projects formatting as editable DOM and keeps the original syntax in the draft', async () => {
    const { editor, source, ref, setDraft, focusEnd } = setup()
    const value = '# Plan\n\n**Urgent** et *utile*\n- Choix\n3. Étape\n[Site](https://example.com)'
    await act(async () => {
      setDraft(value)
    })
    await act(async () => {
      focusEnd()
    })

    expect(editor.querySelector('strong')?.textContent).toBe('Urgent')
    expect(editor.querySelector('em')?.textContent).toBe('utile')
    expect(editor.querySelector('h1.text-lg')?.textContent).toBe('Plan')
    expect(editor.querySelector('ul li')?.textContent).toBe('Choix')
    expect(editor.querySelector('ol')?.getAttribute('start')).toBe('3')
    expect(editor.querySelector('ol li')?.textContent).toBe('Étape')
    expect(editor.querySelector('[title="https://example.com"]')?.textContent).toBe('Site')
    expect(source()).toEqual([{ kind: 'text', text: value }])
    expect(ref.current?.getSelectionRange().textBeforeCaret).toBe('Plan\n\nUrgent et utile\nChoix\nÉtape\nSite')
  })

  it('keeps an unmatched bold delimiter literal and appends regular text outside a complete mark', async () => {
    const { editor, source, setDraft, focusEnd, insertText } = setup()
    await act(async () => setDraft('**mot*$'))
    expect(editor.querySelector('strong, em')).toBeNull()
    expect(editor.textContent).toBe('**mot*$')

    await act(async () => setDraft('**mot**'))
    await act(async () => {
      focusEnd()
      insertText(' suite')
    })
    expect(editor.querySelector('strong')?.textContent).toBe('mot')
    expect(source()).toEqual([{ kind: 'text', text: '**mot** suite' }])
  })

  it('toggles bold from the selection toolbar and preserves the selected text', async () => {
    const { editor, view, source, setDraft, selectText } = setup()
    await act(async () => setDraft('Un passage simple'))
    await act(async () => selectText('passage'))

    const bold = () =>
      document.querySelector<HTMLButtonElement>(
        `[data-composer-formatting] button[aria-label="${t('composer.formatBold')}"]`,
      )!
    expect(bold()).not.toBeNull()
    await act(async () => bold().click())
    expect(view.state.doc.textBetween(view.state.selection.from, view.state.selection.to)).toBe('passage')
    expect(bold().getAttribute('aria-pressed')).toBe('true')
    expect(source()).toEqual([{ kind: 'text', text: 'Un **passage** simple' }])

    await act(async () => {
      editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'z', ...modKey(), bubbles: true, cancelable: true }))
    })
    expect(source()).toEqual([{ kind: 'text', text: 'Un passage simple' }])

    await act(async () => {
      editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'z', ...modKey(), shiftKey: true, bubbles: true, cancelable: true }))
    })
    expect(source()).toEqual([{ kind: 'text', text: 'Un **passage** simple' }])

    await act(async () => selectText('passage'))
    await act(async () => bold().click())
    expect(view.state.doc.textBetween(view.state.selection.from, view.state.selection.to)).toBe('passage')
    expect(source()).toEqual([{ kind: 'text', text: 'Un passage simple' }])
  })

  it('applies bold to a mixed selection without exposing existing markers', async () => {
    const { editor, source, setDraft, selectText } = setup()
    await act(async () => setDraft('**alpha** beta'))
    await act(async () => {
      selectText('ha beta')
      editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'b', ...modKey(), bubbles: true, cancelable: true }))
    })
    expect(source()).toEqual([{ kind: 'text', text: '**alpha beta**' }])
    expect(editor.querySelectorAll('strong').length).toBe(1)
    expect(editor.querySelector('strong')?.textContent).toBe('alpha beta')
  })

  it('keeps literal brackets visible in a formatted link label', async () => {
    const { editor, serialize, setDraft } = setup()
    const text = 'Doc [v2]'
    const draft = formatDraft([{ kind: 'text', text }], { start: 0, end: text.length }, { href: 'https://example.com' }, null)
    const marked = '[Doc \\[v2\\]](<https://example.com>)'
    expect(draft?.segments).toEqual([{ kind: 'text', text: marked }])
    await act(async () => setDraft(marked))
    const link = editor.querySelector('[title="https://example.com"]')
    expect(link?.textContent).toBe(text)
    expect(serialize()).toEqual([{ kind: 'text', text: marked }])
  })

  it('still identifies a slash query and inserts its token after formatted text', async () => {
    const { editor, source, ref, setDraft, focusEnd } = setup()
    await act(async () => setDraft('**Use** /mod'))
    await act(async () => focusEnd())
    expect(ref.current?.getSelectionRange().textBeforeCaret).toBe('Use /mod')
    await act(async () => ref.current?.replaceBackwardWithToken(4, 'command', 'model'))

    expect(editor.querySelector('strong')?.textContent).toBe('Use')
    expect(editor.querySelector('[data-token-name="model"]')).not.toBeNull()
    expect(source()).toEqual([
      { kind: 'text', text: '**Use** ' },
      { kind: 'token', tokenType: 'command', name: 'model' },
      { kind: 'text', text: ' ' },
    ])
  })

  it('serializes supported clipboard formatting without injecting HTML', async () => {
    const html = '<h2>Plan</h2><p><strong>Priorité</strong> <em>haute</em> <a href="https://example.com">guide</a></p>' +
      '<ul><li>Préparer</li><li>Relire</li></ul><ol start="3"><li>Envoyer</li></ol><script>x()</script>'
    const markdown = '## Plan\n**Priorité** *haute* [guide](<https://example.com>)\n- Préparer\n- Relire\n3. Envoyer'

    expect(clipboardMarkdown(html)).toBe(markdown)
    expect(clipboardMarkdown('<p>Simple</p>')).toBeNull()

    const { editor, source } = setup()
    const clipboardData = new DataTransfer()
    clipboardData.setData('text/html', html)
    clipboardData.setData('text/plain', 'Plan Priorité haute guide Préparer Relire Envoyer')
    await act(async () => {
      editor.dispatchEvent(new ClipboardEvent('paste', { clipboardData, bubbles: true, cancelable: true }))
    })

    expect(source()).toEqual([{ kind: 'text', text: markdown }])
    expect(editor.querySelector('script')).toBeNull()
    expect(editor.querySelector('strong')?.textContent).toBe('Priorité')
  })

  it('supports fast repeated typing, undo/redo, inline tokens, and accurate @ / caret offsets', async () => {
    const { editor, source, ref, insertText } = setup()
    await act(async () => {
      for (const ch of 'Hello ') insertText(ch)
      ref.current?.insertTokenAtCaret('skill', 'pdf-reader')
      for (const ch of 'check @sr') insertText(ch)
    })

    expect(source()).toEqual([
      { kind: 'text', text: 'Hello ' },
      { kind: 'token', tokenType: 'skill', name: 'pdf-reader' },
      { kind: 'text', text: ' check @sr' },
    ])
    // Atomic inline token counts as a single space for @ / caret offset calculations.
    expect(ref.current?.getSelectionRange().textBeforeCaret).toBe('Hello   check @sr')

    await act(async () => ref.current?.replaceBackwardWithText(3, '@src/index.ts '))
    expect(ref.current?.getSelectionRange().textBeforeCaret).toBe('Hello   check @src/index.ts ')

    await act(async () => {
      editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'z', ...modKey(), bubbles: true, cancelable: true }))
    })
    expect(ref.current?.getSelectionRange().textBeforeCaret).toBe('Hello   check @sr')

    await act(async () => {
      editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'z', ...modKey(), shiftKey: true, bubbles: true, cancelable: true }))
    })
    expect(ref.current?.getSelectionRange().textBeforeCaret).toBe('Hello   check @src/index.ts ')
  })
})

import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent as ReactClipboardEvent,
  type KeyboardEvent as ReactKeyboardEvent,
} from 'react'
import {
  EditorContent,
  Node,
  NodeViewWrapper,
  ReactNodeViewRenderer,
  mergeAttributes,
  useEditor,
  type Editor,
  type JSONContent,
  type NodeViewProps,
} from '@tiptap/react'
import Document from '@tiptap/extension-document'
import Paragraph from '@tiptap/extension-paragraph'
import Text from '@tiptap/extension-text'
import HardBreak from '@tiptap/extension-hard-break'
import Bold from '@tiptap/extension-bold'
import Italic from '@tiptap/extension-italic'
import Code from '@tiptap/extension-code'
import Link from '@tiptap/extension-link'
import Heading from '@tiptap/extension-heading'
import BulletList from '@tiptap/extension-bullet-list'
import OrderedList from '@tiptap/extension-ordered-list'
import ListItem from '@tiptap/extension-list-item'
import { UndoRedo } from '@tiptap/extensions/undo-redo'
import { DOMParser as PMDOMParser, Fragment, type Mark, type Node as PMNode } from '@tiptap/pm/model'
import { TextSelection } from '@tiptap/pm/state'
import { closeHistory } from '@tiptap/pm/history'
import { Lexer, type Token, type Tokens } from 'marked'
import { SparklesIcon } from 'lucide-react'
import { commandIcon } from '$lib/features/commands/command-visuals'
import { isOpenableUrl } from '$lib/features/conversation/links'
import { cn } from '$lib/utils'
import {
  normalizeSegments,
  type ComposerSegment,
  type InlineTokenKind,
} from './inline-tokens'
import { clipboardMarkdown } from './markdown-editing'
import type { BlockFormat, DraftFormat } from './draft-format'
import { FormattingToolbar, type FormattingSelection } from './FormattingToolbar'

export interface InlineComposerHandle {
  focus: () => void
  getSelectionRange: () => { start: number; end: number; textBeforeCaret: string }
  setCaretToEnd: () => void
  setCaretOffset: (offset: number) => void
  replaceBackwardWithToken: (deleteChars: number, tokenType: InlineTokenKind, name: string) => void
  insertTokenAtCaret: (tokenType: InlineTokenKind, name: string) => void
  replaceBackwardWithText: (deleteChars: number, replacement: string) => void
}

export interface InlineComposerEditorProps {
  segments: readonly ComposerSegment[]
  disabled?: boolean
  readOnly?: boolean
  placeholder: string
  ariaLabel: string
  ariaAutocomplete?: 'list' | 'none' | 'inline' | 'both'
  ariaHaspopup?: 'listbox' | 'menu' | 'dialog' | 'true' | 'false'
  ariaExpanded?: boolean
  ariaControls?: string
  ariaActivedescendant?: string
  className?: string
  onSegmentsChange: (segments: ComposerSegment[], caretInfo: { start: number; end: number; textBeforeCaret: string }) => void
  onCaretMove?: (caretInfo: { start: number; end: number; textBeforeCaret: string }) => void
  onKeyDown?: (e: ReactKeyboardEvent<HTMLDivElement>) => void
  onPasteTextOrImage?: (e: ReactClipboardEvent<HTMLDivElement>) => boolean
}

const HEADING_CLASSES: Record<1 | 2 | 3, string> = {
  1: 'text-lg leading-6 font-semibold',
  2: 'text-base leading-6 font-semibold',
  3: 'text-sm leading-5 font-semibold',
}

const TOKEN_SENTINEL = '\uFFFC'

function InlineTokenView({ node }: NodeViewProps) {
  const tokenType = (node.attrs.tokenType as InlineTokenKind) || 'command'
  const name = String(node.attrs.name ?? '')
  const isCommand = tokenType === 'command'
  const Icon = tokenType === 'skill' ? SparklesIcon : commandIcon(tokenType === 'browser' ? 'browser' : name)

  return (
    <NodeViewWrapper
      as="span"
      data-inline-token={tokenType}
      data-token-name={name}
      dir="auto"
      className={
        isCommand
          ? 'inline cursor-text font-semibold text-foreground select-text'
          : 'inline-block max-w-full align-baseline font-semibold text-foreground select-none'
      }
    >
      <Icon
        aria-hidden="true"
        className={cn(
          'me-1 inline text-muted-foreground',
          isCommand ? 'size-[0.95em] align-[-0.15em]' : 'size-[1em] align-[-0.125em]',
        )}
      />
      {isCommand ? name : <span>{name}</span>}
    </NodeViewWrapper>
  )
}

const InlineToken = Node.create({
  name: 'inlineToken',
  group: 'inline',
  inline: true,
  atom: true,
  selectable: true,

  addAttributes() {
    return {
      tokenType: {
        default: 'command' as InlineTokenKind,
        parseHTML: (el) => {
          const val = el.getAttribute('data-inline-token')
          return val === 'browser' || val === 'skill' || val === 'command' ? val : 'command'
        },
        renderHTML: (attrs) => ({ 'data-inline-token': attrs.tokenType }),
      },
      name: {
        default: '',
        parseHTML: (el) => el.getAttribute('data-token-name') ?? '',
        renderHTML: (attrs) => ({ 'data-token-name': attrs.name }),
      },
    }
  },

  parseHTML() {
    return [{ tag: 'span[data-inline-token]' }]
  },

  renderHTML({ node, HTMLAttributes }) {
    const tokenType = (node.attrs.tokenType as InlineTokenKind) || 'command'
    const name = String(node.attrs.name ?? '')
    return [
      'span',
      mergeAttributes(HTMLAttributes, {
        'data-inline-token': tokenType,
        'data-token-name': name,
        dir: 'auto',
      }),
      name,
    ]
  },

  renderText() {
    return ' '
  },

  addKeyboardShortcuts() {
    return {
      Backspace: ({ editor }) => {
        const { selection } = editor.state
        if (!selection.empty) return false
        const { $from } = selection
        const nodeBefore = $from.nodeBefore
        if (nodeBefore?.type.name === this.name) {
          editor
            .chain()
            .command(({ tr }) => {
              closeHistory(tr)
              return true
            })
            .deleteRange({ from: $from.pos - nodeBefore.nodeSize, to: $from.pos })
            .run()
          return true
        }
        return false
      },
    }
  },

  addNodeView() {
    return ReactNodeViewRenderer(InlineTokenView)
  },
})

const ComposerBold = Bold.extend({
  inclusive: false,
})

const ComposerItalic = Italic.extend({
  inclusive: false,
})

const ComposerCode = Code.extend({
  inclusive: false,
})

const ComposerHeading = Heading.extend({
  renderHTML({ node, HTMLAttributes }) {
    const level = (node.attrs.level as 1 | 2 | 3) || 1
    return [
      `h${level}`,
      mergeAttributes(this.options.HTMLAttributes, HTMLAttributes, {
        class: HEADING_CLASSES[level] ?? HEADING_CLASSES[1],
      }),
      0,
    ]
  },
})

const ComposerLink = Link.extend({
  addAttributes() {
    return {
      ...this.parent?.(),
      angleBrackets: {
        default: false,
        rendered: false,
        parseHTML: () => false,
      },
    }
  },
  renderHTML({ HTMLAttributes }) {
    const href = typeof HTMLAttributes.href === 'string' ? HTMLAttributes.href : ''
    return [
      'a',
      mergeAttributes(this.options.HTMLAttributes, HTMLAttributes, {
        title: href || undefined,
        rel: 'noopener noreferrer nofollow',
      }),
      0,
    ]
  },
})

function segmentsEqual(a: readonly ComposerSegment[], b: readonly ComposerSegment[]): boolean {
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    const sa = a[i]
    const sb = b[i]
    if (sa.kind !== sb.kind) return false
    if (sa.kind === 'text' && sb.kind === 'text' && sa.text !== sb.text) return false
    if (
      sa.kind === 'token' &&
      sb.kind === 'token' &&
      (sa.tokenType !== sb.tokenType || sa.name !== sb.name)
    ) {
      return false
    }
  }
  return true
}

function escapeLinkLabel(label: string): string {
  return label.replace(/(?<!\\)([[\]])/g, '\\$1')
}

function formatLinkDest(href: string, angleBrackets: boolean): string {
  if (angleBrackets || /[<>\s]/.test(href)) {
    return `<${href.replace(/[<>\s]/g, encodeURIComponent)}>`
  }
  return href
}

function markKey(mark: Mark): string {
  if (mark.type.name === 'link') {
    return `link:${String(mark.attrs.href ?? '')}:${mark.attrs.angleBrackets ? '1' : '0'}`
  }
  return mark.type.name
}

const MARK_ORDER = ['link', 'bold', 'italic', 'code'] as const

function markRank(name: string): number {
  const idx = MARK_ORDER.indexOf(name as (typeof MARK_ORDER)[number])
  return idx === -1 ? MARK_ORDER.length : idx
}

function markOpen(mark: Mark): string {
  switch (mark.type.name) {
    case 'bold': return '**'
    case 'italic': return '*'
    case 'code': return '`'
    case 'link': return '['
    default: return ''
  }
}

function markClose(mark: Mark): string {
  switch (mark.type.name) {
    case 'bold': return '**'
    case 'italic': return '*'
    case 'code': return '`'
    case 'link':
      return `](${formatLinkDest(String(mark.attrs.href ?? ''), Boolean(mark.attrs.angleBrackets))})`
    default: return ''
  }
}

function serializeInlineContent(parent: PMNode, out: ComposerSegment[]) {
  const activeMarks: Mark[] = []

  const closeFrom = (index: number) => {
    for (let i = activeMarks.length - 1; i >= index; i--) {
      const closing = markClose(activeMarks[i])
      if (closing) out.push({ kind: 'text', text: closing })
    }
    activeMarks.length = index
  }

  parent.forEach((child) => {
    if (child.type.name === 'inlineToken') {
      closeFrom(0)
      const tokenType = child.attrs.tokenType as InlineTokenKind
      const name = String(child.attrs.name ?? '')
      out.push({ kind: 'token', tokenType, name })
      return
    }

    if (child.type.name === 'hardBreak') {
      closeFrom(0)
      out.push({ kind: 'text', text: '\n' })
      return
    }

    if (!child.isText) return

    const desired = [...child.marks]
      .filter((m) => markOpen(m) !== '')
      .sort((a, b) => markRank(a.type.name) - markRank(b.type.name))

    // Find longest shared mark prefix so adjacent text with matching marks merges cleanly.
    let shared = 0
    while (
      shared < activeMarks.length &&
      shared < desired.length &&
      markKey(activeMarks[shared]) === markKey(desired[shared])
    ) {
      shared++
    }
    closeFrom(shared)

    for (let i = shared; i < desired.length; i++) {
      const opening = markOpen(desired[i])
      if (opening) out.push({ kind: 'text', text: opening })
      activeMarks.push(desired[i])
    }

    const insideLink = activeMarks.some((m) => m.type.name === 'link')
    const raw = child.text ?? ''
    const text = insideLink ? escapeLinkLabel(raw) : raw
    if (text) out.push({ kind: 'text', text })
  })

  closeFrom(0)
}

function serializeBlocks(parent: PMNode, out: ComposerSegment[], state: { first: boolean }) {
  const pushNewlineIfNeeded = () => {
    if (!state.first) out.push({ kind: 'text', text: '\n' })
    state.first = false
  }

  parent.forEach((block) => {
    switch (block.type.name) {
      case 'heading': {
        pushNewlineIfNeeded()
        const level = Math.min(3, Math.max(1, Number(block.attrs.level) || 1))
        out.push({ kind: 'text', text: `${'#'.repeat(level)} ` })
        serializeInlineContent(block, out)
        break
      }
      case 'bulletList': {
        block.forEach((item) => {
          pushNewlineIfNeeded()
          out.push({ kind: 'text', text: '- ' })
          let itemFirst = true
          item.forEach((child) => {
            if (child.type.name === 'paragraph') {
              if (!itemFirst) out.push({ kind: 'text', text: '\n' })
              itemFirst = false
              serializeInlineContent(child, out)
            } else {
              serializeBlocks(Fragment.from(child) as unknown as PMNode, out, state)
            }
          })
        })
        break
      }
      case 'orderedList': {
        const start = typeof block.attrs.start === 'number' ? block.attrs.start : 1
        let num = start
        block.forEach((item) => {
          pushNewlineIfNeeded()
          out.push({ kind: 'text', text: `${num}. ` })
          num += 1
          let itemFirst = true
          item.forEach((child) => {
            if (child.type.name === 'paragraph') {
              if (!itemFirst) out.push({ kind: 'text', text: '\n' })
              itemFirst = false
              serializeInlineContent(child, out)
            } else {
              serializeBlocks(Fragment.from(child) as unknown as PMNode, out, state)
            }
          })
        })
        break
      }
      case 'paragraph':
      default: {
        pushNewlineIfNeeded()
        serializeInlineContent(block, out)
        break
      }
    }
  })
}

export function serializeDocToSegments(doc: PMNode): ComposerSegment[] {
  const out: ComposerSegment[] = []
  serializeBlocks(doc, out, { first: true })
  return normalizeSegments(out)
}

interface InlineMarkSpec {
  type: 'bold' | 'italic' | 'code' | 'link'
  attrs?: Record<string, unknown>
}

function appendTextOrTokens(
  text: string,
  marks: readonly InlineMarkSpec[],
  tokens: readonly ComposerSegment[],
  tokenCursor: { index: number },
  out: JSONContent[],
) {
  if (!text) return
  if (!text.includes(TOKEN_SENTINEL)) {
    const node: JSONContent = { type: 'text', text }
    if (marks.length > 0) node.marks = marks.map((m) => (m.attrs ? { type: m.type, attrs: m.attrs } : { type: m.type }))
    out.push(node)
    return
  }
  const parts = text.split(TOKEN_SENTINEL)
  for (let i = 0; i < parts.length; i++) {
    if (i > 0) {
      const token = tokens[tokenCursor.index++]
      if (token && token.kind === 'token') {
        out.push({
          type: 'inlineToken',
          attrs: { tokenType: token.tokenType, name: token.name },
        })
      }
    }
    if (parts[i]) {
      const node: JSONContent = { type: 'text', text: parts[i] }
      if (marks.length > 0) node.marks = marks.map((m) => (m.attrs ? { type: m.type, attrs: m.attrs } : { type: m.type }))
      out.push(node)
    }
  }
}

function lexInlineToNodes(
  source: string,
  tokens: readonly ComposerSegment[],
  tokenCursor: { index: number },
  marks: readonly InlineMarkSpec[] = [],
): JSONContent[] {
  if (!source) return []
  if (!/[*_`[<\\]/.test(source)) {
    const out: JSONContent[] = []
    appendTextOrTokens(source, marks, tokens, tokenCursor, out)
    return out
  }

  const out: JSONContent[] = []
  const lexed = Lexer.lexInline(source, { gfm: false })

  const visit = (tok: Token, index: number, siblings: readonly Token[]) => {
    const prev = siblings[index - 1]
    // Keep an incomplete bold delimiter literal while typing (e.g. `**mot*$`).
    if (tok.type === 'em' && prev?.type === 'text' && prev.raw.endsWith(tok.raw[0])) {
      appendTextOrTokens(tok.raw, marks, tokens, tokenCursor, out)
      return
    }
    if (tok.type === 'escape') {
      const esc = tok as Tokens.Escape
      appendTextOrTokens(esc.text, marks, tokens, tokenCursor, out)
      return
    }
    if (tok.type === 'strong' || tok.type === 'em') {
      const styled = tok as Tokens.Strong | Tokens.Em
      const nextMark: InlineMarkSpec = { type: tok.type === 'strong' ? 'bold' : 'italic' }
      const nextMarks = [...marks, nextMark]
      styled.tokens.forEach((child, i) => {
        const inner = lexInlineToNodesFromToken(child, i, styled.tokens, tokens, tokenCursor, nextMarks)
        out.push(...inner)
      })
      return
    }
    if (tok.type === 'codespan') {
      const code = tok as Tokens.Codespan
      appendTextOrTokens(code.text, [...marks, { type: 'code' }], tokens, tokenCursor, out)
      return
    }
    if (tok.type === 'link') {
      const link = tok as Tokens.Link
      const match = /^\[((?:\\.|[^\]\\]|\](?!\())*)\]\((<)?/s.exec(link.raw)
      if (match && isOpenableUrl(link.href)) {
        const label = match[1]
        const angleBrackets = Boolean(match[2])
        const nextMarks: InlineMarkSpec[] = [
          ...marks,
          { type: 'link', attrs: { href: link.href, angleBrackets } },
        ]
        out.push(...lexInlineToNodes(label, tokens, tokenCursor, nextMarks))
        return
      }
      appendTextOrTokens(link.raw, marks, tokens, tokenCursor, out)
      return
    }
    appendTextOrTokens(tok.raw, marks, tokens, tokenCursor, out)
  }

  lexed.forEach((tok, i) => visit(tok, i, lexed))
  return out
}

function lexInlineToNodesFromToken(
  tok: Token,
  index: number,
  siblings: readonly Token[],
  tokens: readonly ComposerSegment[],
  tokenCursor: { index: number },
  marks: readonly InlineMarkSpec[],
): JSONContent[] {
  const prev = siblings[index - 1]
  if (tok.type === 'em' && prev?.type === 'text' && prev.raw.endsWith(tok.raw[0])) {
    const out: JSONContent[] = []
    appendTextOrTokens(tok.raw, marks, tokens, tokenCursor, out)
    return out
  }
  if (tok.type === 'escape') {
    const out: JSONContent[] = []
    appendTextOrTokens((tok as Tokens.Escape).text, marks, tokens, tokenCursor, out)
    return out
  }
  if (tok.type === 'strong' || tok.type === 'em') {
    const styled = tok as Tokens.Strong | Tokens.Em
    const nextMarks = [...marks, { type: tok.type === 'strong' ? 'bold' : 'italic' } as InlineMarkSpec]
    const out: JSONContent[] = []
    styled.tokens.forEach((child, i) => {
      out.push(...lexInlineToNodesFromToken(child, i, styled.tokens, tokens, tokenCursor, nextMarks))
    })
    return out
  }
  if (tok.type === 'codespan') {
    const out: JSONContent[] = []
    appendTextOrTokens((tok as Tokens.Codespan).text, [...marks, { type: 'code' }], tokens, tokenCursor, out)
    return out
  }
  if (tok.type === 'link') {
    const link = tok as Tokens.Link
    const match = /^\[((?:\\.|[^\]\\]|\](?!\())*)\]\((<)?/s.exec(link.raw)
    if (match && isOpenableUrl(link.href)) {
      const nextMarks: InlineMarkSpec[] = [
        ...marks,
        { type: 'link', attrs: { href: link.href, angleBrackets: Boolean(match[2]) } },
      ]
      return lexInlineToNodes(match[1], tokens, tokenCursor, nextMarks)
    }
    const out: JSONContent[] = []
    appendTextOrTokens(link.raw, marks, tokens, tokenCursor, out)
    return out
  }
  const out: JSONContent[] = []
  appendTextOrTokens(tok.raw, marks, tokens, tokenCursor, out)
  return out
}

interface LineEntry {
  text: string
  tokens: ComposerSegment[]
}

function splitSegmentsIntoLines(segments: readonly ComposerSegment[]): LineEntry[] {
  const lines: LineEntry[] = [{ text: '', tokens: [] }]
  for (const seg of segments) {
    if (seg.kind === 'token') {
      const line = lines[lines.length - 1]
      line.text += TOKEN_SENTINEL
      line.tokens.push(seg)
      continue
    }
    const parts = seg.text.split('\n')
    for (let i = 0; i < parts.length; i++) {
      if (i > 0) lines.push({ text: '', tokens: [] })
      lines[lines.length - 1].text += parts[i]
    }
  }
  return lines
}

export function segmentsToDoc(segments: readonly ComposerSegment[]): JSONContent {
  const normalized = normalizeSegments(segments)
  if (normalized.length === 0) {
    return { type: 'doc', content: [{ type: 'paragraph' }] }
  }

  const lines = splitSegmentsIntoLines(normalized)
  const content: JSONContent[] = []
  let fence: string | null = null

  let i = 0
  while (i < lines.length) {
    const line = lines[i]
    const fenceMatch = /^ {0,3}(`{3,}|~{3,})(.*)$/.exec(line.text)
    if (fence !== null || fenceMatch) {
      if (fence === null) fence = fenceMatch![1]
      else if (fenceMatch && fenceMatch[1].startsWith(fence) && fenceMatch[2].trim() === '') fence = null
      const cursor = { index: 0 }
      const nodes: JSONContent[] = []
      appendTextOrTokens(line.text, [], line.tokens, cursor, nodes)
      content.push(nodes.length > 0 ? { type: 'paragraph', content: nodes } : { type: 'paragraph' })
      i++
      continue
    }

    const headingMatch = /^( {0,3}(#{1,3})[ \t]+)(.*)$/.exec(line.text)
    if (headingMatch && headingMatch[3].length > 0) {
      const level = headingMatch[2].length as 1 | 2 | 3
      const body = headingMatch[3].replace(/[ \t]+#+[ \t]*$/, '')
      const inline = lexInlineToNodes(body, line.tokens, { index: 0 })
      content.push(
        inline.length > 0
          ? { type: 'heading', attrs: { level }, content: inline }
          : { type: 'heading', attrs: { level } },
      )
      i++
      continue
    }

    const bulletMatch = /^( {0,3}[-+*][ \t]+)(.*)$/.exec(line.text)
    if (bulletMatch) {
      const items: JSONContent[] = []
      while (i < lines.length) {
        const cur = lines[i]
        const m = /^( {0,3}[-+*][ \t]+)(.*)$/.exec(cur.text)
        if (!m) break
        const inline = lexInlineToNodes(m[2], cur.tokens, { index: 0 })
        items.push({
          type: 'listItem',
          content: [inline.length > 0 ? { type: 'paragraph', content: inline } : { type: 'paragraph' }],
        })
        i++
      }
      content.push({ type: 'bulletList', content: items })
      continue
    }

    const orderedMatch = /^( {0,3}(\d{1,9})[.)][ \t]+)(.*)$/.exec(line.text)
    if (orderedMatch) {
      const start = Number(orderedMatch[2])
      const items: JSONContent[] = []
      let expected = start
      while (i < lines.length) {
        const cur = lines[i]
        const m = /^( {0,3}(\d{1,9})[.)][ \t]+)(.*)$/.exec(cur.text)
        if (!m) break
        const num = Number(m[2])
        if (items.length > 0 && num !== expected) break
        const inline = lexInlineToNodes(m[3], cur.tokens, { index: 0 })
        items.push({
          type: 'listItem',
          content: [inline.length > 0 ? { type: 'paragraph', content: inline } : { type: 'paragraph' }],
        })
        expected = num + 1
        i++
      }
      content.push({ type: 'orderedList', attrs: { start }, content: items })
      continue
    }

    const inline = lexInlineToNodes(line.text, line.tokens, { index: 0 })
    content.push(inline.length > 0 ? { type: 'paragraph', content: inline } : { type: 'paragraph' })
    i++
  }

  return { type: 'doc', content: content.length > 0 ? content : [{ type: 'paragraph' }] }
}

function linearTextUpTo(doc: PMNode, targetPos: number): string {
  const clamped = Math.max(0, Math.min(targetPos, doc.content.size))
  let out = ''
  let blockStarted = false

  const walk = (node: PMNode, startPos: number) => {
    let pos = startPos
    node.forEach((child) => {
      const childStart = pos
      const childEnd = pos + child.nodeSize
      if (childStart >= clamped) {
        pos = childEnd
        return
      }
      if (child.isText) {
        const end = Math.min(clamped, childEnd)
        out += (child.text ?? '').slice(0, end - childStart)
      } else if (child.type.name === 'inlineToken') {
        if (childEnd <= clamped) out += ' '
      } else if (child.type.name === 'hardBreak') {
        if (childEnd <= clamped) out += '\n'
      } else if (child.type.name === 'paragraph' || child.type.name === 'heading') {
        if (blockStarted) out += '\n'
        blockStarted = true
        walk(child, childStart + 1)
      } else {
        walk(child, childStart + 1)
      }
      pos = childEnd
    })
  }

  walk(doc, 0)
  return out
}

function measureEditorSelection(editor: Editor): { start: number; end: number; textBeforeCaret: string } {
  const { doc, selection } = editor.state
  const textBeforeCaret = linearTextUpTo(doc, selection.from)
  const start = textBeforeCaret.length
  const end = selection.empty ? start : linearTextUpTo(doc, selection.to).length
  return { start, end, textBeforeCaret }
}

function pmPosFromLinearOffset(doc: PMNode, targetOffset: number): number {
  let remaining = Math.max(0, targetOffset)
  let found: number | null = null
  let blockStarted = false
  let lastValidInlinePos = 1

  const walk = (node: PMNode, startPos: number) => {
    let pos = startPos
    node.forEach((child) => {
      if (found !== null) return
      const childStart = pos
      const childEnd = pos + child.nodeSize
      if (child.isText) {
        const len = (child.text ?? '').length
        lastValidInlinePos = childEnd
        if (remaining <= len) {
          found = childStart + remaining
          return
        }
        remaining -= len
      } else if (child.type.name === 'inlineToken') {
        lastValidInlinePos = childEnd
        if (remaining === 0) {
          found = childStart
          return
        }
        if (remaining === 1) {
          found = childEnd
          return
        }
        remaining -= 1
      } else if (child.type.name === 'hardBreak') {
        lastValidInlinePos = childEnd
        if (remaining <= 1) {
          found = childEnd
          return
        }
        remaining -= 1
      } else if (child.type.name === 'paragraph' || child.type.name === 'heading') {
        if (blockStarted) {
          if (remaining === 0) {
            found = lastValidInlinePos
            return
          }
          remaining -= 1
        }
        blockStarted = true
        lastValidInlinePos = childStart + 1
        if (child.content.size === 0 && remaining === 0) {
          found = childStart + 1
          return
        }
        walk(child, childStart + 1)
      } else {
        walk(child, childStart + 1)
      }
      pos = childEnd
    })
  }

  walk(doc, 0)
  return found ?? Math.min(lastValidInlinePos, doc.content.size)
}

function activeBlockFormat(editor: Editor): BlockFormat {
  if (editor.isActive('heading', { level: 1 })) return 'h1'
  if (editor.isActive('heading', { level: 2 })) return 'h2'
  if (editor.isActive('heading', { level: 3 })) return 'h3'
  if (editor.isActive('bulletList')) return 'ul'
  if (editor.isActive('orderedList')) return 'ol'
  return 'text'
}

function toReactKeyboardEvent(event: KeyboardEvent, target: HTMLElement): ReactKeyboardEvent<HTMLDivElement> {
  let defaultPrevented = event.defaultPrevented
  return {
    nativeEvent: event,
    currentTarget: target as HTMLDivElement,
    target: event.target ?? target,
    key: event.key,
    code: event.code,
    shiftKey: event.shiftKey,
    ctrlKey: event.ctrlKey,
    metaKey: event.metaKey,
    altKey: event.altKey,
    repeat: event.repeat,
    get defaultPrevented() { return defaultPrevented },
    preventDefault() {
      defaultPrevented = true
      event.preventDefault()
    },
    isDefaultPrevented() { return defaultPrevented },
    stopPropagation() { event.stopPropagation() },
    isPropagationStopped() { return false },
  } as unknown as ReactKeyboardEvent<HTMLDivElement>
}

function toReactClipboardEvent(event: ClipboardEvent, target: HTMLElement): ReactClipboardEvent<HTMLDivElement> {
  let defaultPrevented = event.defaultPrevented
  return {
    nativeEvent: event,
    currentTarget: target as HTMLDivElement,
    target: event.target ?? target,
    clipboardData: event.clipboardData,
    get defaultPrevented() { return defaultPrevented },
    preventDefault() {
      defaultPrevented = true
      event.preventDefault()
    },
    isDefaultPrevented() { return defaultPrevented },
    stopPropagation() { event.stopPropagation() },
    isPropagationStopped() { return false },
  } as unknown as ReactClipboardEvent<HTMLDivElement>
}

function deleteBackwardRange(editor: Editor, deleteChars: number): { from: number; to: number } {
  const { selection } = editor.state
  const to = selection.to
  if (deleteChars <= 0) return { from: selection.from, to }
  const textBefore = linearTextUpTo(editor.state.doc, selection.from)
  const targetOffset = Math.max(0, textBefore.length - deleteChars)
  const from = pmPosFromLinearOffset(editor.state.doc, targetOffset)
  return { from: Math.min(from, selection.from), to }
}

export const InlineComposerEditor = forwardRef<InlineComposerHandle, InlineComposerEditorProps>(
  function InlineComposerEditor(
    {
      segments,
      disabled = false,
      readOnly = false,
      placeholder,
      ariaLabel,
      ariaAutocomplete,
      ariaHaspopup,
      ariaExpanded,
      ariaControls,
      ariaActivedescendant,
      className,
      onSegmentsChange,
      onCaretMove,
      onKeyDown,
      onPasteTextOrImage,
    },
    ref,
  ) {
    const initialSegments = useMemo(() => normalizeSegments(segments), []) // eslint-disable-line react-hooks/exhaustive-deps
    const lastEmittedRef = useRef<ComposerSegment[]>(initialSegments)
    const toolbarEngaged = useRef(false)
    const [formatting, setFormatting] = useState<FormattingSelection | null>(null)
    const [isEmpty, setIsEmpty] = useState(initialSegments.length === 0)

    const onSegmentsChangeRef = useRef(onSegmentsChange)
    onSegmentsChangeRef.current = onSegmentsChange
    const onCaretMoveRef = useRef(onCaretMove)
    onCaretMoveRef.current = onCaretMove
    const onKeyDownRef = useRef(onKeyDown)
    onKeyDownRef.current = onKeyDown
    const onPasteRef = useRef(onPasteTextOrImage)
    onPasteRef.current = onPasteTextOrImage
    const flagsRef = useRef({ disabled, readOnly, ariaExpanded: Boolean(ariaExpanded) })
    flagsRef.current = { disabled, readOnly, ariaExpanded: Boolean(ariaExpanded) }

    const editorRef = useRef<Editor | null>(null)

    const updateFormatting = useCallback((instance: Editor | null = editorRef.current) => {
      const { disabled: isDisabled, readOnly: isReadOnly, ariaExpanded: expanded } = flagsRef.current
      if (!instance || isDisabled || isReadOnly || expanded) {
        setFormatting((prev) => (prev === null ? prev : null))
        return
      }
      if (toolbarEngaged.current) return
      const { selection, doc } = instance.state
      // Short-circuit immediately when collapsed so moving the caret never triggers layout reflows.
      if (selection.empty) {
        setFormatting((prev) => (prev === null ? prev : null))
        return
      }
      const view = instance.view
      const editorBounds = view.dom.getBoundingClientRect()
      let bounds = editorBounds
      try {
        const startCoords = view.coordsAtPos(selection.from)
        const endCoords = view.coordsAtPos(selection.to)
        const height = Math.max(endCoords.bottom - startCoords.top, 0)
        if (height > 0) {
          bounds = {
            left: Math.min(startCoords.left, endCoords.left),
            right: Math.max(startCoords.right, endCoords.right),
            top: Math.min(startCoords.top, endCoords.top),
            bottom: Math.max(startCoords.bottom, endCoords.bottom),
            width: Math.abs(endCoords.right - startCoords.left),
            height,
          } as DOMRect
        }
      } catch {
        // Fallback to editor bounds in non-layout environments such as happy-dom.
      }
      if (bounds.height > 0 && (bounds.bottom < editorBounds.top || bounds.top > editorBounds.bottom)) {
        setFormatting((prev) => (prev === null ? prev : null))
        return
      }
      const center = bounds.left + bounds.width / 2
      const margin = Math.min(148, window.innerWidth / 2)
      const below = bounds.top < 56
      const hrefAttr = instance.getAttributes('link').href
      setFormatting({
        x: Math.max(margin, Math.min(window.innerWidth - margin, center)),
        y: below ? bounds.bottom + 5 : bounds.top - 5,
        below,
        block: activeBlockFormat(instance),
        bold: instance.isActive('bold'),
        italic: instance.isActive('italic'),
        href: typeof hrefAttr === 'string' ? hrefAttr : '',
        linkable: !doc.textBetween(selection.from, selection.to, '\n', ' ').includes('\n'),
      })
    }, [])

    const extensions = useMemo(
      () => [
        Document,
        Paragraph,
        Text,
        HardBreak,
        ComposerBold.configure({
          HTMLAttributes: { class: 'font-semibold' },
        }),
        ComposerItalic,
        ComposerCode.configure({
          HTMLAttributes: { class: 'rounded bg-muted px-1 py-0.5 font-mono text-[0.9em]' },
        }),
        ComposerLink.configure({
          openOnClick: false,
          autolink: false,
          linkOnPaste: false,
          markdownLinks: true,
          isAllowedUri: (url) => isOpenableUrl(url),
          HTMLAttributes: { class: 'text-foreground underline decoration-muted-foreground underline-offset-2' },
        }),
        ComposerHeading.configure({ levels: [1, 2, 3] }),
        BulletList.configure({
          HTMLAttributes: { class: 'list-disc ps-5' },
        }),
        OrderedList.configure({
          HTMLAttributes: { class: 'list-decimal ps-5' },
        }),
        ListItem,
        UndoRedo.configure({ depth: 100, newGroupDelay: 500 }),
        InlineToken,
      ],
      [],
    )

    const editorClasses = useMemo(
      () =>
        cn(
          'relative max-h-[200px] min-h-11 w-full overflow-y-auto py-3 pl-4 text-ui leading-5 whitespace-pre-wrap break-words text-start text-foreground focus:outline-none',
          'data-[empty=true]:before:pointer-events-none data-[empty=true]:before:absolute data-[empty=true]:before:inset-x-0 data-[empty=true]:before:top-3 data-[empty=true]:before:truncate data-[empty=true]:before:px-[inherit] data-[empty=true]:before:text-muted-foreground data-[empty=true]:before:content-[attr(data-placeholder)]',
          disabled && 'pointer-events-none opacity-50',
          className,
        ),
      [className, disabled],
    )

    const buildAttributes = useCallback(
      (empty: boolean): Record<string, string> => {
        const attrs: Record<string, string> = {
          role: 'combobox',
          'aria-multiline': 'true',
          'aria-label': ariaLabel,
          'data-placeholder': placeholder,
          dir: 'auto',
          tabindex: disabled ? '-1' : '0',
          class: editorClasses,
        }
        if (empty) attrs['data-empty'] = 'true'
        if (disabled) attrs['aria-disabled'] = 'true'
        if (readOnly) attrs['aria-readonly'] = 'true'
        if (ariaAutocomplete) attrs['aria-autocomplete'] = ariaAutocomplete
        if (ariaHaspopup) attrs['aria-haspopup'] = ariaHaspopup
        if (ariaExpanded !== undefined) attrs['aria-expanded'] = String(ariaExpanded)
        if (ariaControls) attrs['aria-controls'] = ariaControls
        if (ariaActivedescendant) attrs['aria-activedescendant'] = ariaActivedescendant
        return attrs
      },
      [
        ariaActivedescendant,
        ariaAutocomplete,
        ariaControls,
        ariaExpanded,
        ariaHaspopup,
        ariaLabel,
        disabled,
        editorClasses,
        placeholder,
        readOnly,
      ],
    )

    const attributesRef = useRef<Record<string, string>>(buildAttributes(initialSegments.length === 0))
    attributesRef.current = buildAttributes(isEmpty)

    const editor = useEditor({
      extensions,
      content: segmentsToDoc(initialSegments),
      editable: !(disabled || readOnly),
      editorProps: {
        attributes: () => attributesRef.current,
        handleKeyDown(view, event) {
          if (event.isComposing || view.composing) return false
          const handler = onKeyDownRef.current
          if (handler) {
            const wrapped = toReactKeyboardEvent(event, view.dom as HTMLElement)
            handler(wrapped)
            if (wrapped.defaultPrevented) return true
          }
          if (event.key === 'Enter' && event.shiftKey && !event.altKey) {
            event.preventDefault()
            return editorRef.current?.commands.setHardBreak() ?? false
          }
          return false
        },
        handlePaste(view, event) {
          const pasteHandler = onPasteRef.current
          if (pasteHandler && pasteHandler(toReactClipboardEvent(event, view.dom as HTMLElement))) {
            return true
          }
          const clipboard = event.clipboardData
          if (!clipboard) return false
          const html = clipboard.getData('text/html')
          const markdown = clipboardMarkdown(html)
          if (markdown) {
            event.preventDefault()
            const parsedDoc = segmentsToDoc([{ kind: 'text', text: markdown }])
            const instance = editorRef.current
            if (instance && parsedDoc.content) {
              if (
                parsedDoc.content.length === 1 &&
                parsedDoc.content[0].type === 'paragraph' &&
                parsedDoc.content[0].content
              ) {
                instance.commands.insertContent(parsedDoc.content[0].content)
              } else {
                instance.commands.insertContent(parsedDoc.content)
              }
            }
            return true
          }
          // Strip unsafe HTML by inserting plain text directly when available.
          const plain = clipboard.getData('text/plain')
          if (plain && html) {
            event.preventDefault()
            view.dispatch(view.state.tr.insertText(plain).scrollIntoView())
            return true
          }
          return false
        },
        clipboardTextParser(text, $context) {
          // Preserve single newlines as paragraphs cleanly on plain paste.
          const lines = text.split(/\r\n?|\n/)
          const schema = $context.doc.type.schema
          const nodes = lines.map((line) =>
            line ? schema.nodes.paragraph.create(null, schema.text(line)) : schema.nodes.paragraph.create(),
          )
          return PMDOMParser.fromSchema(schema).parseSlice(
            (() => {
              const div = document.createElement('div')
              for (const line of lines) {
                const p = document.createElement('p')
                p.textContent = line
                div.append(p)
              }
              return div
            })(),
            { preserveWhitespace: 'full', context: $context },
          ) || Fragment.from(nodes)
        },
      },
      onUpdate({ editor: instance }) {
        const next = serializeDocToSegments(instance.state.doc)
        lastEmittedRef.current = next
        const emptyNow = next.length === 0
        setIsEmpty(emptyNow)
        onSegmentsChangeRef.current(next, measureEditorSelection(instance))
        updateFormatting(instance)
      },
      onSelectionUpdate({ editor: instance }) {
        onCaretMoveRef.current?.(measureEditorSelection(instance))
        updateFormatting(instance)
      },
      onBlur() {
        if (!toolbarEngaged.current) {
          setFormatting((prev) => (prev === null ? prev : null))
        }
      },
    })

    editorRef.current = editor

    useEffect(() => {
      if (!editor || editor.isDestroyed) return
      editor.setEditable(!(disabled || readOnly), false)
    }, [disabled, editor, readOnly])

    useEffect(() => {
      if (!editor || editor.isDestroyed) return
      const el = editor.view.dom as HTMLElement
      const nextAttrs = attributesRef.current
      const knownKeys = [
        'role',
        'aria-multiline',
        'aria-disabled',
        'aria-readonly',
        'aria-label',
        'aria-autocomplete',
        'aria-haspopup',
        'aria-expanded',
        'aria-controls',
        'aria-activedescendant',
        'data-placeholder',
        'data-empty',
        'dir',
        'tabindex',
        'class',
      ]
      for (const key of knownKeys) {
        if (key in nextAttrs) el.setAttribute(key, nextAttrs[key])
        else el.removeAttribute(key)
      }
    }, [buildAttributes, editor, isEmpty])

    useEffect(() => {
      if (!editor || editor.isDestroyed) return
      updateFormatting(editor)
    }, [ariaExpanded, disabled, editor, readOnly, updateFormatting])

    useEffect(() => {
      const handleViewportChange = () => updateFormatting(editorRef.current)
      window.addEventListener('resize', handleViewportChange)
      window.addEventListener('scroll', handleViewportChange, true)
      return () => {
        window.removeEventListener('resize', handleViewportChange)
        window.removeEventListener('scroll', handleViewportChange, true)
      }
    }, [updateFormatting])

    useEffect(() => {
      if (!editor || editor.isDestroyed) return
      const normalized = normalizeSegments(segments)
      if (segmentsEqual(normalized, lastEmittedRef.current)) return
      lastEmittedRef.current = normalized
      setIsEmpty(normalized.length === 0)
      editor.commands.setContent(segmentsToDoc(normalized), { emitUpdate: false })
    }, [editor, segments])

    const applyFormatting = useCallback(
      (format: DraftFormat) => {
        const instance = editorRef.current
        if (!instance || instance.isDestroyed) return
        toolbarEngaged.current = false
        const chain = instance.chain().focus()
        if (format === 'strong') {
          chain.toggleBold().run()
        } else if (format === 'em') {
          chain.toggleItalic().run()
        } else if ('href' in format) {
          const href = format.href.trim()
          if (href && isOpenableUrl(href)) {
            chain.extendMarkRange('link').setLink({ href }).run()
          } else {
            chain.extendMarkRange('link').unsetLink().run()
          }
        } else {
          switch (format.block) {
            case 'text':
              if (instance.isActive('bulletList')) chain.toggleBulletList().run()
              else if (instance.isActive('orderedList')) chain.toggleOrderedList().run()
              else chain.setParagraph().run()
              break
            case 'h1':
              chain.setHeading({ level: 1 }).run()
              break
            case 'h2':
              chain.setHeading({ level: 2 }).run()
              break
            case 'h3':
              chain.setHeading({ level: 3 }).run()
              break
            case 'ul':
              chain.toggleBulletList().run()
              break
            case 'ol':
              chain.toggleOrderedList().run()
              break
          }
        }
        updateFormatting(instance)
      },
      [updateFormatting],
    )

    const returnToSelection = useCallback(() => {
      toolbarEngaged.current = false
      const instance = editorRef.current
      if (!instance || instance.isDestroyed) return
      instance.commands.focus()
      updateFormatting(instance)
    }, [updateFormatting])

    useImperativeHandle(
      ref,
      () => ({
        focus: () => {
          editorRef.current?.commands.focus()
        },
        getSelectionRange: () => {
          const instance = editorRef.current
          if (!instance || instance.isDestroyed) return { start: 0, end: 0, textBeforeCaret: '' }
          return measureEditorSelection(instance)
        },
        setCaretToEnd: () => {
          const instance = editorRef.current
          if (!instance || instance.isDestroyed) return
          instance.commands.focus('end')
        },
        setCaretOffset: (offset: number) => {
          const instance = editorRef.current
          if (!instance || instance.isDestroyed) return
          const pos = pmPosFromLinearOffset(instance.state.doc, offset)
          const tr = instance.state.tr.setSelection(TextSelection.create(instance.state.doc, pos))
          instance.view.dispatch(tr)
        },
        replaceBackwardWithToken: (deleteChars, tokenType, name) => {
          const instance = editorRef.current
          if (!instance || instance.isDestroyed) return
          const range = deleteBackwardRange(instance, deleteChars)
          instance
            .chain()
            .focus()
            .command(({ tr }) => {
              closeHistory(tr)
              return true
            })
            .insertContentAt(range, [
              { type: 'inlineToken', attrs: { tokenType, name } },
              { type: 'text', text: ' ' },
            ])
            .command(({ tr }) => {
              closeHistory(tr)
              return true
            })
            .run()
        },
        insertTokenAtCaret: (tokenType, name) => {
          const instance = editorRef.current
          if (!instance || instance.isDestroyed) return
          const { from, to } = instance.state.selection
          const prevChar = from > 1 ? instance.state.doc.textBetween(Math.max(0, from - 1), from, '\n', ' ') : ''
          const needsLeadingSpace = prevChar.length > 0 && !/\s/.test(prevChar)
          const content: JSONContent[] = []
          if (needsLeadingSpace) content.push({ type: 'text', text: ' ' })
          content.push({ type: 'inlineToken', attrs: { tokenType, name } })
          content.push({ type: 'text', text: ' ' })
          instance
            .chain()
            .focus()
            .command(({ tr }) => {
              closeHistory(tr)
              return true
            })
            .insertContentAt({ from, to }, content)
            .command(({ tr }) => {
              closeHistory(tr)
              return true
            })
            .run()
        },
        replaceBackwardWithText: (deleteChars, replacement) => {
          const instance = editorRef.current
          if (!instance || instance.isDestroyed) return
          const range = deleteBackwardRange(instance, deleteChars)
          instance
            .chain()
            .focus()
            .command(({ tr }) => {
              closeHistory(tr)
              return true
            })
            .insertContentAt(range, replacement)
            .run()
        },
      }),
      [],
    )

    return (
      <>
        <EditorContent editor={editor} />
        {formatting && !ariaExpanded && !disabled && !readOnly && (
          <FormattingToolbar
            selection={formatting}
            onApply={applyFormatting}
            onInteract={(active) => { toolbarEngaged.current = active }}
            onReturn={returnToSelection}
          />
        )}
      </>
    )
  },
)

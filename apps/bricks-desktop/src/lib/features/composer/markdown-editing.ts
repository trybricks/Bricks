import { isOpenableUrl } from '$lib/features/conversation/links'

/** Copies only the formatting understood by the editor from a detached clipboard fragment. */
export function clipboardMarkdown(html: string): string | null {
  if (!html) return null
  const clipboard = document.createElement('template')
  clipboard.innerHTML = html
  let formatted = false

  function textOf(node: Node): string {
    if (node.nodeType === Node.TEXT_NODE) return (node.nodeValue ?? '').replaceAll('\u00a0', ' ')
    if (!(node instanceof HTMLElement)) return ''

    if (['SCRIPT', 'STYLE', 'NOSCRIPT', 'HEAD', 'IFRAME'].includes(node.tagName)) return ''
    if (node.tagName === 'BR') return '\n'
    if (node.tagName === 'UL' || node.tagName === 'OL') {
      const first = node instanceof HTMLOListElement ? node.start : 1
      formatted = true
      return Array.from(node.children)
        .filter((child) => child.tagName === 'LI')
        .map((item, index) => {
          const marker = node.tagName === 'OL' ? `${first + index}.` : '-'
          return marker + ' ' + Array.from(item.childNodes, textOf).join('').trim()
        })
        .join('\n') + '\n'
    }

    const text = Array.from(node.childNodes, textOf).join('')
    const blockTags = ['P', 'DIV', 'SECTION', 'ARTICLE', 'LI', 'BLOCKQUOTE']
    if (/^H[1-3]$/.test(node.tagName) && text.trim()) {
      formatted = true
      return '#'.repeat(Number(node.tagName[1])) + ' ' + text.trim() + '\n'
    }

    let result = text
    if (text.trim()) {
      const bold = /^(B|STRONG)$/.test(node.tagName) || node.style.fontWeight === 'bold' || Number(node.style.fontWeight) >= 600
      const italic = /^(I|EM)$/.test(node.tagName) || node.style.fontStyle === 'italic'
      if (bold || italic) {
        const forms = (bold ? '**' : '') + (italic ? '*' : '')
        result = text.replace(/^(\s*)(.*?)(\s*)$/s, (_, before: string, value: string, after: string) =>
          before + forms + value + forms + after,
        )
        formatted = true
      }
      const href = node.tagName === 'A' ? node.getAttribute('href') : null
      if (href && isOpenableUrl(href)) {
        const label = result.replace(/(?<!\\)([\[\]])/g, '\\$1')
        result = `[${label}](<${href.replace(/[<>\s]/g, encodeURIComponent)}>)`
        formatted = true
      }
    }
    return result + (blockTags.includes(node.tagName) ? '\n' : '')
  }

  const source = Array.from(clipboard.content.childNodes, textOf).join('').replace(/\n$/, '')
  return formatted && source.trim() ? source : null
}

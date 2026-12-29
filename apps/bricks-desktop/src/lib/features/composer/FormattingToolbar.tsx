import { useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { BoldIcon, CheckIcon, ChevronDownIcon, ItalicIcon, LinkIcon } from 'lucide-react'
import { Button } from '$lib/components/ui/button'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '$lib/components/ui/dropdown-menu'
import { Input } from '$lib/components/ui/input'
import { Toggle } from '$lib/components/ui/toggle'
import { isOpenableUrl } from '$lib/features/conversation/links'
import { t } from '$lib/i18n/i18n'
import { cn } from '$lib/utils'
import type { BlockFormat, DraftFormat } from './draft-format'

export interface FormattingSelection {
  x: number
  y: number
  below: boolean
  block: BlockFormat
  bold: boolean
  italic: boolean
  href: string
  linkable: boolean
}

const BLOCKS = ['text', 'h1', 'h2', 'h3', 'ol', 'ul'] as const

function blockLabel(block: BlockFormat) {
  switch (block) {
    case 'text': return t('composer.formatText')
    case 'h1': return t('composer.formatHeadingOne')
    case 'h2': return t('composer.formatHeadingTwo')
    case 'h3': return t('composer.formatHeadingThree')
    case 'ol': return t('composer.formatNumberedList')
    case 'ul': return t('composer.formatBulletList')
  }
}

export function FormattingToolbar({ selection, onApply, onInteract, onReturn }: {
  selection: FormattingSelection
  onApply: (format: DraftFormat) => void
  onInteract: (active: boolean) => void
  onReturn: () => void
}) {
  const [linkOpen, setLinkOpen] = useState(false)
  const [href, setHref] = useState('')
  const appliedBlock = useRef(false)
  const validLink = isOpenableUrl(href.trim())

  function openLink() {
    setHref(selection.href)
    onInteract(true)
    setLinkOpen(true)
  }

  return createPortal(
    <div
      role="toolbar"
      aria-label={t('composer.formattingToolbar')}
      data-composer-formatting=""
      className={cn(
        'fixed z-30 flex max-w-[calc(100vw-16px)] -translate-x-1/2 items-center gap-0.5 rounded-lg border border-border bg-popover p-1 text-popover-foreground shadow-md',
        !selection.below && '-translate-y-full',
      )}
      style={{ left: selection.x, top: selection.y }}
    >
      {linkOpen ? (
        <form
          className="flex items-center gap-1"
          onSubmit={(event) => {
            event.preventDefault()
            if (!validLink) return
            setLinkOpen(false)
            onInteract(false)
            onApply({ href: href.trim() })
          }}
          onBlur={(event) => {
            if (event.currentTarget.contains(event.relatedTarget)) return
            onInteract(false)
            setLinkOpen(false)
          }}
          onKeyDown={(event) => {
            if (event.key !== 'Escape') return
            event.preventDefault()
            event.stopPropagation()
            setLinkOpen(false)
            onInteract(false)
            onReturn()
          }}
        >
          <Input
            autoFocus
            inputMode="url"
            aria-label={t('composer.formatLinkAddress')}
            placeholder="https://"
            value={href}
            onChange={(event) => setHref(event.target.value)}
            className="h-control-md w-44 text-xs sm:w-56"
          />
          <Button type="submit" variant="ghost" size="icon-compact" disabled={!validLink} aria-label={t('composer.formatLink')}>
            <CheckIcon aria-hidden="true" />
          </Button>
        </form>
      ) : (
        <>
          <Toggle
            type="button" className="h-control-md min-w-control-md px-1.5"
            aria-label={t('composer.formatBold')} pressed={selection.bold}
            onMouseDown={(event) => event.preventDefault()} onPressedChange={() => onApply('strong')}
          >
            <BoldIcon aria-hidden="true" />
          </Toggle>
          <Toggle
            type="button" className="h-control-md min-w-control-md px-1.5"
            aria-label={t('composer.formatItalic')} pressed={selection.italic}
            onMouseDown={(event) => event.preventDefault()} onPressedChange={() => onApply('em')}
          >
            <ItalicIcon aria-hidden="true" />
          </Toggle>
          <Button
            type="button" variant={selection.href ? 'secondary' : 'ghost'} size="icon-compact"
            aria-label={t('composer.formatLink')} aria-pressed={Boolean(selection.href)}
            disabled={!selection.linkable}
            onMouseDown={(event) => event.preventDefault()} onClick={openLink}
          >
            <LinkIcon aria-hidden="true" />
          </Button>
          <DropdownMenu modal={false} onOpenChange={onInteract}>
            <DropdownMenuTrigger asChild>
              <Button type="button" size="compact" variant="ghost" aria-label={t('composer.formatBlock')}>
                {blockLabel(selection.block)}
                <ChevronDownIcon aria-hidden="true" />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent side="top" align="end" onCloseAutoFocus={(event) => {
              event.preventDefault()
              if (!appliedBlock.current) onReturn()
              appliedBlock.current = false
            }}>
              {BLOCKS.map((block) => (
                <DropdownMenuItem key={block} onSelect={() => {
                  appliedBlock.current = true
                  onApply({ block })
                }}>
                  <CheckIcon className={cn('size-3.5', block !== selection.block && 'invisible')} aria-hidden="true" />
                  {blockLabel(block)}
                </DropdownMenuItem>
              ))}
            </DropdownMenuContent>
          </DropdownMenu>
        </>
      )}
    </div>,
    document.body,
  )
}

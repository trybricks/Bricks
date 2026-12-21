// The `/` palette above the composer: an ARIA listbox styled with React Bits MentionDeck.
// The keyboard stays in the composer's editor (combobox pattern: aria-activedescendant),
// so this component only renders the options and reports clicks and hovers.
import { useEffect, type CSSProperties } from 'react'
import { motion, useReducedMotion } from 'motion/react'
import { CornerDownLeft, SparklesIcon } from 'lucide-react'
import { Kbd } from '$lib/components/ui/kbd'
import { skillSourceLabel } from '$lib/features/settings/skills'
import { t, useLanguage } from '$lib/i18n/i18n'
import { commandIcon } from './command-visuals'
import { commandDescription, type SlashRegistryState } from './slash-registry'
import type { PaletteItem } from './palette'
import '$lib/components/react-bits/MentionDeck.css'

export interface QuickPaletteItem {
  kind: 'mcp' | 'model'
  value: string
  name: string
  detail: string
  shortcut?: number
}

export type PaletteEntry = PaletteItem | QuickPaletteItem

type QuickPaletteLabels = { label: string; loading: string; empty: string }

export interface CommandPaletteProps {
  /** Base id: the listbox is `id`, its options are `${id}-opt-${index}`. */
  id: string
  items: PaletteEntry[]
  activeIndex: number
  status: SlashRegistryState['status']
  error?: string
  query: string
  labels?: QuickPaletteLabels
  onPick: (item: PaletteEntry) => void
  onHover: (index: number) => void
}

const BADGE_TINT: Record<PaletteEntry['kind'], string> = {
  command: '#91bfff',
  skill: '#bea4ff',
  mcp: '#92e0c8',
  model: '#f9ba8e',
}

function cleanDescription(text: string): string {
  const withoutParens = text.replace(/\s*\([^)]*\)/g, '')
  const firstSentence = withoutParens.split(/(?<=[.;])\s+/)[0] ?? withoutParens
  return firstSentence.replace(/[.;]+$/, '').replace(/\s{2,}/g, ' ').trim()
}

function highlightMatch(text: string, match: RegExp | null, excerpt = false) {
  if (match === null) return text

  const index = text.search(match)
  const contextLength = 24
  const visibleText = excerpt && index > contextLength
    ? '…' + text.slice(index - contextLength)
    : text

  return visibleText.split(match).map((part, i) =>
    i % 2 === 0 ? part : <mark key={i} className="bg-transparent font-semibold text-foreground">{part}</mark>,
  )
}

export function CommandPalette({
  id,
  items,
  activeIndex,
  status,
  error = '',
  query,
  labels,
  onPick,
  onHover,
}: CommandPaletteProps) {
  useLanguage()
  const reduce = useReducedMotion()
  const term = query.trim()
  const match = term ? new RegExp('(' + term.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + ')', 'iu') : null

  // Keeps the highlighted option visible while the arrow keys move it.
  useEffect(() => {
    document.getElementById(`${id}-opt-${activeIndex}`)?.scrollIntoView({ block: 'nearest' })
  }, [id, activeIndex, items])

  return (
    <motion.div
      id={id}
      role={items.length > 0 ? 'listbox' : undefined}
      aria-label={items.length > 0 ? (labels?.label ?? t('commands.commands')) : undefined}
      className="mention-deck__menu"
      style={
        {
          bottom: 'calc(100% + 7px)',
          transformOrigin: 'bottom',
          '--md-bg': 'var(--popover)',
          '--md-radius': '18px',
          color: 'var(--popover-foreground)',
          maxHeight: 'min(12.25rem, 34vh)',
        } as CSSProperties
      }
      initial={reduce ? false : { opacity: 0, y: 6, scale: 0.98 }}
      animate={{ opacity: 1, y: 0, scale: 1 }}
      exit={{ opacity: 0, y: 3, scale: 0.99 }}
      transition={{ duration: reduce ? 0 : 0.16, ease: [0.22, 1, 0.36, 1] }}
      onMouseDown={(e) => e.preventDefault()}
    >
      {status === 'loading' && items.length === 0 ? (
        <p role="status" className="mention-deck__empty">
          {labels?.loading ?? t('commands.loadingCommands')}
        </p>
      ) : status === 'error' && items.length === 0 ? (
        <p role="alert" className="mention-deck__empty text-destructive">
          {labels ? error : t('commands.commandsUnavailable', { error })}
        </p>
      ) : items.length === 0 ? (
        <p role="status" className="mention-deck__empty">
          {labels?.empty ?? t('commands.noCommandMatches', { query })}
        </p>
      ) : (
        items.map((item, i) => {
          const isSkill = item.kind === 'skill'
          const isCommand = item.kind === 'command'
          const name = isSkill ? item.skill.name : isCommand ? item.cmd.name : item.name
          const key = `${item.kind}:${isSkill || isCommand ? name : item.value}`
          const rawDescription = isSkill ? item.skill.description : isCommand ? commandDescription(item.cmd) : item.detail
          const description = rawDescription ? cleanDescription(rawDescription) : ''
          const source = isSkill && item.skill.source ? skillSourceLabel(item.skill.source) : null
          const shortcut = isSkill || isCommand ? undefined : item.shortcut
          const Icon = isSkill ? SparklesIcon : commandIcon(isCommand ? name : item.kind)
          const active = i === activeIndex

          return (
            <div
              key={key}
              role="option"
              id={`${id}-opt-${i}`}
              aria-selected={active}
              aria-label={[name, description, source].filter(Boolean).join(', ')}
              aria-keyshortcuts={shortcut?.toString()}
              tabIndex={-1}
              className="mention-deck__option"
              onPointerMove={(e) => {
                if (e.pointerType === 'mouse') onHover(i)
              }}
              onClick={() => onPick(item)}
              onKeyDown={(e) => {
                // Options are not tab stops (the editor keeps the focus); Enter or Space still pick one.
                if (e.key !== 'Enter' && e.key !== ' ') return
                e.preventDefault()
                onPick(item)
              }}
            >
              {active && (
                <motion.span
                  aria-hidden="true"
                  className="mention-deck__highlight"
                  layoutId={reduce ? undefined : `${id}-selection`}
                  transition={{ type: 'spring', stiffness: 630, damping: 43 }}
                />
              )}
              <span
                className="mention-deck__badge"
                aria-hidden="true"
                style={
                  {
                    width: 22,
                    height: 22,
                    borderRadius: 6,
                    '--md-tint': BADGE_TINT[item.kind],
                  } as CSSProperties
                }
              >
                <Icon className="size-3.5" aria-hidden="true" />
              </span>
              <span className="flex min-w-0 flex-1 items-baseline gap-2">
                <span className="max-w-[45%] shrink-0 truncate font-medium text-foreground" title={name}>
                  {highlightMatch(name, match)}
                </span>
                {description && (
                  <span className="min-w-0 flex-1 truncate text-xs font-normal opacity-60" title={description}>
                    {highlightMatch(description, match, isSkill)}
                  </span>
                )}
              </span>
              {source && (
                <span className="mention-deck__type max-w-[22%] truncate" title={source}>
                  {source}
                </span>
              )}
              {shortcut !== undefined && <Kbd className="shrink-0" aria-hidden="true">{shortcut}</Kbd>}
              {active && <CornerDownLeft size={13} strokeWidth={1.8} className="shrink-0 opacity-65" aria-hidden="true" />}
            </div>
          )
        })
      )}
    </motion.div>
  )
}

export default CommandPalette

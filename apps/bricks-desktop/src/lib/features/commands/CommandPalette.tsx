// The `/` palette above the composer: an ARIA listbox. The keyboard stays in
// the composer's editor (combobox pattern: aria-activedescendant), so this
// component only renders the options and reports clicks and hovers.
import { useEffect } from 'react'
import { ScrollArea } from '$lib/components/ui/scroll-area'
import { Kbd } from '$lib/components/ui/kbd'
import { skillSourceLabel } from '$lib/features/settings/skills'
import { t, useLanguage } from '$lib/i18n/i18n'
import { cn } from '$lib/utils'
import { SparklesIcon } from 'lucide-react'
import { commandIcon } from './command-visuals'
import { commandDescription, type SlashRegistryState } from './slash-registry'
import type { PaletteItem } from './palette'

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
  const term = query.trim()
  const match = term ? new RegExp('(' + term.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + ')', 'iu') : null

  // Keeps the highlighted option visible while the arrow keys move it.
  useEffect(() => {
    document.getElementById(`${id}-opt-${activeIndex}`)?.scrollIntoView({ block: 'nearest' })
  }, [id, activeIndex, items])

  return (
    <div className="absolute inset-x-0 bottom-full z-20 mb-2 overflow-hidden rounded-xl border border-border-strong/55 bg-popover p-1.5 text-popover-foreground shadow-float">
      {status === 'loading' && items.length === 0 ? (
        <p role="status" className="px-2.5 py-1.5 text-sm text-muted-foreground">
          {labels?.loading ?? t('commands.loadingCommands')}
        </p>
      ) : status === 'error' && items.length === 0 ? (
        <p role="alert" className="px-2.5 py-1.5 text-sm text-muted-foreground">
          {labels ? error : t('commands.commandsUnavailable', { error })}
        </p>
      ) : items.length === 0 ? (
        <p role="status" className="px-2.5 py-1.5 text-sm text-muted-foreground">
          {labels?.empty ?? t('commands.noCommandMatches', { query })}
        </p>
      ) : (
        <ScrollArea viewportClass="max-h-[min(12rem,40vh)]">
          <div role="listbox" id={id} aria-label={labels?.label ?? t('commands.commands')}>
            {items.map((item, i) => {
              const isSkill = item.kind === 'skill'
              const isCommand = item.kind === 'command'
              const name = isSkill ? item.skill.name : isCommand ? item.cmd.name : item.name
              const key = `${item.kind}:${isSkill || isCommand ? name : item.value}`
              const description = isSkill ? item.skill.description : isCommand ? commandDescription(item.cmd) : item.detail
              const source = isSkill && item.skill.source ? skillSourceLabel(item.skill.source) : null
              const shortcut = isSkill || isCommand ? undefined : item.shortcut
              const Icon = isSkill ? SparklesIcon : commandIcon(isCommand ? name : item.kind)

              return (
                <div
                  key={key}
                  role="option"
                  id={`${id}-opt-${i}`}
                  aria-selected={i === activeIndex}
                  aria-label={[name, description, source].filter(Boolean).join(', ')}
                  aria-keyshortcuts={shortcut?.toString()}
                  tabIndex={-1}
                  className={cn(
                    'flex min-h-7 cursor-pointer items-center gap-2 rounded-lg px-2 py-1 text-ui',
                    i === activeIndex && 'bg-element-selected text-foreground',
                  )}
                  onMouseDown={(e) => e.preventDefault()}
                  onMouseEnter={() => onHover(i)}
                  onClick={() => onPick(item)}
                  onKeyDown={(e) => {
                    // Options are not tab stops (the editor keeps the focus); Enter or Space still pick one.
                    if (e.key !== 'Enter' && e.key !== ' ') return
                    e.preventDefault()
                    onPick(item)
                  }}
                >
                  <Icon className="size-3.5 shrink-0 text-foreground" aria-hidden="true" />
                  <span className="max-w-[45%] shrink-0 truncate font-medium text-foreground" title={name}>
                    {highlightMatch(name, match)}
                  </span>
                  {description && (
                    <span className="min-w-0 flex-1 truncate text-xs text-muted-foreground" title={description}>
                      {highlightMatch(description, match, isSkill)}
                    </span>
                  )}
                  {source && (
                    <span className="ms-auto max-w-[25%] shrink-0 truncate text-xs text-muted-foreground" title={source}>
                      {source}
                    </span>
                  )}
                  {shortcut !== undefined && <Kbd className="ms-auto" aria-hidden="true">{shortcut}</Kbd>}
                </div>
              )
            })}
          </div>
        </ScrollArea>
      )}
    </div>
  )
}

export default CommandPalette

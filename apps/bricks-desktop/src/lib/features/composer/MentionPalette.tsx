// The `@` popover above the composer: uses React Bits MentionDeck styling.
// `@` is reserved for plugins; when none are available, it shows a clean empty state.
import { useEffect, type CSSProperties } from 'react'
import { motion, useReducedMotion } from 'motion/react'
import { CornerDownLeft, Plug } from 'lucide-react'
import { t, useLanguage } from '$lib/i18n/i18n'
import { folderBasename } from '$lib/features/projects/CreateProjectDialog'
import type { ProjectFileEntry } from '$lib/ipc/bindings/ProjectFileEntry'
import type { MentionStatus } from './mention-files'
import '$lib/components/react-bits/MentionDeck.css'

export interface MentionPaletteProps {
  /** Base id: the listbox is `id`, its options are `${id}-opt-${index}`. */
  id: string
  items: ProjectFileEntry[]
  activeIndex: number
  status: MentionStatus
  error?: string
  query: string
  multiFolder?: boolean
  onPick: (entry: ProjectFileEntry) => void
  onHover: (index: number) => void
  onRefresh: () => void
}

export function MentionPalette({
  id,
  activeIndex,
  multiFolder = false,
  onPick,
  onHover,
}: MentionPaletteProps) {
  useLanguage()
  const reduce = useReducedMotion()
  const plugins: ProjectFileEntry[] = []

  // Keeps the highlighted entry visible while the arrow keys move it.
  useEffect(() => {
    document.getElementById(`${id}-opt-${activeIndex}`)?.scrollIntoView({ block: 'nearest' })
  }, [id, activeIndex])

  return (
    <motion.div
      id={id}
      role={plugins.length > 0 ? 'listbox' : undefined}
      aria-label={plugins.length > 0 ? t('composer.plugins') : undefined}
      className="mention-deck__menu"
      style={
        {
          bottom: 'calc(100% + 7px)',
          transformOrigin: 'bottom',
          '--md-bg': 'var(--popover)',
          '--md-radius': '18px',
          color: 'var(--popover-foreground)',
        } as CSSProperties
      }
      initial={reduce ? false : { opacity: 0, y: 6, scale: 0.98 }}
      animate={{ opacity: 1, y: 0, scale: 1 }}
      exit={{ opacity: 0, y: 3, scale: 0.99 }}
      transition={{ duration: reduce ? 0 : 0.16, ease: [0.22, 1, 0.36, 1] }}
      onMouseDown={(e) => e.preventDefault()}
    >
      {plugins.length > 0 ? (
        plugins.map((entry, i) => (
          <div
            key={entry.path}
            role="option"
            id={`${id}-opt-${i}`}
            aria-selected={i === activeIndex}
            tabIndex={-1}
            className="mention-deck__option"
            onPointerMove={(e) => {
              if (e.pointerType === 'mouse') onHover(i)
            }}
            onClick={() => onPick(entry)}
          >
            {i === activeIndex && <span aria-hidden="true" className="mention-deck__highlight" />}
            <span
              className="mention-deck__badge"
              style={
                {
                  width: 22,
                  height: 22,
                  borderRadius: 6,
                  '--md-tint': '#bea4ff',
                } as CSSProperties
              }
              aria-hidden="true"
            >
              <Plug size={13} strokeWidth={1.9} />
            </span>
            <span className="mention-deck__option-name">{entry.path}</span>
            {multiFolder && entry.root && (
              <span className="mention-deck__type">{folderBasename(entry.root)}</span>
            )}
            <span className="mention-deck__type">{t('composer.plugins')}</span>
            {i === activeIndex && <CornerDownLeft size={13} strokeWidth={1.8} aria-hidden="true" />}
          </div>
        ))
      ) : (
        <div role="status" className="mention-deck__empty flex items-center gap-2 text-muted-foreground">
          <span
            className="mention-deck__badge"
            style={
              {
                width: 22,
                height: 22,
                borderRadius: 6,
                '--md-tint': '#bea4ff',
              } as CSSProperties
            }
            aria-hidden="true"
          >
            <Plug size={13} strokeWidth={1.85} />
          </span>
          <span>{t('composer.noPluginsHere')}</span>
        </div>
      )}
    </motion.div>
  )
}

export default MentionPalette

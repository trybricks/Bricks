import { isValidElement, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from 'react'
import { ChevronDown, type LucideIcon } from 'lucide-react'
import FileIcon from '$lib/features/file-icons/FileIcon'
import { cn } from '$lib/utils'
import './BranchedMenu.css'

export type BranchedMenuNode<T = unknown> =
  | { type: 'folder'; name: string; path: string; children: BranchedMenuNode<T>[] }
  | { type: 'file'; name: string; path: string; item: T }

export interface BranchedMenuLeafItem {
  value?: string
  label: ReactNode
  icon?: LucideIcon | ReactNode
  badge?: ReactNode
  meta?: ReactNode
  title?: string
}

export interface BranchedMenuItem {
  value?: string
  label: ReactNode
  meta?: ReactNode
  title?: string
  icon?: LucideIcon | ReactNode
  children?: BranchedMenuLeafItem[]
}

export interface BranchedMenuProps<T = unknown> {
  /** Official React Bits BranchedMenu API: sections with curved SVG trunk & branches. */
  items?: BranchedMenuItem[]
  /** Hierarchical folder/file nodes (compatible with buildFileTree output). */
  nodes?: BranchedMenuNode<T>[]
  /** Custom renderer for file nodes when using `nodes`. */
  renderFile?: (item: T, name: string, path: string) => ReactNode
  defaultOpen?: number | number[]
  defaultActive?: string
  active?: string
  onSelect?: (value: string, item: BranchedMenuItem | BranchedMenuLeafItem) => void
  onToggle?: (index: number, open: boolean) => void
  color?: string
  accentColor?: string
  lineColor?: string
  width?: number | string
  rowHeight?: number
  indent?: number
  trunk?: number
  radius?: number
  lineWidth?: number
  fontSize?: number
  drawDuration?: number
  foldDuration?: number
  className?: string
  'aria-label'?: string
}

const PAD = 6
const MARK = 16

function renderIcon(icon: LucideIcon | ReactNode): ReactNode {
  if (!icon) return null
  if (isValidElement(icon)) return icon
  const Icon = icon as LucideIcon
  return <Icon size={15} strokeWidth={1.8} />
}

const toSet = (open: number | number[]) =>
  new Set(Array.isArray(open) ? open : open >= 0 ? [open] : [])

function flattenNodes<T>(nodes: BranchedMenuNode<T>[], prefix = ''): BranchedMenuItem[] {
  const result: BranchedMenuItem[] = []
  for (const node of nodes) {
    if (node.type === 'folder') {
      const files: BranchedMenuLeafItem[] = []
      const collect = (children: BranchedMenuNode<T>[]) => {
        for (const child of children) {
          if (child.type === 'file') {
            files.push({
              value: child.path,
              label: child.name,
              title: child.path,
              icon: <FileIcon path={child.path} />,
            })
          } else {
            collect(child.children)
          }
        }
      }
      collect(node.children)
      result.push({
        value: node.path,
        label: prefix ? `${prefix}/${node.name}` : node.name,
        title: node.path,
        children: files,
      })
    } else {
      result.push({
        value: node.path,
        label: node.name,
        title: node.path,
        icon: <FileIcon path={node.path} />,
      })
    }
  }
  return result
}

function TreeBranches<T>({
  nodes,
  renderFile,
  trunk = 12,
  indent = 26,
  radius = 8,
}: {
  nodes: BranchedMenuNode<T>[]
  renderFile?: (item: T, name: string, path: string) => ReactNode
  trunk?: number
  indent?: number
  radius?: number
}) {
  const [closed, setClosed] = useState<Record<string, boolean>>({})
  const r = Math.min(radius, 10)

  return (
    <div className="flex min-w-0 flex-col gap-0.5">
      {nodes.map((node) => {
        if (node.type === 'folder') {
          const isOpen = !closed[node.path]
          return (
            <div
              key={node.path}
              className="branched-menu__section"
              data-open={isOpen ? '' : undefined}
            >
              <button
                type="button"
                className="branched-menu__head"
                aria-expanded={isOpen}
                onClick={() => setClosed((prev) => ({ ...prev, [node.path]: isOpen }))}
              >
                <span className="min-w-0 truncate" title={node.path}>
                  {node.name}
                </span>
                <span className="branched-menu__chevron" aria-hidden="true">
                  <ChevronDown size={15} strokeWidth={2} />
                </span>
              </button>
              <div className="branched-menu__body">
                <div className="branched-menu__fold">
                  <div
                    className="relative flex min-w-0 flex-col gap-0.5 py-1"
                    style={{ paddingLeft: indent }}
                  >
                    <svg
                      className="pointer-events-none absolute top-0 bottom-2 left-0 w-6 overflow-visible"
                      aria-hidden="true"
                    >
                      <line
                        x1={trunk}
                        y1={0}
                        x2={trunk}
                        y2="100%"
                        stroke="var(--bm-line)"
                        strokeWidth={1.5}
                        strokeLinecap="round"
                      />
                    </svg>
                    {node.children.map((child) =>
                      child.type === 'file' ? (
                        <div key={child.path} className="relative min-w-0">
                          <svg
                            className="pointer-events-none absolute top-1/2 -left-[26px] h-4 w-6 -translate-y-full overflow-visible"
                            aria-hidden="true"
                          >
                            <path
                              d={`M ${trunk} 0 V ${16 - r} A ${r} ${r} 0 0 0 ${trunk + r} 16 H ${indent - 4}`}
                              fill="none"
                              stroke="var(--bm-line)"
                              strokeWidth={1.5}
                              strokeLinecap="round"
                            />
                          </svg>
                          {renderFile ? (
                            renderFile(child.item, child.name, child.path)
                          ) : (
                            <div className="flex min-w-0 items-center gap-1.5 px-2 py-1 text-ui">
                              <FileIcon path={child.path} />
                              <span className="branched-menu__label">{child.name}</span>
                            </div>
                          )}
                        </div>
                      ) : (
                        <TreeBranches
                          key={child.path}
                          nodes={[child]}
                          renderFile={renderFile}
                          trunk={trunk}
                          indent={indent}
                          radius={radius}
                        />
                      ),
                    )}
                  </div>
                </div>
              </div>
            </div>
          )
        }
        return (
          <div key={node.path} className="min-w-0">
            {renderFile ? (
              renderFile(node.item, node.name, node.path)
            ) : (
              <div className="flex min-w-0 items-center gap-1.5 px-2 py-1 text-ui">
                <FileIcon path={node.path} />
                <span className="branched-menu__label">{node.name}</span>
              </div>
            )}
          </div>
        )
      })}
    </div>
  )
}

export function BranchedMenu<T = unknown>({
  items,
  nodes,
  renderFile,
  defaultOpen = 0,
  defaultActive = '',
  active: controlledActive,
  onSelect,
  onToggle,
  color = 'var(--foreground)',
  accentColor = 'var(--foreground)',
  lineColor = 'var(--border)',
  width = '100%',
  rowHeight = 34,
  indent = 34,
  trunk = 12,
  radius = 10,
  lineWidth = 1.5,
  fontSize = 13,
  drawDuration = 400,
  foldDuration = 280,
  className = '',
  'aria-label': ariaLabel,
}: BranchedMenuProps<T>) {
  const resolvedItems = items ?? (nodes && !renderFile ? flattenNodes(nodes) : [])
  const [open, setOpen] = useState<Set<number>>(() => toSet(defaultOpen))
  const [localActive, setLocalActive] = useState<string>(() => {
    if (defaultActive) return defaultActive
    const initial = toSet(defaultOpen)
    const first = resolvedItems.find((it, i) => it.children && initial.has(i))
    return first?.children?.[0]?.value ?? ''
  })
  const active = controlledActive !== undefined ? controlledActive : localActive

  const navRef = useRef<HTMLElement | null>(null)
  const heads = useRef<Array<HTMLButtonElement | null>>([])
  const markerRef = useRef<HTMLSpanElement | null>(null)
  const latest = useRef({ onSelect, onToggle })
  latest.current = { onSelect, onToggle }

  const activeSection = resolvedItems.findIndex((it) => it.children?.some((kid) => kid.value === active))
  const markerShown = activeSection >= 0 && open.has(activeSection)

  useLayoutEffect(() => {
    if (nodes && renderFile) return
    const place = (glide: boolean) => {
      const m = markerRef.current
      const el = activeSection >= 0 ? heads.current[activeSection] : null
      if (!m) return
      const on = Boolean(markerShown && el)
      if (!glide) m.style.transition = 'none'
      if (on && el) m.style.top = `${el.offsetTop + (el.offsetHeight - MARK) / 2}px`
      m.toggleAttribute('data-on', on)
      if (!glide) {
        void m.offsetHeight
        m.style.transition = ''
      }
    }
    place(true)
    let first = true
    const ro = new ResizeObserver(() => {
      if (first) {
        first = false
        return
      }
      place(false)
    })
    if (navRef.current) ro.observe(navRef.current)
    return () => ro.disconnect()
  }, [activeSection, markerShown, resolvedItems.length, fontSize, rowHeight, nodes, renderFile])

  const cssVars = {
    '--bm-w': typeof width === 'number' ? `${width}px` : width,
    '--bm-ink': color,
    '--bm-accent': accentColor,
    '--bm-line': lineColor,
    '--bm-font': `${fontSize}px`,
    '--bm-row': `${rowHeight}px`,
    '--bm-indent': `${indent}px`,
    '--bm-line-w': lineWidth,
    '--bm-draw': `${drawDuration}ms`,
    '--bm-fold': `${foldDuration}ms`,
  } as CSSProperties

  // Hierarchical file-tree mode (used by ConversationChanges.tsx).
  if (nodes && renderFile) {
    return (
      <nav
        ref={navRef}
        aria-label={ariaLabel}
        className={cn('branched-menu', className)}
        style={cssVars}
      >
        <TreeBranches nodes={nodes} renderFile={renderFile} trunk={trunk} radius={radius} />
      </nav>
    )
  }

  const select = (value: string, item: BranchedMenuItem | BranchedMenuLeafItem) => {
    if (controlledActive === undefined) setLocalActive(value)
    latest.current.onSelect?.(value, item)
  }

  const toggle = (i: number) => {
    const next = new Set(open)
    const isOpen = !next.has(i)
    if (isOpen) next.add(i)
    else next.delete(i)
    setOpen(next)
    latest.current.onToggle?.(i, isOpen)
  }

  const r = Math.max(0, Math.min(radius, rowHeight / 2 - 2, indent - trunk - 8))
  const endX = Math.max(trunk, indent - 8)
  const rowY = (k: number) => PAD + k * rowHeight + rowHeight / 2
  const branch = (k: number) => `M ${trunk} ${rowY(k) - r} A ${r} ${r} 0 0 0 ${trunk + r} ${rowY(k)} H ${endX}`
  const reach = (k: number) => `M ${trunk} 0 V ${rowY(k) - r} A ${r} ${r} 0 0 0 ${trunk + r} ${rowY(k)} H ${endX}`
  const length = (k: number) => rowY(k) - r + (Math.PI * r) / 2 + (endX - trunk - r)

  return (
    <nav
      ref={navRef}
      aria-label={ariaLabel}
      className={cn('branched-menu', className)}
      style={cssVars}
    >
      <span ref={markerRef} className="branched-menu__marker" aria-hidden="true" />
      {resolvedItems.map((item, i) => {
        const kids = item.children
        const isOpen = kids ? open.has(i) : false
        const leafValue = item.value ?? (typeof item.label === 'string' ? item.label : String(i))
        const leafActive = !kids && leafValue === active
        const bodyH = kids ? PAD * 2 + kids.length * rowHeight : 0
        return (
          <div
            key={item.value ?? (typeof item.label === 'string' ? item.label : i)}
            className="branched-menu__section"
            data-open={isOpen ? '' : undefined}
          >
            <button
              ref={(el) => {
                heads.current[i] = el
              }}
              type="button"
              className="branched-menu__head"
              title={item.title}
              aria-expanded={kids ? isOpen : undefined}
              aria-current={leafActive ? 'true' : undefined}
              data-active={leafActive ? '' : undefined}
              onClick={() => (kids ? toggle(i) : select(leafValue, item))}
            >
              <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                <span className="min-w-0 truncate">{item.label}</span>
                {item.meta ? (
                  <span className="truncate text-[11px] font-normal text-muted-foreground">{item.meta}</span>
                ) : null}
              </span>
              {kids ? (
                <span className="branched-menu__chevron" aria-hidden="true">
                  <ChevronDown size={15} strokeWidth={2} />
                </span>
              ) : null}
            </button>
            {kids ? (
              <div className="branched-menu__body">
                <div className="branched-menu__fold">
                  <div aria-hidden={!isOpen} className="branched-menu__tree" style={{ height: bodyH }}>
                    <svg className="branched-menu__lines" width={indent} height={bodyH} aria-hidden="true">
                      <path className="branched-menu__base" d={`M ${trunk} 0 V ${rowY(kids.length - 1) - r}`} />
                      {kids.map((kid, k) => (
                        <path key={kid.value ?? k} className="branched-menu__base" d={branch(k)} />
                      ))}
                      {kids.map((kid, k) => {
                        const kidVal = kid.value ?? (typeof kid.label === 'string' ? kid.label : String(k))
                        const len = length(k)
                        return (
                          <path
                            key={kidVal}
                            className="branched-menu__reach"
                            d={reach(k)}
                            style={{
                              strokeDasharray: len,
                              strokeDashoffset: kidVal === active ? 0 : len,
                            }}
                          />
                        )
                      })}
                    </svg>
                    {kids.map((kid, k) => {
                      const kidVal = kid.value ?? (typeof kid.label === 'string' ? kid.label : String(k))
                      const kidActive = kidVal === active
                      return (
                        <button
                          key={kidVal}
                          type="button"
                          className="branched-menu__item"
                          title={kid.title}
                          aria-current={kidActive ? 'true' : undefined}
                          data-active={kidActive ? '' : undefined}
                          tabIndex={isOpen ? 0 : -1}
                          onClick={() => select(kidVal, kid)}
                        >
                          {kid.icon ? (
                            <span className="branched-menu__icon" aria-hidden="true">
                              {renderIcon(kid.icon)}
                            </span>
                          ) : null}
                          <span className="branched-menu__label flex-1">{kid.label}</span>
                          {kid.badge ? <span className="shrink-0">{kid.badge}</span> : null}
                        </button>
                      )
                    })}
                  </div>
                </div>
              </div>
            ) : null}
          </div>
        )
      })}
    </nav>
  )
}

export default BranchedMenu

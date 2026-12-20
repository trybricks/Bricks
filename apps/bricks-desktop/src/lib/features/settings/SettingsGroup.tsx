import { useId, type ReactNode } from 'react'
import { cn } from '$lib/utils'

export interface SettingsGroupProps {
  /** Visible heading; also names the group for assistive technology. */
  title: string
  description?: string
  className?: string
  /** A small control at the right of the title (an icon button). */
  action?: ReactNode
  children: ReactNode
}

export function SettingsGroup({
  title,
  description,
  className,
  action,
  children,
}: SettingsGroupProps) {
  const headingId = useId()

  return (
    <section aria-labelledby={headingId} className={cn('flex flex-col gap-2.5', className)}>
      <div className="flex flex-col gap-0.5 px-1">
        <div className="flex min-h-6 items-center justify-between gap-2">
          <h3 id={headingId} className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
            {title}
          </h3>
          {action}
        </div>
        {description && (
          <p className="text-xs text-pretty text-muted-foreground/85">{description}</p>
        )}
      </div>
      <div className="flex flex-col divide-y divide-border-subtle/70 overflow-hidden rounded-2xl border border-border bg-card/75 text-foreground shadow-xs">
        {children}
      </div>
    </section>
  )
}

export default SettingsGroup

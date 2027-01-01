// Native OS file manager icon and reveal button (Finder on macOS, File Explorer on Windows),
// styled to match ZCode's compact bordered Finder action button without the editor dropdown.
import { useEffect, useState, type ComponentProps } from 'react'
import { FolderOpenIcon } from 'lucide-react'
import { Button } from '$lib/components/ui/button'
import { t, useLanguage } from '$lib/i18n/i18n'
import { fileManagerIcon } from '$lib/ipc/client'
import { useApp } from '$lib/state/app'
import { cn } from '$lib/utils'

let cachedIconUrl: string | null | undefined
let inflightIconRequest: Promise<string | null> | null = null

function canInvokeTauri(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window
}

function loadFileManagerIcon(): Promise<string | null> {
  if (cachedIconUrl !== undefined) return Promise.resolve(cachedIconUrl)
  if (!canInvokeTauri()) return Promise.resolve(null)
  if (!inflightIconRequest) {
    inflightIconRequest = fileManagerIcon()
      .then((url) => {
        const cleaned = url?.trim() ? url.trim() : null
        cachedIconUrl = cleaned
        return cleaned
      })
      .catch(() => null)
      .finally(() => {
        inflightIconRequest = null
      })
  }
  return inflightIconRequest
}

/** True when the desktop app is running on Windows. */
export function isWindowsPlatform(platform?: string | null): boolean {
  if (platform) return platform.toLowerCase().includes('win')
  if (typeof navigator !== 'undefined') return /windows/i.test(navigator.userAgent)
  return false
}

export function fileManagerRevealTitle(platform?: string | null): string {
  return isWindowsPlatform(platform)
    ? t('conversation.showInTheExplorer2')
    : t('conversation.showInTheFinder2')
}

export function fileManagerRevealLabel(name?: string | null, platform?: string | null): string {
  if (!name) return fileManagerRevealTitle(platform)
  return isWindowsPlatform(platform)
    ? t('conversation.showInTheExplorer', { name })
    : t('conversation.showInTheFinder', { name })
}

export function useFileManagerIcon(): string | null {
  const [iconUrl, setIconUrl] = useState<string | null>(() => cachedIconUrl ?? null)

  useEffect(() => {
    if (cachedIconUrl !== undefined) {
      setIconUrl(cachedIconUrl)
      return
    }
    let cancelled = false
    void loadFileManagerIcon().then((url) => {
      if (!cancelled) setIconUrl(url)
    })
    return () => {
      cancelled = true
    }
  }, [])

  return iconUrl
}

export interface FileManagerIconProps {
  compact?: boolean
  className?: string
}

export function FileManagerIcon({ compact = false, className }: FileManagerIconProps) {
  const platform = useApp((s) => s.info?.platform)
  const iconUrl = useFileManagerIcon()
  const [failedUrl, setFailedUrl] = useState<string | null>(null)

  const windows = isWindowsPlatform(platform)
  // Match ZCode's platform sizing: Windows Explorer icons fill more of their
  // bounding box than macOS Finder icons.
  const imgSizeClass = compact
    ? windows
      ? 'size-3.5'
      : 'size-4'
    : windows
      ? 'size-4'
      : 'size-5'

  if (iconUrl && failedUrl !== iconUrl) {
    return (
      <img
        src={iconUrl}
        alt=""
        aria-hidden="true"
        draggable={false}
        decoding="async"
        data-slot="file-manager-icon"
        onError={() => setFailedUrl(iconUrl)}
        className={cn(imgSizeClass, 'shrink-0 object-contain', className)}
      />
    )
  }

  return (
    <FolderOpenIcon
      aria-hidden="true"
      data-slot="file-manager-icon-fallback"
      className={cn(compact ? 'size-3.5' : 'size-4', 'shrink-0 text-muted-foreground', className)}
    />
  )
}

export interface FileManagerButtonProps
  extends Omit<ComponentProps<typeof Button>, 'variant' | 'size' | 'children'> {
  /** Optional item name for the accessible label, e.g. "calcul.ts". */
  targetName?: string | null
  /** Compact 24px button for dense inline rows; default is ZCode's 28px card button. */
  compact?: boolean
  /** Render as a borderless ghost icon button. */
  borderless?: boolean
}

export function FileManagerButton({
  targetName,
  compact = false,
  borderless = false,
  className,
  title,
  'aria-label': ariaLabel,
  ...props
}: FileManagerButtonProps) {
  useLanguage()
  const platform = useApp((s) => s.info?.platform)
  const resolvedTitle = title ?? fileManagerRevealTitle(platform)
  const resolvedAriaLabel = ariaLabel ?? fileManagerRevealLabel(targetName, platform)

  return (
    <Button
      type="button"
      variant={borderless ? 'ghost' : 'outline'}
      size={compact ? 'icon-xs' : 'icon-sm'}
      title={resolvedTitle}
      aria-label={resolvedAriaLabel}
      className={cn(
        borderless
          ? compact
            ? 'size-6 rounded-md p-0 text-muted-foreground shadow-none hover:bg-element-hover hover:text-foreground'
            : 'size-7 rounded-lg p-0 text-muted-foreground shadow-none hover:bg-element-hover hover:text-foreground'
          : compact
            ? 'size-6 rounded-md border-border bg-background p-0 shadow-none hover:bg-element-hover'
            : 'size-7 rounded-lg border-border bg-background p-0 shadow-none hover:bg-element-hover',
        className,
      )}
      {...props}
    >
      <FileManagerIcon compact={compact} />
    </Button>
  )
}

export default FileManagerButton

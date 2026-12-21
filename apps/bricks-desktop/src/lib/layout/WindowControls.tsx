// Native-style Windows window controls (minimize, maximize/restore, close)
// rendered inside the custom frameless TopBar on Windows.

import { useEffect, useState } from 'react'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { CopyIcon, MinusIcon, SquareIcon, XIcon } from 'lucide-react'
import { Button } from '$lib/components/ui/button'
import { t, useLanguage } from '$lib/i18n/i18n'

import { cn } from '$lib/utils'

export interface WindowControlsProps {
  /** Shows a subtle left divider separating window controls from panel toggles. */
  divider?: boolean
}

export function WindowControls({ divider = false }: WindowControlsProps = {}) {
  useLanguage()
  const [maximized, setMaximized] = useState(false)

  useEffect(() => {
    let disposed = false
    let unlisten: (() => void) | undefined
    try {
      const appWindow = getCurrentWindow()
      const sync = () => {
        appWindow.isMaximized().then(
          (value) => {
            if (!disposed) setMaximized(value)
          },
          () => {},
        )
      }
      sync()
      void appWindow.onResized(sync).then(
        (fn) => {
          if (disposed) fn()
          else unlisten = fn
        },
        () => {},
      )
    } catch {
      // No-op outside Tauri.
    }
    return () => {
      disposed = true
      unlisten?.()
    }
  }, [])

  const minimize = () => {
    try {
      void getCurrentWindow().minimize().catch(() => {})
    } catch {
      // No-op outside Tauri.
    }
  }

  const toggleMaximize = () => {
    try {
      void getCurrentWindow().toggleMaximize().catch(() => {})
    } catch {
      // No-op outside Tauri.
    }
  }

  const close = () => {
    try {
      void getCurrentWindow().close().catch(() => {})
    } catch {
      // No-op outside Tauri.
    }
  }

  return (
    <div
      className={cn(
        'flex shrink-0 items-center gap-0.5',
        divider && 'ml-1 border-l border-border/50 pl-1.5',
      )}
    >
      <Button
        type="button"
        variant="ghost"
        size="icon-sm"
        className="text-muted-foreground hover:text-foreground"
        aria-label={t('layout.minimizeWindow')}
        title={t('layout.minimizeWindow')}
        onClick={minimize}
      >
        <MinusIcon className="size-3.5" aria-hidden="true" />
      </Button>
      <Button
        type="button"
        variant="ghost"
        size="icon-sm"
        className="text-muted-foreground hover:text-foreground"
        aria-label={maximized ? t('layout.restoreWindow') : t('layout.maximizeWindow')}
        title={maximized ? t('layout.restoreWindow') : t('layout.maximizeWindow')}
        onClick={toggleMaximize}
      >
        {maximized ? (
          <CopyIcon className="size-3" aria-hidden="true" />
        ) : (
          <SquareIcon className="size-3" aria-hidden="true" />
        )}
      </Button>
      <Button
        type="button"
        variant="ghost"
        size="icon-sm"
        className="text-muted-foreground hover:bg-destructive hover:text-destructive-foreground"
        aria-label={t('layout.closeWindow')}
        title={t('layout.closeWindow')}
        onClick={close}
      >
        <XIcon className="size-3.5" aria-hidden="true" />
      </Button>
    </div>
  )
}

export default WindowControls

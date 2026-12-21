import { useRef } from 'react'
import { cn } from '$lib/utils'
import { t, useLanguage } from '$lib/i18n/i18n'
import { open } from '@tauri-apps/api/dialog'
import { buttonVariants } from '$lib/components/ui/button'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '$lib/components/ui/dropdown-menu'
import { errorMessage } from '$lib/ipc/client'
import {
  AtSignIcon,
  FileIcon,
  FolderIcon,
  GlobeIcon,
  PlusIcon,
  SlashIcon,
  SparklesIcon,
} from 'lucide-react'

export interface AttachMenuProps {
  disabled?: boolean
  onPick: (paths: string[], kind: 'file' | 'folder') => void
  onError: (message: string) => void
  /** Inserts `/browser ` in the composer and focuses the editor. */
  onBrowser?: () => void
  /** Inserts a trigger token (`@` or `/`) in the composer and focuses the editor. */
  onInsertToken?: (token: '@' | '/') => void
  /** Opens the skills picker or inserts `/skill`. */
  onOpenSkills?: () => void
}

export function AttachMenu({
  disabled = false,
  onPick,
  onError,
  onBrowser,
  onInsertToken,
  onOpenSkills,
}: AttachMenuProps) {
  useLanguage()
  /** Set when an editor-focused action was chosen: the menu must not return focus to `+`. */
  const suppressFocusReturnRef = useRef(false)

  /** Native picker (several items at once); the paths are real file-system paths. */
  async function pick(kind: 'file' | 'folder') {
    try {
      const folder = kind === 'folder'
      const picked = await open({
        multiple: true,
        directory: folder,
        title: folder ? t('composer.chooseFolders') : t('composer.chooseFiles'),
      })
      const paths = picked === null ? [] : Array.isArray(picked) ? picked : [picked]
      if (paths.length > 0) onPick(paths, kind)
    } catch (e) {
      onError(errorMessage(e))
    }
  }

  function askBrowser() {
    suppressFocusReturnRef.current = true
    onBrowser?.()
  }

  function triggerToken(token: '@' | '/') {
    suppressFocusReturnRef.current = true
    onInsertToken?.(token)
  }

  function triggerSkills() {
    suppressFocusReturnRef.current = true
    onOpenSkills?.()
  }

  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        className={cn(
          buttonVariants({ variant: 'ghost', size: 'icon-compact' }),
          'rounded-full border border-border bg-card text-muted-foreground hover:bg-element-hover hover:text-foreground data-[state=open]:border-border-strong data-[state=open]:bg-element-selected',
        )}
        disabled={disabled}
        aria-label={t('composer.attachAFileOrFolder')}
        title={t('composer.moreActions')}
      >
        <PlusIcon aria-hidden="true" />
      </DropdownMenuTrigger>
      <DropdownMenuContent
        align="start"
        side="top"
        sideOffset={8}
        className="min-w-44 rounded-xl p-1 shadow-float"
        onCloseAutoFocus={(event) => {
          if (!suppressFocusReturnRef.current) return
          suppressFocusReturnRef.current = false
          event.preventDefault()
        }}
      >
        <DropdownMenuItem
          className="h-7 gap-2 rounded-md px-2 text-xs"
          onSelect={() => void pick('file')}
        >
          <FileIcon className="size-3.5 text-muted-foreground" aria-hidden="true" />
          {t('composer.files')}
        </DropdownMenuItem>
        <DropdownMenuItem
          className="h-7 gap-2 rounded-md px-2 text-xs"
          onSelect={() => void pick('folder')}
        >
          <FolderIcon className="size-3.5 text-muted-foreground" aria-hidden="true" />
          {t('composer.folder')}
        </DropdownMenuItem>
        <DropdownMenuItem
          className="h-7 gap-2 rounded-md px-2 text-xs"
          onSelect={askBrowser}
        >
          <GlobeIcon className="size-3.5 text-muted-foreground" aria-hidden="true" />
          {t('common.browser')}
        </DropdownMenuItem>
        {onInsertToken && (
          <DropdownMenuItem
            className="h-7 gap-2 rounded-md px-2 text-xs"
            onSelect={() => triggerToken('@')}
          >
            <AtSignIcon className="size-3.5 text-muted-foreground" aria-hidden="true" />
            {t('composer.mentionFile')}
          </DropdownMenuItem>
        )}
        {onOpenSkills && (
          <DropdownMenuItem
            className="h-7 gap-2 rounded-md px-2 text-xs"
            onSelect={triggerSkills}
          >
            <SparklesIcon className="size-3.5 text-muted-foreground" aria-hidden="true" />
            {t('composer.useSkill')}
          </DropdownMenuItem>
        )}
        {onInsertToken && (
          <DropdownMenuItem
            className="h-7 gap-2 rounded-md px-2 text-xs"
            onSelect={() => triggerToken('/')}
          >
            <SlashIcon className="size-3.5 text-muted-foreground" aria-hidden="true" />
            {t('composer.runCommand')}
          </DropdownMenuItem>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

export default AttachMenu

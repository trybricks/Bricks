// Confirmation when quitting or closing while runs or open terminals are active:
// lists any conversations with a run in progress and notes open terminals, then
// closes the application through the native command.
import { useState } from 'react'
import { t, useLanguage } from '$lib/i18n/i18n'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from '$lib/components/ui/alert-dialog'
import { appQuit } from '$lib/ipc/client'
import { app, type QuitPrompt } from '$lib/state/app'

export interface QuitDialogProps {
  /** Active runs and/or open terminals blocking quit; `null` when closed. */
  prompt: QuitPrompt | null
  onClose: () => void
}

export function QuitDialog({ prompt, onClose }: QuitDialogProps) {
  useLanguage()
  const [quitting, setQuitting] = useState(false)

  const runs = prompt?.runs ?? []
  const activeTerminals = prompt?.activeTerminals ?? 0
  const updating = prompt?.updating ?? false

  const description = updating
    ? t('commands.anUpdateIsInstalling')
    : runs.length > 0 && activeTerminals > 0
      ? t('commands.aGenerationAndTerminalsAreOpen', { count: activeTerminals })
      : runs.length > 0
        ? t('commands.aGenerationIsRunningInThese')
        : activeTerminals > 0
          ? t('commands.activeTerminalsAreOpen', { count: activeTerminals })
          : ''

  async function quit() {
    if (quitting) return
    setQuitting(true)
    try {
      await appQuit()
    } catch (e) {
      app.fail(e)
      onClose()
    } finally {
      setQuitting(false)
    }
  }

  return (
    <AlertDialog
      open={prompt !== null}
      onOpenChange={(open) => {
        if (!open && !quitting) onClose()
      }}
    >
      <AlertDialogContent className="gap-0 overflow-hidden p-0 data-[size=default]:sm:max-w-sm">
        <AlertDialogHeader className="place-items-start gap-1.5 px-5 py-4 text-left">
          <AlertDialogTitle>{t('commands.quitBricks')}</AlertDialogTitle>
          <AlertDialogDescription className={description ? 'text-xs text-pretty' : 'sr-only'}>
            {description || t('commands.quitBricks')}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter className="border-t border-border-subtle px-5 py-3">
          <AlertDialogCancel size="compact" disabled={quitting}>
            {t('commands.stay')}
          </AlertDialogCancel>
          {!updating && (
            <AlertDialogAction size="compact" disabled={quitting} onClick={() => void quit()}>
              {t('commands.quit')}
            </AlertDialogAction>
          )}
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}

export default QuitDialog

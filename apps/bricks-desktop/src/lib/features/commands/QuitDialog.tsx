// Native OS confirmation when quitting or closing while runs, open terminals,
// or an update installation are active. Uses CTauri v3's native dialog API
// (`confirm` / `message` from `@tauri-apps/api/dialog`).
import { useEffect, useRef } from 'react'
import { confirm, message } from '@tauri-apps/api/dialog'
import { t, useLanguage } from '$lib/i18n/i18n'
import { appQuit } from '$lib/ipc/client'
import { app, type QuitPrompt } from '$lib/state/app'

export interface QuitDialogProps {
  /** Active runs and/or open terminals blocking quit; `null` when closed. */
  prompt: QuitPrompt | null
  onClose: () => void
}

function quitDescription(prompt: QuitPrompt): string {
  const { runs, activeTerminals, updating } = prompt
  if (updating) return t('commands.anUpdateIsInstalling')
  if (runs.length > 0 && activeTerminals > 0) {
    return t('commands.aGenerationAndTerminalsAreOpen', { count: activeTerminals })
  }
  if (runs.length > 0) return t('commands.aGenerationIsRunningInThese')
  if (activeTerminals > 0) return t('commands.activeTerminalsAreOpen', { count: activeTerminals })
  return ''
}

export function QuitDialog({ prompt, onClose }: QuitDialogProps) {
  useLanguage()
  const showingRef = useRef<QuitPrompt | null>(null)
  const onCloseRef = useRef(onClose)
  onCloseRef.current = onClose

  useEffect(() => {
    if (!prompt) {
      showingRef.current = null
      return
    }
    if (showingRef.current === prompt) return
    showingRef.current = prompt

    let cancelled = false
    const title = t('commands.quitBricks')
    const description = quitDescription(prompt) || title

    async function showNativePrompt(currentPrompt: QuitPrompt) {
      try {
        if (currentPrompt.updating) {
          await message(description, {
            title,
            kind: 'warning',
            okLabel: t('commands.stay'),
          })
          return
        }

        const shouldQuit = await confirm(description, {
          title,
          kind: 'warning',
          okLabel: t('commands.quit'),
          cancelLabel: t('commands.stay'),
        })
        if (shouldQuit) {
          await appQuit()
        }
      } catch (e) {
        app.fail(e)
      } finally {
        if (!cancelled) {
          showingRef.current = null
          onCloseRef.current()
        }
      }
    }

    void showNativePrompt(prompt)

    return () => {
      cancelled = true
      if (showingRef.current === prompt) showingRef.current = null
    }
  }, [prompt])

  return null
}

export default QuitDialog

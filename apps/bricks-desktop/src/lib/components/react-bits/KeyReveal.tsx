import * as React from 'react'
import { motion, useReducedMotion } from 'motion/react'
import { Check, Copy, Eye, EyeOff } from 'lucide-react'
import { t, useLanguage } from '$lib/i18n/i18n'
import { cn } from '$lib/utils'
import './KeyReveal.css'

export type KeyRevealMode = 'toggle' | 'hold'

export interface KeyRevealProps
  extends Omit<React.InputHTMLAttributes<HTMLInputElement>, 'type' | 'prefix'> {
  revealMode?: KeyRevealMode
  hideAfter?: number
  prefix?: React.ReactNode
  suffix?: React.ReactNode
  copyable?: boolean
  revealed?: boolean
  defaultRevealed?: boolean
  onRevealedChange?: (revealed: boolean) => void
  containerClassName?: string
}

export const KeyReveal = React.forwardRef<HTMLInputElement, KeyRevealProps>(function KeyReveal(
  {
    revealMode = 'toggle',
    hideAfter = 0,
    prefix,
    suffix,
    copyable = false,
    revealed: revealedProp,
    defaultRevealed = false,
    onRevealedChange,
    disabled = false,
    value,
    className,
    containerClassName,
    autoComplete = 'off',
    spellCheck = false,
    'aria-invalid': ariaInvalid,
    ...inputProps
  },
  ref,
) {
  useLanguage()
  const prefersReducedMotion = useReducedMotion()
  const isControlled = revealedProp !== undefined
  const [uncontrolledRevealed, setUncontrolledRevealed] = React.useState(defaultRevealed)
  const revealed = isControlled ? revealedProp : uncontrolledRevealed
  const [copied, setCopied] = React.useState(false)
  const hideTimerRef = React.useRef<number | null>(null)
  const copyTimerRef = React.useRef<number | null>(null)
  const inputRef = React.useRef<HTMLInputElement | null>(null)

  const setRefs = React.useCallback(
    (node: HTMLInputElement | null) => {
      inputRef.current = node
      if (typeof ref === 'function') ref(node)
      else if (ref) ref.current = node
    },
    [ref],
  )

  const clearHideTimer = React.useCallback(() => {
    if (hideTimerRef.current !== null) {
      window.clearTimeout(hideTimerRef.current)
      hideTimerRef.current = null
    }
  }, [])

  const setRevealed = React.useCallback(
    (next: boolean) => {
      clearHideTimer()
      if (!isControlled) setUncontrolledRevealed(next)
      onRevealedChange?.(next)
    },
    [clearHideTimer, isControlled, onRevealedChange],
  )

  React.useEffect(() => {
    if (!revealed || hideAfter <= 0 || revealMode !== 'toggle') {
      clearHideTimer()
      return
    }
    hideTimerRef.current = window.setTimeout(() => {
      setRevealed(false)
    }, hideAfter)
    return clearHideTimer
  }, [revealed, hideAfter, revealMode, clearHideTimer, setRevealed])

  React.useEffect(() => {
    return () => {
      clearHideTimer()
      if (copyTimerRef.current !== null) window.clearTimeout(copyTimerRef.current)
    }
  }, [clearHideTimer])

  const handleCopy = React.useCallback(async () => {
    const raw =
      typeof value === 'string'
        ? value
        : typeof value === 'number'
          ? String(value)
          : inputRef.current?.value ?? ''
    if (!raw || disabled) return
    try {
      await navigator.clipboard.writeText(raw)
      setCopied(true)
      if (copyTimerRef.current !== null) window.clearTimeout(copyTimerRef.current)
      copyTimerRef.current = window.setTimeout(() => setCopied(false), 1600)
    } catch {
      // Clipboard may be unavailable in restricted contexts.
    }
  }, [value, disabled])

  const currentValue =
    typeof value === 'string' ? value : typeof value === 'number' ? String(value) : ''
  const isInvalid = ariaInvalid === true || ariaInvalid === 'true'
  const showProgress = revealed && hideAfter > 0 && revealMode === 'toggle' && !prefersReducedMotion

  const tapMotion = prefersReducedMotion ? undefined : { scale: 0.9 }

  return (
    <div
      data-slot="key-reveal"
      data-revealed={revealed ? 'true' : undefined}
      data-invalid={isInvalid ? 'true' : undefined}
      data-disabled={disabled ? 'true' : undefined}
      className={cn('key-reveal', containerClassName)}
    >
      {prefix ? (
        <span className="key-reveal-affix key-reveal-prefix" aria-hidden="true">
          {prefix}
        </span>
      ) : null}

      <input
        ref={setRefs}
        data-slot="password-input-input"
        type={revealed ? 'text' : 'password'}
        value={value}
        disabled={disabled}
        autoComplete={autoComplete}
        autoCapitalize="off"
        autoCorrect="off"
        spellCheck={spellCheck}
        aria-invalid={ariaInvalid}
        className={cn('key-reveal-input', !revealed && 'text-muted-foreground', className)}
        {...inputProps}
      />

      {suffix ? (
        <span className="key-reveal-affix key-reveal-suffix" aria-hidden="true">
          {suffix}
        </span>
      ) : null}

      <div className="key-reveal-actions">
        {copyable ? (
          <motion.button
            type="button"
            data-slot="key-reveal-copy"
            className={cn('key-reveal-action', copied && 'key-reveal-action-copied')}
            aria-label={copied ? t('common.copied') : t('common.copy')}
            disabled={disabled || !currentValue}
            whileTap={disabled || !currentValue ? undefined : tapMotion}
            onClick={() => void handleCopy()}
          >
            <span key={copied ? 'check' : 'copy'} className="key-reveal-icon">
              {copied ? <Check size={14} aria-hidden="true" /> : <Copy size={14} aria-hidden="true" />}
            </span>
          </motion.button>
        ) : null}

        <motion.button
          type="button"
          data-slot="password-input-trigger"
          className="key-reveal-action"
          aria-label={revealed ? t('settings.hideKey') : t('settings.showKey')}
          aria-pressed={revealed}
          disabled={disabled}
          whileTap={disabled ? undefined : tapMotion}
          onClick={
            revealMode === 'toggle'
              ? () => setRevealed(!revealed)
              : undefined
          }
          onPointerDown={
            revealMode === 'hold'
              ? () => {
                  if (!disabled) setRevealed(true)
                }
              : undefined
          }
          onPointerUp={
            revealMode === 'hold'
              ? () => setRevealed(false)
              : undefined
          }
          onPointerLeave={
            revealMode === 'hold'
              ? () => setRevealed(false)
              : undefined
          }
          onPointerCancel={
            revealMode === 'hold'
              ? () => setRevealed(false)
              : undefined
          }
          onKeyDown={
            revealMode === 'hold'
              ? (event) => {
                  if ((event.key === ' ' || event.key === 'Enter') && !event.repeat && !disabled) {
                    event.preventDefault()
                    setRevealed(true)
                  }
                }
              : undefined
          }
          onKeyUp={
            revealMode === 'hold'
              ? (event) => {
                  if (event.key === ' ' || event.key === 'Enter') {
                    event.preventDefault()
                    setRevealed(false)
                  }
                }
              : undefined
          }
        >
          <span key={revealed ? 'hide' : 'show'} className="key-reveal-icon">
            {revealed ? <EyeOff size={14} aria-hidden="true" /> : <Eye size={14} aria-hidden="true" />}
          </span>
        </motion.button>
      </div>

      {showProgress ? (
        <span
          key={`timer-${hideAfter}`}
          aria-hidden="true"
          className="key-reveal-progress"
          style={{ animationDuration: `${hideAfter}ms` }}
        />
      ) : null}
    </div>
  )
})

export default KeyReveal

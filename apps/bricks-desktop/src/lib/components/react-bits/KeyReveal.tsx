import * as React from 'react'
import { AnimatePresence, motion, useReducedMotion } from 'motion/react'
import { Check, Copy, Eye, EyeOff, KeyRound, Pencil, X } from 'lucide-react'
import { t, useLanguage } from '$lib/i18n/i18n'
import { cn } from '$lib/utils'
import './KeyReveal.css'

export type KeyRevealMode = 'hold' | 'toggle'

type CopyStatus = '' | 'copied' | 'failed'

const MAX_MASKED_CELLS = 24

export interface KeyRevealProps {
  /** Secret text to mask and optionally edit. */
  value?: string
  /** Accessible label for the field and buttons. */
  label?: string
  /** Hold with pointer/Enter/Space or toggle for a timed reveal. */
  mode?: KeyRevealMode
  /** Alias for `mode` kept for compatibility with existing callers. */
  revealMode?: KeyRevealMode
  /** Maximum time in milliseconds to keep characters visible. */
  hideAfter?: number
  /** Number of leading characters kept visible while masked. */
  prefix?: number
  /** Number of trailing characters kept visible while masked (at least one stays masked). */
  suffix?: number
  /** Show the key icon beside the value. */
  showIcon?: boolean
  /** Allow copying the full value while masked. */
  copyable?: boolean
  /** Mask the value and disable actions. */
  disabled?: boolean
  /** Optional root background override. */
  background?: string
  /** Optional text/icon color override. */
  color?: string
  /** Optional accent color override (key tint, countdown stroke, confirmation). */
  accent?: string
  /** Width of the control (number in px or CSS length like '100%'). */
  width?: number | string
  /** Corner radius in pixels. */
  radius?: number
  /** Delay between masked characters in milliseconds (capped at 300ms total). */
  stagger?: number
  /** Extra classes for the root element. */
  className?: string
  /** Called after clipboard copy succeeds. */
  onCopy?: () => void
  /** Called if clipboard access fails. */
  onCopyError?: (error: unknown) => void
  /** Controlled reveal state (optional). */
  revealed?: boolean
  /** Called when reveal state changes (optional). */
  onRevealedChange?: (revealed: boolean) => void
  /** Optional input ID (used for `<label htmlFor>` linkage and edit input). */
  id?: string
  /** Placeholder shown when editable and empty. */
  placeholder?: string
  /** Enables inline editing inside the KeyReveal pill when provided. */
  onChange?: React.ChangeEventHandler<HTMLInputElement>
  /** Forwarded to the inline input on blur. */
  onBlur?: React.FocusEventHandler<HTMLInputElement>
  /** Forwarded to the inline input on keydown. */
  onKeyDown?: React.KeyboardEventHandler<HTMLInputElement>
  'aria-invalid'?: boolean | 'true' | 'false'
  'aria-describedby'?: string
  autoComplete?: string
  spellCheck?: boolean
}

export const KeyReveal = React.forwardRef<HTMLInputElement, KeyRevealProps>(function KeyReveal(
  {
    value = '',
    label,
    mode,
    revealMode,
    hideAfter = 5000,
    prefix = 3,
    suffix = 4,
    showIcon = true,
    copyable = true,
    disabled = false,
    background,
    color,
    accent,
    width = 352,
    radius = 18,
    stagger = 16,
    className,
    onCopy,
    onCopyError,
    revealed: revealedProp,
    onRevealedChange,
    id,
    placeholder,
    onChange,
    onBlur,
    onKeyDown,
    'aria-invalid': ariaInvalid,
    'aria-describedby': ariaDescribedBy,
    autoComplete = 'off',
    spellCheck = false,
  },
  ref,
) {
  useLanguage()
  const reduce = useReducedMotion()
  const activeMode: KeyRevealMode = mode ?? revealMode ?? 'hold'
  const editable = Boolean(onChange)
  const resolvedLabel = label ?? t('settings.apiKey')

  const [exposedValue, setExposedValue] = React.useState<string | null>(null)
  const [editing, setEditing] = React.useState(false)
  const [copyStatus, setCopyStatus] = React.useState<CopyStatus>('')
  const keyRef = React.useRef<string | null>(null)
  const pointerRef = React.useRef<number | null>(null)
  const copiesRef = React.useRef({ serial: 0 })
  const inputRef = React.useRef<HTMLInputElement | null>(null)

  const setInputRefs = React.useCallback(
    (node: HTMLInputElement | null) => {
      inputRef.current = node
      if (typeof ref === 'function') ref(node)
      else if (ref) ref.current = node
    },
    [ref],
  )

  const isControlled = revealedProp !== undefined
  const isEmpty = !value
  const showInput = editable && (editing || isEmpty)
  const locked = disabled || (!editable && isEmpty)
  const actionDisabled = disabled || isEmpty
  const visible = (isControlled ? Boolean(revealedProp) : exposedValue === value) && !actionDisabled
  const isInvalid = ariaInvalid === true || ariaInvalid === 'true'

  const setRevealed = React.useCallback(
    (next: boolean) => {
      if (!next) {
        keyRef.current = null
        pointerRef.current = null
      }
      if (!isControlled) {
        setExposedValue(next ? value : null)
      }
      onRevealedChange?.(next)
    },
    [isControlled, onRevealedChange, value],
  )

  const hide = React.useCallback(() => {
    setRevealed(false)
  }, [setRevealed])

  React.useEffect(() => {
    hide()
    setCopyStatus('')
    const requests = copiesRef.current
    window.addEventListener('blur', hide)
    document.addEventListener('visibilitychange', hide)
    return () => {
      requests.serial += 1
      window.removeEventListener('blur', hide)
      document.removeEventListener('visibilitychange', hide)
    }
    // Reset exposure when value, mode, or lock state changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [value, activeMode, locked])

  React.useEffect(() => {
    if (!visible) return
    const timer = window.setTimeout(hide, Math.max(300, hideAfter))
    const onEscape = (event: KeyboardEvent) => {
      if (event.key === 'Escape') hide()
    }
    window.addEventListener('keydown', onEscape)
    return () => {
      window.clearTimeout(timer)
      window.removeEventListener('keydown', onEscape)
    }
  }, [visible, hideAfter, hide])

  React.useEffect(() => {
    if (!copyStatus) return
    const timer = window.setTimeout(() => setCopyStatus(''), 1400)
    return () => window.clearTimeout(timer)
  }, [copyStatus])

  React.useEffect(() => {
    if (editing && inputRef.current) {
      inputRef.current.focus()
      const endPos = inputRef.current.value.length
      inputRef.current.setSelectionRange(endPos, endPos)
    }
  }, [editing])

  const handleCopy = async () => {
    if (actionDisabled) return
    const request = ++copiesRef.current.serial
    setCopyStatus('')
    try {
      await navigator.clipboard.writeText(value)
    } catch (error) {
      if (copiesRef.current.serial === request) {
        setCopyStatus('failed')
        onCopyError?.(error)
      }
      return
    }
    if (copiesRef.current.serial === request) {
      setCopyStatus('copied')
      onCopy?.()
    }
  }

  const startEditing = () => {
    if (!editable || disabled) return
    setEditing(true)
  }

  const chars = Array.from(value)
  const start = Math.min(Math.max(0, Math.floor(prefix)), Math.max(0, chars.length - 1))
  const end = Math.max(start + 1, chars.length - Math.max(0, Math.floor(suffix)))
  const secretCount = Math.max(0, end - start)
  const renderChars = React.useMemo(() => {
    if (visible || secretCount <= MAX_MASKED_CELLS) {
      return chars.map((char, i) => ({ char, secret: i >= start && i < end, idx: i - start }))
    }
    const items: Array<{ char: string; secret: boolean; idx: number }> = []
    for (let i = 0; i < start; i++) items.push({ char: chars[i], secret: false, idx: 0 })
    for (let i = 0; i < MAX_MASKED_CELLS; i++) items.push({ char: '•', secret: true, idx: i })
    for (let i = end; i < chars.length; i++) items.push({ char: chars[i], secret: false, idx: 0 })
    return items
  }, [chars, start, end, secretCount, visible])

  const feedbackText =
    copyStatus === 'copied'
      ? t('common.copied')
      : copyStatus === 'failed'
        ? t('common.failed')
        : ''
  const revealAriaLabel = visible ? t('settings.hideKey') : t('settings.showKey')

  const rootStyle: React.CSSProperties & Record<string, string | number | undefined> = {
    width,
    borderRadius: radius,
    background,
    color,
    '--kr-button': `${Math.max(6, radius - 7)}px`,
  }
  if (accent) {
    rootStyle['--kr-accent'] = accent
  }

  return (
    <div
      data-slot="key-reveal"
      data-revealed={visible ? 'true' : undefined}
      data-editing={showInput ? 'true' : undefined}
      data-invalid={isInvalid ? 'true' : undefined}
      data-disabled={locked ? 'true' : undefined}
      className={cn('key-reveal', className)}
      style={rootStyle}
    >
      {showIcon && (
        <motion.span
          aria-hidden="true"
          className="key-reveal__icon key-reveal__lead-icon"
          animate={{
            rotate: visible && !reduce ? -12 : 0,
            opacity: visible ? 1 : 0.62,
          }}
          transition={{ duration: reduce ? 0 : 0.18 }}
          style={{ color: visible ? 'var(--kr-accent)' : undefined }}
        >
          <KeyRound size={17} strokeWidth={1.85} />
        </motion.span>
      )}

      {showInput ? (
        <input
          ref={setInputRefs}
          id={id}
          data-slot="password-input-input"
          type={visible ? 'text' : 'password'}
          value={value}
          placeholder={placeholder ?? resolvedLabel}
          disabled={disabled}
          autoComplete={autoComplete}
          autoCapitalize="off"
          autoCorrect="off"
          spellCheck={spellCheck}
          aria-invalid={ariaInvalid}
          aria-describedby={ariaDescribedBy}
          className="key-reveal__input"
          onFocus={() => {
            if (editable && !disabled) setEditing(true)
          }}
          onChange={(event) => {
            if (editable && !editing) setEditing(true)
            onChange?.(event)
          }}
          onBlur={(event) => {
            onBlur?.(event)
            setEditing(false)
          }}
          onKeyDown={(event) => {
            onKeyDown?.(event)
            if (event.key === 'Enter' && !event.nativeEvent.isComposing) {
              setEditing(false)
            } else if (event.key === 'Escape') {
              event.preventDefault()
              setEditing(false)
            }
          }}
        />
      ) : editable ? (
        <button
          id={id}
          type="button"
          data-slot="key-reveal-value"
          className="key-reveal__text key-reveal__text-button"
          aria-label={`${resolvedLabel} — ${t('common.edit')}`}
          aria-invalid={ariaInvalid}
          aria-describedby={ariaDescribedBy}
          disabled={disabled}
          onClick={startEditing}
        >
          {renderChars.map((item, i) => {
            const delay = reduce ? 0 : Math.min(0.3, (item.idx * stagger) / 1000)
            return (
              <span className="key-reveal__cell" key={i}>
                {!item.secret ? (
                  item.char
                ) : visible ? (
                  <motion.span
                    key="digit"
                    className="key-reveal__digit"
                    initial={
                      reduce
                        ? false
                        : { opacity: 0, y: 7, filter: 'blur(3px)', color: 'var(--kr-accent)' }
                    }
                    animate={{ opacity: 1, y: 0, filter: 'blur(0px)', color: 'var(--kr-ink)' }}
                    transition={{ duration: reduce ? 0 : 0.21, delay, ease: [0.18, 0.85, 0.25, 1] }}
                  >
                    {item.char}
                  </motion.span>
                ) : (
                  <motion.span
                    className="key-reveal__dot"
                    key="dot"
                    initial={reduce ? false : { scale: 0.55 }}
                    animate={{ scale: 1 }}
                    transition={{ duration: reduce ? 0 : 0.15, delay: delay * 0.45 }}
                  />
                )}
              </span>
            )
          })}
        </button>
      ) : (
        <span className="key-reveal__text" aria-hidden="true">
          {renderChars.map((item, i) => {
            const delay = reduce ? 0 : Math.min(0.3, (item.idx * stagger) / 1000)
            return (
              <span className="key-reveal__cell" key={i}>
                {!item.secret ? (
                  item.char
                ) : visible ? (
                  <motion.span
                    key="digit"
                    className="key-reveal__digit"
                    initial={
                      reduce
                        ? false
                        : { opacity: 0, y: 7, filter: 'blur(3px)', color: 'var(--kr-accent)' }
                    }
                    animate={{ opacity: 1, y: 0, filter: 'blur(0px)', color: 'var(--kr-ink)' }}
                    transition={{ duration: reduce ? 0 : 0.21, delay, ease: [0.18, 0.85, 0.25, 1] }}
                  >
                    {item.char}
                  </motion.span>
                ) : (
                  <motion.span
                    className="key-reveal__dot"
                    key="dot"
                    initial={reduce ? false : { scale: 0.55 }}
                    animate={{ scale: 1 }}
                    transition={{ duration: reduce ? 0 : 0.15, delay: delay * 0.45 }}
                  />
                )}
              </span>
            )
          })}
        </span>
      )}

      <span className="key-reveal__sr">
        {visible ? `${resolvedLabel}: ${value}` : `${resolvedLabel} hidden`}
      </span>

      <div className="key-reveal__actions">
        {editable && !showInput && !disabled && (
          <button
            type="button"
            data-slot="key-reveal-edit"
            className="key-reveal__button"
            aria-label={t('common.edit')}
            onClick={startEditing}
          >
            <span className="key-reveal__icon">
              <Pencil size={15} strokeWidth={1.85} aria-hidden="true" />
            </span>
          </button>
        )}

        <button
          className="key-reveal__button"
          type="button"
          data-slot="password-input-trigger"
          aria-label={revealAriaLabel}
          aria-pressed={visible}
          disabled={actionDisabled}
          onMouseDown={(event) => {
            if (showInput) event.preventDefault()
          }}
          onPointerDown={(event) => {
            if (activeMode !== 'hold' || event.button !== 0 || !event.isPrimary || keyRef.current) {
              return
            }
            pointerRef.current = event.pointerId
            event.currentTarget.setPointerCapture?.(event.pointerId)
            setRevealed(true)
          }}
          onPointerUp={(event) => {
            if (pointerRef.current === event.pointerId) hide()
          }}
          onPointerCancel={hide}
          onLostPointerCapture={(event) => {
            if (pointerRef.current === event.pointerId) hide()
          }}
          onContextMenu={(event) => event.preventDefault()}
          onBlur={hide}
          onKeyDown={(event) => {
            if (activeMode !== 'hold' || (event.key !== ' ' && event.key !== 'Enter')) return
            event.preventDefault()
            if (!event.repeat && pointerRef.current === null) {
              keyRef.current = event.key
              setRevealed(true)
            }
          }}
          onKeyUp={(event) => {
            if (activeMode === 'hold' && (event.key === ' ' || event.key === 'Enter')) {
              event.preventDefault()
              if (keyRef.current === event.key) hide()
            }
          }}
          onClick={(event) => {
            if (activeMode === 'toggle' || event.detail === 0) {
              setRevealed(!visible)
            }
          }}
        >
          <AnimatePresence initial={false}>
            {visible && !reduce && (
              <motion.svg
                className="key-reveal__timer"
                aria-hidden="true"
                viewBox="0 0 36 36"
                initial={{ opacity: 0 }}
                animate={{ opacity: 1 }}
                exit={{ opacity: 0 }}
              >
                <motion.rect
                  x="1"
                  y="1"
                  width="34"
                  height="34"
                  rx={Math.max(5, Math.min(17, radius - 8))}
                  fill="none"
                  stroke="var(--kr-accent)"
                  strokeWidth="1.5"
                  initial={{ pathLength: 1 }}
                  animate={{ pathLength: 0 }}
                  transition={{ duration: Math.max(0.3, hideAfter / 1000), ease: 'linear' }}
                />
              </motion.svg>
            )}
          </AnimatePresence>
          <motion.span
            className="key-reveal__icon"
            key={String(visible)}
            initial={reduce ? false : { scale: 0.8 }}
            animate={{ scale: 1 }}
            transition={{ duration: reduce ? 0 : 0.16 }}
          >
            {visible ? (
              <EyeOff size={16} strokeWidth={1.85} aria-hidden="true" />
            ) : (
              <Eye size={16} strokeWidth={1.85} aria-hidden="true" />
            )}
          </motion.span>
        </button>

        {copyable && (
          <button
            type="button"
            data-slot="key-reveal-copy"
            className="key-reveal__button"
            disabled={actionDisabled}
            aria-label={copyStatus === 'copied' ? t('common.copied') : t('common.copy')}
            onMouseDown={(event) => {
              if (showInput) event.preventDefault()
            }}
            onClick={() => void handleCopy()}
          >
            <motion.span
              className="key-reveal__icon"
              key={copyStatus}
              initial={reduce ? false : { scale: 0.78, rotate: -12 }}
              animate={{ scale: 1, rotate: 0 }}
              transition={{ duration: reduce ? 0 : 0.18 }}
              style={{
                color:
                  copyStatus === 'copied'
                    ? 'var(--kr-accent)'
                    : copyStatus === 'failed'
                      ? 'var(--destructive)'
                      : undefined,
              }}
            >
              {copyStatus === 'copied' ? (
                <Check size={16} strokeWidth={1.9} aria-hidden="true" />
              ) : copyStatus === 'failed' ? (
                <X size={16} strokeWidth={1.9} aria-hidden="true" />
              ) : (
                <Copy size={15} strokeWidth={1.85} aria-hidden="true" />
              )}
            </motion.span>
          </button>
        )}
      </div>

      <span className="key-reveal__feedback" role="status">
        <AnimatePresence>
          {feedbackText && (
            <motion.span
              className="key-reveal__bubble"
              key={copyStatus}
              initial={{ opacity: 0, y: reduce ? 0 : 4 }}
              animate={{ opacity: 1, y: 0 }}
              exit={{ opacity: 0, y: reduce ? 0 : 4 }}
              transition={{ duration: reduce ? 0 : 0.15 }}
              style={background ? { background } : undefined}
            >
              {feedbackText}
            </motion.span>
          )}
        </AnimatePresence>
      </span>
    </div>
  )
})

export default KeyReveal

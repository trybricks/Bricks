import * as React from 'react'
import { motion, useReducedMotion } from 'motion/react'
import { cn } from '$lib/utils'
import './SquishSwitch.css'

export interface SquishSwitchProps
  extends Omit<React.ButtonHTMLAttributes<HTMLButtonElement>, 'onChange' | 'defaultChecked'> {
  checked?: boolean
  defaultChecked?: boolean
  onCheckedChange?: (checked: boolean) => void
  size?: 'sm' | 'default'
  required?: boolean
  value?: string
}

const TRACK_METRICS = {
  default: { travel: 16 },
  sm: { travel: 12 },
} as const

export const SquishSwitch = React.forwardRef<HTMLButtonElement, SquishSwitchProps>(
  function SquishSwitch(
    {
      checked: checkedProp,
      defaultChecked = false,
      onCheckedChange,
      disabled = false,
      size = 'default',
      className,
      onClick,
      onPointerDown,
      onPointerUp,
      onPointerLeave,
      onPointerCancel,
      name,
      value = 'on',
      required,
      type = 'button',
      ...props
    },
    ref,
  ) {
    const prefersReducedMotion = useReducedMotion()
    const isControlled = checkedProp !== undefined
    const [uncontrolled, setUncontrolled] = React.useState(defaultChecked)
    const checked = isControlled ? checkedProp : uncontrolled
    const [pressed, setPressed] = React.useState(false)

    const { travel } = TRACK_METRICS[size]

    const toggle = React.useCallback(() => {
      if (disabled) return
      const next = !checked
      if (!isControlled) setUncontrolled(next)
      onCheckedChange?.(next)
    }, [checked, disabled, isControlled, onCheckedChange])

    const spring = prefersReducedMotion
      ? { duration: 0 }
      : { type: 'spring' as const, stiffness: 520, damping: 28, mass: 0.7 }

    const pressScaleX = pressed && !disabled && !prefersReducedMotion ? 1.24 : 1
    const pressScaleY = pressed && !disabled && !prefersReducedMotion ? 0.88 : 1
    const originX = checked ? 1 : 0

    return (
      <>
        <button
          ref={ref}
          type={type}
          role="switch"
          aria-checked={checked}
          aria-required={required || undefined}
          data-slot="switch"
          data-state={checked ? 'checked' : 'unchecked'}
          data-size={size}
          data-disabled={disabled ? '' : undefined}
          disabled={disabled}
          className={cn('squish-switch peer group/switch', className)}
          onClick={(event) => {
            onClick?.(event)
            if (!event.defaultPrevented) toggle()
          }}
          onPointerDown={(event) => {
            onPointerDown?.(event)
            if (!disabled) setPressed(true)
          }}
          onPointerUp={(event) => {
            onPointerUp?.(event)
            setPressed(false)
          }}
          onPointerLeave={(event) => {
            onPointerLeave?.(event)
            setPressed(false)
          }}
          onPointerCancel={(event) => {
            onPointerCancel?.(event)
            setPressed(false)
          }}
          {...props}
        >
          <motion.span
            data-slot="switch-thumb"
            data-state={checked ? 'checked' : 'unchecked'}
            className="squish-switch-thumb"
            style={{ transformOrigin: `${originX * 100}% 50%` }}
            initial={false}
            animate={{
              x: checked ? travel : 0,
              scaleX: pressScaleX,
              scaleY: pressScaleY,
            }}
            transition={spring}
          />
        </button>
        {name ? (
          <input
            type="checkbox"
            aria-hidden="true"
            tabIndex={-1}
            name={name}
            value={value}
            checked={checked}
            required={required}
            disabled={disabled}
            readOnly
            style={{
              position: 'absolute',
              width: 1,
              height: 1,
              padding: 0,
              margin: -1,
              overflow: 'hidden',
              clip: 'rect(0, 0, 0, 0)',
              whiteSpace: 'nowrap',
              borderWidth: 0,
              pointerEvents: 'none',
            }}
          />
        ) : null}
      </>
    )
  },
)

export default SquishSwitch

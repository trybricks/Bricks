// Startup splash: draws the seven rounded Bricks logo paths and each letter of
// the wordmark directly on the solid app background, fills them solid, then
// yields cleanly to the app shell. Uses `paint-order: stroke fill` so
// variable-font overlaps (such as `k`) stay hidden during stroke drawing.
import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { t, useLanguage } from '$lib/i18n/i18n'
import { useTheme } from '$lib/theme/theme'

const SCALE = 2.45
const ORIGIN_X = 22
const ORIGIN_Y = 17.5
const WORD = 'Bricks'
const WORD_START_X = 108
const WORD_Y = 65
const WORD_FONT_SIZE = 64
const SEQUENCE_MS = 1650

const BRICK_SPECS = [
  { x: 0.5, y: 0.5, w: 11.5, h: 5, r: 1.2 },
  { x: 14, y: 0.5, w: 11.5, h: 5, r: 1.2 },
  { x: 0.5, y: 7.5, w: 5.2, h: 5, r: 1.2 },
  { x: 7.7, y: 7.5, w: 10.6, h: 5, r: 1.2 },
  { x: 20.3, y: 7.5, w: 5.2, h: 5, r: 1.2 },
  { x: 0.5, y: 14.5, w: 11.5, h: 5, r: 1.2 },
  { x: 14, y: 14.5, w: 11.5, h: 5, r: 1.2 },
] as const

function roundedRectPath(x: number, y: number, w: number, h: number, r: number): string {
  return `M${x + r} ${y} H${x + w - r} A${r} ${r} 0 0 1 ${x + w} ${y + r} V${y + h - r} A${r} ${r} 0 0 1 ${x + w - r} ${y + h} H${x + r} A${r} ${r} 0 0 1 ${x} ${y + h - r} V${y + r} A${r} ${r} 0 0 1 ${x + r} ${y} Z`
}

const BRICK_PATHS = BRICK_SPECS.map((b) =>
  roundedRectPath(ORIGIN_X + b.x * SCALE, ORIGIN_Y + b.y * SCALE, b.w * SCALE, b.h * SCALE, b.r * SCALE),
)

const FALLBACK_OFFSETS = [108, 149, 174, 191, 227, 262]

export interface StartSplashProps {
  onReady?: () => void
  onSequenceDone?: () => void
}

export function StartSplash({ onReady, onSequenceDone }: StartSplashProps = {}) {
  useLanguage()
  const { resolved } = useTheme()
  const isDark = resolved === 'dark'

  const brickRefs = useRef<(SVGPathElement | null)[]>([])
  const letterRefs = useRef<(SVGTextElement | null)[]>([])
  const measureRef = useRef<SVGTextElement | null>(null)
  const notifiedReadyRef = useRef(false)
  const onReadyRef = useRef(onReady)
  const onDoneRef = useRef(onSequenceDone)
  onReadyRef.current = onReady
  onDoneRef.current = onSequenceDone

  const [letterXs, setLetterXs] = useState<number[]>(FALLBACK_OFFSETS)

  // Reveal the native window on the first painted frame.
  useEffect(() => {
    if (notifiedReadyRef.current) return
    notifiedReadyRef.current = true
    if (typeof requestAnimationFrame === 'function') {
      const id = requestAnimationFrame(() => onReadyRef.current?.())
      return () => cancelAnimationFrame(id)
    }
    onReadyRef.current?.()
  }, [])

  // Measure real glyph advance positions so kerning matches Google Sans Flex.
  useLayoutEffect(() => {
    const measure = () => {
      const el = measureRef.current
      if (!el || typeof el.getComputedTextLength !== 'function') return
      const next: number[] = []
      for (let i = 0; i < WORD.length; i += 1) {
        if (i === 0) {
          next.push(WORD_START_X)
        } else {
          el.textContent = WORD.slice(0, i)
          next.push(WORD_START_X + el.getComputedTextLength())
        }
      }
      setLetterXs((prev) =>
        prev.length === next.length && prev.every((v, idx) => Math.abs(v - (next[idx] ?? 0)) < 0.1)
          ? prev
          : next,
      )
    }
    measure()
    if (typeof document !== 'undefined' && 'fonts' in document) {
      let cancelled = false
      void document.fonts.ready.then(() => {
        if (!cancelled) measure()
      })
      return () => {
        cancelled = true
      }
    }
  }, [])

  // Run the staggered draw -> fill choreography starting immediately at 0 ms.
  useLayoutEffect(() => {
    const prefersReduced =
      typeof window !== 'undefined' &&
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(prefers-reduced-motion: reduce)').matches

    if (prefersReduced) {
      onDoneRef.current?.()
      return
    }

    const anims: Animation[] = []
    const rootStyle = typeof window !== 'undefined' ? getComputedStyle(document.documentElement) : null
    const bg = rootStyle?.getPropertyValue('--background').trim() || (isDark ? '#09090b' : '#ffffff')
    const fg = rootStyle?.getPropertyValue('--foreground').trim() || (isDark ? '#f7f7f8' : '#18181b')

    brickRefs.current.forEach((path, i) => {
      if (!path || typeof path.animate !== 'function' || typeof path.getTotalLength !== 'function') {
        return
      }
      const len = path.getTotalLength()
      path.style.strokeDasharray = String(len)
      path.style.strokeDashoffset = String(len)
      path.style.fillOpacity = '0'
      path.style.strokeOpacity = '1'

      anims.push(
        path.animate([{ strokeDashoffset: len }, { strokeDashoffset: 0 }], {
          delay: i * 80,
          duration: 460,
          easing: 'cubic-bezier(0.42, 0, 0.2, 1)',
          fill: 'forwards',
        }),
      )
      anims.push(
        path.animate(
          [
            { fillOpacity: 0, strokeOpacity: 1 },
            { fillOpacity: 1, strokeOpacity: 0 },
          ],
          {
            delay: 980 + i * 25,
            duration: 360,
            easing: 'ease',
            fill: 'forwards',
          },
        ),
      )
    })

    letterRefs.current.forEach((el, i) => {
      if (!el || typeof el.animate !== 'function') return
      const ch = WORD[i] ?? ''
      const len = ch === 'i' ? 185 : 370
      el.style.strokeDasharray = String(len)
      el.style.strokeDashoffset = String(len)
      el.style.fill = bg
      el.style.strokeOpacity = '1'
      el.style.opacity = '0'

      anims.push(
        el.animate([{ opacity: 0 }, { opacity: 1 }], {
          delay: 40 + i * 90,
          duration: 1,
          fill: 'forwards',
        }),
      )
      anims.push(
        el.animate([{ strokeDashoffset: len }, { strokeDashoffset: 0 }], {
          delay: 40 + i * 90,
          duration: 500,
          easing: 'cubic-bezier(0.42, 0, 0.2, 1)',
          fill: 'forwards',
        }),
      )
      anims.push(
        el.animate(
          [
            { fill: bg, strokeOpacity: 1 },
            { fill: fg, strokeOpacity: 0 },
          ],
          {
            delay: 1020 + i * 30,
            duration: 380,
            easing: 'ease',
            fill: 'forwards',
          },
        ),
      )
    })

    const doneTimer = window.setTimeout(() => onDoneRef.current?.(), SEQUENCE_MS)

    return () => {
      window.clearTimeout(doneTimer)
      for (const anim of anims) anim.cancel()
    }
    // Intentionally run once on mount using the initial resolved theme.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  return (
    <div
      role="status"
      aria-label={t('layout.startingBricks')}
      data-theme={isDark ? 'dark' : 'light'}
      className="fixed inset-0 z-50 grid place-items-center bg-background select-none"
    >
      <svg
        viewBox="0 0 348 84"
        aria-hidden="true"
        className="h-auto w-[min(500px,82vw)]"
      >
        <g>
          {BRICK_PATHS.map((d, i) => (
            <path
              key={i}
              ref={(node) => {
                brickRefs.current[i] = node
              }}
              d={d}
              fill="var(--foreground)"
              fillOpacity={1}
              stroke="var(--foreground)"
              strokeWidth={1.65}
              strokeLinecap="round"
              strokeLinejoin="round"
              strokeOpacity={0}
              vectorEffect="non-scaling-stroke"
            />
          ))}
        </g>
        <g>
          <text
            ref={measureRef}
            visibility="hidden"
            x={WORD_START_X}
            y={WORD_Y}
            style={{
              fontFamily: 'var(--ui-font-family)',
              fontSize: WORD_FONT_SIZE,
              fontWeight: 650,
            }}
          />
          {Array.from(WORD).map((ch, i) => (
            <text
              key={`${ch}-${i}`}
              ref={(node) => {
                letterRefs.current[i] = node
              }}
              x={letterXs[i] ?? WORD_START_X}
              y={WORD_Y}
              style={{
                fontFamily: 'var(--ui-font-family)',
                fontSize: WORD_FONT_SIZE,
                fontWeight: 650,
                paintOrder: 'stroke fill',
                fill: 'var(--foreground)',
                stroke: 'var(--foreground)',
                strokeWidth: 2.7,
                strokeLinecap: 'round',
                strokeLinejoin: 'round',
                strokeOpacity: 0,
              }}
            >
              {ch}
            </text>
          ))}
        </g>
      </svg>
    </div>
  )
}

export default StartSplash

// from: shop@a5f959d:app/src/components/HolidayLights/HolidayLights.tsx
import { useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from 'react'
import styles from './HolidayLights.module.css'

/** The width of one sag of wire, from one hook to the next. */
const SPAN_PX = 120

/** How far the wire droops at the middle of a span. */
const SAG_PX = 12

/**
 * Tall enough for the deepest sag plus a hanging bulb and its glow; the pages under the bar keep this much clear (the web
 * Shop's `--shop-holiday-band`, kept equal).
 */
const HOLIDAY_LIGHTS_HEIGHT_PX = 44

/** Where along each span a bulb hangs. Three per span, so the string reads as dense without crowding. */
const BULB_AT = [0.2, 0.5, 0.8] as const

/** The classic four, cycled in order rather than at random so no two neighbours ever match. They have no token. */
const COLORS = ['#ff3b4f', '#ffc83d', '#36d97a', '#3cb8ff'] as const

type Bulb = { x: number; y: number; color: string; tilt: number }

/**
 * The string twinkles in groups, each on its own period and phase and drawn as its own `<svg>`, so the compositor
 * fades one layer per group rather than repainting every bulb's glow each frame (an opacity animation on an SVG child
 * is not composited). Neighbours always sit in different groups, so the string never pulses as one.
 */
const TWINKLE = [
  { seconds: 2.6, delay: 0 },
  { seconds: 3.4, delay: -1.2 },
  { seconds: 4.1, delay: -2.3 }
] as const

const placeAt = (b: Bulb) => `translate(${b.x.toFixed(1)} ${b.y.toFixed(1)}) rotate(${b.tilt.toFixed(1)})`

// Shifted by one each span, so the group a bulb twinkles with does not repeat at the same spot on every span, while
// neighbours, across a hook too, still always land in different groups.
const twinkleGroup = (i: number) => (i + Math.floor(i / BULB_AT.length)) % TWINKLE.length

/** A point on one span's quadratic sag: hooked at both ends, lowest at the middle. */
const sagAt = (t: number): number => 4 * SAG_PX * t * (1 - t)

/** How many spans run a bar `width` wide, edge to edge; none until the width is known. */
const spansFor = (width: number): number => (width > 0 ? Math.ceil(width / SPAN_PX) : 0)

function planBulbs(spans: number): { wire: string; bulbs: Bulb[] } {
  let wire = 'M0 0'
  const bulbs: Bulb[] = []
  for (let s = 0; s < spans; s++) {
    const x0 = s * SPAN_PX
    wire += ` Q${x0 + SPAN_PX / 2} ${SAG_PX * 2} ${x0 + SPAN_PX} 0`
    BULB_AT.forEach((t, i) => {
      bulbs.push({
        x: x0 + t * SPAN_PX,
        y: sagAt(t),
        color: COLORS[(s * BULB_AT.length + i) % COLORS.length]!,
        // Hanging bulbs never point straight down: each follows the slope of the wire it is clipped to.
        tilt: (0.5 - t) * -50
      })
    })
  }
  return { wire, bulbs }
}

/**
 * A string of lights hanging off the bottom edge of the bar it is placed in (which must be positioned), full width,
 * drawing over the top of the page below and taking no clicks. Plain SVG and CSS, twinkling in a few groups, and
 * still for a reader who asked for less motion.
 */
export function HolidayLights() {
  const ref = useRef<HTMLDivElement>(null)
  // Only the count changes the plan, so a resize that keeps the same number of spans does not render again.
  const [spans, setSpans] = useState(0)

  useLayoutEffect(() => {
    const el = ref.current
    if (!el) return
    setSpans(spansFor(el.clientWidth))
    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(([entry]) => setSpans(spansFor(Math.round(entry!.contentRect.width))))
    observer.observe(el)
    return () => observer.disconnect()
  }, [])

  const { wire, bulbs } = useMemo(() => planBulbs(spans), [spans])
  const sheet = {
    width: spans * SPAN_PX,
    height: HOLIDAY_LIGHTS_HEIGHT_PX,
    viewBox: `0 -2 ${spans * SPAN_PX} ${HOLIDAY_LIGHTS_HEIGHT_PX}`
  }

  return (
    <div
      ref={ref}
      className={styles.string}
      style={{ '--holiday-lights-h': `${HOLIDAY_LIGHTS_HEIGHT_PX}px` } as CSSProperties}
      aria-hidden="true"
      data-testid="holiday-lights"
      data-holiday-lights=""
    >
      {spans > 0 ? (
        <>
          <svg {...sheet}>
            <path className={styles.wire} d={wire} />
            {bulbs.map((b, i) => (
              <rect key={i} className={styles.socket} x={-3} y={-1} width={6} height={6} rx={1.5} transform={placeAt(b)} />
            ))}
          </svg>
          {TWINKLE.map((group, g) => (
            <svg
              key={g}
              {...sheet}
              className={styles.twinkle}
              data-testid="holiday-twinkle"
              style={{ '--twinkle-s': `${group.seconds}s`, '--twinkle-delay': `${group.delay}s` } as CSSProperties}
            >
              {bulbs.map((b, i) =>
                twinkleGroup(i) === g ? (
                  <g key={i} className={styles.bulb} data-testid="holiday-bulb" transform={placeAt(b)} style={{ '--bulb': b.color } as CSSProperties}>
                    <path d="M0 4 C5 6 6.5 12 5 16 C3.8 19.5 -3.8 19.5 -5 16 C-6.5 12 -5 6 0 4 Z" />
                    <ellipse cx={-1.8} cy={10} rx={1.2} ry={2.8} fill="rgba(255,255,255,0.65)" />
                  </g>
                ) : null
              )}
            </svg>
          ))}
        </>
      ) : null}
    </div>
  )
}

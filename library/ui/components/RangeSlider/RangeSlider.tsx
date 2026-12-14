import type { CSSProperties } from 'react'
import styles from './RangeSlider.module.css'

export type RangeSliderHandle = 'low' | 'high'

export type RangeSliderProps = {
  /** The low handle's value, from `min` to `high`. */
  low: number
  /** The high handle's value, from `low` to `max`. */
  high: number
  min?: number
  max?: number
  step?: number
  /** Each move of a handle, with its new value; a handle stops at the other one. */
  onChange: (handle: RangeSliderHandle, value: number) => void
  /** The end of a move: the pointer's release, a key's release or a handle losing focus. */
  onCommit?: () => void
  disabled?: boolean
  /** Each handle's accessible name. */
  lowLabel: string
  highLabel: string
  /** Each handle's value as read aloud, when the number alone does not say it (a price, a date). */
  lowValueText?: string
  highValueText?: string
}

/**
 * Figma's slider-range-bar (product=web): two handles over one track, the action/primary range between them.
 * Each handle is a native range input over the same track, so the keyboard and assistive tech move it as any
 * slider.
 */
/** The keys a range input moves its value with. */
const MOVE_KEYS = new Set(['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End', 'PageUp', 'PageDown'])

export function RangeSlider({
  low,
  high,
  min = 0,
  max = 100,
  step = 1,
  onChange,
  onCommit,
  disabled = false,
  lowLabel,
  highLabel,
  lowValueText,
  highValueText
}: RangeSliderProps) {
  const span = max > min ? max - min : 1
  const fraction = (value: number) => Math.min(1, Math.max(0, (value - min) / span))
  const lowAt = fraction(low)
  const handle = (which: RangeSliderHandle) => (
    <input
      type="range"
      className={styles.handle}
      min={min}
      max={max}
      step={step}
      value={which === 'low' ? low : high}
      disabled={disabled}
      aria-label={which === 'low' ? lowLabel : highLabel}
      aria-valuetext={which === 'low' ? lowValueText : highValueText}
      // Past the middle the low handle is drawn over the high one, so two handles that meet at the top can still
      // be pulled apart; at the bottom the high one, drawn last, is on top.
      data-on-top={(which === 'low' && lowAt >= 0.5) || undefined}
      onChange={(event) => {
        const value = Number(event.target.value)
        onChange(which, which === 'low' ? Math.min(value, high) : Math.max(value, low))
      }}
      onPointerUp={onCommit}
      // Only a key that moves the handle commits: a Tab released on a handle it just reached moves nothing.
      onKeyUp={(event) => {
        if (MOVE_KEYS.has(event.key)) onCommit?.()
      }}
      onBlur={onCommit}
    />
  )
  return (
    <div
      className={styles.root}
      data-disabled={disabled || undefined}
      style={{ '--low': lowAt, '--high': fraction(high) } as CSSProperties}
    >
      <span className={styles.track} aria-hidden="true" />
      <span className={styles.range} aria-hidden="true" />
      {handle('low')}
      {handle('high')}
    </div>
  )
}

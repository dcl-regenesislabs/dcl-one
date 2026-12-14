// Figma's price-range (product=web): Min and Max (input-semi-transparent) either side of "to", over the range slider
// and the range's two ends. The caller owns the values, the slider's scale and when they apply. Without fields it is
// the slider and its ends alone (LAND's distance from a plaza). product=explorer is not built yet.

import { useId, type InputHTMLAttributes, type KeyboardEvent, type ReactNode } from 'react'

import { FieldError } from '../InputField/InputField'
import { InputWebCreatorTools } from '../InputWebCreatorTools/InputWebCreatorTools'
import { RangeSlider, type RangeSliderProps } from '../RangeSlider/RangeSlider'
import styles from './PriceRange.module.css'

type FieldProps = {
  /** The visible label over the field ("Min", "Max"). */
  label: string
  'aria-label': string
  value: string
  onChange: (value: string) => void
  placeholder?: string
  /** For a caller that applies a typed bound on blur or Enter (LAND's). */
  onBlur?: () => void
  onKeyDown?: (event: KeyboardEvent<HTMLInputElement>) => void
}

export type PriceRangeProps = {
  /** The typed bounds over the slider. Without both, the slider stands alone, with no space over it. */
  min?: FieldProps
  max?: FieldProps
  /** The word between the fields ("to"). */
  to?: string
  /** `number` (whole amounts, the catalogue's Credits) or `text` with a decimal keypad (MANA). */
  inputType?: 'number' | 'text'
  inputMode?: InputHTMLAttributes<HTMLInputElement>['inputMode']
  /** Marks both fields invalid, for bounds the caller refuses. */
  invalid?: boolean
  /**
   * Why the caller refuses the bounds, such as a maximum under the minimum: Figma's input error (the warning icon
   * and the message, no counter) under both fields, which it marks invalid and names as their description. A blank
   * message draws nothing.
   */
  error?: string
  slider: RangeSliderProps
  /** The range's two ends under the slider, each a currency mark and an amount. */
  ends: readonly [ReactNode, ReactNode]
}

export function PriceRange({ min, max, to, inputType = 'number', inputMode = 'numeric', invalid, error, slider, ends }: PriceRangeProps) {
  const errorId = `${useId()}-error`
  const refused = error?.trim() ? error : undefined
  const field = (f: FieldProps) => (
    <InputWebCreatorTools
      className={styles.field}
      label={<span className={styles.label}>{f.label}</span>}
      type={inputType}
      steppers={false}
      min={inputType === 'number' ? '0' : undefined}
      inputMode={inputMode}
      aria-label={f['aria-label']}
      aria-invalid={invalid || !!refused || undefined}
      aria-describedby={refused ? errorId : undefined}
      placeholder={f.placeholder ?? '0'}
      value={f.value}
      onChange={(e) => f.onChange(e.target.value)}
      onBlur={f.onBlur}
      onKeyDown={f.onKeyDown}
    />
  )
  return (
    <div className={styles.range}>
      {min && max ? (
        <div className={styles.inputs}>
          {field(min)}
          <span className={styles.to}>{to}</span>
          {field(max)}
        </div>
      ) : null}
      {min && max && refused ? (
        <div className={styles.error} role="alert">
          <FieldError id={errorId}>{refused}</FieldError>
        </div>
      ) : null}
      <div className={styles.slider} data-alone={!(min && max) || undefined}>
        <RangeSlider {...slider} />
        <div className={styles.ends}>
          <span>{ends[0]}</span>
          <span>{ends[1]}</span>
        </div>
      </div>
    </div>
  )
}

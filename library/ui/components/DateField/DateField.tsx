import { useEffect, useId, useRef, useState } from 'react'
import { Dropdown } from '../Dropdown/Dropdown'
import { FieldError } from '../InputField/InputField'
import { InputExplorerNames } from '../InputExplorerNames/InputExplorerNames'
import styles from './DateField.module.css'

const MONTHS = [
  'January',
  'February',
  'March',
  'April',
  'May',
  'June',
  'July',
  'August',
  'September',
  'October',
  'November',
  'December'
]

/** The oldest year offered: beyond any living person, and no age policy. */
const FIRST_YEAR = 1900

const pad = (n: number): string => String(n).padStart(2, '0')
const daysInMonth = (year: number, month: number): number =>
  year > 0 && month > 0 ? new Date(Date.UTC(year, month, 0)).getUTCDate() : 31

type Parts = { year: string; month: string; day: string }

const partsOf = (iso: string): Parts => {
  const [, year = '', month = '', day = ''] = /^(\d{4})-(\d{2})-(\d{2})$/.exec(iso) ?? []
  return { year, month, day }
}

/** A date as the text entry writes it, `DD/MM/YYYY`. */
const textOf = (iso: string): string => {
  const { year, month, day } = partsOf(iso)
  return year === '' ? '' : `${day}/${month}/${year}`
}

/**
 * The date typed as `DD/MM/YYYY` or `DDMMYYYY`: its `YYYY-MM-DD`, '' for no text, or null for text that is not
 * a date the selects would offer.
 */
const dateOfText = (text: string): string | null => {
  const typed = text.trim()
  if (typed === '') return ''
  const [, d, m, y] = /^(\d{1,2})\/(\d{1,2})\/(\d{4})$/.exec(typed) ?? /^(\d{2})(\d{2})(\d{4})$/.exec(typed) ?? []
  const [day, month, year] = [Number(d), Number(m), Number(y)]
  if (y == null || year < FIRST_YEAR || year > new Date().getUTCFullYear()) return null
  if (month < 1 || month > 12 || day < 1 || day > daysInMonth(year, month)) return null
  return `${y}-${pad(month)}-${pad(day)}`
}

export type DateFieldProps = {
  /** `YYYY-MM-DD`, or '' for unset. */
  value: string
  /** The composed date, or '' while any part is still unchosen. */
  onChange: (value: string) => void
  disabled?: boolean
  /** `light` is the off-white field of a solid panel. */
  variant?: 'dark' | 'light'
  /** Starts each part's accessible name, for example "Birth Date year"; the text entry's whole name. */
  label: string
  /** `text` is one field the date is typed into as `DD/MM/YYYY`, for a form with no room for three selects. */
  entry?: 'selects' | 'text'
  /** The text entry's box: `control` is the `Dropdown` control's, for a field in a row with one. */
  fieldSize?: 'md' | 'control'
  /**
   * The text entry only: whether the text is a date or nothing, so a form can hold its save on the rest. It is
   * reported as the field appears and each time it changes, whether by typing or by a `value` from outside.
   */
  onValidityChange?: (valid: boolean) => void
  /** The text entry only: the field's `id`, for a label element outside the component. */
  id?: string
  /**
   * The text entry only: what to say under the field while it is marked as not a date, such as the format it
   * takes. It is the field's description and is announced as it appears.
   */
  error?: string
}

/**
 * The date typed into one field. `value` is '' for the whole of an unfinished date, so the text is its own: a
 * parent cannot clear unfinished text by sending '' again, and gives the field a new `key` to start it over.
 */
function DateText({ value, onChange, disabled, variant, label, fieldSize, onValidityChange, id, error }: DateFieldProps) {
  const errorId = useId()
  const [text, setText] = useState(() => textOf(value))
  const [typing, setTyping] = useState(false)
  const typed = dateOfText(text)

  // The text's validity, whoever set the text: a stored date the lists would not offer is invalid as the field
  // appears, and a date arriving over invalid text is valid again.
  const valid = typed !== null
  const report = useRef(onValidityChange)
  report.current = onValidityChange
  useEffect(() => {
    report.current?.(valid)
  }, [valid])

  // Adopt a date arriving from outside, and an outside clear of a whole date, but never replace what the
  // reader is still typing: only a change of `value` reseeds the text.
  const [seen, setSeen] = useState(value)
  if (seen !== value) {
    setSeen(value)
    if ((typed ?? '') !== value && (value !== '' || typed !== null)) setText(textOf(value))
  }

  // Half a date is not wrong yet: the mark, and what it says, wait until the reader leaves the field.
  const marked = typed === null && !typing
  const said = marked && !!error?.trim()
  const field = (
    <InputExplorerNames
      appearance="hud"
      id={id}
      label={label}
      variant={variant}
      fieldSize={fieldSize}
      disabled={disabled}
      inputMode="numeric"
      maxLength={10}
      placeholder="DD/MM/YYYY"
      invalid={marked}
      aria-describedby={said ? errorId : undefined}
      value={text}
      onFocus={() => setTyping(true)}
      onBlur={() => setTyping(false)}
      onChange={(e) => {
        setText(e.target.value)
        onChange(dateOfText(e.target.value) ?? '')
      }}
    />
  )
  if (error == null) return field
  return (
    <>
      {field}
      <div aria-live="polite">
        <FieldError id={errorId} surface="explorer">
          {said ? error : undefined}
        </FieldError>
      </div>
    </>
  )
}

/**
 * A date entered as three HUD selects, day, month and year, or typed into one field (`entry="text"`), instead
 * of `input type="date"`. The browser's date picker is a native popup, which an offscreen host such as the
 * Explorer's CEF HUD cannot composite: nothing here opens one.
 */
export function DateField(props: DateFieldProps) {
  if (props.entry === 'text') return <DateText {...props} />
  return <DateSelects {...props} />
}

function DateSelects({ value, onChange, disabled, variant = 'dark', label }: DateFieldProps) {
  const [parts, setParts] = useState<Parts>(() => partsOf(value))

  // Adopt a complete date arriving from outside (a form reseeding), but never replace a part the user has
  // chosen while the rest is still empty: `value` is '' for the whole of that.
  useEffect(() => {
    if (value !== '') setParts(partsOf(value))
  }, [value])

  const dayCount = daysInMonth(Number(parts.year), Number(parts.month))

  const emit = (next: Parts): void => {
    // A day the chosen month does not have (the 31st of February) is pulled back to its last day.
    const limit = daysInMonth(Number(next.year), Number(next.month))
    const day = next.day !== '' && Number(next.day) > limit ? pad(limit) : next.day
    const fixed = { ...next, day }
    setParts(fixed)
    onChange(
      fixed.year !== '' && fixed.month !== '' && fixed.day !== ''
        ? `${fixed.year}-${fixed.month}-${fixed.day}`
        : ''
    )
  }

  const thisYear = new Date().getUTCFullYear()
  const years = Array.from({ length: thisYear - FIRST_YEAR + 1 }, (_, i) => String(thisYear - i))

  return (
    <div className={styles.row}>
      <Dropdown
        appearance="hud"
        label={`${label} day`}
        variant={variant}
        disabled={disabled}
        value={parts.day}
        options={[
          { value: '', label: 'Day' },
          ...Array.from({ length: dayCount }, (_, i) => ({ value: pad(i + 1), label: String(i + 1) }))
        ]}
        onChange={(day) => emit({ ...parts, day })}
      />
      <Dropdown
        appearance="hud"
        label={`${label} month`}
        variant={variant}
        disabled={disabled}
        value={parts.month}
        options={[
          { value: '', label: 'Month' },
          ...MONTHS.map((m, i) => ({ value: pad(i + 1), label: m }))
        ]}
        onChange={(month) => emit({ ...parts, month })}
      />
      <Dropdown
        appearance="hud"
        label={`${label} year`}
        variant={variant}
        disabled={disabled}
        value={parts.year}
        options={[{ value: '', label: 'Year' }, ...years.map((y) => ({ value: y, label: y }))]}
        onChange={(year) => emit({ ...parts, year })}
      />
    </div>
  )
}

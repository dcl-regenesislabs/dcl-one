import { useEffect, useRef, useState, type InputHTMLAttributes, type KeyboardEvent, type ReactNode, type Ref } from 'react'
import styles from './SearchBar.module.css'
import { pressedWith } from '../ContextMenu/pressedWith'
import { isComposingKey } from './isComposingKey'

// When a pointer last pressed in each document, unless a key other than a modifier came after it. A HUD field that
// gains focus within a second of that press drew it from the press and shows no ring; any other focus (the keyboard,
// a screen reader, a script long after a click) shows it, however the press ended.
const lastPress = new WeakMap<Document, number>()
const PRESS_FOCUS_MS = 1000
const MODIFIERS = new Set(['Shift', 'Control', 'Alt', 'Meta', 'CapsLock'])
function trackInput(doc: Document) {
  if (lastPress.has(doc)) return
  lastPress.set(doc, -Infinity)
  const pointer = () => lastPress.set(doc, performance.now())
  doc.addEventListener('pointerdown', pointer, true)
  doc.addEventListener('mousedown', pointer, true)
  doc.addEventListener(
    'keydown',
    (event) => {
      if (!MODIFIERS.has(event.key)) lastPress.set(doc, -Infinity)
    },
    true
  )
}
const focusedByPress = (doc: Document) => performance.now() - (lastPress.get(doc) ?? -Infinity) < PRESS_FOCUS_MS

export type SearchBarProps = {
  label: string
  value: string
  onValueChange: (value: string) => void
  /** Shows a clear button while the field has a value. */
  onClear?: () => void
  clearLabel?: string
  /** Class of the field itself; `className` styles the box around it. */
  inputClassName?: string
  /** The field itself, for a host that moves the focus back to it, such as a combobox after its clear. */
  inputRef?: Ref<HTMLInputElement>
  /** A visual before the field, such as a magnifier. The `hud` field sizes it: 15px, or 19 by 18px when light. */
  leading?: ReactNode
  /** What the clear button draws. Defaults to a multiplication sign, or Figma's clear disc on the semi-transparent field. */
  clearIcon?: ReactNode
  /** `hud` only. `light` is an off-white field with dark ink. */
  variant?: 'dark' | 'light'
} & (
  | {
      /**
       * Not in Figma: `hud` is the Explorer HUD's field: a pill whose whole box focuses the input, in a `dark` or a
       * `light` `variant` and an `md` or a 36px `sm` `fieldSize`. A clear pressed from the keyboard leaves the focus
       * on the box, which takes no text.
       */
      appearance: 'hud'
      /** `sm` is a 36px field as wide as its container. */
      fieldSize?: 'md' | 'sm'
      viewport?: never
      /** The HUD leaves Escape to the session, which blurs the field. */
      clearOnEscape?: never
    }
  | ({
      /**
       * Escape empties a field that has a value and a clear handler, as a native search field does, and the press
       * goes no further. Off, Escape is the page's: a field whose clear also drops an applied filter keeps it.
       */
      clearOnEscape?: boolean
    } & (
      | {
          /** `pill` is the Sites field with a black wash and room for its leading icon. */
          appearance?: 'default' | 'pill'
          /** Taken by the `hud` field only. */
          fieldSize?: 'md' | 'sm'
          viewport?: never
        }
      | ({
          /**
           * Figma's searchbar-semi-transparent (product=web): a box whose whole area but its clear button focuses the
           * input, the leading visual and Figma's clear disc drawn at the size's own dimensions.
           */
          appearance: 'semiTransparent'
        } & (
      | {
          /** Figma's `lg`, 42px: the default. */
          fieldSize?: 'lg'
          /**
           * `responsive`: Figma's `md/mobile` (40px) on a phone, as Button's responsive viewport decides it (below
           * 768px or with a coarse pointer), and `lg` otherwise. `desktop`, the default, keeps `lg` everywhere.
           */
          viewport?: 'desktop' | 'responsive'
        }
      | {
          /** Figma's `md/mobile` 40px, `sm` 32px or `xs` 26px, at every width. */
          fieldSize: 'md' | 'sm' | 'xs'
          viewport?: never
        }
    ))
    ))
) &
  Omit<InputHTMLAttributes<HTMLInputElement>, 'value' | 'onChange' | 'type' | 'aria-label'>

/** Figma's CTAX: a white-20 disc with a white cross, 24px. */
function ClearDisc() {
  return (
    <svg viewBox="0 0 24 24" width="24" height="24" fill="none" aria-hidden="true" focusable="false">
      <circle cx="12" cy="12" r="12" fill="currentColor" fillOpacity="0.2" />
      <path d="M15.53 8.47l-7.06 7.06M15.53 15.53L8.47 8.47" stroke="currentColor" strokeWidth="2" strokeLinecap="round" />
    </svg>
  )
}

/** A search field with an optional clear button, as decentraland.org's blog search draws it. */
export function SearchBar({
  label,
  value,
  onValueChange,
  onClear,
  clearLabel = 'Clear search',
  clearOnEscape = false,
  className,
  inputClassName,
  inputRef,
  leading,
  clearIcon,
  appearance = 'default',
  variant = 'dark',
  fieldSize,
  viewport,
  onKeyDown,
  onPointerDown,
  onFocus,
  onBlur,
  ...input
}: SearchBarProps) {
  const hud = appearance === 'hud'
  const semi = appearance === 'semiTransparent'
  const field = useRef<HTMLInputElement>(null)
  const box = useRef<HTMLDivElement>(null)
  // Chrome matches :focus-visible on any focused text field, so the HUD's light field marks a focus a pointer press
  // gave it and draws its ring only for a focus that came from the keyboard; leaving the field forgets the press.
  const [pointerFocus, setPointerFocus] = useState(false)
  useEffect(() => {
    if (hud && field.current) trackInput(field.current.ownerDocument)
  }, [hud])
  const escapeClears = clearOnEscape && !hud
  const handleKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    onKeyDown?.(event)
    if (escapeClears && !isComposingKey(event.nativeEvent) && !event.defaultPrevented && event.key === 'Escape' && value && onClear) {
      event.preventDefault()
      event.stopPropagation()
      onClear()
    }
  }
  const leadingVisual = leading != null && (
    <span className={hud ? styles.hudLeading : semi ? styles.semiLeading : styles.leading} aria-hidden="true">
      {leading}
    </span>
  )
  const control = (
    <input
      ref={(node) => {
        field.current = node
        if (typeof inputRef === 'function') inputRef(node)
        else if (inputRef) inputRef.current = node
      }}
      autoComplete="off"
      {...input}
      type="text"
      className={[hud ? styles.hudInput : semi ? styles.semiInput : styles.input, inputClassName]
        .filter(Boolean)
        .join(' ')}
      aria-label={label}
      value={value}
      onChange={(event) => onValueChange(event.target.value)}
      onKeyDown={escapeClears || onKeyDown ? handleKeyDown : undefined}
      onPointerDown={(event) => {
        onPointerDown?.(event)
        // A press on a field the keyboard focused gives no new focus, so it drops the ring here.
        if (hud && event.currentTarget.ownerDocument.activeElement === event.currentTarget) setPointerFocus(true)
      }}
      onFocus={(event) => {
        onFocus?.(event)
        if (hud) setPointerFocus(focusedByPress(event.currentTarget.ownerDocument))
      }}
      onBlur={(event) => {
        onBlur?.(event)
        if (hud) setPointerFocus(false)
      }}
    />
  )
  const clear = onClear && value && (
    <button
      type="button"
      className={hud ? styles.hudClear : semi ? styles.semiClear : styles.clear}
      onClick={(event) => {
        onClear()
        // The semi-transparent field keeps the caret, as the native search field's cancel did.
        if (semi) field.current?.focus()
        // The HUD's clear goes with the text, so a keyboard press would drop the focus to the page: it stays on the
        // box, in place for the keyboard, and the HUD gives the game its keys back since no text field has the focus.
        else if (hud && pressedWith(event) === 'keyboard' && box.current) {
          box.current.tabIndex = -1
          box.current.focus({ preventScroll: true })
        }
      }}
      aria-label={clearLabel}
    >
      {clearIcon ?? (semi ? <ClearDisc /> : '×')}
    </button>
  )
  // A label may hold no control but its own, so the clear button sits beside the label that focuses the input.
  if (semi)
    return (
      <div
        className={[styles.semi, className].filter(Boolean).join(' ')}
        data-size={fieldSize ?? 'lg'}
        data-viewport={viewport}
        data-filled={value ? '' : undefined}
      >
        <label className={styles.semiField}>
          {leadingVisual}
          {control}
        </label>
        {clear}
      </div>
    )
  // The HUD pill keeps its parts as its own children, which host rules size; a press anywhere on it but the input and
  // the clear button focuses the input.
  if (hud)
    return (
      <div
        ref={box}
        // Focusable only while a keyboard clear left the focus on it, so a press on the box never takes it.
        onBlur={(event) => {
          if (event.target === event.currentTarget) event.currentTarget.removeAttribute('tabindex')
        }}
        className={[styles.hud, className].filter(Boolean).join(' ')}
        data-variant={variant}
        data-size={fieldSize ?? 'md'}
        data-pointer-focus={pointerFocus ? '' : undefined}
        onPointerDown={(event) => {
          if (event.target instanceof Element && event.target.closest('input, button')) return
          event.preventDefault()
          field.current?.focus()
          setPointerFocus(true)
        }}
      >
        {leadingVisual}
        {control}
        {clear}
      </div>
    )
  return (
    <div
      className={[styles.root, className].filter(Boolean).join(' ')}
      data-appearance={appearance === 'pill' ? appearance : undefined}
      data-leading={leading != null ? '' : undefined}
    >
      {leadingVisual}
      {control}
      {clear}
    </div>
  )
}

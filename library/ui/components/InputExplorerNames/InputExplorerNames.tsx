import {
  useId,
  useImperativeHandle,
  useRef,
  type CSSProperties,
  type InputHTMLAttributes,
  type PointerEvent,
  type ReactElement,
  type ReactNode,
  type Ref,
  type TextareaHTMLAttributes
} from 'react'
import {
  ExplorerOutline,
  FieldChrome,
  InputField,
  fieldMessageIds,
  type InputFieldLabel,
  type InputFieldProps
} from '../InputField/InputField'
import fieldStyles from '../InputField/InputField.module.css'
import styles from './InputExplorerNames.module.css'

/** Figma's input-white: the title above, the white field in its outline, the counter and error under it. */
type FigmaProps = InputFieldProps & { appearance?: 'default'; multiline?: false }

/**
 * Figma's textarea-white: input-white over several lines, 120px high, with a grip in its bottom-right corner that
 * drags its height. `description` is the subtitle under the title.
 */
type FigmaMultilineProps = Omit<
  TextareaHTMLAttributes<HTMLTextAreaElement>,
  'children' | 'dangerouslySetInnerHTML'
> & {
  appearance?: 'default'
  multiline: true
  ref?: Ref<HTMLTextAreaElement>
  /** The visible name above the field. */
  label: InputFieldLabel
  labelHidden?: boolean
  /** The subtitle under the title: text, or elements such as a form's own styled note. */
  description?: ReactNode
  error?: string
  counter?: string
  hint?: string
}

/**
 * Not in Figma: the Explorer HUD's plain field. It is the input alone, so the caller lays it out and names it
 * with a label element or `label`.
 */
type HudProps = Omit<
  InputHTMLAttributes<HTMLInputElement>,
  'size' | 'children' | 'dangerouslySetInnerHTML'
> & {
  appearance: 'hud'
  multiline?: false
  ref?: Ref<HTMLInputElement>
  /** The field's accessible name, when no label element gives it one. */
  label?: string
  /** `light` is the white field of a solid panel, the fill and ink of the light `Dropdown`. */
  variant?: 'dark' | 'light'
  /**
   * `lg` is display-sized text, for a field that is the point of its page. `control` is the box and type of the
   * `Dropdown` control, for a field that sits in a row with one.
   */
  fieldSize?: 'md' | 'lg' | 'control'
  /** A red border and `aria-invalid`, for a value the reader still has to fix. */
  invalid?: boolean
  /**
   * An icon button inside the field's right edge. `disabled` holds it while the field stays editable; `size` is
   * the icon's, in px (18 by default), and the field grows to fit a bigger one.
   */
  fieldAction?: {
    icon: ReactNode
    label: string
    onClick: () => void
    disabled?: boolean
    size?: number
  }
}

/** The `hud` field over several lines: a textarea the reader can resize downwards, unless `resize` is `none`. */
type HudMultilineProps = Omit<
  TextareaHTMLAttributes<HTMLTextAreaElement>,
  'children' | 'dangerouslySetInnerHTML'
> & {
  appearance: 'hud'
  multiline: true
  ref?: Ref<HTMLTextAreaElement>
  /** The field's accessible name, when no label element gives it one. */
  label?: string
  /** `bare` draws no box, takes the surrounding type and grows with its text: the text of a composer whose box
   *  holds its buttons too, and draws the focus around both. */
  variant?: 'dark' | 'light' | 'bare'
  /** `control` is the type and corners of the `Dropdown` control, for a field in a form that has one. */
  fieldSize?: 'md' | 'control'
  /** `none` is a box that stays the size its place gives it, with no grip. */
  resize?: 'vertical' | 'none'
}

export type InputExplorerNamesProps = FigmaProps | FigmaMultilineProps | HudProps | HudMultilineProps

function HudInput({
  label,
  variant = 'dark',
  fieldSize = 'md',
  invalid = false,
  fieldAction,
  className,
  ...input
}: Omit<HudProps, 'appearance' | 'multiline'>) {
  const field = (
    <input
      aria-label={label || undefined}
      {...input}
      className={[
        styles.hud,
        variant === 'light' ? styles.hudLight : styles.hudDark,
        fieldSize === 'lg' && styles.hudLarge,
        fieldSize === 'control' && styles.hudControl,
        invalid && styles.hudInvalid,
        fieldAction && styles.hudWithAction,
        className
      ]
        .filter(Boolean)
        .join(' ')}
      aria-invalid={invalid || undefined}
    />
  )
  if (!fieldAction) return field
  const iconSize = fieldAction.size ?? 18
  return (
    <div className={styles.hudWrap} style={{ '--action-icon': `${iconSize}px` } as CSSProperties}>
      {field}
      <button
        type="button"
        className={styles.hudAction}
        aria-label={fieldAction.label}
        title={fieldAction.label}
        onClick={fieldAction.onClick}
        disabled={input.disabled || fieldAction.disabled}
      >
        {fieldAction.icon}
      </button>
    </div>
  )
}

function HudTextArea({
  label,
  variant = 'dark',
  fieldSize = 'md',
  resize = 'vertical',
  rows = 4,
  className,
  ...textarea
}: Omit<HudMultilineProps, 'appearance' | 'multiline'>) {
  return (
    <textarea
      aria-label={label || undefined}
      {...textarea}
      rows={rows}
      className={[
        styles.hudArea,
        variant === 'light' ? styles.hudLight : variant === 'bare' ? styles.hudAreaBare : styles.hudDark,
        fieldSize === 'control' && styles.hudAreaControl,
        resize === 'none' && styles.hudAreaFixed,
        className
      ]
        .filter(Boolean)
        .join(' ')}
    />
  )
}

/** textarea-white's resize grip, drawn as Figma's general/resize-grip. */
function ResizeGrip() {
  return (
    <svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true" focusable="false">
      <path d="M12.8619 5.5286C13.1223 5.26825 13.5443 5.26825 13.8046 5.5286C14.065 5.78895 14.065 6.21095 13.8046 6.4713L6.4713 13.8046C6.21095 14.065 5.78895 14.065 5.5286 13.8046C5.26825 13.5443 5.26825 13.1223 5.5286 12.8619L12.8619 5.5286Z" />
      <path d="M12.8619 9.5286C13.1223 9.26825 13.5443 9.26825 13.8046 9.5286C14.065 9.78895 14.065 10.211 13.8046 10.4713L10.4713 13.8046C10.211 14.065 9.78895 14.065 9.5286 13.8046C9.26825 13.5443 9.26825 13.1223 9.5286 12.8619L12.8619 9.5286Z" />
    </svg>
  )
}

function FigmaTextArea({
  label,
  labelHidden = false,
  description,
  error,
  counter,
  hint,
  id,
  ref: forwardedRef,
  className,
  rows = 4,
  'aria-describedby': describedBy,
  ...textarea
}: Omit<FigmaMultilineProps, 'appearance' | 'multiline'>) {
  const generatedId = useId()
  const areaId = id ?? generatedId
  const area = useRef<HTMLTextAreaElement>(null)
  useImperativeHandle(forwardedRef, () => area.current!, [])
  const drag = useRef<{ pointer: number; y: number; height: number } | null>(null)
  const messageIds = fieldMessageIds(areaId, { description, error, counter, hint })
  const { descriptionId, errorId, counterId, hintId } = messageIds
  const ids = [describedBy, descriptionId, errorId, counterId, hintId].filter(Boolean).join(' ') || undefined
  // A pointer moves in screen pixels and the field is laid out in CSS pixels; under a scaled host they differ.
  const scale = (element: HTMLElement) => {
    const drawn = element.getBoundingClientRect().height
    return drawn > 0 && element.offsetHeight > 0 ? element.offsetHeight / drawn : 1
  }
  const down = (event: PointerEvent<HTMLSpanElement>) => {
    const field = area.current
    if (event.button !== 0 || !field || textarea.disabled) return
    event.preventDefault()
    drag.current = { pointer: event.pointerId, y: event.clientY, height: field.offsetHeight }
    event.currentTarget.setPointerCapture?.(event.pointerId)
  }
  const move = (event: PointerEvent<HTMLSpanElement>) => {
    const field = area.current
    const from = drag.current
    if (!field || from?.pointer !== event.pointerId) return
    field.style.height = `${Math.max(0, from.height + (event.clientY - from.y) * scale(field))}px`
  }
  const up = (event: PointerEvent<HTMLSpanElement>) => {
    if (drag.current?.pointer === event.pointerId) drag.current = null
  }
  return (
    <FieldChrome
      surface="explorer"
      inputId={areaId}
      label={label}
      labelHidden={labelHidden}
      ids={messageIds}
      description={description}
      error={error}
      counter={counter}
      hint={hint}
      className={className}
    >
      <div className={fieldStyles.fieldRow}>
        <ExplorerOutline surface="explorer">
          <div
            className={`${fieldStyles.field} ${fieldStyles.areaField}`}
            data-invalid={!!errorId || Boolean(textarea['aria-invalid'] && textarea['aria-invalid'] !== 'false') || undefined}
          >
            <textarea
              {...textarea}
              ref={area}
              id={areaId}
              rows={rows}
              aria-invalid={errorId ? true : textarea['aria-invalid']}
              aria-describedby={ids}
              className={`${fieldStyles.input} ${fieldStyles.area}`}
            />
            <span
              className={fieldStyles.grip}
              aria-hidden="true"
              onPointerDown={down}
              onPointerMove={move}
              onPointerUp={up}
              onPointerCancel={up}
            >
              <ResizeGrip />
            </span>
          </div>
        </ExplorerOutline>
      </div>
    </FieldChrome>
  )
}

export function InputExplorerNames(props: HudMultilineProps): ReactElement
export function InputExplorerNames(props: HudProps): ReactElement
export function InputExplorerNames(props: FigmaMultilineProps): ReactElement
export function InputExplorerNames(props: FigmaProps): ReactElement
export function InputExplorerNames({ appearance = 'default', ...props }: InputExplorerNamesProps) {
  if (appearance === 'hud') {
    const { multiline = false, ...field } = props as Omit<HudProps | HudMultilineProps, 'appearance'>
    if (multiline)
      return <HudTextArea {...(field as Omit<HudMultilineProps, 'appearance' | 'multiline'>)} />
    return <HudInput {...(field as Omit<HudProps, 'appearance' | 'multiline'>)} />
  }
  const { multiline = false, ...field } = props as Omit<FigmaProps | FigmaMultilineProps, 'appearance'>
  if (multiline)
    return <FigmaTextArea {...(field as Omit<FigmaMultilineProps, 'appearance' | 'multiline'>)} />
  return <InputField {...(field as Omit<FigmaProps, 'appearance' | 'multiline'>)} surface="explorer" />
}

import { hasRenderableContent } from '../../content.helpers'
import { PasswordVisibilityIcon, InputErrorIcon } from './InputField.icons'
import {
  useEffect,
  useId,
  useImperativeHandle,
  useRef,
  useState,
  type InputHTMLAttributes,
  type ReactNode,
  type Ref
} from 'react'
import styles from './InputField.module.css'

/**
 * A field's visible name: text, or elements such as a form's own required mark. Elements are laid out as flex items
 * so they keep their own type, which drops the space between top-level text and an element: wrap mixed text and
 * elements in one element.
 */
export type InputFieldLabel = Exclude<ReactNode, undefined | null | boolean>

export type InputFieldProps = Omit<
  InputHTMLAttributes<HTMLInputElement>,
  'size' | 'children' | 'dangerouslySetInnerHTML'
> & {
  /** The visible name above the field. */
  label: InputFieldLabel
  ref?: Ref<HTMLInputElement>
  labelHidden?: boolean
  hint?: string
  hintIcon?: ReactNode
  action?: ReactNode
  /** The line under the label: text, or elements such as a form's own styled note. */
  description?: ReactNode
  error?: string
  counter?: string
  suffix?: string
  leadingIcon?: ReactNode
  trailingIcon?: ReactNode
  allowPasswordReveal?: boolean
  revealLabel?: string
  hideLabel?: string
  /** `false` hides a number field's native increment and decrement arrows, for amounts typed by hand. */
  steppers?: boolean
}

export function InputField({
  label,
  ref: forwardedRef,
  labelHidden = false,
  hint,
  hintIcon,
  action,
  description,
  error,
  counter,
  suffix,
  leadingIcon,
  trailingIcon,
  allowPasswordReveal = false,
  revealLabel = 'Show password',
  hideLabel = 'Hide password',
  steppers = true,
  type = 'text',
  id,
  className,
  'aria-describedby': describedBy,
  ...input
}: InputFieldProps & { surface: 'explorer' | 'web' }) {
  const generatedId = useId()
  const inputId = id ?? generatedId
  const canReveal = type === 'password' && allowPasswordReveal && !input.disabled
  const [visibility, setVisibility] = useState({ eligible: canReveal, revealed: false })
  // Revoke visibility in this render instead of waiting for a post-paint effect.
  if (visibility.eligible !== canReveal) {
    setVisibility({ eligible: canReveal, revealed: false })
  }
  const revealed = canReveal && visibility.eligible && visibility.revealed
  const inputRef = useRef<HTMLInputElement>(null)
  useImperativeHandle(forwardedRef, () => inputRef.current!, [])
  const { surface, ...nativeInput } = input
  useEffect(() => {
    const form = inputRef.current?.form
    if (!form || !allowPasswordReveal || type !== 'password') return
    let active = true
    const completedDispatch = new MessageChannel()
    const pendingResets: Event[] = []
    completedDispatch.port1.onmessage = () => {
      if (!active) return
      const accepted = pendingResets.splice(0).some((event) => !event.defaultPrevented)
      if (accepted) setVisibility((current) => ({ ...current, revealed: false }))
    }
    const reset = (event: Event) => {
      // A task observes cancellation after native and React reset owners have run.
      pendingResets.push(event)
      completedDispatch.port2.postMessage(null)
    }
    form.addEventListener('reset', reset)
    return () => {
      active = false
      pendingResets.length = 0
      completedDispatch.port1.onmessage = null
      completedDispatch.port1.close()
      completedDispatch.port2.close()
      form.removeEventListener('reset', reset)
    }
  }, [allowPasswordReveal, type, nativeInput.form])
  const sanitized = nativeInput as InputHTMLAttributes<HTMLInputElement>
  delete sanitized.children
  delete sanitized.dangerouslySetInnerHTML
  const messageIds = fieldMessageIds(inputId, { description, error, counter, hint })
  const { descriptionId, errorId, counterId, hintId } = messageIds
  const suffixId = suffix?.trim() ? `${inputId}-suffix` : undefined
  // A field the caller marks invalid without a message of its own (a pair refused together, whose message sits
  // under both) still draws the invalid border, as the shared select and textarea do.
  const ariaInvalid = nativeInput['aria-invalid']
  const invalid = !!errorId || Boolean(ariaInvalid && ariaInvalid !== 'false')
  const ids =
    [describedBy, descriptionId, errorId, suffixId, counterId, hintId].filter(Boolean).join(' ') ||
    undefined
  return (
    <FieldChrome
      surface={surface}
      inputId={inputId}
      label={label}
      labelHidden={labelHidden}
      ids={messageIds}
      description={description}
      error={error}
      counter={counter}
      hint={hint}
      hintIcon={hintIcon}
      className={className}
    >
      <div className={styles.fieldRow}>
        <ExplorerOutline surface={surface}>
          <div
            className={surface === 'web' ? `${styles.field} ${styles.webField}` : styles.field}
            data-invalid={invalid || undefined}
          >
          {hasRenderableContent(leadingIcon) ? (
            <span className={styles.icon} aria-hidden="true">
              {leadingIcon}
            </span>
          ) : null}
          <input
            {...sanitized}
            ref={inputRef}
            id={inputId}
            type={revealed ? 'text' : type}
            aria-invalid={errorId ? true : nativeInput['aria-invalid']}
            aria-describedby={ids}
            className={styles.input}
            data-steppers={steppers ? undefined : 'hidden'}
          />
          {suffixId ? (
            <span id={suffixId} className={styles.suffix}>
              {suffix}
            </span>
          ) : null}
          {hasRenderableContent(trailingIcon) ? (
            <span className={styles.icon} aria-hidden="true">
              {trailingIcon}
            </span>
          ) : null}
          {type === 'password' && allowPasswordReveal ? (
            <button
              type="button"
              className={styles.reveal}
              aria-label={revealed ? hideLabel : revealLabel}
              disabled={nativeInput.disabled}
              onClick={() =>
                setVisibility((current) => ({ ...current, revealed: !current.revealed }))
              }
            >
              <PasswordVisibilityIcon revealed={revealed} />
            </button>
          ) : null}
          </div>
        </ExplorerOutline>
        {hasRenderableContent(action) ? <div className={styles.action}>{action}</div> : null}
      </div>
    </FieldChrome>
  )
}

/** The Explorer field's outline: 4px around the field, where its hover, focus and error rings are drawn. */
export function ExplorerOutline({
  surface,
  children
}: {
  surface: 'explorer' | 'web'
  children: ReactNode
}) {
  return surface === 'explorer' ? <div className={styles.outline}>{children}</div> : <>{children}</>
}

type FieldMessages = { description?: ReactNode; error?: string; counter?: string; hint?: string }

/** Whether a label renders: any node but nothing, `undefined`, `null` or a boolean. An empty string still does. */
export function hasLabel(label: ReactNode): boolean {
  return label != null && typeof label !== 'boolean'
}

/** The ids of a field's description and status lines, set only for the lines that have text. */
export function fieldMessageIds(inputId: string, messages: FieldMessages) {
  const id = (part: keyof FieldMessages) => {
    const message = messages[part]
    const shown = typeof message === 'string' ? message.trim() !== '' : hasLabel(message)
    return shown ? `${inputId}-${part}` : undefined
  }
  return {
    descriptionId: id('description'),
    errorId: id('error'),
    counterId: id('counter'),
    hintId: id('hint')
  }
}

/**
 * The frame every web and Explorer field shares: its label, description and status lines around the
 * control the caller passes as children. `ids` are the caller's, from `fieldMessageIds`, so the lines
 * carry the same ids the control's `aria-describedby` names.
 */
export function FieldChrome({
  surface,
  inputId,
  label,
  labelHidden,
  description,
  error,
  counter,
  hint,
  hintIcon,
  className,
  ids,
  children
}: FieldMessages & {
  surface: 'explorer' | 'web'
  inputId: string
  ids: ReturnType<typeof fieldMessageIds>
  label?: ReactNode
  labelHidden?: boolean
  hintIcon?: ReactNode
  className?: string
  children: ReactNode
}) {
  const { descriptionId, errorId, counterId, hintId } = ids
  return (
    <div className={[styles.root, className].filter(Boolean).join(' ')} data-surface={surface}>
      {hasLabel(label) ? (
        <label className={styles.label} htmlFor={inputId} data-hidden={labelHidden || undefined}>
          {label}
        </label>
      ) : null}
      {descriptionId ? (
        <div id={descriptionId} className={styles.description}>
          {description}
        </div>
      ) : null}
      {children}
      {errorId || counterId || hintId ? (
        <div className={styles.status}>
          {counterId ? <span id={counterId}>{counter}</span> : null}
          {errorId ? (
            <FieldError id={errorId} surface={surface}>
              {error}
            </FieldError>
          ) : null}
          {hintId ? (
            <div className={styles.hint}>
              {hasRenderableContent(hintIcon) ? (
                <span className={styles.icon} aria-hidden="true">
                  {hintIcon}
                </span>
              ) : null}
              <span id={hintId}>{hint}</span>
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  )
}

export type FieldErrorProps = {
  /** The message. A missing, empty or blank message renders nothing. */
  children?: string
  /** The message's id, for the `aria-describedby` of the control it belongs to. */
  id?: string
  /** The field look it matches: the web fields' (the default) or the Explorer fields'. */
  surface?: 'explorer' | 'web'
}

/**
 * A field's error line, the warning icon beside the message, as every shared field draws its own. It is for a
 * control without a shared field around it, such as a file picker or a checkbox, so its error reads as theirs.
 */
export function FieldError({ children, id, surface = 'web' }: FieldErrorProps) {
  if (!children?.trim()) return null
  return (
    <div className={styles.errorRow} data-surface={surface}>
      <InputErrorIcon surface={surface} className={styles.errorIcon} />
      <div id={id} className={styles.error}>
        {children}
      </div>
    </div>
  )
}

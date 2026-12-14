import { useRef } from 'react'
import type { CSSProperties, KeyboardEvent, ReactNode } from 'react'
import styles from './SegmentedSwitch.module.css'

export type SegmentedSwitchSize = 'lg' | 'md' | 'sm' | 'xs' | 'xxs'

type Name = { 'aria-label': string; 'aria-labelledby'?: undefined } | { 'aria-labelledby': string; 'aria-label'?: undefined }

/**
 * `device` fixes the Figma viewport; without it the switch follows the viewport. The design has no mobile
 * `xs` or `xxs`, so those sizes keep their desktop height everywhere and cannot be combined with `device="mobile"`.
 */
type Sizing =
  | { size?: 'lg' | 'md' | 'sm'; device?: 'mobile' | 'desktop' }
  | { size: 'xs' | 'xxs'; device?: 'desktop' }

type SharedProps<V extends string> = Name &
  Sizing & {
    /** The selected option's value. */
    value: V
    onChange: (value: V) => void
    disabled?: boolean
    className?: string
  }

export type SegmentedSwitchTextOption<V extends string = string> = { value: V; label: string }
export type SegmentedSwitchTextProps<V extends string = string> = SharedProps<V> & {
  /** Exactly two options; keep labels short (the design fits 1 to 3 characters at every size). */
  options: readonly [SegmentedSwitchTextOption<V>, SegmentedSwitchTextOption<V>]
}

export type SegmentedSwitchIconOption<V extends string = string> = {
  value: V
  /** The option's name: shown with `display="label"` or `"both"`, and its accessible name always. */
  label: string
  icon: ReactNode
}
export type SegmentedSwitchIconProps<V extends string = string> = SharedProps<V> & {
  options: readonly [SegmentedSwitchIconOption<V>, SegmentedSwitchIconOption<V>]
  /** Figma's show-icons and show-labels: `icon` (default), `label` or `both`. */
  display?: 'icon' | 'label' | 'both'
}

type Segment<V extends string> = { value: V; label: string; content: ReactNode; iconOnly: boolean }

function SegmentedSwitchBase<V extends string>({
  kind,
  segments,
  value,
  onChange,
  size = 'lg',
  device,
  disabled = false,
  className,
  'aria-label': ariaLabel,
  'aria-labelledby': ariaLabelledBy
}: SharedProps<V> & { kind: 'icon' | 'text'; segments: readonly Segment<V>[] }) {
  const refs = useRef<(HTMLButtonElement | null)[]>([])
  const selectedIndex = segments.findIndex(segment => segment.value === value)
  const iconOnly = segments.every(segment => segment.iconOnly)
  // An unknown value selects nothing; the first option then holds the Tab stop so the group stays reachable.
  const tabStop = selectedIndex === -1 ? 0 : selectedIndex

  const choose = (index: number) => {
    const segment = segments[index]
    if (!segment) return
    refs.current[index]?.focus()
    if (segment.value !== value) onChange(segment.value)
  }

  const onKeyDown = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    const last = segments.length - 1
    let next: number | undefined
    if (event.key === 'ArrowRight' || event.key === 'ArrowDown') next = index === last ? 0 : index + 1
    else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') next = index === 0 ? last : index - 1
    else if (event.key === 'Home') next = 0
    else if (event.key === 'End') next = last
    if (next === undefined) return
    event.preventDefault()
    choose(next)
  }

  return (
    <div
      role="radiogroup"
      aria-label={ariaLabel}
      aria-labelledby={ariaLabelledBy}
      aria-disabled={disabled || undefined}
      data-kind={kind}
      data-icon-only={iconOnly || undefined}
      data-size={size}
      data-device={device}
      className={[styles.root, className].filter(Boolean).join(' ')}
    >
      {/* One pill for the whole group, placed from the selected index so it slides between options. With nothing
          selected there is no pill; the first selection then shows it in place. */}
      {selectedIndex !== -1 && (
        <span
          aria-hidden="true"
          className={styles.indicator}
          style={{ '--ss-index': selectedIndex, '--ss-count': segments.length } as CSSProperties}
        />
      )}
      {segments.map((segment, index) => {
        const checked = index === selectedIndex
        return (
          <button
            key={segment.value}
            ref={node => {
              refs.current[index] = node
            }}
            type="button"
            role="radio"
            aria-checked={checked}
            aria-label={segment.iconOnly ? segment.label : undefined}
            tabIndex={index === tabStop ? 0 : -1}
            disabled={disabled}
            className={styles.option}
            onClick={() => choose(index)}
            onKeyDown={event => onKeyDown(event, index)}
          >
            {segment.content}
          </button>
        )
      })}
    </div>
  )
}

/** Two-option text toggle (Figma `segmented-switch-text`), such as a grid density x2 / x3. A radio group. */
export function SegmentedSwitchText<V extends string>({ options, ...rest }: SegmentedSwitchTextProps<V>) {
  const segments = options.map(option => ({
    value: option.value,
    label: option.label,
    iconOnly: false,
    content: <span className={styles.label}>{option.label}</span>
  }))
  return <SegmentedSwitchBase kind="text" segments={segments} {...rest} />
}

/** Two-option switch with icons and/or labels (Figma `segmented-switch-icon`), such as MANA / USD or Map / Scene. */
export function SegmentedSwitchIcon<V extends string>({ options, display = 'icon', ...rest }: SegmentedSwitchIconProps<V>) {
  const segments = options.map(option => ({
    value: option.value,
    label: option.label,
    iconOnly: display === 'icon',
    content: (
      <>
        {display !== 'label' && (
          <span className={styles.icon} aria-hidden="true">
            {option.icon}
          </span>
        )}
        {display !== 'icon' && <span className={styles.label}>{option.label}</span>}
      </>
    )
  }))
  return <SegmentedSwitchBase kind="icon" segments={segments} {...rest} />
}

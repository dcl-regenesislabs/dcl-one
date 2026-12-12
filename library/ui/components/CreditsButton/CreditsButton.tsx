import type { AnchorHTMLAttributes, ButtonHTMLAttributes, MouseEvent, ReactNode } from 'react'
import { ShopCredits } from '../../foundations/icons'
import { secureRel } from '../../link.helpers'
import { Spinner } from '../Spinner/Spinner'
import styles from './CreditsButton.module.css'

type OwnProps = {
  /** Defaults to "Buy credits"; shown upper-case. */
  label?: ReactNode
  disabled?: boolean
  /** Shows a spinner over the content, keeps the size and the accessible name, and stops activation. */
  loading?: boolean
  className?: string
}

type NativeButton = Omit<ButtonHTMLAttributes<HTMLButtonElement>, keyof OwnProps | 'children' | 'dangerouslySetInnerHTML'> & {
  href?: undefined
}
type NativeLink = Omit<AnchorHTMLAttributes<HTMLAnchorElement>, keyof OwnProps | 'children' | 'dangerouslySetInnerHTML'> & {
  href: string
}

export type CreditsButtonProps = OwnProps & (NativeButton | NativeLink)

const block = (event: MouseEvent<HTMLElement>) => event.preventDefault()

/** The call to buy Shop credits: a gradient face in a 4px frame, ringed with the same gradient on hover and press. */
export function CreditsButton(props: CreditsButtonProps) {
  const { label = 'Buy credits', disabled = false, loading = false, className, ...rest } = props
  const inert = disabled || loading
  const shared = {
    className: [styles.root, className].filter(Boolean).join(' '),
    'aria-busy': loading || undefined,
    'data-disabled': disabled || undefined,
    'data-loading': loading || undefined
  }
  const content = (
    <span className={styles.face}>
      <ShopCredits className={styles.icon} aria-hidden="true" focusable="false" />
      <span className={styles.label}>{label}</span>
      {loading && <Spinner variant="light" size={20} className={styles.spinner} aria-hidden="true" />}
    </span>
  )

  if (rest.href !== undefined) {
    const { href, target, rel, onClick, ...link } = rest as NativeLink
    return (
      <a
        {...link}
        {...shared}
        href={inert ? undefined : href}
        target={target}
        rel={secureRel(target, rel)}
        // Without its href an anchor loses the link role; keep it so the unavailable link stays listed.
        role={inert ? 'link' : link.role}
        aria-disabled={inert || undefined}
        tabIndex={inert ? -1 : link.tabIndex}
        onClick={inert ? block : onClick}
      >
        {content}
      </a>
    )
  }

  const { type = 'button', ...button } = rest as NativeButton
  return (
    <button
      {...button}
      {...shared}
      type={type}
      disabled={disabled}
      aria-disabled={loading || undefined}
      onClick={loading ? block : button.onClick}
    >
      {content}
    </button>
  )
}

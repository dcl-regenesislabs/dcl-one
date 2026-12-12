import type { AnchorHTMLAttributes, ButtonHTMLAttributes, MouseEvent, ReactNode } from 'react'
import { GeneralApple, GeneralWindows } from '../../foundations/icons'
import { secureRel } from '../../link.helpers'
import cta from '../CtaButton/CtaButton.module.css'
import styles from './ButtonDownload.module.css'

export type ButtonDownloadPlatform = 'apple' | 'windows' | 'google-play'

type OwnProps = {
  /** `primary` downloads the installer for `platform`; `secondary` is the Epic Games store, with fixed copy. */
  variant?: 'primary' | 'secondary'
  size?: 'xl' | 'lg' | 'md' | 'sm'
  /** The platform mark at the end of a primary button. Ignored by `secondary`, which shows the Epic Games mark. */
  platform?: ButtonDownloadPlatform
  /** Defaults to "Download for" (Apple, Windows), "Download on" (Google Play) or "Download on Epic Games". */
  label?: ReactNode
  /** Names the platform mark for assistive technology, e.g. "Windows", so the name reads "Download for Windows". */
  platformLabel?: string
  disabled?: boolean
  /** Shows the spinner in place of the mark and stops activation. */
  loading?: boolean
  className?: string
}

type NativeButton = Omit<ButtonHTMLAttributes<HTMLButtonElement>, keyof OwnProps | 'children'> & {
  href?: undefined
}
type NativeLink = Omit<AnchorHTMLAttributes<HTMLAnchorElement>, keyof OwnProps | 'children'> & {
  href: string
}

export type ButtonDownloadProps = OwnProps & (NativeButton | NativeLink)

const block = (event: MouseEvent<HTMLElement>) => event.preventDefault()

const PLATFORM_NAMES: Record<ButtonDownloadPlatform | 'epic', string> = {
  apple: 'macOS',
  windows: 'Windows',
  'google-play': 'Google Play',
  epic: 'Epic Games'
}

function EpicGamesMark() {
  return (
    <svg className={styles.mark} viewBox="0 0 20 20" fill="currentColor" focusable="false" aria-hidden="true">
      <path
        fillRule="evenodd"
        clipRule="evenodd"
        d="M3.33 .83c-.33 0-.65.14-.88.37-.24.23-.37.55-.37.88v13.33c0 .08.02.16.07.23.04.07.1.12.18.15l7.5 3.34a.42.42 0 0 0 .34 0l7.5-3.34a.42.42 0 0 0 .25-.38V2.08A1.25 1.25 0 0 0 16.67.83H3.33Zm8.55 9.8h-1.25V3.54h1.25v7.08Zm-5.21 4.79L10 17.08l3.33-1.66H6.67Zm0-11.88H4.37v7.08h2.3V9.38H5.62V7.7h1.04V6.46H5.62V4.79h1.04V3.54Zm2.08 0H7.29v7.08h1.25V8.54h.21c.82 0 1.46-.65 1.46-1.46V5c0-.81-.64-1.46-1.46-1.46Zm0 3.75h-.2v-2.5h.2c.12 0 .21.1.21.21v2.08c0 .12-.09.21-.2.21Zm3.55-2.7c0-.58.46-1.05 1.04-1.05h1.25c.58 0 1.04.47 1.04 1.05v1.66h-1.25V4.79h-.83v4.59h.83V7.92h1.25v1.66c0 .58-.46 1.05-1.04 1.05h-1.25c-.58 0-1.04-.47-1.04-1.05v-5Zm-7.71 8.95h10v-1.25h-10v1.25Z"
      />
    </svg>
  )
}

function GooglePlayMark() {
  return (
    <svg className={styles.mark} viewBox="0 0 21 22" fill="currentColor" focusable="false" aria-hidden="true">
      <path d="M0 3.36C0 .79 2.78-.83 5.02.45l13.31 7.59c2.26 1.29 2.26 4.54 0 5.83L5.02 21.46C2.78 22.74 0 21.12 0 18.55V3.36Zm10.81 10.36a1.72 1.72 0 0 0-2.45 0l-5.41 5.52a1.1 1.1 0 0 1-.45.27c.39.35.98.45 1.5.16l8.11-4.63-1.3-1.32ZM2.06 17.21l4.89-4.99a1.72 1.72 0 0 0 0-2.4L2.06 4.87v12.34Zm10.15-7.4a1.72 1.72 0 0 0 0 2.4l1.6 1.61c.05.05.09.11.13.17l3.36-1.92c.87-.5.87-1.75 0-2.24l-3.28-1.87-1.81 1.85ZM3.99 2.24a1.27 1.27 0 0 0-1.5.17c.07.04.14.1.2.16l5.66 5.73c.68.68 1.78.68 2.45 0l1.37-1.4-8.18-4.66Z" />
    </svg>
  )
}

function Mark({ name, label }: { name: ButtonDownloadPlatform | 'epic'; label?: string }) {
  const icon =
    name === 'apple' ? (
      <GeneralApple className={styles.mark} aria-hidden="true" />
    ) : name === 'windows' ? (
      <GeneralWindows className={styles.mark} aria-hidden="true" />
    ) : name === 'google-play' ? (
      <GooglePlayMark />
    ) : (
      <EpicGamesMark />
    )
  return (
    <span className={styles.markSlot} role="img" aria-label={label ?? PLATFORM_NAMES[name]}>
      {icon}
    </span>
  )
}

/** The download call to action: the shared CTA face in its 4px frame, ringed white on hover and press. */
export function ButtonDownload(props: ButtonDownloadProps) {
  const {
    variant = 'primary',
    size = 'xl',
    platform = 'windows',
    label,
    platformLabel,
    disabled = false,
    loading = false,
    className,
    ...rest
  } = props
  const inert = disabled || loading
  const mark = variant === 'secondary' ? 'epic' : platform
  const text =
    label ?? (variant === 'secondary' || platform === 'google-play' ? 'Download on' : 'Download for')
  const shared = {
    className: [styles.root, styles[size], className].filter(Boolean).join(' '),
    'data-variant': variant,
    'aria-busy': loading || undefined,
    'data-disabled': disabled || undefined,
    'data-loading': loading || undefined
  }
  // The space keeps the accessible name "Download for Windows", not "Download forWindows".
  const content = (
    // The frame resets its own font, so the size's text style goes on the face.
    <span className={[styles.face, cta[`${size}Text`]].join(' ')}>
      <span>{text}</span>{' '}
      {loading ? (
        <span className={cta.spinner} role="img" aria-label={platformLabel ?? PLATFORM_NAMES[mark]} />
      ) : (
        <Mark name={mark} label={platformLabel} />
      )}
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

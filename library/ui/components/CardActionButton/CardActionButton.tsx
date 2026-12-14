import { cloneElement, isValidElement, type AnchorHTMLAttributes, type ButtonHTMLAttributes, type ReactNode } from 'react'
import { GeneralLike, GeneralLikeFilled } from '../../foundations/icons/general'
import { MaskIcon, type MaskIconProps } from '../MaskIcon/MaskIcon'
import styles from './CardActionButton.module.css'

type ToggleAppearance = {
  appearance: 'toggle'
  size?: 'xl' | 'lg' | 'md' | 'sm'
  viewport?: 'desktop' | 'mobile' | 'responsive'
  /** Shows the idle background. */
  container?: boolean
  /**
   * The glyph's size in px, where a card's design nests a larger glyph than the size's own. It sizes an SVG, an image
   * and a MaskIcon alike; without it a MaskIcon keeps the size its caller gave it.
   */
  iconSize?: 16 | 20 | 24
  /**
   * Keeps the hover fill while pressed, and gives a keyboard focus the same fill on any pointer, for toggles whose
   * pressed state is only their glyph (the HUD's Places votes).
   */
  pressedHover?: boolean
}

type BaseProps = Omit<ButtonHTMLAttributes<HTMLButtonElement>, 'children'> & {
  'aria-label': string
  icon?: ReactNode
}

export type CardActionButtonProps = BaseProps &
  (
    | {
        appearance?: 'legacy'
        size?: 'md' | 'sm'
        viewport?: never
        container?: never
        iconSize?: never
        pressedHover?: never
        pressedIcon?: never
      }
    | (ToggleAppearance & {
        /** Icon used when the toggle is on. */
        pressedIcon?: ReactNode
      })
  )

/** A MaskIcon draws its size inline, which no stylesheet overrides: `iconSize` reaches it as its `size`. */
function sized(icon: ReactNode, iconSize: number | undefined): ReactNode {
  if (iconSize == null || !isValidElement<MaskIconProps>(icon) || icon.type !== MaskIcon) return icon
  return cloneElement(icon, { size: iconSize, width: undefined, height: undefined })
}

/** An icon-only card action. Persistent toggles expose their state via aria-pressed. */
export function CardActionButton({
  appearance = 'legacy',
  icon,
  size,
  className,
  type = 'button',
  viewport = 'desktop',
  container = true,
  iconSize,
  pressedHover,
  pressedIcon,
  ...rest
}: CardActionButtonProps) {
  const toggle = appearance === 'toggle'
  const pressed = rest['aria-pressed'] === true || rest['aria-pressed'] === 'true'
  // A busy toggle is disabled while its request runs, and still shows the state it holds.
  const showPressed = toggle && pressed
  const DefaultIcon = showPressed ? GeneralLikeFilled : GeneralLike
  return (
    <button
      {...rest}
      type={type}
      className={[styles.root, !toggle && size === 'sm' && styles.sm, className].filter(Boolean).join(' ')}
      data-appearance={toggle ? 'toggle' : undefined}
      data-size={toggle ? (size ?? 'lg') : undefined}
      data-viewport={toggle ? viewport : undefined}
      data-container={toggle ? container : undefined}
      data-icon-size={toggle ? iconSize : undefined}
      data-pressed-hover={toggle && pressedHover ? true : undefined}
    >
      {sized((showPressed ? pressedIcon : undefined) ?? icon, iconSize) ?? (
        <DefaultIcon className={styles.icon} focusable="false" aria-hidden="true" />
      )}
    </button>
  )
}

export type CardActionLinkProps = Omit<AnchorHTMLAttributes<HTMLAnchorElement>, 'children' | 'href'> & {
  'aria-label': string
  href: string
  icon: ReactNode
} & (Omit<ToggleAppearance, 'container' | 'pressedHover'> | { appearance?: 'legacy'; size?: never; viewport?: never; iconSize?: never })

/** A card action that opens a URL and retains native link behavior. */
export function CardActionLink({
  icon,
  className,
  appearance,
  size = 'lg',
  viewport = 'desktop',
  iconSize,
  ...rest
}: CardActionLinkProps) {
  return (
    <a
      {...rest}
      className={[styles.root, className].filter(Boolean).join(' ')}
      data-appearance={appearance === 'toggle' ? appearance : undefined}
      data-size={appearance === 'toggle' ? size : undefined}
      data-viewport={appearance === 'toggle' ? viewport : undefined}
      data-icon-size={appearance === 'toggle' ? iconSize : undefined}
    >
      {sized(icon, appearance === 'toggle' ? iconSize : undefined)}
    </a>
  )
}

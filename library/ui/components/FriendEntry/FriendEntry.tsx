import type { ComponentType, MouseEvent, ReactNode } from 'react'
import { textClasses } from '../../text-styles'
import styles from './FriendEntry.module.css'

type Identity = {
  avatar: ReactNode
  name: ReactNode
  description?: string
}

type ProfileLink = ComponentType<{
  to: string
  className?: string
  onClick?: (event: MouseEvent<HTMLAnchorElement>) => void
  children?: ReactNode
}>

export type FriendEntryProps = Identity &
  (
    | {
        appearance: 'web'
        href: string
        linkComponent: ProfileLink
        onOpen?: () => void
      }
    | {
        appearance: 'hud'
        onOpen: () => void
        onAvatarMenu: (event: MouseEvent<HTMLButtonElement>) => void
        actions: ReactNode
        aside?: ReactNode
        menuOpen?: boolean
        className?: string
      }
  )

/** One social list row. The caller supplies the portrait, identity and surface-specific actions. */
export function FriendEntry(props: FriendEntryProps) {
  const identity = (
    <span className={styles.identity}>
      <span
        className={
          props.appearance === 'web' ? `${styles.name} ${textClasses.bodySmStrong}` : styles.name
        }
      >
        {props.name}
      </span>
      {props.description ? <span className={styles.description}> {props.description}</span> : null}
    </span>
  )

  if (props.appearance === 'web') {
    const Link = props.linkComponent
    return (
      <Link to={props.href} className={styles.web} onClick={props.onOpen}>
        {props.avatar}
        {identity}
      </Link>
    )
  }

  return (
    <div
      className={[styles.hud, props.className].filter(Boolean).join(' ')}
      data-menu-open={props.menuOpen || undefined}
    >
      <button type="button" className={styles.open} onClick={props.onOpen}>
        {identity}
      </button>
      <button
        type="button"
        className={styles.avatar}
        aria-label="Open menu"
        data-ui-sound="menu"
        onClick={props.onAvatarMenu}
      >
        {props.avatar}
      </button>
      {props.aside ? <div className={styles.aside}>{props.aside}</div> : null}
      <div className={styles.actions}>{props.actions}</div>
    </div>
  )
}

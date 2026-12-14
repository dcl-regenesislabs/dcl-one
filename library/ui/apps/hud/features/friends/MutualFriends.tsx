import { Avatar } from '../../design'
import { knownUserColor } from '../session/profileStore'
import type { MutualFriend } from '../session/useEngineSession'
import styles from './MutualFriends.module.css'

export function MutualFriends({
  list,
  size = 24,
  countFirst = false,
  className
}: {
  list: MutualFriend[] | undefined
  size?: number
  /** The count leads, in the passport's text, and the faces follow it. */
  countFirst?: boolean
  className?: string
}): React.JSX.Element | null {
  if (!list || list.length === 0) return null
  const faces = list
    .slice(0, 3)
    .map((m) => <Avatar key={m.address} src={m.picture} name={m.name} color={knownUserColor(m.address, m.name)} size={size} className={styles.face} />)
  return (
    <div className={[styles.mutuals, countFirst && styles.countFirst, className].filter(Boolean).join(' ')}>
      {!countFirst && faces}
      <span>{list.length} Mutual</span>
      {countFirst && faces}
    </div>
  )
}

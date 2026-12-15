import { Avatar } from '../../design'
import { knownUserColor } from '../session/profileStore'
import type { MutualFriend } from '../session/useEngineSession'
import styles from './MutualFriends.module.css'

export function MutualFriends({
  list,
  size = 24,
  emphasis = false,
  className
}: {
  list: MutualFriend[] | undefined
  size?: number
  /** The passport's row: the wallet line's text, the count in semibold. */
  emphasis?: boolean
  className?: string
}): React.JSX.Element | null {
  if (!list || list.length === 0) return null
  return (
    <div className={[styles.mutuals, emphasis && styles.emphasis, className].filter(Boolean).join(' ')}>
      <span className={styles.faces}>
        {list.slice(0, 3).map((m) => (
          <Avatar key={m.address} src={m.picture} name={m.name} color={knownUserColor(m.address, m.name)} size={size} className={styles.face} />
        ))}
      </span>
      <span>
        <span className={styles.count}>{list.length}</span> Mutual
      </span>
    </div>
  )
}

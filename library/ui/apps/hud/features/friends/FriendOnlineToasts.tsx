import { useSyncExternalStore } from 'react'
import { Avatar, VerifiedBadge } from '../../design'
import { shortAddr, splitName } from '@explorer-core/lib/identity'
import { knownUserColor, useProfile } from '../session/profileStore'
import styles from './FriendOnlineToasts.module.css'
import { DclLogo } from '@dcl/one-ui'

export const FRIEND_ONLINE_MS = 5000

interface Item {
  id: number
  address: string
}

let items: Item[] = []
let nextId = 0
const listeners = new Set<() => void>()
const emit = (): void => listeners.forEach((l) => l())

export function toastFriendOnline(address: string): void {
  const id = ++nextId
  items = [...items, { id, address }]
  emit()
  setTimeout(() => {
    items = items.filter((t) => t.id !== id)
    emit()
  }, FRIEND_ONLINE_MS)
}

const subscribe = (cb: () => void): (() => void) => {
  listeners.add(cb)
  return () => listeners.delete(cb)
}
const getSnapshot = (): Item[] => items

function Pill({ address }: { address: string }): React.JSX.Element {
  const profile = useProfile(address)
  const name = splitName(profile?.name ?? '').base || shortAddr(address)
  const color = knownUserColor(address, name)
  const claimed = profile?.hasClaimedName === true
  return (
    <div className={styles.pill} role="status">
      <Avatar src={profile?.picture} name={name} alt="" color={color} size={24} className={styles.avatar} />
      <span className={styles.name} style={{ color }}>
        {name}
      </span>
      {profile != null && !claimed && <span className={styles.tag}>#{address.slice(-4)}</span>}
      {claimed && <VerifiedBadge size={14} className={styles.mark} />}
      {profile?.official === true && (
        <span className={styles.official} aria-label="Official" title="Official">
          <DclLogo size={13} />
        </span>
      )}
      <span className={styles.text}>Is Online</span>
    </div>
  )
}

export function FriendOnlineToastHost(): React.JSX.Element {
  const list = useSyncExternalStore(subscribe, getSnapshot)
  return (
    <div className={styles.host} aria-live="polite">
      {list.map((t) => (
        <Pill key={t.id} address={t.address} />
      ))}
    </div>
  )
}

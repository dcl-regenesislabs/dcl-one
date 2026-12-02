import {
  Button,
  CopyFeedback,
  Modal,
  ProfilePic,
  SearchBar,
  Spinner,
  textClasses
} from '../../../index'
import { GeneralPlayers, GeneralSearch, MenusShare } from '../../../foundations/icons'

import {
  useState,
  type ComponentType,
  type MouseEvent,
  type ReactNode,
  type RefObject
} from 'react'
import styles from './ProfileOwnerActions.module.css'

type Friend = { key: string; href: string; name: string; addressLabel: string; picture?: string }
type FriendLink = ComponentType<{
  to: string
  className?: string
  onClick?: (event: MouseEvent<HTMLAnchorElement>) => void
  children?: ReactNode
}>

export function ProfileFriendsDialog({
  mutual = false,
  total,
  friends,
  pending,
  failed,
  loadingMore,
  showMore,
  moreFailed,
  close,
  onRetry,
  onMore,
  returnFocusRef,
  returnFocusFallbackRef,
  linkComponent: Link
}: {
  mutual?: boolean
  total: number
  friends?: readonly Friend[]
  pending: boolean
  failed: boolean
  loadingMore: boolean
  showMore: boolean
  moreFailed: boolean
  close: () => void
  onRetry: () => void
  onMore: () => void
  returnFocusRef?: RefObject<HTMLElement | null>
  returnFocusFallbackRef?: RefObject<HTMLElement | null>
  linkComponent: FriendLink
}) {
  const [search, setSearch] = useState('')
  const needle = search.trim().toLowerCase()
  const visible = friends?.filter(
    ({ name, key, addressLabel }) =>
      name.toLowerCase().includes(needle) ||
      key.toLowerCase().includes(needle) ||
      addressLabel.toLowerCase().includes(needle)
  )
  const matches = visible?.length ?? 0
  const noMatch = Boolean(needle && friends?.length && matches === 0)
  const noMatchMessage = showMore
    ? 'No matches in the loaded friends.'
    : 'No friends match your search.'
  const title = `${mutual ? 'Mutual friends' : 'Friends'} (${total})`

  return (
    <Modal
      layout="list"
      title={title}
      returnFocusRef={returnFocusRef}
      returnFocusFallbackRef={returnFocusFallbackRef}
      onClose={close}
    >
      <div className={styles.search}>
        <SearchBar
          label="Search friends"
          placeholder="Search friends"
          value={search}
          onValueChange={setSearch}
          onClear={() => setSearch('')}
          leading={<GeneralSearch size={18} />}
          appearance="pill"
        />
      </div>
      {pending ? <Spinner label={mutual ? 'Loading mutual friends' : 'Loading friends'} /> : null}
      {failed ? (
        <div role="status">
          <p>
            {mutual
              ? 'Mutual friends are unavailable right now.'
              : 'Friends are unavailable right now.'}
          </p>
          <Button variant="outline" size="sm" onClick={onRetry}>
            Try again
          </Button>
        </div>
      ) : null}
      {friends?.length === 0 ? (
        <p className={styles.empty}>
          {mutual ? 'You have no mutual friends.' : "You don't have any friends yet."}
        </p>
      ) : null}
      <p className={noMatch ? styles.empty : styles.srOnly} role="status">
        {noMatch
          ? noMatchMessage
          : needle && matches > 0
            ? `${matches} ${matches === 1 ? 'friend matches' : 'friends match'} your search.`
            : null}
      </p>
      {visible?.length ? (
        <ul className={styles.friends}>
          {visible.map((friend) => (
            <li key={friend.key}>
              <Link to={friend.href} className={styles.friend} onClick={close}>
                <ProfilePic name={friend.name} src={friend.picture} size={40} alt="" />
                <span className={styles.friendInfo}>
                  <span className={`${styles.friendName} ${textClasses.bodySmStrong}`}>
                    {friend.name}
                  </span>
                  {friend.addressLabel !== friend.name ? (
                    <span className={styles.friendAddress}>{friend.addressLabel}</span>
                  ) : null}
                </span>
              </Link>
            </li>
          ))}
        </ul>
      ) : null}
      {showMore ? (
        <div className={styles.more}>
          {moreFailed ? <p role="status">More friends could not be loaded.</p> : null}
          <Button variant="outline" size="sm" loading={loadingMore} onClick={onMore}>
            {moreFailed ? 'Try again' : 'Load more'}
          </Button>
        </div>
      ) : null}
    </Modal>
  )
}

export function ProfileFriendsButton({
  count,
  mutual = false,
  onOpen,
  triggerRef
}: {
  count: number
  mutual?: boolean
  onOpen: () => void
  triggerRef?: RefObject<HTMLButtonElement | null>
}) {
  const label = mutual ? `${count} Mutual` : `${count} ${count === 1 ? 'Friend' : 'Friends'}`
  return (
    <Button
      ref={triggerRef}
      variant={mutual ? 'text' : 'outline'}
      size="md"
      aria-haspopup="dialog"
      aria-label={mutual ? `${label} ${count === 1 ? 'friend' : 'friends'}` : undefined}
      leadingIcon={<GeneralPlayers size={18} aria-hidden="true" />}
      onClick={onOpen}
    >
      {label}
    </Button>
  )
}
export function ProfileInviteButton({ href }: { href: string }) {
  return (
    <CopyFeedback
      value={href}
      successAnnouncement="Invite link copied."
      errorAnnouncement="Couldn't copy the invite link."
      showTooltip={false}
    >
      {(copy, state) => (
        <Button
          variant="outline"
          size="md"
          leadingIcon={<MenusShare size={18} aria-hidden="true" />}
          onClick={copy}
        >
          {state === 'copied'
            ? 'Invite Copied'
            : state === 'failed'
              ? 'Copy failed'
              : 'Invite Friends'}
        </Button>
      )}
    </CopyFeedback>
  )
}

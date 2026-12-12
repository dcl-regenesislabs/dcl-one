import type { CSSProperties, ReactNode } from 'react'
import { useEffect, useId, useRef, useState } from 'react'
import { Button } from '../../../components/Button/Button'
import { WebSelect } from '../../../components/InputField/InputFieldWebControls'
import { JumpInModal } from './JumpInModal'
import { textClasses } from '../../../text-styles'
import type { PlaceCardCreator } from './cards/types'
import styles from './PlaceDetail.module.css'

type PlaceDetailData = {
  id: string
  title: string
  description: string
  image?: string | null
  coords: string
  world?: boolean
  worldName?: string | null
  live?: boolean
  liveName?: string | null
  visits?: number
  categories?: readonly string[]
  updatedAt?: string | null
  parcels?: number
  /** The share of the ratings that are likes, 0 to 100; null while nobody has rated the place. */
  approval?: number | null
  /** How many accounts saved the place. */
  favorites?: number
}

type PlaceDetailProps = {
  place?: PlaceDetailData
  creator?: PlaceDetailCreator
  notFound?: boolean
  /** Players in the scene now; with none (or on a phone) the page is the jump-in card. */
  livePlayers?: number
  mobile?: boolean
  jumpHref?: string
  onJumpIn?: () => void
  onClose?: () => void
  /** Opens the creator's profile; without it the creator's name is plain text. */
  onCreator?: (address: string) => void
  detailSlot?: ReactNode
  /** A world's scenes: with more than one, the live view's info panel picks the one to jump into. */
  scenePicker?: ScenePickerProps
  /** The live view's In-World Chat; until the host knows the room it is loading. */
  chat?: SceneChatView
  /** The signed-in account's own like and save; null until the host has read them. */
  viewer?: { liked: boolean | null; favorite: boolean } | null
  viewerLoading?: boolean
  onViewerRetry?: () => void
  /** The account `viewer` and the writes belong to; a choice made under another account is forgotten. */
  account?: string | null
  /** Saves a like (true), a dislike (false) or neither (null); when it rejects, the button goes back. */
  onLike?: (placeId: string, like: boolean | null) => Promise<unknown>
  /** Saves or removes the favorite; when it rejects, the button goes back. */
  onFavorite?: (placeId: string, favorite: boolean) => Promise<unknown>
}

type PlaceDetailCreator = Pick<
  PlaceCardCreator,
  'name' | 'avatarUrl' | 'avatarBackground' | 'foundation'
> & {
  address?: string
}

type SceneChatMessageView = {
  /** Stable sender identity while the display name loads. */
  sender: string
  timestamp: number
  message: string
  name: string
  avatarUrl: string
  avatarBackground: string
}

type SceneChatView = {
  status: 'loading' | 'ready' | 'unavailable'
  messages: SceneChatMessageView[]
}

const CHAT_LOADING: SceneChatView = { status: 'loading', messages: [] }

// A quote or a backslash is escaped and a line break is removed, so the address cannot end the string and add CSS.
const coverStyle = (cover?: string | null) =>
  cover
    ? ({
        '--cover': `url("${cover.replace(/[\\"]/g, '\\$&').replace(/[\r\n\f]/g, '')}")`
      } as CSSProperties)
    : undefined

const noop = () => {}
const detailLabels = { close: 'Close', jumpIn: 'Jump in', copied: 'Copied!' }

const formatTime = (timestamp: number) =>
  new Date(timestamp).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })

function ChatMessage({ message }: { message: SceneChatMessageView }) {
  const { name, avatarUrl, avatarBackground } = message
  return (
    <div className={styles.message}>
      <div className={styles.messageHeader}>
        <img
          className={styles.messageAvatar}
          src={avatarUrl}
          alt=""
          style={{ '--avatar-bg': avatarBackground } as CSSProperties}
        />
        <span className={styles.messageName}>{name}</span>
        <span className={styles.messageTime}>{formatTime(message.timestamp)}</span>
      </div>
      <div className={styles.messageText}>{message.message}</div>
    </div>
  )
}

/** A key for each line that stays with the line when older lines leave the list: its time and sender, with a count for lines of one sender in one millisecond. */
function messageKeys(messages: SceneChatMessageView[]): string[] {
  const seen = new Map<string, number>()
  return messages.map((m) => {
    const line = `${m.timestamp}:${m.sender}`
    const n = seen.get(line) ?? 0
    seen.set(line, n + 1)
    return `${line}:${n}`
  })
}

/**
 * The In-World Chat column: always the same shell (header, messages, jump-in footer); while the room is being
 * asked for it shows the empty state, and when there is no room it says so. Read-only: viewers take part from the client.
 */
function SceneChatPanel({
  chat,
  title,
  jumpHref
}: {
  chat: SceneChatView
  title: string
  jumpHref?: string
}) {
  const keys = messageKeys(chat.messages)
  const endRef = useRef<HTMLDivElement>(null)
  const count = chat.messages.length
  useEffect(() => {
    endRef.current?.scrollIntoView?.({ behavior: 'smooth', block: 'nearest', inline: 'nearest' })
  }, [count])
  const empty = chat.status !== 'ready' || count === 0
  return (
    <div className={styles.chat}>
      <div className={styles.chatHeader}>
        <h2 className={styles.chatTitle}>In-World Chat</h2>
      </div>
      <div
        role={empty ? undefined : 'region'}
        aria-label={empty ? undefined : 'Chat messages'}
        tabIndex={empty ? undefined : 0}
        className={
          empty ? styles.chatMessages : `${styles.chatMessages} ${styles.chatMessagesList}`
        }
      >
        {empty ? (
          <p className={`${textClasses.bodyMd} ${styles.chatEmpty}`}>
            {chat.status === 'unavailable' ? 'Chat is unavailable right now.' : 'No messages yet.'}
          </p>
        ) : (
          <>
            {chat.messages.map((m, i) => (
              <ChatMessage key={keys[i]} message={m} />
            ))}
            <div ref={endRef} />
          </>
        )}
      </div>
      <p className={styles.chatFooter}>
        Jump into{' '}
        {jumpHref ? (
          <a className={styles.chatLink} href={jumpHref} target="_blank" rel="noopener noreferrer">
            {title}
          </a>
        ) : (
          title
        )}{' '}
        in Decentraland to participate in the chat.
      </p>
    </div>
  )
}

function SceneWatcher({ place, jumpHref }: { place: PlaceDetailData; jumpHref?: string }) {
  const [launched, setLaunched] = useState(false)
  return (
    <div className={styles.watcher}>
      <div className={styles.video}>
        {launched && jumpHref ? (
          <iframe
            className={styles.frame}
            src={jumpHref}
            title={place.title}
            allow="fullscreen; clipboard-read; clipboard-write"
          />
        ) : (
          <div className={styles.launch} style={coverStyle(place.image)} />
        )}
      </div>
      <div className={styles.controls}>
        <div className={styles.controlButtons}>
          {launched ? (
            <Button variant="inverse" size="md" onClick={() => setLaunched(false)}>
              Stop
            </Button>
          ) : (
            <Button
              variant="inverse"
              size="md"
              disabled={!jumpHref}
              onClick={() => setLaunched(true)}
            >
              Explore the scene
            </Button>
          )}
        </div>
      </div>
    </div>
  )
}

type ScenePickerProps = {
  options: { value: string; label: string }[]
  value: string
  onChange: (value: string) => void
}

function ScenePicker({ options, value, onChange }: ScenePickerProps) {
  const id = useId()
  return (
    <div className={styles.pickerRow}>
      <label htmlFor={id} className={styles.pickerLabel}>
        Scene
      </label>
      <div className={styles.pickerField}>
        <WebSelect id={id} value={value} onChange={(e) => onChange(e.target.value)}>
          {options.map((o) => (
            <option key={o.value} value={o.value}>
              {o.label}
            </option>
          ))}
        </WebSelect>
      </div>
    </div>
  )
}

function PlaceDetail({
  place,
  creator,
  notFound = false,
  livePlayers = 0,
  mobile = false,
  jumpHref,
  onJumpIn,
  onClose,
  onCreator,
  detailSlot,
  scenePicker,
  chat = CHAT_LOADING,
  viewer,
  viewerLoading,
  onViewerRetry,
  account,
  onLike,
  onFavorite
}: PlaceDetailProps) {
  const creatorAddress = creator?.address
  if (notFound || !place) {
    return (
      <div className={styles.page}>
        <div className={styles.notFound}>
          <h1 className={styles.title}>Scene not found</h1>
          <p className={styles.notFoundHint}>
            We couldn&apos;t load that place or world. It may have been removed.
          </p>
        </div>
      </div>
    )
  }
  const watching = !mobile && livePlayers > 0
  const location = place.world ? place.worldName || '' : place.coords
  return (
    <div className={styles.page}>
      <JumpInModal
        pageContent
        labels={detailLabels}
        place={{
          ...place,
          image: place.image ?? null,
          creator,
          coords: location,
          jumpHref,
          users: livePlayers
        }}
        location={
          watching && jumpHref ? (
            <a
              href={jumpHref}
              target="_blank"
              rel="noopener noreferrer"
              aria-label={`Jump into ${location} (opens in a new tab)`}
            >
              {location}
            </a>
          ) : (
            location
          )
        }
        onCreator={creatorAddress && onCreator ? () => onCreator(creatorAddress) : undefined}
        onClose={onClose ?? noop}
        onJumpIn={onJumpIn}
        retryTravel={onJumpIn}
        viewerActions={{ viewer, viewerLoading, onViewerRetry, account, onLike, onFavorite }}
      >
        {detailSlot}
        {scenePicker && scenePicker.options.length > 1 && <ScenePicker {...scenePicker} />}
        {watching && (
          <div className={styles.liveScene}>
            <section className={styles.viewer} aria-label={place.title}>
              <SceneWatcher place={place} jumpHref={jumpHref} />
            </section>
            <div className={styles.chatColumn}>
              <SceneChatPanel chat={chat} title={place.title} jumpHref={jumpHref} />
            </div>
          </div>
        )}
      </JumpInModal>
    </div>
  )
}

export { PlaceDetail }
export type { PlaceDetailCreator, PlaceDetailProps, SceneChatView }

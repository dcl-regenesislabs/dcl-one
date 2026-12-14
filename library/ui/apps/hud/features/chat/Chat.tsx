// React DOM chat — Explorer 2.0 design, three states:
//   • collapsed (hidden): a borderless translucent input bar; focusing it opens chat
//   • open + idle (not hovered/focused): translucent — bubbles float over the world
//   • open + active (hover/focus): full solid panel — navbar, emoji, members, borders
// Incoming messages come from the bridge getChatStream relay; sends go via BevyApi.sendChat.

import { Fragment, memo, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import type { ChatLine, ChatState, Conversation } from '../session/useEngineSession'
import type { DmUserState, MessageReaction, NearbyMember } from '@explorer-core/engine/protocol'
import { Avatar, ControlButton, Translate, VerifiedBadge } from '../../design'
import { EmojiPicker, useCloseEmojiPanelOnOutsidePress } from './EmojiPicker'
import { EmojiButton } from './EmojiButton'
import { ReactionLane } from './ReactionLane'
import { EmojiSuggestList, emojiSuggestionAt, moveSelection, tokenAtCaret } from './EmojiSuggestList'
import { ChatMenuOpen, ConversationMenu, MENU_LAYER } from './ConversationMenu'
import { HeartIcon } from './ChatIcons'
import { MessageMenu } from './MessageMenu'
import { ConversationRail } from './ConversationRail'
import { CommunityHeader } from './CommunityHeader'
import { clearPingMode } from './ping'
import { roleLabel } from '@explorer-core/features/communities/roles'
import { displaySender, isSystem, memberLabel, senderColor, shortAddr, splitName, usePartner } from './chatIdentity'
import { EMOJI_BY_CODE, EMOJI_BY_GLYPH, QUICK_REACTIONS, loadRecents, type Emoji } from './emojiData'
import { MessageText } from './chatText'
import { mentionsMe } from '@explorer-core/features/chat/chatParse'
import { CHAT_REACTIONS_SETTING } from '@explorer-core/features/chat/reactions'
import { registerCancelLayer } from '@explorer-core/lib/cancelLayers'
import { autoTranslates, clearAutoTranslate, getTranslation, hasTranslatableText, languageName, requestTranslation, showOriginal, type Translation } from '@explorer-core/features/chat/translation'
import { track } from '@explorer-core/lib/analytics'
import { useTranslationPrefs, useTranslations } from './useTranslation'
import { type ChatUser } from './ProfileCardPresentation'
import { openProfileCard } from '../profileCard/ProfileCard'
import { peekProfile, useProfile } from '../session/profileStore'
import { isCancelKey } from '../../lib/bindingLabels'
import { hudInsetRef } from '../../lib/hudInset'
import { displayName, mentionName } from '@explorer-core/engine/mention'
import playersIcon from '../../assets/chat/players.png'
import callIcon from '../../assets/voice/call.png'
import callBlockedIcon from '../../assets/voice/call-blocked.png'
import closeIcon from '../../assets/chat/close-thin.png'
import newTag from '../../assets/chat/new-tag.png'
import arrowLeftIcon from '../../assets/chat/arrow-left.png'
import { callGate } from '../voiceChat/callGate'
import { useOptionalSession } from '../session/SessionContext'
import { CommunityStreamBanner } from './CommunityStreamBanner'
import styles from './Chat.module.css'
import { dmRefusal } from './dmStateCopy'
import { DclLogo, MaskIcon, Switch, Tooltip, VoiceBars } from '@dcl/one-ui'

const MAX_LEN = 500

/** What a line's translation is filed under. Only a system line's key takes its id: a DM stored
 *  before message ids is numbered again when its tab reopens. */
function lineKey(line: ChatLine): string {
  if (line.messageId !== '') return line.messageId
  const key = `${line.sender.toLowerCase()}|${line.ts}`
  return isSystem(line.sender) ? `${key}|${line.id}` : key
}

/** The newest lines of a conversation translated when it auto-translates (older ones by hand). */
const AUTO_TRANSLATE_RECENT = 20
// How long after the reactions picker closes on its own cancel key a Cancel from the engine is
// taken to be that same press.
const PICKER_CANCEL_PRESS_MS = 300

/** The icon by a message's time saying where its translation stands; its tooltip says what a click
 *  does. On another sender's message with no translation it is the one-click Translate. */
function TranslationMark({ line, translation, own, autoTranslate, onTranslate, onShowOriginal, onHover }: {
  line: ChatLine
  translation?: Translation
  own: boolean
  autoTranslate: boolean
  onTranslate: (line: ChatLine) => void
  onShowOriginal: (line: ChatLine, original: boolean) => void
  onHover?: (label: string | null, anchor?: HTMLElement) => void
}): React.JSX.Element | null {
  const ref = useRef<HTMLElement | null>(null)
  const hovered = useRef(false)
  let label: string | null = null
  let lit = false
  let act: (() => void) | null = null
  const untranslated = translation == null || (translation.status === 'failed' && !translation.manual)
  if (untranslated) {
    if (!own) {
      label = 'Translate'
      act = () => onTranslate(line)
    }
  } else if (translation.status === 'pending') label = 'Waiting for translation'
  else if (translation.status === 'same' && translation.manual) label = `Already in ${languageName(translation.to)}`
  else if (translation.status === 'failed' && translation.manual) {
    label = "Couldn't translate · Retry"
    act = () => onTranslate(line)
  } else if (translation.status === 'done' && translation.showOriginal) {
    label = 'See translation'
    act = () => onShowOriginal(line, false)
  } else if (translation.status === 'done') {
    label = `${translation.from !== '' ? `From ${languageName(translation.from)}` : 'Translated'} · See original`
    lit = true
    act = () => onShowOriginal(line, true)
  }
  // The state can change under the pointer (a click, a translation arriving): the tooltip follows,
  // and goes with the icon.
  useEffect(() => {
    if (!hovered.current) return
    if (label != null && ref.current != null) onHover?.(label, ref.current)
    else {
      hovered.current = false
      onHover?.(null)
    }
  }, [label, onHover])
  useEffect(() => () => {
    if (hovered.current) onHover?.(null)
  }, [onHover])
  if (label == null) return null
  // always shown while waiting; a settled one stays only where the reader asked for it by hand
  const settled = !untranslated && !(translation.status === 'done' && translation.showOriginal)
  const hoverOnly = translation?.status !== 'pending' && (own || autoTranslate || !settled)
  const hover = {
    onMouseEnter: (e: React.MouseEvent<HTMLElement>) => {
      hovered.current = true
      onHover?.(label, e.currentTarget)
    },
    onMouseLeave: () => {
      hovered.current = false
      onHover?.(null)
    }
  }
  const className = `${styles.translationMark} ${lit ? styles.translationLit : ''} ${hoverOnly ? styles.translationHover : ''}`.replace(/\s+/g, ' ').trim()
  return act == null ? (
    <span ref={(el) => { ref.current = el }} className={className} role="img" aria-label={label} {...hover}>
      <Translate size={12} />
    </span>
  ) : (
    <button ref={(el) => { ref.current = el }} type="button" className={className} aria-label={label} onClick={act} {...hover}>
      <Translate size={12} />
    </button>
  )
}

type Suggestions =
  | { kind: 'emoji'; items: Emoji[]; start: number; end: number; sel: number }
  | { kind: 'mention'; items: NearbyMember[]; start: number; end: number; sel: number }


function formatTime(ts: number): string {
  return new Date(ts).toLocaleTimeString('en-US', { hour: '2-digit', minute: '2-digit' })
}

function dayKey(ts: number): string {
  const d = new Date(ts)
  return `${d.getFullYear()}-${d.getMonth()}-${d.getDate()}`
}

function formatDay(ts: number): string {
  const key = dayKey(ts)
  const now = Date.now()
  if (key === dayKey(now)) return 'Today'
  if (key === dayKey(now - 86_400_000)) return 'Yesterday'
  const d = new Date(ts)
  const weekday = d.toLocaleDateString('en-US', { weekday: 'short' })
  const month = d.toLocaleDateString('en-US', { month: 'short' })
  const year = d.getFullYear() === new Date(now).getFullYear() ? '' : `, ${d.getFullYear()}`
  return `${weekday}, ${d.getDate()} ${month}${year}`
}

function CharRing({ len }: { len: number }): React.JSX.Element {
  const pct = Math.min(1, len / MAX_LEN)
  const r = 9
  const circ = 2 * Math.PI * r
  const color = pct >= 0.8 ? 'var(--brand)' : pct >= 0.5 ? 'var(--counter-half)' : 'var(--green)'
  return (
    <svg className={styles.ring} width="22" height="22" viewBox="0 0 22 22" aria-hidden="true">
      <circle cx="11" cy="11" r={r} fill="none" stroke="var(--ink-65)" strokeWidth="2" />
      <circle
        cx="11"
        cy="11"
        r={r}
        fill="none"
        stroke={color}
        strokeWidth="2"
        strokeDasharray={circ}
        strokeDashoffset={circ * (1 - pct)}
        transform="rotate(-90 11 11)"
      />
    </svg>
  )
}

export function DaySeparator({ ts }: { ts: number }): React.JSX.Element {
  return (
    <div className={styles.dayRow}>
      <span className={styles.dayPill}>{formatDay(ts)}</span>
    </div>
  )
}

function NewSeparator(): React.JSX.Element {
  return (
    <div className={styles.newRow} role="separator" aria-label="New messages">
      <img className={styles.newTag} src={newTag} alt="" />
    </div>
  )
}

const MSG_STYLES = { url: styles.url, mention: styles.mention, location: styles.location, world: styles.world, bold: styles.bold, italic: styles.italic }

/** "Ana, Bo and you reacted with :fire:" — who reacted with one emoji, for its pill's tooltip. */
export function reactionLabel(reaction: MessageReaction, me?: string): string {
  const mine = me?.toLowerCase()
  const others = reaction.from.filter((f) => f !== mine).map((f) => {
    const p = peekProfile(f)
    return p?.name != null && p.name !== '' ? displayName(p.name, f, p.hasClaimedName) : shortAddr(f)
  })
  const MAX_NAMES = 10
  const names = others.length > MAX_NAMES ? [...others.slice(0, MAX_NAMES), `${others.length - MAX_NAMES} more`] : others
  if (mine != null && reaction.from.includes(mine)) names.push('you')
  const who = names.length > 1 ? `${names.slice(0, -1).join(', ')} and ${names[names.length - 1]}` : (names[0] ?? '')
  const code = EMOJI_BY_GLYPH.get(reaction.emoji)?.expression
  return code != null ? `${who} reacted with ${code}` : `${who} reacted`
}

function ReactionPills({
  line,
  me,
  onToggle,
  onHover
}: {
  line: ChatLine
  me?: string
  onToggle: (line: ChatLine, emoji: string) => void
  /** Hovering a pill: who reacted with it, anchored at the pill; null on leave. */
  onHover?: (label: string | null, pill?: HTMLElement) => void
}): React.JSX.Element | null {
  if (line.reactions == null || line.reactions.length === 0) return null
  const mine = me?.toLowerCase()
  return (
    <div className={styles.reactions}>
      {line.reactions.map((r) => (
        <button
          key={r.emoji}
          type="button"
          className={`${styles.pill} ${mine != null && r.from.includes(mine) ? styles.pillOwn : ''}`.trim()}
          aria-label={reactionLabel(r, me)}
          onClick={() => {
            onHover?.(null)
            onToggle(line, r.emoji)
          }}
          onMouseEnter={(e) => onHover?.(reactionLabel(r, me), e.currentTarget)}
          onMouseLeave={() => onHover?.(null)}
        >
          <span className={styles.pillEmoji}>{r.emoji}</span>
          {r.from.length}
        </button>
      ))}
    </div>
  )
}

export const ChatBubble = memo(function ChatBubble({
  line,
  members = [],
  me,
  onOpenProfile,
  onLocation,
  onVisitWorld,
  onOpenUrl,
  onReact,
  onToggleReaction,
  onReactionHover,
  reacting = false,
  arrive = false,
  translation,
  autoTranslate = false,
  onTranslate,
  onShowOriginal,
  onTranslationHover
}: {
  line: ChatLine
  /** This line's translation, if one was asked for. */
  translation?: Translation
  autoTranslate?: boolean
  /** Translate this line by hand. */
  onTranslate?: (line: ChatLine) => void
  /** Show a translated line in its original words, or its translation again. */
  onShowOriginal?: (line: ChatLine, original: boolean) => void
  /** Hovering the translation icon: its tooltip, anchored at the icon; null on leave. */
  onTranslationHover?: (label: string | null, anchor?: HTMLElement) => void
  /** A live message (not history): fades in on mount. */
  arrive?: boolean
  /** Open the reaction bar for this line, anchored at its reaction button. */
  onReact?: (line: ChatLine, anchor: HTMLElement) => void
  /** Add the local user's reaction with an emoji, or remove it if they already reacted with it. */
  onToggleReaction?: (line: ChatLine, emoji: string) => void
  onReactionHover?: (label: string | null, pill?: HTMLElement) => void
  /** The reaction bar is open for this line: its button stays shown. */
  reacting?: boolean
  members?: NearbyMember[]
  me?: { address?: string; name?: string; hasClaimedName?: boolean } | null
  /** Open the profile viewer for a user, anchored at the click. */
  onOpenProfile?: (user: ChatUser, x: number, y: number) => void
  /** A location link (x,y) in the message was clicked → teleport. */
  onLocation?: (x: number, y: number) => void
  /** A world name (e.g. boedo.dcl.eth) in the message was clicked → prompt to jump there. */
  onVisitWorld?: (name: string) => void
  /** A URL in the message was clicked. */
  onOpenUrl?: (url: string) => void
}): React.JSX.Element {
  // Resolved from the profile store for as long as the line is on screen: a sender who has since
  // left keeps their name and face, and a name change reaches every line they sent.
  const known = useProfile(line.sender)
  const system = isSystem(line.sender)
  const own = !system && me?.address != null && me.address.toLowerCase() === line.sender.toLowerCase()
  const name = known?.name != null && known.name !== '' ? displayName(known.name, line.sender, known.hasClaimedName) : displaySender(line.sender)
  const picture = known?.picture
  const color = senderColor(line.sender, name)
  const { base, tag } = splitName(name)
  const claimed = system || known?.hasClaimedName === true
  const sender: ChatUser = { address: line.sender, name, picture }
  const highlight = !own && mentionsMe(line.message, me ?? null)
  const clickable = !own && !system && onOpenProfile != null
  const reactable = !system && line.messageId !== '' && onReact != null
  const bubble = useRef<HTMLDivElement>(null)
  const translatable = useMemo(() => hasTranslatableText(line.message), [line.message])
  const translate = translatable ? onTranslate : undefined
  const seeOriginal = translatable ? onShowOriginal : undefined
  const text = translation?.status === 'done' && !translation.showOriginal ? translation.text : line.message

  const openSender = (e: React.MouseEvent): void => {
    if (e.type === 'contextmenu') e.preventDefault()
    onOpenProfile?.(sender, e.clientX, e.clientY)
  }
  const onMention = (address: string, mname: string, e: React.MouseEvent): void => {
    if (e.type === 'contextmenu') e.preventDefault()
    const m = peekProfile(address)
    onOpenProfile?.({ address, name: m?.name ?? `@${mname}`, picture: m?.picture }, e.clientX, e.clientY)
  }

  const avatar = system ? (
    <DclLogo size={28} className={styles.systemAvatar} />
  ) : (
    <Avatar src={picture} name={name} color={color} size={28} framed className={styles.avatar} />
  )
  const nameRow = (
    <>
      {base}
      {!claimed && tag && <span className={styles.tag}>{tag}</span>}
      {claimed && <VerifiedBadge size={14} className={styles.badge} />}
    </>
  )

  return (
    <div className={`${styles.entry} ${own ? styles.own : ''} ${arrive ? styles.arrive : ''}`.trim()}>
      {clickable ? (
        <button type="button" className={styles.avatarBtn} aria-label={`View ${base}`} data-ui-sound="press" onClick={openSender} onContextMenu={openSender}>
          {avatar}
        </button>
      ) : (
        <span className={styles.avatarBtn}>{avatar}</span>
      )}
      <div ref={bubble} className={`${styles.bubble} ${highlight ? styles.mentionMe : ''}`.trim()}>
        <div className={styles.content}>
          {clickable ? (
            <button type="button" className={styles.name} style={{ color }} data-ui-sound="press" onClick={openSender} onContextMenu={openSender}>
              {nameRow}
            </button>
          ) : (
            <span className={styles.name} style={{ color }}>
              {nameRow}
            </span>
          )}
          <span className={styles.text}>
            <MessageText text={text} members={members} styles={MSG_STYLES} onMention={onMention} onLocation={(x, y) => onLocation?.(x, y)} onWorld={onVisitWorld} onUrl={onOpenUrl} />
          </span>
          <span className={styles.time}>
            {formatTime(line.ts)}
            {translate != null && seeOriginal != null && (
              <TranslationMark line={line} translation={translation} own={own} autoTranslate={autoTranslate} onTranslate={translate} onShowOriginal={seeOriginal} onHover={onTranslationHover} />
            )}
          </span>
          {onToggleReaction != null && <ReactionPills line={line} me={me?.address} onToggle={onToggleReaction} onHover={onReactionHover} />}
        </div>
        <span className={styles.spacer} aria-hidden="true" />
        <MessageMenu
          bubble={bubble}
          text={text}
          translation={translation}
          onTranslate={translate != null ? () => translate(line) : undefined}
          onShowOriginal={seeOriginal != null ? (original) => seeOriginal(line, original) : undefined}
        />
      </div>
      {reactable && (
        <button
          type="button"
          className={`${styles.reactBtn} ${reacting ? styles.reactBtnOn : ''}`.trim()}
          aria-label="React"
          aria-pressed={reacting}
          data-ui-sound="soft"
          onClick={(e) => onReact(line, e.currentTarget)}
        />
      )}
    </div>
  )
})

/** The reaction bar: the fixed emoji, the most recent others from the picker, and "+" for the
 *  full picker. Over a message (`line`), the emoji the local user reacted to it with are marked. */
function ReactionBar({
  line,
  me,
  label = 'React',
  className = '',
  style,
  onPick,
  onMore,
  children
}: {
  line?: ChatLine
  me?: string
  /** The bar's accessible name. */
  label?: string
  className?: string
  style?: React.CSSProperties
  onPick: (emoji: string) => void
  onMore: () => void
  /** Shown above the emoji. */
  children?: React.ReactNode
}): React.JSX.Element {
  const MAX_RECENT = 3
  const recent = useMemo(
    () =>
      loadRecents()
        .map((c) => EMOJI_BY_CODE.get(c)?.emoji)
        .filter((e): e is string => e != null && !QUICK_REACTIONS.includes(e))
        .slice(0, MAX_RECENT),
    []
  )
  const mine = me?.toLowerCase()
  const isMine = (emoji: string): boolean => mine != null && (line?.reactions?.find((r) => r.emoji === emoji)?.from.includes(mine) ?? false)
  const item = (emoji: string): React.JSX.Element => (
    <button
      key={emoji}
      type="button"
      className={`${styles.barEmoji} ${isMine(emoji) ? styles.barEmojiOn : ''}`.trim()}
      title={EMOJI_BY_GLYPH.get(emoji)?.expression}
      data-ui-sound="press"
      onClick={() => onPick(emoji)}
    >
      {emoji}
    </button>
  )
  return (
    <div className={`${styles.reactionBar} ${className}`.trim()} style={style} role="dialog" aria-label={label}>
      {children}
      <div className={styles.barRow}>
        {QUICK_REACTIONS.map(item)}
        {recent.length > 0 && <span className={styles.barDivider} aria-hidden="true" />}
        {recent.map(item)}
        <button type="button" className={styles.barMore} aria-label="More emoji" onClick={onMore}>
          +
        </button>
      </div>
    </div>
  )
}

/** The "Chat Reactions" setting's switch, in the reactions button's bar: whether reactions show
 *  on screen too. Nothing where the engine lists no such setting. */
function ScreenReactionsSwitch(): React.JSX.Element | null {
  const settings = useOptionalSession()?.settings
  const load = settings?.load
  useEffect(() => load?.(), [load])
  const setting = settings?.list.find((s) => s.name === CHAT_REACTIONS_SETTING)
  if (settings == null || setting == null) return null
  return (
    <div className={styles.barOptions}>
      <span aria-hidden="true">Chat Reactions</span>
      <Switch
        appearance="hud"
        size="sm"
        checked={setting.value >= 1}
        disabled={setting.value < 0 || setting.disabled}
        label="Chat Reactions"
        labelHidden
        onCheckedChange={(on) => settings.set(CHAT_REACTIONS_SETTING, on ? 1 : 0)}
      />
    </div>
  )
}

function MemberName({ member }: { member: NearbyMember }): React.JSX.Element {
  const known = useProfile(member.address)
  const { base, tag } = splitName(memberLabel(member))
  const claimed = member.name.trim() !== '' && (member.claimed ?? known?.hasClaimedName === true)
  return (
    <span className={styles.memberName} style={{ color: senderColor(member.address, memberLabel(member)) }}>
      {base}
      {!claimed && tag && <span className={styles.memberTag}>{tag}</span>}
      {claimed && <VerifiedBadge size={14} className={styles.badge} />}
    </span>
  )
}

export function MemberRow({
  member,
  role,
  speaking = false,
  onOpen
}: {
  member: NearbyMember
  /** Shown instead of the status: a community member's role ("Owner", "Moderator"). */
  role?: string
  speaking?: boolean
  /** Open this person's profile card at the click. */
  onOpen?: (user: ChatUser, x: number, y: number) => void
}): React.JSX.Element {
  const { base } = splitName(memberLabel(member))
  const color = senderColor(member.address, memberLabel(member))
  const user: ChatUser = { address: member.address, name: memberLabel(member), picture: member.picture }
  const open = (e: React.MouseEvent): void => {
    if (e.type === 'contextmenu') e.preventDefault()
    onOpen?.(user, e.clientX, e.clientY)
  }
  // Enter / Space open the card beside the row, as a click would.
  const openFromKey = (e: React.KeyboardEvent<HTMLDivElement>): void => {
    if (e.key !== 'Enter' && e.key !== ' ') return
    e.preventDefault()
    const r = e.currentTarget.getBoundingClientRect()
    onOpen?.(user, r.right, r.top)
  }
  return (
    <div className={styles.memberRow} role="button" tabIndex={0} aria-label={`View ${base}`} onClick={open} onContextMenu={open} onKeyDown={openFromKey}>
      <Avatar src={member.picture} name={base} color={color} size={40} framed status="online" dotPosition="top" />
      <div className={styles.memberInfo}>
        <MemberName member={member} />
        <span className={styles.memberStatus}>
          {speaking ? (
            <>
              <VoiceBars /> Speaking
            </>
          ) : (
            roleLabel(role) ?? 'Online'
          )}
        </span>
      </div>
    </div>
  )
}

/** A member row's person, with the role shown for a community's members. */
type MemberEntry = NearbyMember & { role?: string }

function MembersOverlay({
  title = 'Nearby',
  empty,
  members,
  speaking,
  onOpen,
  onBack,
  onClose
}: {
  title?: string
  empty?: string
  members: MemberEntry[]
  speaking: ReadonlySet<string>
  onOpen: (user: ChatUser, x: number, y: number) => void
  onBack: () => void
  onClose: () => void
}): React.JSX.Element {
  return (
    <div className={styles.membersPanel}>
      <header className={`${styles.nav} ${styles.membersHeader}`}>
        <ControlButton variant="dark" aria-label="Back" autoFocus onClick={onBack}>
          <MaskIcon src={arrowLeftIcon} size={12} className={styles.backIcon} />
        </ControlButton>
        <span className={styles.navTitle} title={title}>{title}&nbsp; -</span>
        <span className={styles.membersCount}>
          <MaskIcon src={playersIcon} size={16} />
          <span className={styles.countNum}>{members.length}</span> Online
        </span>
        <ControlButton variant="dark" className={styles.close} aria-label="Close chat" onClick={onClose} data-ui-sound="soft">
          <MaskIcon src={closeIcon} size={10} />
        </ControlButton>
      </header>
      <div className={styles.membersList}>
        {members.length === 0 ? (
          // alone in Nearby the list is bare: the words are for screen readers
          <div className={empty != null ? styles.empty : styles.srOnly}>{empty ?? 'No one nearby'}</div>
        ) : (
          members.map((m) => <MemberRow key={m.address} member={m} role={m.role} speaking={speaking.has(m.address.toLowerCase())} onOpen={onOpen} />)
        )}
      </div>
    </div>
  )
}

/** The words in the own-privacy copy that become the settings link. */
const SETTINGS_LINK = 'DM settings'

/** Replaces the input while the partner cannot be messaged. The own-setting case links to settings. */
function BlockedInput({ state, onSettings }: { state: Exclude<DmUserState, 'connected'>; onSettings?: () => void }): React.JSX.Element {
  const copy = dmRefusal(state, 'message')
  const [before, after] = copy.split(SETTINGS_LINK)
  const linked = state === 'privateMessagesBlockedByOwnUser' && onSettings && after != null
  return (
    <div className={`${styles.input} ${styles.blocked}`} role="status">
      {linked ? (
        <>
          {before}
          <button type="button" className={styles.blockedLink} onClick={onSettings}>
            {SETTINGS_LINK}
          </button>
          {after}
        </>
      ) : (
        copy
      )}
    </div>
  )
}

/** The DM title bar: the partner, their reachability, the Call button, and the conversation menu. */
function DmHeader({ conversation, onClose, onDelete, onOpenProfile }: {
  conversation: Conversation
  onClose: () => void
  onDelete: () => void
  onOpenProfile: (user: ChatUser, x: number, y: number) => void
}): React.JSX.Element {
  const { name, picture, claimed, color } = usePartner(conversation.address)
  const { base, tag } = splitName(name)
  const status = conversation.state == null ? 'Checking…' : conversation.online ? 'Online' : 'Offline'
  // The call button, and why it is disabled when it is. Only with a session
  // (the chat also renders on its own).
  const session = useOptionalSession()
  const gate = session == null ? null : callGate(session.voiceChat.state, conversation, session.profile.data?.isGuest === true)
  return (
    <header className={styles.nav}>
      <button
        type="button"
        className={`${styles.navLeft} ${styles.dmPartner}`}
        aria-label={`View ${base}`}
        onClick={(e) => onOpenProfile({ address: conversation.address, name, picture }, e.clientX, e.clientY)}
      >
        <Avatar src={picture} name={name} color={color} size={28} framed className={styles.channelIcon} />
        <span className={styles.dmNames}>
          <span className={styles.navTitle} style={{ color }}>
            {base}
            {!claimed && tag && <span className={styles.tag}>{tag}</span>}
            {claimed && <VerifiedBadge size={14} className={styles.badge} />}
          </span>
          <span className={`${styles.dmStatus} ${conversation.online ? styles.dmOnline : ''}`.trim()}>{status}</span>
        </span>
      </button>
      <div className={styles.navRight}>
        {session != null && gate != null && (
          <Tooltip appearance="hud" label={gate.allowed ? 'Call' : gate.reason} side="bottom" multiline={!gate.allowed}>
            <ControlButton
              variant="faint"
              aria-label="Call"
              aria-disabled={!gate.allowed}
              onClick={() => {
                if (gate.allowed) session.voiceChat.act({ op: 'startPrivateCall', address: conversation.address })
              }}
            >
              <MaskIcon src={gate.allowed ? callIcon : callBlockedIcon} size={18} />
            </ControlButton>
          </Tooltip>
        )}
        <ConversationMenu
          channel={conversation.address}
          entries={[
            { label: 'Delete Chat History', danger: true, onClick: onDelete },
            { label: 'Close conversation', onClick: onClose }
          ]}
        />
      </div>
    </header>
  )
}

export function Chat({
  chat,
  hidden = false,
  me,
  onTeleport,
  onVisitWorld,
  onOpenUrl,
  onOpenSettings
}: {
  chat: ChatState
  hidden?: boolean
  /** The local player (for @-me highlight + hiding self-actions in the viewer). */
  me?: { address?: string; name?: string; hasClaimedName?: boolean } | null
  /** A location link (x,y) in a message was clicked. */
  onTeleport?: (x: number, y: number) => void
  /** A world name (e.g. boedo.dcl.eth) in a message was clicked → prompt to jump there. */
  onVisitWorld?: (name: string) => void
  /** A URL in a message was clicked; unset, the link is a plain anchor. */
  onOpenUrl?: (url: string) => void
  /** The blocked-input "DM settings" link. */
  onOpenSettings?: () => void
}): React.JSX.Element | null {
  const [draft, setDraft] = useState('')
  const [picker, setPicker] = useState(false)
  const [showMembers, setShowMembers] = useState(false)
  const [sug, setSug] = useState<Suggestions | null>(null)
  const [hovered, setHovered] = useState(false)
  const [focused, setFocused] = useState(false)
  // Focus anywhere in the panel (a title bar button, the members list, the options menu) keeps the
  // chat active, as the input's does: only a click outside lets go of it.
  const [within, setWithin] = useState(false)
  // So does an open options menu, which holds no focus when the pointer opened it.
  const [menuOpen, setMenuOpen] = useState(false)
  const listRef = useRef<HTMLDivElement>(null)
  const inputRef = useRef<HTMLTextAreaElement>(null)
  const pickerRef = useRef<HTMLDivElement>(null)
  const rootRef = useRef<HTMLDivElement | null>(null)
  const setRoot = useCallback((el: HTMLDivElement | null) => {
    rootRef.current = el
    return hudInsetRef(el)
  }, [])
  // The reaction bar open: a line's (how far down the panel, in its own px) or the reactions
  // button's, and whether the full picker is choosing the reaction instead.
  const [reacting, setReacting] = useState<{ kind: 'line'; line: ChatLine; top: number } | { kind: 'situational' } | null>(null)
  const [reactPicker, setReactPicker] = useState(false)
  const reactPickerRef = useRef(reactPicker)
  reactPickerRef.current = reactPicker
  // When the reactions button's picker last closed itself on its own cancel key.
  const pickerCancelledAt = useRef(-Infinity)
  const reactRef = useRef<HTMLDivElement>(null)
  const heartRef = useRef<HTMLSpanElement>(null)
  // The hovered reaction pill's or translation icon's tooltip, and the element it points at.
  const [pillTip, setPillTip] = useState<{ label: string; anchor: HTMLElement } | null>(null)
  const pillTimer = useRef<ReturnType<typeof setTimeout> | null>(null)

  const open = chat.open
  // "active" = the user is interacting → show the full solid panel + chrome.
  // A profile card opened from the chat keeps it active, so the view under the card stays put.
  const [cardOpen, setCardOpen] = useState(false)
  const cardSeq = useRef(0)
  const active = open && (hovered || focused || within || menuOpen || picker || cardOpen || reacting != null)
  const bare = !active // collapsed or idle-open → borderless translucent input only
  // `within` is where the focus is, read from the document, not kept from focus and blur events: a
  // focused control that unmounts (the members list's Back, a menu entry that closes its menu, a
  // rail tab's close, the panel itself going away) fires no blur. Read again whenever the focus or
  // the pointer does something, once more after the handlers of a click or a key have changed the
  // tree, and when the view under the focus changes.
  const syncWithin = useCallback(() => {
    const at = document.activeElement
    const root = rootRef.current
    setWithin(at != null && at !== document.body && ((root?.contains(at) ?? false) || at.closest(`[${MENU_LAYER}]`) != null))
  }, [])
  useEffect(() => {
    let later: ReturnType<typeof setTimeout> | null = null
    const check = (): void => {
      syncWithin()
      if (later != null) clearTimeout(later)
      later = setTimeout(() => {
        later = null
        syncWithin()
      }, 0)
    }
    const events = ['focusin', 'pointerdown', 'click', 'keyup'] as const
    for (const name of events) document.addEventListener(name, check)
    return () => {
      for (const name of events) document.removeEventListener(name, check)
      if (later != null) clearTimeout(later)
    }
  }, [syncWithin])
  useEffect(syncWithin, [syncWithin, open, hidden, chat.channel, showMembers, picker, cardOpen, reacting])
  useEffect(() => chat.setActive(active), [active, chat.setActive])
  // The DM or community shown, if the channel is one; the rail appears once any tab exists.
  const conversation = chat.channel === 'Nearby' ? null : (chat.conversations.find((c) => c.address === chat.channel) ?? null)
  const community = chat.channel === 'Nearby' ? null : (chat.communities.find((c) => c.key === chat.channel) ?? null)
  const hasRail = open // Nearby's tab is on the rail even with no other conversation
  // A community's online members as people: its members list, and who @-mentions can name.
  const communityMembers = community?.members
  const communityPeople = useMemo(
    (): MemberEntry[] => (communityMembers ?? []).map((m) => ({ address: m.address, name: m.name, picture: m.picture, claimed: m.hasClaimedName, role: m.role })),
    [communityMembers]
  )
  // A DM tab is blocked by its partner's state, a community tab by community chat's (the room
  // not joined, no message router in it): the input gives way to the reason.
  const state = conversation?.state ?? community?.state ?? null
  const blockedState = state != null && state !== 'connected' ? state : null

  // Lines already in the log when the list mounts are history; only later ones fade in.
  const lastId = chat.messages.length > 0 ? chat.messages[chat.messages.length - 1].id : -Infinity
  const liveFrom = useRef(lastId + 1)
  useEffect(() => {
    if (open) liveFrom.current = lastId + 1
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open])

  const rows = useMemo(() => {
    const out: ({ kind: 'day'; ts: number; id: string } | { kind: 'msg'; line: ChatLine })[] = []
    let prev = ''
    for (const line of chat.messages) {
      const key = dayKey(line.ts)
      if (key !== prev) {
        out.push({ kind: 'day', ts: line.ts, id: `day-${key}` })
        prev = key
      }
      out.push({ kind: 'msg', line })
    }
    return out
  }, [chat.messages])

  // Opening/activating the chat always jumps to the latest message.
  useEffect(() => {
    if (!open) return
    const el = listRef.current
    if (el) el.scrollTop = el.scrollHeight
  }, [open, active])

  // A new message only auto-scrolls if the user was already near the bottom — otherwise it
  // would yank them away from history they scrolled up to read. Tracked via a live `scroll`
  // listener (not recomputed at message time) so a burst of several messages landing in one
  // React batch — which only re-renders once — still checks the position from just before the
  // burst, not the cumulative jump the batch itself causes.
  const NEAR_BOTTOM_PX = 80
  const nearBottomRef = useRef(true)
  // Messages from others that landed while scrolled up: counted on the scroll-to-bottom button,
  // and the first of them gets the NEW separator until they've been read and you leave the chat.
  const [unread, setUnread] = useState(0)
  const [newFrom, setNewFrom] = useState<number | null>(null)
  // The count stays on the button while it fades out after reaching the bottom.
  const [shownUnread, setShownUnread] = useState(0)
  useEffect(() => {
    if (unread > 0) setShownUnread(unread)
  }, [unread])
  const seenId = useRef(lastId)
  const heightBefore = useRef(0)
  // Switching tabs shows a different list: nothing in it is new, and nothing fades in.
  useEffect(() => {
    seenId.current = lastId
    liveFrom.current = lastId + 1
    setUnread(0)
    setNewFrom(null)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [chat.channel])
  useEffect(() => {
    const el = listRef.current
    if (!el) return
    const onScroll = (): void => {
      nearBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < NEAR_BOTTOM_PX
      if (nearBottomRef.current) setUnread(0)
    }
    el.addEventListener('scroll', onScroll)
    return () => el.removeEventListener('scroll', onScroll)
  }, [open])
  useEffect(() => {
    if (open) return
    setUnread(0)
    setNewFrom(null)
    nearBottomRef.current = true
  }, [open])
  useEffect(() => {
    if (!active && unread === 0) setNewFrom(null)
  }, [active, unread])
  const lastSender = chat.messages.length > 0 ? chat.messages[chat.messages.length - 1].sender : ''
  const lastIsOwn = me?.address != null && lastSender.toLowerCase() === me.address.toLowerCase()
  useEffect(() => {
    const fresh = chat.messages.filter((l) => l.id > seenId.current)
    seenId.current = lastId
    if (!open) return
    const el = listRef.current
    // Judge "was at the bottom" against the height before these lines arrived: the list can grow
    // without a scroll event, which would leave nearBottomRef stale.
    const before = heightBefore.current
    if (el) heightBefore.current = el.scrollHeight
    const wasAtBottom = el != null && (nearBottomRef.current || before - el.scrollTop - el.clientHeight < NEAR_BOTTOM_PX)
    if (el && (wasAtBottom || lastIsOwn)) {
      el.scrollTop = el.scrollHeight
      nearBottomRef.current = true
      if (lastIsOwn) {
        setUnread(0)
        setNewFrom(null)
      }
      return
    }
    const mine = me?.address?.toLowerCase()
    const others = fresh.filter((l) => l.sender.toLowerCase() !== mine)
    if (others.length === 0) return
    setUnread((n) => n + others.length)
    setNewFrom((id) => id ?? others[0].id)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [chat.messages, open])
  const scrollToBottom = (): void => {
    listRef.current?.scrollTo({ top: listRef.current.scrollHeight, behavior: 'smooth' })
  }

  // Opening chat (sidebar icon, a queued mention, or Enter) focuses the input so it comes up in
  // the active/focused state, ready to type — matches Unity's "click chat → start typing". Also
  // reacts to focusTick alone: Enter while chat is already idle-open doesn't change `open`, so
  // the engine's "Chat" system action (see bridge-scene chat.ts) bumps this tick to force focus.
  // Mounting already idle-open (entering the world) is not an opening: focusing then would take
  // the keyboard from the engine, and WASD would type into the chat instead of walking.
  const focusedFor = useRef({ open, tick: chat.focusTick })
  useEffect(() => {
    const prev = focusedFor.current
    focusedFor.current = { open, tick: chat.focusTick }
    if (open && (!prev.open || prev.tick !== chat.focusTick)) inputRef.current?.focus()
  }, [open, chat.focusTick])

  // Leaving the chat (click outside → not hovered/focused) resets the nearby-members
  // overlay, so re-entering shows messages — not the members list left open from before.
  useEffect(() => {
    if (!active) setShowMembers(false)
  }, [active])

  const openIfClosed = (): void => {
    if (!chat.open) chat.toggle()
  }

  // Profile viewer: clicking a name/avatar/@mention opens the shared profile card at the click.
  const openProfile = useCallback((user: ChatUser, x: number, y: number): void => {
    const card = ++cardSeq.current
    setCardOpen(true)
    // The card closes before its layer unmounts and hands the focus back to the opener (a members
    // row): read the focus after that handover, or the chat goes idle for one render and the members
    // view resets, so one Cancel would close two layers. A card opened meanwhile keeps the chat active.
    openProfileCard(user.address, x, y, {
      onClose: () => setTimeout(() => {
        if (card !== cardSeq.current) return
        syncWithin()
        setCardOpen(false)
      }, 0)
    })
  }, [syncWithin])
  // The HUD passes fresh arrows each render; read them through refs so bubbles stay memoized.
  const handlers = useRef({ onTeleport, onVisitWorld, onOpenUrl })
  useEffect(() => {
    handlers.current = { onTeleport, onVisitWorld, onOpenUrl }
  })
  const teleport = useCallback((x: number, y: number) => handlers.current.onTeleport?.(x, y), [])
  const visitWorld = useCallback((name: string) => handlers.current.onVisitWorld?.(name), [])
  const hasVisitWorld = onVisitWorld != null
  const openUrl = useCallback((url: string) => handlers.current.onOpenUrl?.(url), [])
  const hasOpenUrl = onOpenUrl != null

  // Reactions: picking an emoji the local user already reacted with takes it back.
  const chatRef = useRef(chat)
  chatRef.current = chat
  const meAddress = me?.address
  const toggleReaction = useCallback(
    (line: ChatLine, emoji: string) => {
      const mine = meAddress?.toLowerCase()
      const users = line.reactions?.find((r) => r.emoji === emoji)?.from ?? []
      const remove = mine != null && users.includes(mine)
      if (remove) chatRef.current.react(line.messageId, emoji, true)
      else chatRef.current.react(line.messageId, emoji, false, users.some((address) => address !== mine))
    },
    [meAddress]
  )
  // Translation: the conversation's newest lines when it auto-translates, any line by hand.
  const translationPrefs = useTranslationPrefs()
  const translations = useTranslations()
  const target = translationPrefs.language
  const autoTranslate = autoTranslates(translationPrefs, chat.channel)
  // Nearby's auto-translation reaches the bubbles over the speakers' heads too, whichever tab is shown.
  const nearbyAuto = autoTranslates(translationPrefs, 'Nearby')
  useEffect(() => {
    const mine = meAddress?.toLowerCase()
    const auto = (lines: ChatLine[]): void => {
      for (const line of lines.slice(-AUTO_TRANSLATE_RECENT)) {
        if (isSystem(line.sender) || line.sender.toLowerCase() === mine || !hasTranslatableText(line.message)) continue
        requestTranslation(lineKey(line), line.message, target, false)
      }
    }
    if (autoTranslate) auto(chat.messages)
    if (nearbyAuto && chat.channel !== 'Nearby') auto(chat.nearby)
  }, [autoTranslate, nearbyAuto, chat.messages, chat.nearby, chat.channel, target, meAddress])
  // Switching a conversation's auto-translation off shows its lines in their own words again; back
  // on, their translations. Followed per conversation, so changing tabs is not a switch.
  const autoWas = useRef(new Map<string, boolean>())
  useEffect(() => {
    const follow = (channel: string, auto: boolean, lines: ChatLine[]): void => {
      const was = autoWas.current.get(channel)
      autoWas.current.set(channel, auto)
      if (was == null || was === auto) return
      for (const line of lines) showOriginal(lineKey(line), target, !auto)
    }
    follow(chat.channel, autoTranslate, chat.messages)
    if (chat.channel !== 'Nearby') follow('Nearby', nearbyAuto, chat.nearby)
  }, [autoTranslate, nearbyAuto, chat.channel, chat.messages, chat.nearby, target])
  // Each Nearby translation goes to its bubble once (per language); the scene redraws the bubble only
  // while it is still showing that message.
  const bubbled = useRef(new Map<string, string>())
  useEffect(() => {
    if (!nearbyAuto) return
    const recent = chat.nearby.slice(-AUTO_TRANSLATE_RECENT).filter((l) => l.messageId !== '')
    const ids = new Set(recent.map((l) => l.messageId))
    for (const id of bubbled.current.keys()) if (!ids.has(id)) bubbled.current.delete(id)
    for (const line of recent) {
      const t = getTranslation(lineKey(line), target)
      if (t?.status !== 'done' || bubbled.current.get(line.messageId) === target) continue
      bubbled.current.set(line.messageId, target)
      chatRef.current.bubbleText(line.sender, line.messageId, t.text)
    }
  }, [nearbyAuto, chat.nearby, target, translations])
  const translateLine = useCallback((line: ChatLine) => {
    track('translate_message_manually', { language_chosen: languageName(target) })
    requestTranslation(lineKey(line), line.message, target, true)
  }, [target])
  const showLineOriginal = useCallback((line: ChatLine, original: boolean) => {
    if (original) track('see_original_message')
    showOriginal(lineKey(line), target, original)
  }, [target])
  const BAR_HEIGHT = 40
  const BAR_GAP = 4
  const openReactionBar = useCallback((line: ChatLine, anchor: HTMLElement) => {
    const root = rootRef.current
    if (root == null) return
    setPicker(false)
    setReactPicker(false)
    setReacting((current) => {
      if (current?.kind === 'line' && current.line.id === line.id) return null
      // the panel is scaled: client px back into its own
      const box = root.getBoundingClientRect()
      const scale = root.offsetWidth > 0 ? box.width / root.offsetWidth : 1
      const at = anchor.getBoundingClientRect()
      const above = (at.top - box.top) / scale - BAR_HEIGHT - BAR_GAP
      const top = above >= 0 ? above : (at.bottom - box.top) / scale + BAR_GAP
      return { kind: 'line', line, top }
    })
  }, [])
  // Unity's: a short hover delay, so scrolling past pills doesn't flicker tooltips.
  const TOOLTIP_DELAY_MS = 300
  const hoverReaction = useCallback((label: string | null, pill?: HTMLElement) => {
    if (pillTimer.current != null) clearTimeout(pillTimer.current)
    pillTimer.current = null
    if (label == null || pill == null) {
      setPillTip(null)
      return
    }
    pillTimer.current = setTimeout(() => setPillTip({ label, anchor: pill }), TOOLTIP_DELAY_MS)
  }, [])
  useEffect(() => () => {
    if (pillTimer.current != null) clearTimeout(pillTimer.current)
  }, [])
  const closeReactions = (): void => {
    setReacting(null)
    setReactPicker(false)
  }
  // The bar follows its line's reactions as they change while it is open.
  const reactingLine = reacting?.kind === 'line' ? (chat.messages.find((l) => l.id === reacting.line.id) ?? reacting.line) : null
  const situational = reacting?.kind === 'situational'
  const pickReaction = (emoji: string): void => {
    // the reactions button's bar, and its picker, stay for the next one
    if (situational) {
      chat.sendReaction(emoji)
      return
    }
    if (reactingLine != null) toggleReaction(reactingLine, emoji)
    closeReactions()
  }
  // The reactions button: over a message's bar a press only closes that.
  const toggleReactions = (): void => {
    inputRef.current?.blur()
    setPicker(false)
    setReactPicker(false)
    setReacting((current) => (current == null ? { kind: 'situational' } : null))
  }
  // A press outside the bar (or its picker) closes it; so does switching channel, or the chat
  // closing, going away or showing its members instead.
  useEffect(() => {
    if (reacting == null) return
    const onDown = (e: PointerEvent): void => {
      const t = e.target as HTMLElement
      if (reactRef.current?.contains(t) || pickerRef.current?.contains(t) || heartRef.current?.contains(t) || t.closest('[aria-label="React"]')) return
      closeReactions()
    }
    document.addEventListener('pointerdown', onDown, true)
    return () => document.removeEventListener('pointerdown', onDown, true)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reacting])
  // eslint-disable-next-line react-hooks/exhaustive-deps
  useEffect(() => closeReactions(), [chat.channel, open, hidden, showMembers])
  // Cancel closes the reactions button's picker, then its bar. The layer is registered once for
  // the bar, so it keeps its place among the layers and popups opened after it. With the focus
  // inside the picker the key is the picker's, which closes itself (below); an engine that saw
  // that press too sends its Cancel here, and it must not take the bar as well.
  useEffect(() => {
    if (!situational) return
    return registerCancelLayer(() => {
      if (reactPickerRef.current) setReactPicker(false)
      else if (performance.now() - pickerCancelledAt.current > PICKER_CANCEL_PRESS_MS) closeReactions()
    })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [situational])
  // "Mention" from the viewer drops @name into the draft, ready to send.
  const insertMention = (name: string): void => {
    setDraft((d) => `${d.replace(/\s*$/, '')} @${name} `.trimStart())
    openIfClosed()
    inputRef.current?.focus()
  }
  // A mention queued from another surface (world/friends profile card) — drop it in and clear.
  useEffect(() => {
    if (!chat.pendingMention) return
    insertMention(chat.pendingMention)
    chat.consumeMention()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [chat.pendingMention])

  // Suggestions follow the word at the caret: ":sm" (2+ chars) lists emoji, "@a" (1+) nearby people.
  const suggestAt = (value: string, caret: number): void => {
    const word = tokenAtCaret(value, caret)
    if (word == null) return setSug(null)
    if (word.kind === 'emoji') {
      const emoji = emojiSuggestionAt(value, caret)
      return setSug(emoji == null ? null : { kind: 'emoji', ...emoji })
    }
    const q = word.query.toLowerCase()
    const nearby = new Set(chat.members.map((m) => m.address.toLowerCase()))
    const people = community == null ? chat.members : [...chat.members, ...communityPeople.filter((m) => !nearby.has(m.address.toLowerCase()))]
    const items = people.filter((m) => memberLabel(m).toLowerCase().includes(q))
    setSug(items.length > 0 ? { kind: 'mention', items, start: word.start, end: caret, sel: 0 } : null)
  }
  const updateDraft = (value: string, caret: number): void => {
    setDraft(value)
    suggestAt(value, caret)
  }

  const replaceRange = (start: number, end: number, text: string): void => {
    const next = [...(draft.slice(0, start) + text + draft.slice(end))].slice(0, MAX_LEN).join('')
    const caret = Math.min(start + text.length, next.length)
    setDraft(next)
    setSug(null)
    requestAnimationFrame(() => {
      const el = inputRef.current
      if (!el) return
      el.focus()
      el.setSelectionRange(caret, caret)
    })
  }
  const accept = (s: Suggestions, i: number): void => {
    chat.playSound('chatEmoji')
    if (s.kind === 'emoji') replaceRange(s.start, s.end, s.items[i].emoji)
    else {
      const m = s.items[i]
      replaceRange(s.start, s.end, `@${mentionName(m.name, m.address, m.claimed)} `)
    }
  }
  const insertAtCaret = (glyph: string): void => {
    const el = inputRef.current
    const start = el?.selectionStart ?? draft.length
    const end = el?.selectionEnd ?? draft.length
    replaceRange(start, end, glyph)
  }

  // The emoji panel opening sounds; its closing does not.
  useEffect(() => {
    if (picker) chat.playSound('chatEmoji')
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [picker])

  const send = (): void => {
    if (!draft.trim()) return
    chat.send(draft)
    setDraft('')
    setSug(null)
    setPicker(false)
  }

  const onKeyDown = (e: React.KeyboardEvent): void => {
    e.stopPropagation() // keep movement keys out of the engine while typing
    if (e.nativeEvent.isComposing) return
    if (sug && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      e.preventDefault()
      setSug(moveSelection(sug, e.key === 'ArrowDown' ? 1 : -1))
    } else if (sug && (e.key === 'Enter' || e.key === 'Tab')) {
      e.preventDefault()
      accept(sug, sug.sel)
    } else if (e.key === 'Enter') {
      e.preventDefault()
      send()
    } else if (isCancelKey(e)) {
      setSug(null)
      setPicker(false)
      closeReactions()
      inputRef.current?.blur()
    }
  }

  const emojiRef = useRef<HTMLButtonElement>(null)
  useCloseEmojiPanelOnOutsidePress(picker, pickerRef, emojiRef, () => setPicker(false))

  // A click anywhere in the panel that isn't a control focuses the input — unless it selected text to copy.
  const focusFromPanel = (e: React.MouseEvent): void => {
    // a press in one of the chat's menus (painted elsewhere, a child here) is the menu's: a switch row is no button
    if (!open || (e.target as HTMLElement).closest(`button, a, input, textarea, [role="button"], [role="dialog"], [${MENU_LAYER}]`)) return
    if (window.getSelection()?.toString()) return
    inputRef.current?.focus()
  }

  const toggleEmoji = (): void => {
    openIfClosed()
    closeReactions()
    setPicker((p) => !p)
  }

  // Friends (and other left-docked panels) share the chat's bottom-left dock; hide the
  // chat entirely when one is open so they don't overlap.
  if (hidden) return null

  return (
    <ChatMenuOpen.Provider value={setMenuOpen}>
    <div
      ref={setRoot}
      className={`${styles.root} ${open ? styles.open : ''} ${active ? styles.active : ''} ${focused ? styles.focused : ''} ${active && showMembers ? styles.membersOpen : ''} ${hasRail ? styles.withRail : ''}`.trim()}
      onClick={focusFromPanel}
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
      onFocus={syncWithin}
      onBlur={(e) => {
        const to = e.relatedTarget as Element | null
        if (to != null && (e.currentTarget.contains(to) || to.closest(`[${MENU_LAYER}]`) != null)) return
        setWithin(false)
      }}
    >
      <div className={styles.main}>
      {open && conversation != null && (
        <DmHeader
          conversation={conversation}
          onClose={() => chat.closeConversation(conversation.address)}
          onDelete={() => {
            chat.deleteHistory(conversation.address)
            clearAutoTranslate(conversation.address)
            clearPingMode(conversation.address)
          }}
          onOpenProfile={openProfile}
        />
      )}
      {open && community != null && (
        <CommunityHeader
          community={community}
          showMembers={showMembers}
          onToggleMembers={() => setShowMembers((s) => !s)}
          onDelete={() => {
            chat.deleteHistory(community.key)
            clearAutoTranslate(community.key)
            clearPingMode(community.key)
          }}
          onClose={() => chat.closeCommunity(community.id)}
        />
      )}
      {open && community != null && <CommunityStreamBanner communityId={community.id} />}
      {open && conversation == null && community == null && (
        <header className={styles.nav}>
          <div className={styles.navLeft}>
            <DclLogo size={28} className={styles.channelIcon} />
            <span className={styles.navTitle}>Nearby</span>
          </div>
          <div className={styles.navRight}>
            <ControlButton
              variant="faint"
              shape="pill"
              className={styles.membersBtn}
              active={showMembers}
              aria-label={`${chat.members.length} nearby`}
              onClick={() => setShowMembers((s) => !s)}
            >
              <MaskIcon src={playersIcon} size={18} />
              {chat.members.length}
            </ControlButton>
            <ConversationMenu
              channel="Nearby"
              entries={[{
                label: 'Delete Chat History',
                danger: true,
                onClick: () => {
                  chat.deleteHistory('Nearby')
                  clearAutoTranslate('Nearby')
                  clearPingMode('Nearby')
                }
              }]}
            />
          </div>
        </header>
      )}

      {open && (
        <div ref={listRef} className={styles.messages} onScroll={() => hoverReaction(null)}>
          {rows.map((r) =>
            r.kind === 'day' ? (
              <DaySeparator key={r.id} ts={r.ts} />
            ) : (
              <Fragment key={r.line.id}>
                {r.line.id === newFrom && <NewSeparator />}
                <ChatBubble
                  line={r.line}
                  arrive={r.line.id >= liveFrom.current}
                  members={chat.members}
                  me={me}
                  onOpenProfile={openProfile}
                  onLocation={teleport}
                  onVisitWorld={hasVisitWorld ? visitWorld : undefined}
                  onOpenUrl={hasOpenUrl ? openUrl : undefined}
                  onReact={openReactionBar}
                  onToggleReaction={toggleReaction}
                  onReactionHover={hoverReaction}
                  onTranslationHover={hoverReaction}
                  reacting={reactingLine?.id === r.line.id}
                  translation={getTranslation(lineKey(r.line), target)}
                  autoTranslate={autoTranslate}
                  onTranslate={translateLine}
                  onShowOriginal={showLineOriginal}
                />
              </Fragment>
            )
          )}
        </div>
      )}

      {active && picker && (
        <div ref={pickerRef} className={styles.pickerWrap}>
          <EmojiPicker
            onPick={(glyph) => {
              chat.playSound('chatEmoji')
              insertAtCaret(glyph)
            }}
            onClose={() => {
              setPicker(false)
              inputRef.current?.focus()
            }}
          />
        </div>
      )}

      {active && reactPicker && reacting != null && (
        <div ref={pickerRef} className={styles.pickerWrap}>
          <EmojiPicker
            onPick={pickReaction}
            onClose={
              situational
                ? () => {
                    pickerCancelledAt.current = performance.now()
                    setReactPicker(false)
                  }
                : closeReactions
            }
          />
        </div>
      )}

      {active && sug?.kind === 'emoji' && <EmojiSuggestList className={styles.suggestAt} suggestion={sug} onAccept={(i) => accept(sug, i)} />}

      {active && sug?.kind === 'mention' && (
        <div className={`${styles.suggest} ${styles.suggestAt} ${styles.suggestPeople}`}>
          <ul className={styles.suggestList} role="listbox">
            {sug.items.map((m, i) => (
                  <li key={m.address} role="option" aria-selected={i === sug.sel}>
                    <button
                      type="button"
                      className={`${styles.suggestItem} ${i === sug.sel ? styles.suggestActive : ''}`.trim()}
                      onMouseDown={(ev) => ev.preventDefault()}
                      onClick={() => accept(sug, i)}
                    >
                      <Avatar src={m.picture} name={m.name} color={senderColor(m.address, m.name)} size={32} framed className={styles.avatar} />
                      <MemberName member={m} />
                    </button>
                  </li>
                ))}
          </ul>
        </div>
      )}

      <form
        className={styles.inputRow}
        onSubmit={(e) => {
          e.preventDefault()
          send()
        }}
      >
        {open && (
          <button
            type="button"
            className={`${styles.toBottom} ${active && unread > 0 ? styles.toBottomShown : active ? styles.toBottomLeaving : ''}`.trim()}
            aria-label={`${unread} new messages`}
            aria-hidden={!(active && unread > 0)}
            tabIndex={active && unread > 0 ? 0 : -1}
            onClick={scrollToBottom}
          >
            {shownUnread > 9 ? '+9' : shownUnread}
          </button>
        )}
        {blockedState != null ? (
          <BlockedInput state={blockedState} onSettings={onOpenSettings} />
        ) : (
        <textarea
          ref={inputRef}
          rows={1}
          className={styles.input}
          value={draft}
          onChange={(e) => {
            // the user's own edits sound (typing, a paste, a cut); a text change the chat makes
            // (a send's clearing, an emoji or suggestion dropped in) has that action's sound
            chat.playSound('chatInput')
            updateDraft(e.target.value, e.target.selectionStart ?? e.target.value.length)
          }}
          onSelect={(e) => {
            const el = e.currentTarget
            if (el.selectionStart === el.selectionEnd && sug?.end !== el.selectionStart) suggestAt(el.value, el.selectionStart ?? el.value.length)
          }}
          onFocus={() => {
            setFocused(true)
            openIfClosed()
          }}
          onBlur={() => setFocused(false)}
          placeholder={focused ? 'Write a message' : 'Press Enter to chat'}
          maxLength={MAX_LEN}
          onKeyDown={onKeyDown}
        />
        )}
        {focused && draft.length > 0 && <CharRing len={draft.length} />}
        {!bare && blockedState == null && (
          <EmojiButton ref={emojiRef} className={styles.emojiBtn} open={picker} onToggle={toggleEmoji} />
        )}
      </form>

      {open && active && showMembers && conversation == null && (
        <MembersOverlay
          title={community?.name}
          empty={community != null ? 'No one online' : undefined}
          members={community != null ? communityPeople : chat.members}
          speaking={chat.speaking}
          onOpen={openProfile}
          onBack={() => setShowMembers(false)}
          onClose={() => {
            setShowMembers(false)
            chat.toggle()
          }}
        />
      )}
      </div>
      {hasRail && <ConversationRail chat={chat} onClose={chat.toggle} />}
      <span ref={heartRef} className={styles.heart}>
        {open && (
          <ControlButton
            variant="faint"
            shape="circle"
            className={styles.heartBtn}
            active={situational}
            aria-label="Reactions"
            onMouseDown={(e) => e.preventDefault()}
            onClick={toggleReactions}
          >
            <HeartIcon />
          </ControlButton>
        )}
      </span>
      {open && pillTip != null && (
        // Drawn on the page, outside the scrolling list that would clip it. The pill and the icon are named by
        // the same text, so it names them rather than describing them twice.
        <Tooltip
          anchor={pillTip.anchor}
          open
          trigger="manual"
          onOpenChange={(next) => {
            if (!next) hoverReaction(null)
          }}
          label={pillTip.label}
          side="top"
          gap={6}
          keepInViewport
          maxWidth={300}
          labelChild
          tipClassName={styles.pillTip}
        />
      )}
      {open && reactingLine != null && reacting?.kind === 'line' && !reactPicker && (
        <div ref={reactRef} className={styles.reactionLayer}>
          <ReactionBar
            line={reactingLine}
            me={me?.address}
            style={{ top: reacting.top }}
            onPick={pickReaction}
            onMore={() => setReactPicker(true)}
          />
        </div>
      )}
      {open && situational && !reactPicker && (
        // a press here takes no focus: a key meant for the world would press the emoji again
        <div ref={reactRef} className={styles.reactionLayer} onMouseDown={(e) => e.preventDefault()}>
          <ReactionBar label="Reactions" className={styles.reactionBarAnchored} onPick={pickReaction} onMore={() => setReactPicker(true)}>
            <ScreenReactionsSwitch />
          </ReactionBar>
        </div>
      )}
    </div>
    {/* beside the panel, not in it: the panel clips what it paints, and reactions rise out of it.
        Next after it, so a panel opened over the chat is over its reactions too. */}
    <ReactionLane subscribe={chat.onReaction} anchor={heartRef} />
    </ChatMenuOpen.Provider>
  )
}

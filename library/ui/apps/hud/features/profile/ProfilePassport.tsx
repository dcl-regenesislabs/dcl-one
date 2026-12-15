// Passport — the full-screen profile view opened from the chat profile menu's
// "View Profile". Header (name, wallet, copy, mutual friends, then the friendship button, Call,
// Chat, Jump to Location and the options menu),
// OVERVIEW / BADGES / PHOTOS / CREATIONS tabs, the avatar down the left (the engine's live one
// when its host gives the `avatar` slot, see PassportAvatar; else the catalyst full-body snapshot,
// falling back to the face), then badges + about-me + fields + links.

import {
  Button,
  CloseButton,
  ConnectionStatus,
  CopyFeedback,
  DclLogo,
  EmptyState,
  FriendCTA,
  GeneralExternalLink,
  GeneralLink,
  MaskIcon,
  MenusBlock,
  MenusGift,
  MenusReport,
  ProgressBar,
  ScrollThumb,
  ShopCard,
  ShopCardPrice,
  Spinner,
  Tooltip,
  type FriendCTALabels
} from '@dcl/one-ui'
import { useCallback, useEffect, useRef, useState } from 'react'
import { Avatar, Check, Chip, ColorPicker, ContextMenu, ControlButton, Icon, Kebab, Pencil, Tabs, VerifiedBadge, showConfirm, type ContextMenuItem, type TabItem, NameSeal } from '../../design'
import { USER_MENU_ICON } from '../profileCard/userMenu'
import jumpInIcon from '../../assets/friends/jump-in.png'
import callIcon from '../../assets/voice/call.png'
import chatIcon from '../../assets/passport/chat.png'
import colorIcon from '../../assets/passport/color.png'
import copyIcon from '../../assets/passport/copy.png'
import emptyCreationsIcon from '../../assets/passport/empty-creations.png'
import emptyPhotosIcon from '../../assets/passport/empty-photos.png'
import { registerCancelLayer } from '@explorer-core/lib/cancelLayers'
import { track } from '@explorer-core/lib/analytics'
import { fetchCatalogItemsByUrn, fetchCreations, inWorldShopItem, marketplaceUrl, type CreationItem, type Creations } from '@explorer-core/features/shop/shopApi'
import { nativeProfileImage } from '@hud-host'
import { useRetriedPicture } from '../../design/Avatar'
import { CategoryIcon } from '../backpack/categoryIcons'
import { catalystThumbUrl, shortWallet, splitName, userColor } from '@explorer-core/lib/identity'
import type { Badge, BadgeTextures3d, Emote, PassportBackground, Profile, ProfileEdit, Wearable } from '@explorer-core/engine/protocol'
import { PROFILE_FIELDS, fieldText } from '@explorer-core/features/profile/profileFields'
import { BadgeModel } from './BadgeModel'
import { ProfileInfoEditor, ProfileLinksEditor } from './ProfileEditForm'
import { FIELD_ICONS } from './profileFieldIcons'
import type { Relationship } from '../chat/ProfileCardPresentation'
import { MutualFriends } from '../friends/MutualFriends'
import type { MutualFriend } from '../session/useEngineSession'
import { PassportPhotos, type PassportPhotoActions } from '../gallery/PassportPhotos'
import { inviteSubmenuItem } from '../communities/InviteToCommunity'
import styles from './ProfilePassport.module.css'

export type PassportTab = 'overview' | 'badges' | 'photos' | 'creations'
/** What the live avatar is given: the panel's background behind it, whether it waves once loaded (the
 *  first time the passport shows it), what the column shows in its place when it cannot be drawn, and
 *  where to say that it is being drawn, so the panel opens its background over the column. */
export type PassportAvatarSlot = {
  background: PassportBackground
  wave: boolean
  picture: React.ReactNode
  onLive: (live: boolean) => void
  onReady: (ready: boolean) => void
}
type Tab = PassportTab
const PASSPORT_TABS: TabItem<Tab>[] = (['overview', 'badges', 'photos', 'creations'] as const).map((t) => ({ id: t, label: t.toUpperCase() }))
// unity-explorer's name colour presets (UI/ColorPicker/NameColors.asset), in its order.
const NAME_COLOR_PRESETS = [
  '#a140ff', '#d740ff', '#ff40ad', '#ff4046', '#ff9840', '#ffbd40',
  '#ffe340', '#b1ff40', '#40ff45', '#40eaff', '#4092ff', '#4740ff'
] as const

type EditSection = 'info' | 'links'
const NO_SECTION: Record<EditSection, boolean> = { info: false, links: false }

/** Asks before unsaved edits to a section are thrown away: true when the player picks Discard. */
const confirmDiscard = (): Promise<boolean> =>
  showConfirm({
    title: 'Discard changes?',
    body: 'Your edits to this profile will be lost.',
    confirmLabel: 'Discard',
    cancelLabel: 'Keep editing'
  })

const COPIED_MS = 1600
/** Nine 86px badges are what one row of the card holds; the row never wraps, since the Badges tab lists them all. */
const OVERVIEW_BADGES = 9

// The friendship button's words, in the capitals the passport reads them in.
const FRIEND_LABELS: Partial<FriendCTALabels> = {
  add: 'ADD FRIEND',
  sent: 'REQUEST SENT',
  cancel: 'CANCEL REQUEST',
  friend: 'FRIEND',
  unfriend: 'REMOVE FRIEND',
  blocked: 'BLOCKED',
  unblock: 'UNBLOCK'
}
const ACCEPT_LABELS: Partial<FriendCTALabels> = { ...FRIEND_LABELS, add: 'ACCEPT FRIEND' }

// The shared copy control says the result to assistive technology; the notice beside the button is the passport's.
function CopyButton({ value, label, copied }: { value: string; label: 'name' | 'address'; copied: string }): React.JSX.Element {
  return (
    <CopyFeedback value={value} showTooltip={false} durationMs={COPIED_MS} copiedLabel={copied}>
      {(copy, state) => (
        <>
          <button type="button" className={label === 'address' ? `${styles.copy} ${styles.copyAddress}` : styles.copy} title={`Copy ${label}`} onClick={copy}>
            <MaskIcon src={copyIcon} size={16} />
          </button>
          {state === 'copied' && (
            <span className={styles.copied} aria-hidden="true">
              <Check size={16} />
              {copied}
            </span>
          )}
        </>
      )}
    </CopyFeedback>
  )
}

// A badge's name with the tier reached: "Traveler Bronze" on its card, "Traveler · Bronze" in a tip.
const badgeName = (badge: Badge, separator: string): string => (badge.tier != null ? `${badge.name}${separator}${badge.tier}` : badge.name)
// unity-explorer's badge date: month and year ("Oct. 2026").
const monthYear = (ms: number): string => `${new Date(ms).toLocaleDateString('en-US', { month: 'short' })}. ${new Date(ms).getFullYear()}`

// The badge categories, in the badges service's order: the filter pills and the grid's headings.
const BADGE_CATEGORIES = ['Explorer', 'Collector', 'Creator', 'Socializer', 'Builder']
/** The heading of the badges that came with no category, among ones that did. */
const OTHER_BADGES = 'Other'
type BadgeGroup = { category: string; badges: Badge[] }
/** The category a badge came with, as the known one of that name whatever its case; a blank one is none. */
function badgeCategoryOf(badge: Badge): string | undefined {
  const name = badge.category?.trim()
  if (!name) return undefined
  return BADGE_CATEGORIES.find((known) => known.toLowerCase() === name.toLowerCase()) ?? name
}
// The badges by category, each keeping the list's order: the known categories first, then any the HUD
// does not know (one group whatever the case of its name, named as first written), then the badges
// with none. A source that sends no category at all gets no groups, and the plain grid.
function groupBadges(badges: Badge[]): BadgeGroup[] {
  if (!badges.some((b) => badgeCategoryOf(b) != null)) return []
  const groups = new Map<string, BadgeGroup>(BADGE_CATEGORIES.map((category) => [category.toLowerCase(), { category, badges: [] }]))
  const other: BadgeGroup = { category: OTHER_BADGES, badges: [] }
  for (const badge of badges) {
    const category = badgeCategoryOf(badge)
    const key = category?.toLowerCase()
    if (category == null || key == null || key === OTHER_BADGES.toLowerCase()) {
      other.badges.push(badge)
      continue
    }
    const group = groups.get(key) ?? { category, badges: [] }
    groups.set(key, group)
    group.badges.push(badge)
  }
  return [...groups.values(), other].filter((g) => g.badges.length > 0)
}

// The badge picture in a circle: the 56px tile by default, `className` for the other sizes. With
// `model` (the detail's hero) it draws the lit, floating 3D badge, with a spinner while it loads and the
// picture only where the model cannot be drawn.
function BadgeIcon({ image, alt, className = '', model }: { image?: string; alt: string; className?: string; model?: { textures: BadgeTextures3d | undefined; still: boolean } }): React.JSX.Element {
  const picture = image ? <img src={image} alt={alt} /> : <span className={styles.badgePlaceholder} />
  return (
    <div className={`${styles.badge} ${className}`}>
      {model != null ? (
        <BadgeModel textures={model.textures} still={model.still} alt={alt}>
          {picture}
        </BadgeModel>
      ) : (
        picture
      )}
    </div>
  )
}

// The Overview's compact row: icon only, name on hover.
function BadgeTile({ badge }: { badge: Badge }): React.JSX.Element {
  return (
    <Tooltip appearance="hud" label={badgeName(badge, ' · ')} side="top">
      <BadgeIcon image={badge.image} alt={badge.name} className={styles.badgeLg} />
    </Tooltip>
  )
}

// Steps toward the next tier or toward a multi-step badge: the card's bar alone, the detail's with its count.
// A badge can come with a target of 0: there is nothing to count toward, so no bar is drawn (the shared bar
// would read a max of 0 as its default 100).
function BadgeProgress({ done, target, bare = false }: { done: number; target: number; bare?: boolean }): React.JSX.Element | null {
  if (target <= 0) return null
  return (
    <ProgressBar
      className={bare ? styles.badgeBarCard : styles.badgeBarDetail}
      aria-label="Progress"
      aria-valuetext={`${done} of ${target}`}
      value={done}
      max={target}
      valueLabel={bare ? undefined : `${done}/${target}`}
    />
  )
}

/** Your own tiered badge with every tier reached. */
const topTierReached = (badge: Badge, isSelf: boolean): boolean => isSelf && badge.tiers != null && badge.tiers.length > 0 && badge.tiers.every((t) => t.unlockedAt != null)

// The Badges tab's grid card, after unity-explorer's: icon, name, then the unlock month — or,
// on your own passport, how far you are from the next tier (or from a multi-step badge).
function BadgeCard({ badge, isSelf, selected, onSelect }: { badge: Badge; isSelf: boolean; selected: boolean; onSelect: (id: string) => void }): React.JSX.Element {
  const steps = isSelf && badge.progress != null && badge.progress.target > 0 ? badge.progress : null
  const foot =
    steps != null ? (
      <>
        {badge.tiers != null && steps.done > 0 && <span className={styles.badgeNextTier}>NEXT TIER</span>}
        <BadgeProgress {...steps} bare />
      </>
    ) : badge.unlockedAt != null ? (
      <>
        {topTierReached(badge, isSelf) && (
          <span className={styles.badgeAchieved}>
            <Check size={8} strokeWidth={3} />
            ACHIEVED
          </span>
        )}
        <time dateTime={new Date(badge.unlockedAt).toISOString()}>{monthYear(badge.unlockedAt)}</time>
      </>
    ) : (
      '—'
    )
  return (
    <button
      type="button"
      className={`${styles.badgeCard} ${selected ? styles.picked : ''} ${badge.locked ? styles.badgeLocked : ''}`}
      aria-pressed={selected}
      onClick={() => onSelect(badge.id)}
    >
      <BadgeIcon image={badge.image} alt={badge.name} />
      <div className={styles.badgeName}>{badgeName(badge, ' ')}</div>
      <div className={styles.badgeFoot}>{foot}</div>
    </button>
  )
}

// The selected badge, in place of the avatar: a big picture, when it was unlocked, what it took,
// and for tiered badges the tiers in a row (picking one shows that tier) plus, on your own
// passport, the next tier's requirement and your progress toward it.
function BadgeDetail({ badge, tierId, isSelf, onSelectTier }: { badge: Badge; tierId?: string; isSelf: boolean; onSelectTier: (id: string) => void }): React.JSX.Element {
  // Other people's passports list only the tiers they have reached, as unity-explorer does.
  const tiers = isSelf ? badge.tiers : badge.tiers?.filter((t) => t.unlockedAt != null)
  const tier = tiers?.find((t) => t.id === tierId)
  const name = tier != null ? `${badge.name} ${tier.name}` : badge.name
  const image = tier?.image ?? badge.image
  const textures = tier != null ? tier.textures3d : badge.textures3d
  // A tiered badge's textures are its tiers', which come a moment later: the spinner waits for them.
  const pending = tier == null && badge.tiersPending === true
  const unlockedAt = tier != null ? tier.unlockedAt : badge.unlockedAt
  const locked = tier != null ? tier.unlockedAt == null : badge.locked === true
  const description = tier?.description ?? badge.description
  const nextTier = badge.tiers?.find((t) => t.unlockedAt == null)
  return (
    <div className={styles.badgeDetail}>
      <BadgeIcon
        image={image}
        alt={name}
        className={`${styles.badgeHero} ${locked ? styles.badgeLocked : ''}`}
        model={textures != null || pending ? { textures, still: locked } : undefined}
      />
      <h2 className={styles.badgeDetailName}>{name}</h2>
      <div className={styles.badgeDetailDate}>{unlockedAt != null ? `Unlocked: ${monthYear(unlockedAt)}` : 'Locked'}</div>
      {description && <p className={styles.badgeDetailDesc}>{description}</p>}
      {tiers != null && tiers.length > 0 && (
        <div className={styles.tierRow}>
          {tiers.map((t) => (
            <button
              key={t.id}
              type="button"
              className={`${styles.tierBtn} ${t.id === tier?.id ? styles.picked : ''} ${t.unlockedAt == null ? styles.badgeLocked : ''}`}
              aria-pressed={t.id === tier?.id}
              aria-label={`${badge.name} ${t.name}`}
              onClick={() => onSelectTier(t.id)}
            >
              <BadgeIcon image={t.image} alt="" className={styles.badgeSm} />
            </button>
          ))}
        </div>
      )}
      {topTierReached(badge, isSelf) && (
        <div className={styles.badgeTopTier}>
          <Check size={14} strokeWidth={3} />
          TOP TIER ACHIEVED
        </div>
      )}
      {isSelf && badge.progress != null && (
        <div className={styles.badgeNext}>
          {nextTier != null && (
            <>
              <div className={styles.badgeNextLabel}>
                NEXT TIER: <span>{nextTier.name}</span>
              </div>
              <div className={styles.badgeNextDesc}>{nextTier.description}</div>
            </>
          )}
          <BadgeProgress {...badge.progress} />
        </div>
      )}
    </div>
  )
}

/** The tier a badge opens on: the latest reached, else (nothing reached yet) the first. */
function defaultTier(badge: Badge): string | undefined {
  const reached = badge.tiers?.filter((t) => t.unlockedAt != null)
  return (reached != null && reached.length > 0 ? reached[reached.length - 1] : badge.tiers?.[0])?.id
}

// Read-only item tiles, 6 per row, drawn with the Shop's card in its tile look (ShopCard). No equip
// affordance (this is someone else's passport, or a view-only summary of your own). A card whose item is on
// primary sale shows its Credits price under the rarity tag. Hover or focus on a card whose item has a listing
// swaps the tag and the price for its actions: BUY and a link to its page while it is on sale, else VIEW. Where
// this host has an in-world Shop that lists the item, picking the card and VIEW open the item there (in
// Wearables or Emotes), and BUY opens its purchase right over the passport where the host can buy there, else
// opens it in the Shop too; elsewhere BUY and VIEW are its page. The page link is resolved by the bridge (it
// needs the item's on-chain contract + item id); items with no listing, base wearables and emotes, have no
// action, and an equipped one of them still plays on the avatar when picked.
type EquippedTile = {
  key: string
  name?: string
  thumbnail?: string
  rarity?: string
  categoryIcon: React.ReactNode
  /** On primary sale: BUY and the price. */
  onSale?: boolean
  /** Its Credits price while on sale. */
  credits?: number
  /** Where it is sold: its page, the in-world Shop on it where the host offers that, and its purchase over the
   *  passport where the host can buy there. */
  shop?: { url: string; open?: () => void; buy?: (input: 'pointer' | 'keyboard') => void }
  /** What picking the card does (an equipped emote's plays it on the avatar), and its name. */
  pick?: { run: () => void; label: string }
}

/** Which of the Shop's catalogues an item is in. */
type ItemKind = 'wearable' | 'emote'
/** Opens an item (its urn) in the in-world Shop: its panel beside Wearables or Emotes, tried on. */
type ShopItemOpener = (urn: string, kind: ItemKind) => void
/** Opens an item's purchase (its urn) over the passport; `input` is how BUY was pressed. */
type ShopItemBuyer = (urn: string, kind: ItemKind, input: 'pointer' | 'keyboard') => void

/** What the passport's Shop actions reach: the in-world Shop, and the purchase over the passport. Either may be absent. */
type ShopActions = { open?: ShopItemOpener; buy?: ShopItemBuyer }

// Where a tile's item is sold: the in-world Shop on the item where the host offers it and lists the item (a
// Polygon collection item), its purchase over the passport where the host can buy there too, and the item's
// page. Only where the item has a listing to point at.
const shopAction = (urn: string, kind: ItemKind, url: string | undefined, actions: ShopActions): EquippedTile['shop'] => {
  if (url == null) return undefined
  const { open, buy } = actions
  if (open == null || !inWorldShopItem(urn)) return { url }
  return { url, open: () => open(urn, kind), ...(buy != null ? { buy: (input: 'pointer' | 'keyboard') => buy(urn, kind, input) } : {}) }
}

/** How a button was pressed: a pointer click counts its clicks; Enter or Space on a focused button counts none. */
const pressedWith = (e: { detail: number }): 'pointer' | 'keyboard' => (e.detail === 0 ? 'keyboard' : 'pointer')

/** An item's primary sale as the catalogue lists it. */
type ItemSale = { credits?: number }

/** A tile's sale fields: on sale, and the price when it has one in Credits. */
const saleOf = (item: Pick<CreationItem, 'isOnSale' | 'priceCredits'>): ItemSale | undefined =>
  item.isOnSale ? { credits: (item.priceCredits ?? 0) > 0 ? item.priceCredits : undefined } : undefined

const NO_SALES: ReadonlyMap<string, ItemSale> = new Map()

/** Which of these items (lower-case urns) are on primary sale, from one catalogue request per set. Empty while
 *  it loads and when it fails, so a card stays VIEW; a failure that is not this hook's own abort is logged. */
function useItemSales(urns: string[]): ReadonlyMap<string, ItemSale> {
  const key = urns.join(',')
  const [read, setRead] = useState<{ key: string; sales: ReadonlyMap<string, ItemSale> }>()
  useEffect(() => {
    if (key === '') return
    const ctl = new AbortController()
    fetchCatalogItemsByUrn(key.split(','), ctl.signal).then(
      (rows) => {
        // A reply that lands after the set changed belongs to the old request.
        if (ctl.signal.aborted) return
        const sales = new Map<string, ItemSale>()
        for (const row of rows) {
          const sale = saleOf(row)
          if (sale != null) sales.set(row.urn.toLowerCase(), sale)
        }
        setRead({ key, sales })
      },
      (e: unknown) => {
        if (!ctl.signal.aborted) console.warn('[passport] sale state of the equipped items not read', e)
      }
    )
    return () => ctl.abort()
  }, [key])
  return read?.key === key ? read.sales : NO_SALES
}

const wearableTile = (w: Wearable, actions: ShopActions, sale?: ItemSale): EquippedTile => ({
  key: w.urn,
  thumbnail: w.thumbnail ?? catalystThumbUrl(w.urn),
  name: w.name,
  rarity: w.rarity,
  shop: shopAction(w.urn, 'wearable', w.shopUrl, actions),
  onSale: sale != null,
  credits: sale?.credits,
  categoryIcon: <CategoryIcon category={w.category} size={20} />
})

const emoteTile = (e: Emote, onPlay: ((urn: string) => void) | undefined, actions: ShopActions, sale?: ItemSale): EquippedTile => {
  const tile = {
    // Keyed by slot too: the same emote can sit in more than one wheel slot (the equipped set is
    // deduped, the wheel isn't), and a duplicate key drops the second tile.
    key: `${e.urn}:${e.slot}`,
    thumbnail: e.thumbnail ?? catalystThumbUrl(e.urn),
    name: e.name,
    rarity: e.rarity,
    shop: shopAction(e.urn, 'emote', e.shopUrl, actions),
    onSale: sale != null,
    credits: sale?.credits,
    categoryIcon: <Icon name="emotes" size={20} />
  }
  return onPlay != null ? { ...tile, pick: { run: () => onPlay(e.urn), label: `Play ${e.name}` } } : tile
}

/** A tile's actions, the design's `sm` buttons: BUY and the link to its page while it is on sale, else VIEW. BUY buys
 *  over the passport where the host can, else opens the item in the Shop like VIEW. Where the host has no in-world Shop
 *  for the item, BUY is a link to that page too: the pair stays, so a card on sale reads the same on every host. */
function TileActions({ tile, shop }: { tile: EquippedTile; shop: NonNullable<EquippedTile['shop']> }): React.JSX.Element {
  const onSale = tile.onSale === true
  const label = onSale ? 'Buy' : 'View'
  const variant = onSale ? 'primary' : 'secondaryLight'
  const { buy, open } = shop
  return (
    <>
      {onSale && buy != null ? (
        <Button variant={variant} size="sm" onClick={(e) => buy(pressedWith(e))}>
          {label}
        </Button>
      ) : open != null ? (
        <Button variant={variant} size="sm" onClick={open}>
          {label}
        </Button>
      ) : (
        <Button variant={variant} size="sm" href={shop.url} target="_blank" rel="noopener" endIcon={onSale ? undefined : <GeneralExternalLink aria-hidden="true" />}>
          {label}
        </Button>
      )}
      {onSale && (
        <Button variant="secondaryLight" size="sm" href={shop.url} target="_blank" rel="noopener" aria-label={`Open ${tile.name ?? 'the item'} on the web`}>
          <GeneralExternalLink size={16} aria-hidden="true" />
        </Button>
      )}
    </>
  )
}

function EquippedRow({ tiles }: { tiles: EquippedTile[] }): React.JSX.Element {
  return (
    <div className={styles.equippedRow}>
      {tiles.map((t) => (
        <ShopCard
          key={t.key}
          variant="tile"
          name={t.name ?? ''}
          image={t.thumbnail}
          rarity={t.rarity ?? 'base'}
          categoryIcon={t.categoryIcon}
          price={t.shop != null && t.onSale === true && t.credits != null ? <ShopCardPrice kind="credits" coin amount={String(t.credits)} /> : undefined}
          onSelect={t.shop?.open ?? t.pick?.run}
          selectLabel={t.shop?.open != null ? `Open ${t.name ?? 'the item'} in the Shop` : t.pick?.label}
          headingLevel={3}
          actions={t.shop == null ? undefined : <TileActions tile={t} shop={t.shop} />}
        />
      ))}
    </div>
  )
}

// The Creations tab's tiles: an item on primary sale offers BUY with its Credits price, any other item
// VIEW. Both open the item in the in-world Shop where the host has one, else its shop page.
const creationTile = (item: CreationItem, emote: boolean, actions: ShopActions): EquippedTile => {
  const sale = saleOf(item)
  return {
    key: item.urn || item.id,
    thumbnail: item.thumbnail,
    name: item.name,
    rarity: item.rarity,
    shop: shopAction(item.urn, emote ? 'emote' : 'wearable', item.url ? marketplaceUrl(item) : undefined, actions),
    onSale: sale != null,
    credits: sale?.credits,
    categoryIcon: emote ? <Icon name="emotes" size={20} /> : <CategoryIcon category={item.data?.wearable?.category ?? item.category} size={20} />
  }
}

type CreationsLoad = { status: 'loading' } | { status: 'ready'; creations: Creations } | { status: 'error' }

/** The Creations tab. Mounted only while the tab is open, so each visit loads afresh, like
 *  unity-explorer's passport. */
function CreationsSection({ address, actions }: { address: string; actions: ShopActions }): React.JSX.Element {
  const [load, setLoad] = useState<CreationsLoad>({ status: 'loading' })
  const [attempt, setAttempt] = useState(0)
  useEffect(() => {
    const ctl = new AbortController()
    setLoad({ status: 'loading' })
    // A reply that lands after the address changed (or the tab closed) belongs to the old request.
    fetchCreations(address, ctl.signal).then(
      (creations) => {
        if (!ctl.signal.aborted) setLoad({ status: 'ready', creations })
      },
      () => {
        if (!ctl.signal.aborted) setLoad({ status: 'error' })
      }
    )
    return () => ctl.abort()
  }, [address, attempt])

  if (load.status === 'loading') {
    return (
      <section className={`${styles.card} ${styles.cardLight} ${styles.cardFill}`}>
        <Spinner variant="thin" size={34} />
      </section>
    )
  }
  if (load.status === 'error') {
    return (
      <section className={styles.card}>
        <EmptyState
          variant="inline"
          tone="error"
          title="Couldn't load the creations"
          subtitle="Please try again."
          actions={[{ label: 'Retry', onClick: () => setAttempt((n) => n + 1) }]}
        />
      </section>
    )
  }
  const { wearables, emotes } = load.creations
  if (wearables.length === 0 && emotes.length === 0) {
    return (
      <section className={`${styles.card} ${styles.cardLight} ${styles.cardFill}`}>
        <EmptyState size="lg" className={`${styles.empty} ${styles.emptyCreations}`} icon={<MaskIcon src={emptyCreationsIcon} size={70} />} title="There are no creations to show yet" />
      </section>
    )
  }
  return (
    <section className={`${styles.card} ${styles.cardLight} ${styles.cardGrow}`}>
      {wearables.length > 0 && (
        <>
          <h2 className={`${styles.cardTitle} ${styles.creationsTitle}`}>Wearables</h2>
          <EquippedRow tiles={wearables.map((w) => creationTile(w, false, actions))} />
        </>
      )}
      {emotes.length > 0 && (
        <>
          <h2 className={`${styles.cardTitle} ${styles.creationsTitle}`}>Emotes</h2>
          <EquippedRow tiles={emotes.map((e) => creationTile(e, true, actions))} />
        </>
      )}
    </section>
  )
}

/** Everything the own-profile edit mode needs. Absent = view only, which is every OTHER user's
 *  passport and your own until the session has a profile to edit. */
export interface PassportEditing {
  saving: boolean
  error: string | null
  save: (edit: ProfileEdit) => void
  dismissError: () => void
  /** Open the name editor — its own popup, since picking a claimed NAME is a different shape of
   *  choice from the rest of the form (see NameEditModal). */
  editName: () => void
  /** Preview a claimed name's colour; the passport's owner deploys it when the passport closes. */
  pickNameColor: (hex: string) => void
}

export function ProfilePassport({
  profile,
  relationship = 'none',
  presence,
  blockedBy = false,
  isSelf = false,
  editing,
  onAddFriend,
  onUnfriend,
  onMessage,
  onCall,
  onCancelRequest,
  onAcceptRequest,
  onUnblock,
  onBlock,
  onReport,
  onJump,
  onGift,
  inviteItems = [],
  mutuals,
  friendCount,
  onClose,
  onDirtyChange,
  photoActions,
  initialTab = 'overview',
  avatar,
  avatarPending = false,
  onPlayEmote,
  onShopItem,
  onBuyItem
}: {
  profile: Profile
  /** Relationship of the local user to this profile — drives the header friendship button. */
  relationship?: Relationship
  /** The player is connected: the dot before the name. Absent when they are not, or it is not known (a player who
   *  is not a friend). */
  presence?: 'online' | 'away'
  /** This user has blocked you. The passport then offers no Chat, Call or friendship button;
   *  Block and Report stay in the options menu. */
  blockedBy?: boolean
  /** Your own passport — hides the friend action (you can't friend yourself). */
  isSelf?: boolean
  /** Own-profile edit mode. Only offered when this is your passport. */
  editing?: PassportEditing
  onAddFriend?: (address: string) => void
  onUnfriend?: (address: string) => void
  /** Open a DM with this user. */
  onMessage?: (address: string) => void
  /** Ring the user (a private voice call). */
  onCall?: (address: string) => void
  onCancelRequest?: (address: string) => void
  onAcceptRequest?: (address: string) => void
  onUnblock?: (address: string) => void
  onBlock?: (address: string) => void
  onReport?: (address: string) => void
  /** Travel to where this friend is; set only for a friend who is not offline (unity-explorer's
   *  Jump to Location, in the header and first in the options menu). */
  onJump?: (address: string) => void
  /** Open the gift picker for this user; absent where this session can't gift. */
  onGift?: (address: string) => void
  /** The Invite to Community submenu's communities; the option shows only when there are some. */
  inviteItems?: ContextMenuItem[]
  mutuals?: MutualFriend[]
  /** How many friends the player has; absent while the social service has not told, and the count is not shown. */
  friendCount?: number
  onClose: () => void
  /** Announce unsaved edits, so the popup layer can refuse to close on a stray backdrop click. */
  onDirtyChange?: (dirty: boolean) => void
  /** The Photos tab's writes and viewer (signed through the session); without them it only lists. */
  photoActions?: PassportPhotoActions
  /** The tab the passport opens on. */
  initialTab?: PassportTab
  /** The engine's live avatar for the left column, on every tab but Badges. Without it the column shows the
   *  profile's picture. */
  avatar?: (slot: PassportAvatarSlot) => React.ReactNode
  /** The avatar is not known yet: the column waits with a spinner instead of showing the picture. */
  avatarPending?: boolean
  /** Makes the equipped emotes' tiles buttons that play them. */
  onPlayEmote?: (urn: string) => void
  /** Opens an item in the in-world Shop (its panel beside Wearables or Emotes, tried on): picking a tile and its VIEW
   *  do it instead of linking to the item's page. Absent where the host has no in-world Shop. */
  onShopItem?: ShopItemOpener
  /** Opens an item's purchase over the passport: a tile's BUY does it, where the in-world Shop lists the item. Absent
   *  where the host can't buy there, and BUY opens the item in the Shop instead. */
  onBuyItem?: ShopItemBuyer
}): React.JSX.Element {
  const shopActions: ShopActions = { open: onShopItem, buy: onBuyItem }
  const [tab, setTab] = useState<Tab>(initialTab)
  const badgesReported = useRef(false)
  useEffect(() => {
    if (tab === 'badges' && !badgesReported.current) track('badges_tab_opened', { own_passport: isSelf, origin: 'BUTTON' })
    badgesReported.current = tab === 'badges'
  }, [tab, isSelf])
  const selectBadge = (badge: string): void => {
    setPicked({ badge })
    track('badge_ui_click', { badge_id: badge, own_passport: isSelf })
  }
  // The Badges tab's selection: a badge id and, for tiered badges, a tier id. Both fall back —
  // to the first card on screen, and to the badge's latest reached tier — so the panel is never empty.
  const [picked, setPicked] = useState<{ badge?: string; tier?: string }>({})
  const badges = profile.badges ?? []
  const unlockedBadges = badges.filter((b) => !b.locked)
  // The Overview's row is the latest ones; the list itself comes in the service's order.
  const latestBadges = [...unlockedBadges].sort((a, b) => (b.unlockedAt ?? 0) - (a.unlockedAt ?? 0)).slice(0, OVERVIEW_BADGES)
  const badgeGroups = groupBadges(badges)
  // The category shown alone; none is the All filter, every category under its heading.
  const [badgeCategory, setBadgeCategory] = useState<string | null>(null)
  // One category needs no filter, and a category the profile no longer has falls back to all of them.
  const shownCategory = badgeGroups.length > 1 && badgeGroups.some((g) => g.category === badgeCategory) ? badgeCategory : null
  const shownGroups = badgeGroups.filter((g) => shownCategory == null || g.category === shownCategory)
  const shownBadges = badgeGroups.length > 0 ? shownGroups.flatMap((g) => g.badges) : badges
  const selectedBadge = shownBadges.find((b) => b.id === picked.badge) ?? shownBadges[0]
  // A filter starts on its first card, whatever was picked before.
  const filterBadges = (category: string | null): void => {
    if (category === shownCategory) return
    setBadgeCategory(category)
    setPicked({})
  }
  const selectedTier = selectedBadge?.tiers?.some((t) => t.id === picked.tier) ? picked.tier : selectedBadge != null ? defaultTier(selectedBadge) : undefined
  // Each section of the Overview card is edited on its own, in place.
  const [editOpen, setEditOpen] = useState<Record<EditSection, boolean>>(NO_SECTION)
  const [editDirty, setEditDirty] = useState<Record<EditSection, boolean>>(NO_SECTION)
  // The save state is the session's, shared with the header's name editor, so a section tracks its own:
  // `inFlight` is the section whose save is on its way, and it alone closes when that save lands;
  // `failedSection` is the one whose last save was refused, and it alone shows the error.
  const inFlight = useRef<EditSection | null>(null)
  const [failedSection, setFailedSection] = useState<EditSection | null>(null)
  const [liveAvatar, setLiveAvatar] = useState(false)
  const [avatarReady, setAvatarReady] = useState(false)
  // It waves the first time this passport shows it, not when it comes back from the Badges tab.
  const waved = useRef(false)
  const firstShow = !waved.current
  useEffect(() => {
    if (avatar != null && !avatarPending && tab !== 'badges') waved.current = true
  })
  const canEdit = isSelf && editing != null
  // Someone you blocked stays "blocked" even if they blocked you too: UNBLOCK is still yours to use.
  const theyBlockedYou = blockedBy && relationship !== 'blocked'
  const canTalk = !isSelf && relationship !== 'blocked' && !blockedBy
  const friendStatus = relationship === 'friend' ? 'friend' : relationship === 'requested' ? 'sent' : relationship === 'blocked' ? 'blocked' : 'add'
  const friendAction = { friend: onUnfriend, sent: onCancelRequest, blocked: onUnblock, add: relationship === 'incoming' ? onAcceptRequest : onAddFriend }[friendStatus]
  const [menuOpen, setMenuOpen] = useState(false)
  const { base, tag } = splitName(profile.name)
  const claimed = profile.hasClaimedName
  const nameColor = userColor(profile.address, profile.name, claimed, profile.nameColor)
  const options: ContextMenuItem[] = []
  const pick = (fn: (address: string) => void) => (): void => {
    setMenuOpen(false)
    fn(profile.address)
  }
  if (!isSelf && onJump != null) {
    options.push({ label: 'Jump to Location', icon: <img src={jumpInIcon} alt="" width={USER_MENU_ICON} height={USER_MENU_ICON} />, onClick: pick(onJump) })
  }
  if (!isSelf && onGift != null) options.push({ label: 'Gift', icon: <MenusGift size={USER_MENU_ICON} />, onClick: pick(onGift) })
  const inviteEntry = isSelf ? null : inviteSubmenuItem(inviteItems, () => setMenuOpen(false))
  if (inviteEntry != null) options.push(inviteEntry)
  // Block and Report together at the end, past a separator, as unity-explorer's passport menu
  const destructive: ContextMenuItem[] = []
  if (!isSelf && relationship !== 'blocked' && onBlock != null) {
    destructive.push({ label: 'Block', icon: <MenusBlock size={USER_MENU_ICON} />, danger: true, onClick: pick(onBlock) })
  }
  if (!isSelf && onReport != null) destructive.push({ label: 'Report', icon: <MenusReport size={USER_MENU_ICON} />, danger: true, onClick: pick(onReport) })
  if (options.length > 0 && destructive.length > 0) options.push({ kind: 'separator' })
  options.push(...destructive)
  // the head every menu on another player has, here with no friendship button: the header's own covers it
  if (options.length > 0) {
    options.unshift(
      {
        kind: 'header',
        type: 'profile',
        name: base,
        tag: claimed ? undefined : tag || undefined,
        verified: claimed,
        nameColor,
        address: profile.address,
        copyName: profile.name,
        addressLook: 'line',
        avatar: <Avatar src={profile.picture} name={base} color={nameColor} size={60} framed />
      },
      { kind: 'separator' }
    )
  }
  const menuRef = useRef<HTMLDivElement>(null)
  const scroller = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (!menuOpen) return
    const onDown = (e: MouseEvent): void => {
      if (menuRef.current != null && !menuRef.current.contains(e.target as Node)) setMenuOpen(false)
    }
    document.addEventListener('mousedown', onDown)
    const off = registerCancelLayer(() => setMenuOpen(false))
    return () => {
      document.removeEventListener('mousedown', onDown)
      off()
    }
  }, [menuOpen])
  const onInfoDirty = useCallback((dirty: boolean) => setEditDirty((d) => (d.info === dirty ? d : { ...d, info: dirty })), [])
  const onLinksDirty = useCallback((dirty: boolean) => setEditDirty((d) => (d.links === dirty ? d : { ...d, links: dirty })), [])
  const unsaved = editDirty.info || editDirty.links
  // While a save is on its way with an editor open, the other tabs wait for its answer: leaving would
  // ask to discard edits already sent, and a refusal would have no editor left to say so in.
  const savingInEditor = editing?.saving === true && (editOpen.info || editOpen.links)
  const tabs = savingInEditor ? PASSPORT_TABS.map((t) => ({ ...t, disabled: t.id !== tab })) : PASSPORT_TABS
  // A section's pencil leaves while it is open, so a section that closes hands the keyboard back to it.
  const pencils = useRef<Record<EditSection, HTMLButtonElement | null>>({ info: null, links: null })
  const refocus = useRef<EditSection | null>(null)
  // A refused save's message goes with its section: the next time it opens, it opens clean.
  const forgetFailure = (section: EditSection): void => {
    if (failedSection !== section) return
    editing?.dismissError()
    setFailedSection(null)
  }
  const closeSection = (section: EditSection): void => {
    refocus.current = section
    forgetFailure(section)
    setEditOpen((o) => ({ ...o, [section]: false }))
    setEditDirty((d) => ({ ...d, [section]: false }))
  }
  useEffect(() => {
    const section = refocus.current
    if (section == null || editOpen[section]) return
    refocus.current = null
    pencils.current[section]?.focus()
  }, [editOpen])
  // Leaving a section without saving. Asks the same question the popup layer asks when you close
  // the whole passport with work in progress — this is the same loss, by a shorter route.
  const cancelEdit = async (section: EditSection): Promise<void> => {
    if (editDirty[section] && !(await confirmDiscard())) return
    closeSection(section)
  }
  const saveSection = (section: EditSection, edit: ProfileEdit): void => {
    inFlight.current = section
    setFailedSection(null)
    editing?.save(edit)
  }
  // The editors live in the Overview, so another tab closes them: unsaved edits are asked about first.
  const changeTab = async (next: PassportTab): Promise<void> => {
    if (savingInEditor) return
    if (next !== 'overview' && (editOpen.info || editOpen.links)) {
      if (unsaved && !(await confirmDiscard())) return
      // The sections close with whatever they held: a save still on its way has nothing left to close,
      // and a refused one's message goes with it.
      inFlight.current = null
      if (failedSection != null) forgetFailure(failedSection)
      setEditOpen(NO_SECTION)
      setEditDirty(NO_SECTION)
    }
    setTab(next)
  }
  const dirtyCb = useRef(onDirtyChange)
  dirtyCb.current = onDirtyChange
  useEffect(() => {
    dirtyCb.current?.(unsaved)
    return () => dirtyCb.current?.(false)
  }, [unsaved])
  // A section closes only once its own save has landed: a rejected deploy comes back as an error on
  // `editing`, and closing on click would throw away both the error and the unsaved text. A save some
  // other control started (the header's name editor) closes nothing here, and its refusal is not a
  // section's to show.
  const wasSaving = useRef(false)
  useEffect(() => {
    if (editing == null) return
    const started = !wasSaving.current && editing.saving
    const ended = wasSaving.current && !editing.saving
    wasSaving.current = editing.saving
    if (started && inFlight.current == null) setFailedSection(null)
    if (!ended) return
    const section = inFlight.current
    inFlight.current = null
    if (section == null) return
    if (editing.error == null) closeSection(section)
    else setFailedSection(section)
  }, [editing])
  // (Escape is handled centrally by the popup stack — see popups.tsx.)
  const fields = PROFILE_FIELDS.filter(({ key }) => profile.info?.[key])
  const hasBadges = unlockedBadges.length > 0
  const hasAbout = !!profile.description || fields.length > 0 || (profile.links?.length ?? 0) > 0
  // The body shape isn't a collectible you can shop for — Unity skips it before filling the grid
  // (EquippedItems_PassportModuleController.SetGridElements). It skips hidden categories too, but
  // that needs each item's hides/replaces metadata, which the equipped set doesn't carry.
  const wearables = (profile.equippedWearables ?? []).filter((w) => w.category !== 'body_shape')
  const hasWearables = wearables.length > 0
  const hasEmotes = (profile.equippedEmotes?.length ?? 0) > 0
  const hasEquipped = hasWearables || hasEmotes
  const hasOverview = hasBadges || hasAbout || hasEquipped
  // The equipped items that have a listing: the catalogue says which of them are on sale.
  const listedUrns = [...wearables, ...(profile.equippedEmotes ?? [])].filter((item) => item.shopUrl != null).map((item) => item.urn.toLowerCase())
  const sales = useItemSales([...new Set(listedUrns)].sort())

  const showsBadge = tab === 'badges' && selectedBadge != null
  // the live avatar is hidden on the Badges tab, badge picked or not
  const showsAvatar = !showsBadge && !(avatar != null && tab === 'badges')
  // The full-body snapshot, or the 2D picture while there is none or it fails to load; a failed snapshot is
  // retried as the Avatar retries a picture.
  const body = nativeProfileImage(profile.bodyImage) || undefined
  const bodyPicture = useRetriedPicture(body)
  const picture =
    body && !bodyPicture.failed ? (
      <img className={styles.avatarImg} src={body} alt={base} onLoad={bodyPicture.onLoad} onError={bodyPicture.onError} />
    ) : (
      <Avatar src={profile.picture} name={base} color={nameColor} size={180} />
    )

  return (
    // The dimmed scrim + click-outside-to-close are owned by the popup layer (openPassport →
    // PopupHost); this is just the panel. stopPropagation keeps a click inside it (tabs, copy, links)
    // from reaching the scrim and closing the passport.
    <div className={styles.panel} data-tab={tab} data-passport-panel="" data-live-avatar={liveAvatar && showsAvatar ? '' : undefined} onClick={(e) => e.stopPropagation()}>
          {/* --- left: the avatar — the catalyst full-body snapshot,
                  falling back to the 2D face if the body render isn't available. --- */}
          <div className={styles.avatarCol} data-passport-avatar={showsBadge ? undefined : ''}>
            {showsBadge ? (
              <BadgeDetail badge={selectedBadge} tierId={selectedTier} isSelf={isSelf} onSelectTier={(tier) => setPicked({ badge: selectedBadge.id, tier })} />
            ) : avatarPending ? (
              <Spinner variant="thin" size={70} className={styles.avatarPending} />
            ) : avatar == null ? (
              picture
            ) : showsAvatar ? (
              avatar({ background: tab === 'photos' || tab === 'creations' ? tab : 'overview', wave: firstShow, picture, onLive: setLiveAvatar, onReady: setAvatarReady })
            ) : null}
          </div>

          <div className={styles.main}>
        {/* --- header --- */}
        <header className={styles.head}>
          <div>
            <div className={styles.nameRow}>
              {presence != null && <ConnectionStatus status={presence} variant="name" />}
              {/* The name with its marks: the tag or the verified mark follows it with no gap of the row's. */}
              <span className={styles.nameMarks}>
                <span className={styles.name} style={{ '--name-color': nameColor } as React.CSSProperties}>{base}</span>
                {!claimed && tag && <span className={styles.tag}>{tag}</span>}
                {claimed && <VerifiedBadge size={18} />}
                {profile.official === true && (
                  <span className={styles.official} role="img" aria-label="DCL Foundation" title="DCL Foundation">
                    <DclLogo size={18} />
                  </span>
                )}
              </span>
              <CopyButton value={claimed ? base : profile.name} label="name" copied="Name copied!" />
              {canEdit && (
                <ControlButton className={styles.squareBtn} aria-label="Edit name" aria-pressed={undefined} onClick={editing.editName}>
                  <Pencil size={22} />
                </ControlButton>
              )}
              {/* CLAIM NAME shows beside an unclaimed name; it opens the name
                  editor, which is where a claimed name is picked. */}
              {canEdit && !claimed && (
                <button type="button" className={styles.claimBtn} onClick={editing.editName}>
                  <NameSeal />
                  CLAIM NAME
                </button>
              )}
              {/* A claimed name's colour, as unity-explorer offers it: own passport only, since an
                  unclaimed name always shows its derived colour. */}
              {canEdit && claimed && (
                <span className={styles.nameColor}>
                  <ColorPicker
                    label="Name color"
                    value={nameColor}
                    presets={NAME_COLOR_PRESETS}
                    hueOnly
                    onChange={editing.pickNameColor}
                    trigger={(button) => (
                      <ControlButton className={styles.squareBtn} aria-pressed={undefined} {...button}>
                        <MaskIcon src={colorIcon} size={20} />
                      </ControlButton>
                    )}
                  />
                </span>
              )}
            </div>
            <div className={styles.addrRow}>
              <span className={styles.addr}>{shortWallet(profile.address)}</span>
              <CopyButton value={profile.address} label="address" copied="User ID copied!" />
            </div>
            {(friendCount != null || (!isSelf && mutuals != null && mutuals.length > 0)) && (
              <div className={styles.friendsRow}>
                {friendCount != null && (
                  <span className={styles.friendCount}>
                    <span className={styles.friendCountNumber}>{friendCount.toLocaleString('en-US')}</span>{' '}
                    {friendCount === 1 ? 'Friend' : 'Friends'}
                  </span>
                )}
                {!isSelf && <MutualFriends list={mutuals} size={28} emphasis />}
              </div>
            )}
          </div>
          <div className={styles.headActions}>
            {/* Tips open below: the panel clips at its top edge, which a tip above these buttons would cross. */}
            {!isSelf && !theyBlockedYou && (
              <FriendCTA
                fixedWidth
                status={friendStatus}
                labels={relationship === 'incoming' ? ACCEPT_LABELS : FRIEND_LABELS}
                onClick={() => friendAction?.(profile.address)}
              />
            )}
            {canTalk && onCall != null && (
              <Tooltip appearance="hud" label="Call" side="bottom">
                <ControlButton className={styles.headIconBtn} aria-label="Call" aria-pressed={undefined} onClick={() => onCall(profile.address)}>
                  <MaskIcon src={callIcon} size={24} />
                </ControlButton>
              </Tooltip>
            )}
            {canTalk && onMessage != null && (
              <Tooltip appearance="hud" label="Chat" side="bottom">
                <ControlButton className={styles.headIconBtn} aria-label="Chat" aria-pressed={undefined} onClick={() => onMessage(profile.address)}>
                  <MaskIcon src={chatIcon} size={24} />
                </ControlButton>
              </Tooltip>
            )}
            {!isSelf && onJump != null && (
              <Tooltip appearance="hud" label="Jump To Location" side="bottom">
                <ControlButton className={styles.headIconBtn} aria-label="Jump to Location" aria-pressed={undefined} onClick={() => onJump(profile.address)}>
                  <img src={jumpInIcon} alt="" width={24} height={24} />
                </ControlButton>
              </Tooltip>
            )}
            {options.length > 0 && (
              <div ref={menuRef} className={styles.menuWrap}>
                <Tooltip appearance="hud" label="Menu" side="bottom" disabled={menuOpen}>
                  <ControlButton className={styles.headIconBtn} aria-label="More options" aria-haspopup="menu" aria-expanded={menuOpen} aria-pressed={undefined} onClick={() => setMenuOpen((o) => !o)}>
                    <Kebab size={24} r={2.2} vertical />
                  </ControlButton>
                </Tooltip>
                {menuOpen && (
                  <div className={styles.menu}>
                    <ContextMenu surface="user" items={options} aria-label={`Options for ${base}`} />
                  </div>
                )}
              </div>
            )}
            <CloseButton variant="filled" appearance="cover" className={styles.close} onClick={onClose} />
          </div>
        </header>

        <Tabs variant="underline" className={styles.tabs} items={tabs} value={tab} onChange={(next) => void changeTab(next)} aria-label="Passport sections" />

          {/* --- right: tab content --- */}
          <div className={styles.scrollWrap}>
          <div ref={scroller} className={styles.content}>
            {tab === 'overview' && !hasOverview && !canEdit && (
              <EmptyState variant="inline" title="This profile has no details to show yet." />
            )}
            {tab === 'overview' && (hasOverview || canEdit) && (
              <>
                {/* Rendered for your own passport even when empty: the pencil in its corner is how
                    profile editing is reached, so an untouched profile still has a way in. */}
                {(hasAbout || canEdit) && (
                <section className={styles.card}>
                  <div className={styles.cardHead}>
                    <h2 className={styles.cardTitle}>About</h2>
                    {canEdit && !editOpen.info && (
                      <ControlButton className={`${styles.squareBtn} ${styles.cardEdit}`} aria-label="Edit profile" aria-pressed={undefined} ref={(el: HTMLButtonElement | null) => { pencils.current.info = el }} onClick={() => setEditOpen((o) => ({ ...o, info: true }))}>
                        <Pencil size={22} />
                      </ControlButton>
                    )}
                  </div>
                  {canEdit && editOpen.info ? (
                    <ProfileInfoEditor
                      profile={profile}
                      saving={editing.saving}
                      error={failedSection === 'info' ? editing.error : null}
                      onSave={(edit) => saveSection('info', edit)}
                      onDone={() => closeSection('info')}
                      onCancel={() => void cancelEdit('info')}
                      onDismissError={() => forgetFailure('info')}
                      onDirtyChange={onInfoDirty}
                    />
                  ) : (
                    <>
                      <p className={profile.description ? styles.about : `${styles.about} ${styles.aboutNone}`}>{profile.description || (canEdit ? 'No intro.' : '')}</p>
                      {fields.length > 0 && (
                        <div className={styles.infoGrid}>
                          {fields.map((field) => {
                            const FieldIcon = FIELD_ICONS[field.key]
                            return (
                              <div key={field.key} className={styles.field}>
                                <span className={styles.fieldLabel}>
                                  <FieldIcon size={20} aria-hidden="true" />
                                  {field.label}
                                </span>
                                <span className={styles.fieldValue}>{fieldText(field, profile.info?.[field.key] ?? '')}</span>
                              </div>
                            )
                          })}
                        </div>
                      )}
                    </>
                  )}
                  {((profile.links?.length ?? 0) > 0 || canEdit) && (
                    <>
                      <div className={styles.cardHead}>
                        <h2 className={styles.cardTitle}>Links</h2>
                        {canEdit && !editOpen.links && (
                          <ControlButton className={`${styles.squareBtn} ${styles.cardEdit}`} aria-label="Edit links" aria-pressed={undefined} ref={(el: HTMLButtonElement | null) => { pencils.current.links = el }} onClick={() => setEditOpen((o) => ({ ...o, links: true }))}>
                            <Pencil size={22} />
                          </ControlButton>
                        )}
                      </div>
                      {canEdit && editOpen.links ? (
                        <ProfileLinksEditor
                          profile={profile}
                          saving={editing.saving}
                          error={failedSection === 'links' ? editing.error : null}
                          onSave={(edit) => saveSection('links', edit)}
                          onDone={() => closeSection('links')}
                          onCancel={() => void cancelEdit('links')}
                          onDismissError={() => forgetFailure('links')}
                          onDirtyChange={onLinksDirty}
                        />
                      ) : profile.links != null && profile.links.length > 0 ? (
                        <div className={styles.links}>
                          {profile.links.map((l) => (
                            <Button key={l.url} variant="tertiary" size="md" labelStyle="plain" className={styles.link} href={l.url} target="_blank" rel="noreferrer" startIcon={<GeneralLink />} endIcon={<GeneralExternalLink />}>
                              {l.title}
                            </Button>
                          ))}
                        </div>
                      ) : (
                        <p className={`${styles.about} ${styles.aboutNone}`}>No links.</p>
                      )}
                    </>
                  )}
                </section>
                )}
                {hasEquipped && (
                  <section className={`${styles.card} ${styles.equippedCard}`}>
                    {/* One grid, wearables then emotes. */}
                    <h2 className={styles.cardTitle}>Equipped Items</h2>
                    <EquippedRow
                      tiles={[
                        ...wearables.map((w) => wearableTile(w, shopActions, sales.get(w.urn.toLowerCase()))),
                        ...(profile.equippedEmotes ?? []).map((e) => emoteTile(e, avatarReady && showsAvatar ? onPlayEmote : undefined, shopActions, sales.get(e.urn.toLowerCase())))
                      ]}
                    />
                  </section>
                )}
                {hasBadges && (
                  <section className={styles.card}>
                    <h2 className={styles.cardTitle}>Badges</h2>
                    <div className={styles.badgeRow}>
                      {latestBadges.map((b) => <BadgeTile key={b.id} badge={b} />)}
                    </div>
                  </section>
                )}
              </>
            )}

            {tab === 'badges' && (
              <section className={`${styles.card} ${styles.cardLight} ${badges.length > 0 ? styles.cardGrow : styles.cardFill}`}>
                {badgeGroups.length > 0 ? (
                  <>
                    {/* A pill for each category the profile has badges in; one category alone needs none. */}
                    {badgeGroups.length > 1 && (
                      <div className={styles.badgePills} role="group" aria-label="Badge categories">
                        <Chip variant="dark" labelStyle="plain" label="All" selected={shownCategory == null} onClick={() => filterBadges(null)} />
                        {badgeGroups.map((g) => (
                          <Chip key={g.category} variant="dark" labelStyle="plain" label={g.category} selected={g.category === shownCategory} onClick={() => filterBadges(g.category)} />
                        ))}
                      </div>
                    )}
                    {shownGroups.map((g) => (
                      <div key={g.category} className={styles.badgeGroup}>
                        {/* The headings tell the categories apart: one category on its own has none. */}
                        {shownCategory == null && <h3 className={styles.badgeGroupTitle}>{g.category}</h3>}
                        <div className={styles.badgeGrid}>
                          {g.badges.map((b) => (
                            <BadgeCard key={b.id} badge={b} isSelf={isSelf} selected={b.id === selectedBadge?.id} onSelect={selectBadge} />
                          ))}
                        </div>
                      </div>
                    ))}
                  </>
                ) : badges.length > 0 ? (
                  <div className={styles.badgeGrid}>
                    {badges.map((b) => (
                      <BadgeCard key={b.id} badge={b} isSelf={isSelf} selected={b.id === selectedBadge?.id} onSelect={selectBadge} />
                    ))}
                  </div>
                ) : (
                  <p className={styles.badgesNone}>No badges achieved.</p>
                )}
              </section>
            )}

            {tab === 'photos' && (
              <PassportPhotos
                key={profile.address.toLowerCase()}
                address={profile.address}
                isSelf={isSelf}
                actions={photoActions}
                empty={
                  <section className={`${styles.card} ${styles.cardLight} ${styles.cardFill}`}>
                    <EmptyState
                      size="lg"
                      className={`${styles.empty} ${styles.emptyPhotos}`}
                      icon={<MaskIcon src={emptyPhotosIcon} size={90} />}
                      title="No photos here yet!"
                      subtitle={isSelf ? '✨ Set your photos as public to make them visible in your Profile & Communities ✨' : undefined}
                    />
                  </section>
                }
              />
            )}

            {/* Keyed on the lowercased address: the passport opens with the address it was given, then
                switches to the stored profile's lowercase one, which is the same creator. */}
            {tab === 'creations' && <CreationsSection key={profile.address.toLowerCase()} address={profile.address.toLowerCase()} actions={shopActions} />}
          </div>
          <ScrollThumb target={scroller} tone="dark" size="md" className={styles.thumb} />
          </div>
          </div>
      </div>
  )
}

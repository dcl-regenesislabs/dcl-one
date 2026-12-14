// React Backpack — full-screen page inside MainMenuShell, matching the Unity backpack:
// live avatar preview (engine cutout) on the left, then a content panel with a category
// column (each tile shows the equipped item for that body part), a paginated 4-col item
// grid, and a right-hand detail panel. Wearables + Emotes tabs. Data via the bridge relay
// of fetchWearablesPage; equipping goes back through setAvatar.

import { Button, EmptyState, KeyCap, MaskIcon, RarityTag, Skeleton, Tag, TitleBar, Tooltip, type TitleBarSection } from '@dcl/one-ui'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { track } from '@explorer-core/lib/analytics'
import { useOptionalSession } from '../session/SessionContext'
import { Chip, ColorPicker, Slot, HintsButton, OptionMenu, Pager, SearchField, Tabs, WearableCard, showConfirm, preloadRarityPanels, rarityPanel, rarityTile, type Rarity, type TabItem, NameSeal } from '../../design'
import allIcon from '../../assets/category-icons/all.png'
import arrowLeftIcon from '../../assets/backpack/icon-arrow-left.webp'
import emptySearchArt from '../../assets/backpack/empty-search.webp'
import emptyCategoryArt from '../../assets/backpack/empty-category.webp'
import emotesDeck from '../../assets/backpack/emotes-deck.webp'
import nameBannerArt from '../../assets/backpack/outfits-name-banner.webp'

import closeIcon from '../../assets/backpack/icon-close.webp'
import wearablesIcon from '../../assets/backpack/icon-wearables.webp'
import emotesIcon from '../../assets/backpack/icon-emotes.webp'
import filterIcon from '../../assets/backpack/icon-filter.webp'
import arrowDownIcon from '../../assets/backpack/icon-arrow-down.webp'
import categoriesIcon from '../../assets/backpack/icon-categories.webp'
import outfitsIcon from '../../assets/backpack/icon-outfits.webp'
import marketplaceIcon from '../../assets/backpack/icon-marketplace.webp'
import hiddenIcon from '../../assets/backpack/icon-hidden.webp'
import visibleIcon from '../../assets/backpack/icon-visible.webp'
import leftClickIcon from '../../assets/backpack/icon-left-click.webp'
import randomizeIcon from '../../assets/backpack/icon-randomize-outfit.png'
import undoIcon from '../../assets/backpack/icon-undo.png'
import redoIcon from '../../assets/backpack/icon-redo.png'
import { COLOR_LABEL, COLOR_PRESETS, COLOR_TARGET } from '@explorer-core/features/backpack/avatarColors'
import { isCompatible } from '@explorer-core/engine/bodyShape'
import { hiddenBy } from '@explorer-core/engine/avatarHides'
import { previewFocusFor } from '@explorer-core/features/backpack/previewFocus'
import { isEditableTarget } from '../../lib/bindingLabels'
import { catalystThumbUrl } from '@explorer-core/lib/identity'
import { CatalystImg } from '../../components/CatalystImg'
import { CategoryIcon } from './categoryIcons'
import { AvatarDragSurface } from '../engine/AvatarDragSurface'
import { EngineViewport } from '../engine/EngineViewport'
import { MainMenuShell } from '../menu/MainMenuShell'
import { BackpackModal } from './BackpackModal'
import { OutfitSlotCard } from './OutfitSlotCard'
import { orderEmotes } from './emoteOrder'
import type { AvatarColorTarget, EngineViewportRegion, Emote, Outfit, Wearable } from '@explorer-core/engine/protocol'
import type { BackpackState, EmotesState, OutfitHistory, ProfileState } from '../session/useEngineSession'
import styles from './BackpackPage.module.css'
import { withUtm } from '@explorer-core/lib/utm'
import { releasePointerFocus } from '../../lib/pressedWith'
import { siteUrl } from '@hud-host'

const NAMES_URL = siteUrl('/marketplace/names/claim')
const WORLDS_URL = siteUrl('/blog/about-decentraland/decentraland-worlds-your-own-virtual-space')

type BackpackTab = 'wearables' | 'emotes'
// The switch selects a view, so it sounds as a tab: tabSelect, and nothing on the section already shown. A pointer
// click keeps no focus on a section (Space would press it again over the game), and a press of the section shown
// changes nothing.
const BACKPACK_TABS: TitleBarSection[] = [
  { id: 'wearables', label: 'Wearables', icon: <MaskIcon src={wearablesIcon} size={20} />, 'data-ui-sound': 'tab', onClick: releasePointerFocus },
  { id: 'emotes', label: 'Emotes', icon: <MaskIcon src={emotesIcon} size={20} />, 'data-ui-sound': 'tab', onClick: releasePointerFocus }
]

const PAGE_SIZE = 16

type SortKey = 'newest' | 'oldest' | 'rarest' | 'lessRare' | 'nameAZ' | 'nameZA'
const SORTS: { id: SortKey; label: string; orderBy: 'date' | 'rarity' | 'name'; direction: 'asc' | 'desc' }[] = [
  { id: 'newest', label: 'Newest', orderBy: 'date', direction: 'desc' },
  { id: 'oldest', label: 'Oldest', orderBy: 'date', direction: 'asc' },
  { id: 'rarest', label: 'Rarest', orderBy: 'rarity', direction: 'desc' },
  { id: 'lessRare', label: 'Less rare', orderBy: 'rarity', direction: 'asc' },
  { id: 'nameAZ', label: 'Name A-Z', orderBy: 'name', direction: 'asc' },
  { id: 'nameZA', label: 'Name Z-A', orderBy: 'name', direction: 'desc' }
]
type ViewKey = 'all' | 'collectibles' | 'smart'
const VIEWS: { id: ViewKey; label: string }[] = [
  { id: 'all', label: 'All Items' },
  { id: 'collectibles', label: 'Collectibles only' },
  { id: 'smart', label: 'Smart Wearables only' }
]
const HINT_ROTATE = { icon: <MaskIcon src={leftClickIcon} size={20} />, text: 'Left-click and drag avatar to rotate.' }
// Both share the mouse's icon, the only one the HUD has.
const HINTS_CAMERA = [
  { icon: <MaskIcon src={leftClickIcon} size={20} />, text: 'Scroll to zoom in/out.' },
  { icon: <MaskIcon src={leftClickIcon} size={20} />, text: 'Right-click and drag avatar to pan.' }
]
const HINT_EMOTE = { icon: <KeyCap label="1" />, text: 'Hover an emote, then press the numeral key of the slot where you want to equip it.' }
const HINTS = [HINT_ROTATE, ...HINTS_CAMERA, { icon: <MaskIcon src={leftClickIcon} size={20} />, text: 'Click items x1 to view their info. x2 to equip/unequip.' }, HINT_EMOTE]
const HINTS_MODAL = [HINT_ROTATE, ...HINTS_CAMERA, { icon: <MaskIcon src={leftClickIcon} size={20} />, text: 'Double-click items to equip.' }, HINT_EMOTE]

const RARITIES: Rarity[] = ['base', 'common', 'uncommon', 'rare', 'epic', 'legendary', 'mythic', 'unique', 'exotic']
const SHOP_URL = siteUrl('/shop')
const MARKETPLACE_URL = siteUrl('/marketplace')

type Section = 'categories' | 'outfits'
const SECTION_TABS: TabItem<Section>[] = [
  { id: 'categories', label: 'Categories', icon: <MaskIcon src={categoriesIcon} /> },
  { id: 'outfits', label: 'Saved Outfits', icon: <MaskIcon src={outfitsIcon} /> }
]
function asRarity(r?: string): Rarity {
  const k = (r ?? '').toLowerCase()
  return RARITIES.find((x) => x === k) ?? 'base'
}
function humanize(s: string): string {
  return s.replace(/[_-]+/g, ' ').replace(/\b\w/g, (c) => c.toUpperCase())
}
const CATEGORY_NAMES: Record<string, string> = { hands_wear: 'Handwear', body_shape: 'Body shape' }
function categoryName(c: string): string {
  const name = CATEGORY_NAMES[c] ?? c.replace(/[_-]+/g, ' ')
  return name.charAt(0).toUpperCase() + name.slice(1)
}

// The 18 equipable slot categories, ordered like Unity's Backpack prefab (body parts grouped
// head→body→accessories). NOT included: 'head' — it exists in the schemas only as a hide/replace
// TARGET (wearables can `hides: ["head"]`); nothing is published with category "head", so Unity's
// slot column omits it (its NftCategoryIcons has a glyph for cards, but no AvatarSlot).
const CATEGORY_ORDER = [
  'body_shape', 'hair', 'eyebrows', 'eyes', 'mouth', 'facial_hair',
  'upper_body', 'hands_wear', 'lower_body', 'feet',
  'hat', 'eyewear', 'earring', 'mask', 'tiara', 'top_head', 'helmet', 'skin'
]

// Categories that must always keep something equipped, so neither their slot nor their grid card offers unequip —
// mirrors Unity's IsUnequippable gate (BackpackGridController: not body_shape/eyes/eyebrows/mouth).
const REQUIRED_CATEGORIES = new Set(['body_shape', 'eyes', 'eyebrows', 'mouth'])

function CategoryTile({
  cat,
  active,
  equipped,
  hider,
  forced = false,
  onClick,
  onUnequip,
  onToggleHide
}: {
  cat: string
  active: boolean
  equipped?: Wearable
  /** Category of the equipped item that hides this one. */
  hider?: string
  /** Shown even though it's hidden. */
  forced?: boolean
  onClick: () => void
  /** Present only when the slot holds a removable equipped item — renders the hover unequip button. */
  onUnequip?: () => void
  /** Present when the equipped item here is hidden — renders the show/hide toggle. */
  onToggleHide?: () => void
}): React.JSX.Element {
  return (
    <Tooltip
      appearance="hud"
      surface="dark-bold"
      tipClassName={styles.slotTip}
      side="top"
      content={(
        <>
          <span className={styles.tooltipTitle}>{humanize(cat)}</span>
          {hider != null && <span className={styles.tooltipNote}>Hidden by <b>{categoryName(hider)}</b></span>}
        </>
      )}
    >
      <Slot
        label={humanize(cat)}
        icon={<CategoryIcon category={cat} size={39} />}
        thumbnail={equipped?.thumbnail ?? (equipped != null ? '' : undefined)}
        rarity={equipped != null ? asRarity(equipped.rarity) : undefined}
        selected={active}
        hidden={onToggleHide != null}
        forced={forced}
        onSelect={onClick}
        onUnequip={onUnequip}
        onToggleHidden={onToggleHide}
        hiddenIcon={<MaskIcon src={hiddenIcon} size={20} />}
        shownIcon={<MaskIcon src={visibleIcon} size={20} />}
        unequipIcon={<MaskIcon src={closeIcon} size={10} />}
        unequipSound="unequip"
        labels={{ show: `Show ${categoryName(cat)}`, hide: `Hide ${categoryName(cat)}` }}
      />
    </Tooltip>
  )
}

// The grid's empty state, with the Marketplace to find one: the search art when `search` is set (a wearable search
// term that finds nothing, or no emote shown while the player owns some), the category's otherwise, so a wearable
// filter that finds nothing without a search term shows the category's.
function EmptyResults({ kind, search }: { kind: 'wearable' | 'emote'; search: boolean }): React.JSX.Element {
  return (
    <EmptyState
      className={styles.emptyState}
      icon={<img className={styles.emptyArt} src={search ? emptySearchArt : emptyCategoryArt} alt="" width={100} height={100} />}
      title={(
        <>
          {search ? `You do not have any ${kind} that meets this category or search criteria.` : 'There are no items in this category.'}
          <br />
          If you want you can find the ideal one for you in the{' '}
          <a className={styles.emptyLink} href={MARKETPLACE_URL} target="_blank" rel="noopener noreferrer">Marketplace</a>.
        </>
      )}
    />
  )
}

function DetailPanel({ item }: { item: Wearable | Emote | null }): React.JSX.Element {
  if (!item) {
    return (
      <aside className={`${styles.detail} ${styles.detailEmpty}`} aria-label="Item details" style={{ '--panel-art': `url(${rarityPanel(null)})` } as React.CSSProperties}>
        <span className={styles.detailEmptyText}>No item selected</span>
      </aside>
    )
  }
  const rarity = item.rarity ?? 'base'
  const category = 'category' in item ? item.category : 'emote'
  const description = item.description?.trim() ?? ''
  return (
    <aside className={styles.detail} aria-label="Item details" style={{ '--panel-art': `url(${rarityPanel(rarity)})` } as React.CSSProperties}>
      <div className={styles.detailImage}>
        <CatalystImg src={item.thumbnail} urn={item.urn} />
      </div>
      <div className={styles.detailInfo}>
        <div className={styles.detailName}>
          <CategoryIcon category={category} size={28} />
          <span>{item.name}</span>
        </div>
        <div className={styles.detailRarity}>
          <RarityTag rarity={asRarity(rarity)} label={rarity} />
        </div>
        <div className={styles.detailDescLabel}>DESCRIPTION</div>
        <div className={styles.detailDesc}>
          {description !== '' ? description : `This ${category === 'emote' ? 'emote' : 'wearable'} does not have a description set.`}
        </div>
        {'hides' in item && item.hides != null && item.hides.length > 0 && (
          <>
            <div className={styles.detailHidesLabel}>
              <MaskIcon src={hiddenIcon} size={20} />
              HIDES
            </div>
            <div className={styles.detailHides}>
              {item.hides.map((h) => (
                <Tag key={h} variant="item" icon={<CategoryIcon category={h} size={16} />}>{categoryName(h)}</Tag>
              ))}
            </div>
          </>
        )}
      </div>
    </aside>
  )
}

// The outlined seal with a tick on the NAME buttons.
function NameBanner(): React.JSX.Element {
  return (
    <div className={styles.nameBanner}>
      <div className={styles.nameBannerText}>
        <h2 className={styles.nameBannerTitle}>Unlock 5 more Outfit slots by getting a NAME!</h2>
        <p className={styles.nameBannerBody}>
          NAMEs are unique Decentraland usernames that come with a{' '}
          <a className={styles.nameBannerLink} href={WORLDS_URL} target="_blank" rel="noopener noreferrer">World</a>, the ability to create Communities, 5 more Outfits slots,
          and 100 Voting Power in the DAO.
        </p>
        <p className={styles.nameBannerBody}>Get your own for the full Decentraland experience!</p>
        <a className={styles.nameBannerCta} href={NAMES_URL} target="_blank" rel="noopener noreferrer" onClick={() => track('outfit_click_name')}>
          <NameSeal />
          GET A NAME
        </a>
      </div>
      <img className={styles.nameBannerArt} src={nameBannerArt} alt="" />
    </div>
  )
}

// Under the avatar preview: undo and redo share one container, RANDOMIZE has its own (Unity's
// RandomizeOutfitView). A locked button fades its content and keeps its container.
function RandomizeBar({
  history,
  locked,
  onUndo,
  onRandomize,
  onRedo
}: {
  history: OutfitHistory
  /** Another tab is shown, or the avatar hasn't loaded. */
  locked: boolean
  onUndo: () => void
  onRandomize: () => void
  onRedo: () => void
}): React.JSX.Element {
  const busy = locked || history.rolling
  return (
    <div className={styles.randomizeBar}>
      <div className={styles.historyGroup}>
        <button type="button" className={styles.historyBtn} aria-label="Undo outfit" disabled={busy || !history.canUndo} onClick={onUndo}>
          <MaskIcon src={undoIcon} size={20} />
        </button>
        <span className={styles.historyDivider} aria-hidden="true" />
        <button type="button" className={styles.historyBtn} aria-label="Redo outfit" disabled={busy || !history.canRedo} onClick={onRedo}>
          <MaskIcon src={redoIcon} size={20} />
        </button>
      </div>
      <button type="button" className={styles.randomizeBtn} disabled={busy} onClick={onRandomize}>
        <MaskIcon src={randomizeIcon} size={20} />
        <span>RANDOMIZE</span>
      </button>
    </div>
  )
}

export function BackpackPage({
  backpack,
  emotes,
  profile,
  onNavigate,
  modal = false,
  setEngineViewport,
  previewReady = true,
  initialTab = 'wearables'
}: {
  backpack: BackpackState
  emotes: EmotesState
  profile: ProfileState
  onNavigate: (page: string) => void
  /** Over the lobby: a modal with its own close and no menu bar. */
  modal?: boolean
  setEngineViewport: (region: EngineViewportRegion, rect: { x: number; y: number; width: number; height: number } | null) => void
  /** The engine has drawn the avatar in the preview; until then the backdrop covers it. */
  previewReady?: boolean
  /** Which tab to open on (e.g. the emote wheel's "Customise [E]" opens 'emotes'). */
  initialTab?: 'wearables' | 'emotes'
}): React.JSX.Element | null {
  const [tab, setTab] = useState<BackpackTab>(initialTab)
  const previewFocus = useRef<HTMLDivElement>(null)
  // Over the lobby the preview runs past the modal: the engine draws it only inside the page's box.
  const pageBox = useRef<HTMLDivElement>(null)
  const [section, setSection] = useState<Section>('categories')
  const [cat, setCat] = useState('all')
  const [query, setQuery] = useState('')
  const [page, setPage] = useState(0)
  const [selected, setSelected] = useState<Wearable | Emote | null>(null)
  // The emote wheel slot (0–9) an assigned emote will go into; the left list selects it.
  const [emoteSlot, setEmoteSlot] = useState(1)
  const [emotePage, setEmotePage] = useState(0)
  // Only an emote this page played is stopped: the lobby's avatar, which the modal shares, plays its own.
  const emoting = useRef(false)
  const playOnPreview = useCallback((urn: string): void => {
    emoting.current = true
    backpack.emote(urn)
  }, [backpack.emote])
  const equipEmote = useCallback((slot: number, urn: string): void => {
    emotes.equip(slot, urn)
    playOnPreview(urn)
  }, [emotes.equip, playOnPreview])
  // The EQUIP and UNEQUIP buttons say their sounds (`data-ui-sound`, ../sound/uiSounds). An item
  // put on by a double click or a key has no button to sound it.
  const playSound = useOptionalSession()?.playSound
  // Filter & sort (client-side, on the loaded catalog).
  const [showFilter, setShowFilter] = useState(false)
  const [sortKey, setSortKey] = useState<SortKey>('newest')
  const [view, setView] = useState<ViewKey>('all')
  const sort = SORTS.find((x) => x.id === sortKey) ?? SORTS[0]
  const sortBy = sort.orderBy
  const sortDir = sort.direction
  const collectiblesOnly = view === 'collectibles'
  const smartOnly = view === 'smart'

  // Fixed body-part slots. With a server-paginated grid we don't hold the full catalog, so the
  // category column is the canonical Unity ordering rather than "categories present in the page".
  const categories = CATEGORY_ORDER

  // Equipped item shown in each category slot. Prefer the current page (so equip/unequip reflects
  // optimistically), then fill from the decoupled equipped set for items not on this page.
  const equippedByCat = useMemo(() => {
    const m = new Map<string, Wearable>()
    for (const w of backpack.list) if (w.equipped && !m.has(w.category)) m.set(w.category, w)
    for (const w of backpack.equipped) if (!m.has(w.category)) m.set(w.category, w)
    return m
  }, [backpack.list, backpack.equipped])

  // Hover an emote and press 0-9 to put it in that wheel slot.
  const [hoveredEmote, setHoveredEmote] = useState<string | null>(null)
  useEffect(() => {
    if (!backpack.open || tab !== 'emotes' || hoveredEmote == null) return
    const onKey = (e: KeyboardEvent): void => {
      if (!/^[0-9]$/.test(e.key) || isEditableTarget(e.target)) return
      e.preventDefault()
      // a held key is one press
      if (e.repeat) return
      const slot = Number(e.key)
      const held = emotes.list.some((x) => x.urn === hoveredEmote && x.slot === slot)
      equipEmote(slot, hoveredEmote)
      // an emote already in that slot is not put on again
      if (!held) playSound?.('backpackEquip')
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [backpack.open, tab, hoveredEmote, emotes.list, equipEmote, playSound])

  // The detail panel's art for every rarity, fetched ahead so a picked item's panel shows with its text.
  useEffect(() => {
    if (backpack.open) preloadRarityPanels()
  }, [backpack.open])

  // Ignores force render so a slot shown anyway keeps its toggle.
  const hiders = useMemo(() => hiddenBy([...equippedByCat.values()], []), [equippedByCat])

  // Debounce the search box before hitting the server.
  const [searchDebounced, setSearchDebounced] = useState('')
  useEffect(() => {
    const t = setTimeout(() => setSearchDebounced(query), 300)
    return () => clearTimeout(t)
  }, [query])
  // The page stays mounted while closed, so each open starts it again.
  const [wasOpen, setWasOpen] = useState(backpack.open)
  if (backpack.open !== wasOpen) {
    setWasOpen(backpack.open)
    if (backpack.open) {
      setSection('categories')
      setCat('all')
      setQuery('')
      setSearchDebounced('')
      setPage(0)
      setEmotePage(0)
      setEmoteSlot(1)
      setShowFilter(false)
      setSortKey('newest')
      setView('all')
    }
  }
  // Any filter change resets to the first page.
  useEffect(() => {
    setPage(0)
    setEmotePage(0)
  }, [cat, query, searchDebounced, collectiblesOnly, smartOnly, sortBy, sortDir])
  // The query the grid's page answers, recorded as it is asked: a render that changes the query
  // still shows the old page until the effect below asks for the new one. None while the grid is
  // not shown (the page stays mounted while closed), so a reopened grid asks again first.
  const catalogKey = JSON.stringify([page, cat, searchDebounced, sortBy, sortDir, collectiblesOnly, smartOnly])
  const [askedKey, setAskedKey] = useState<string | null>(null)
  // Fetch the current catalog page from the catalyst (wearables tab). Filters/sort are applied
  // server-side; the session drops stale responses via a request id.
  useEffect(() => {
    if (!backpack.open || tab !== 'wearables') {
      setAskedKey(null)
      return
    }
    setAskedKey(catalogKey)
    backpack.query({
      page,
      pageSize: PAGE_SIZE,
      category: cat === 'all' ? undefined : cat,
      search: searchDebounced || undefined,
      orderBy: sortBy,
      direction: sortDir,
      collectiblesOnly,
      smartOnly
    })
  }, [backpack.open, tab, page, cat, searchDebounced, sortBy, sortDir, collectiblesOnly, smartOnly, backpack.query, catalogKey])

  // The grid shows the answer to an older query while the newest is in flight, or while the search
  // box waits out its debounce, or in the render that changed the query before it is asked: the
  // region says so (aria-busy) until the page it shows is current.
  const catalogBusy = backpack.loading || query !== searchDebounced || askedKey !== catalogKey

  const pageCount = Math.max(1, Math.ceil(backpack.total / PAGE_SIZE))
  const safePage = Math.min(page, pageCount - 1)
  const pageItems = backpack.list

  // Emotes share the same search / sort / collectibles filter as wearables (no category — emotes
  // aren't grouped by body part). The wheel slot list on the left is unaffected.
  const emoteItems = useMemo(
    () => orderEmotes(emotes.list.filter((e) => (!query || (e.name ?? '').toLowerCase().includes(query.toLowerCase())) && (!collectiblesOnly || (e.rarity ?? 'base') !== 'base')), sortBy, sortDir),
    [emotes.list, query, collectiblesOnly, sortBy, sortDir]
  )
  const emotePageCount = Math.max(1, Math.ceil(emoteItems.length / PAGE_SIZE))
  const safeEmotePage = Math.min(emotePage, emotePageCount - 1)

  // The preview camera follows the selected category; emotes and outfits show the whole avatar.
  useEffect(() => {
    if (!backpack.open) return
    backpack.focus(tab === 'wearables' && section === 'categories' ? previewFocusFor(cat) : 'body')
  }, [backpack.open, backpack.focus, tab, section, cat])

  // Open on the requested tab (the emote wheel's "Customise [E]" requests 'emotes'). Only fires on the
  // open transition / when the request changes, so a manual tab switch while open is preserved.
  useEffect(() => {
    if (backpack.open) setTab(initialTab)
  }, [backpack.open, initialTab])

  const switchTab = (next: BackpackTab): void => {
    setTab(next)
    setSelected(null)
    setQuery('')
    setSearchDebounced('')
    setPage(0)
    setEmotePage(0)
  }

  // When the Backpack closes, drop any unequipped preview and clear the selection so a reopen
  // starts clean (selecting an item must never persist).
  useEffect(() => {
    if (!backpack.open) {
      setSelected(null)
      backpack.preview(null)
    }
  }, [backpack.open, backpack.preview])

  const showingEmotes = backpack.open && tab === 'emotes'
  useEffect(() => {
    if (showingEmotes || !emoting.current) return
    emoting.current = false
    backpack.emote(null)
  }, [showingEmotes, backpack.emote])

  // A refused outfit save or delete is told in the Outfits tab until the player leaves it.
  const showingOutfits = backpack.open && tab === 'wearables' && section === 'outfits'
  useEffect(() => {
    if (!showingOutfits) backpack.dismissOutfitError()
  }, [showingOutfits, backpack.dismissOutfitError])
  useEffect(() => {
    if (!showingOutfits) return
    backpack.showOutfits(true)
    return () => backpack.showOutfits(false)
  }, [showingOutfits, backpack.showOutfits])
  // An outfit shown but not equipped leaves the avatar with the Saved Outfits.
  const outfitsWereShown = useRef(false)
  useEffect(() => {
    if (outfitsWereShown.current && !showingOutfits) backpack.restoreOutfitPreview()
    outfitsWereShown.current = showingOutfits
  }, [showingOutfits, backpack.restoreOutfitPreview])

  if (!backpack.open) return null

  // The full equipped set = the decoupled equipped list (NOT the current page — the rest of the
  // outfit lives on other pages). The equipped set if `w` were on (same-category item swapped out).
  const equipSetWith = (w: Wearable): string[] =>
    [...backpack.equipped.filter((x) => x.category !== w.category).map((x) => x.urn), w.urn]

  // Explicit equip/unequip (the hover pill) — changes the Backpack's look (deployed when it closes),
  // then drops the preview override so the avatar follows the (now updated) look.
  const toggleForceRender = (c: string): void => {
    const f = backpack.forceRender
    backpack.setForceRender(f.includes(c) ? f.filter((x) => x !== c) : [...f, c])
  }
  const toggleEquip = (w: Wearable): void => {
    if (w.equipped && REQUIRED_CATEGORIES.has(w.category)) return
    const next = w.equipped
      ? backpack.equipped.filter((x) => x.urn !== w.urn).map((x) => x.urn)
      : equipSetWith(w)
    backpack.equip(next)
    backpack.preview(null)
  }
  const selectEmote = (e: Emote): void => {
    setSelected(e)
    playOnPreview(e.urn)
  }
  // Selecting an item (card click) — show it in the detail panel only. It is NOT equipped, and the
  // avatar is left untouched; equipping is an explicit action (the card's EQUIP pill or a double-click).
  const select = (w: Wearable): void => {
    setSelected(w)
  }
  // Clicking a category filters the grid to it; clicking the already-selected one again clears the
  // filter back to "all" (deselect) — matches Unity's OnSlotButtonPressed toggle.
  const pick = (c: string): void => {
    setCat((prev) => (prev === c ? 'all' : c))
    setPage(0)
  }
  // An outfit matches the current look when its wearable set equals the equipped set. The equipped
  // set holds bare item urns; an outfit may carry token/deployed urns, so compare with the same
  // item-urn matcher used for equipping (u === urn or u startsWith `${urn}:`).
  const outfitMatchesEquipped = (outfit: Outfit): boolean => {
    const eq = backpack.equipped
    if (eq.length === 0 || outfit.wearables.length !== eq.length) return false
    return eq.every((w) => outfit.wearables.some((u) => u === w.urn || u.startsWith(`${w.urn}:`)))
  }

  const confirmDeleteOutfit = (slot: number): void => {
    void showConfirm({ title: 'Are you sure you want to delete this Outfit?', cancelLabel: 'CANCEL', confirmLabel: 'YES' }).then((yes) => {
      if (yes) backpack.deleteOutfit(slot)
    })
  }
  // The slot being worked on, if any: every other slot answers nothing until it ends.
  const outfitWorkSlot = backpack.outfitOperation?.slot ?? backpack.outfitEquipping

  const inOutfits = tab === 'wearables' && section === 'outfits'
  // The COLOR button for categories that edit a colour, once the bridge has reported that colour.
  const colorTarget: AvatarColorTarget | undefined = COLOR_TARGET[cat]
  const color = colorTarget != null ? backpack.colors?.[colorTarget] : undefined
  const p = profile.data
  const shell = (body: React.ReactNode): React.JSX.Element =>
    modal ? (
      <BackpackModal onClose={backpack.toggle}>{body}</BackpackModal>
    ) : (
      <MainMenuShell
        active="backpack"
        profileName={p?.name}
        profilePicture={p?.picture}
        profileAddress={p?.address}
        profileClaimed={p?.hasClaimedName}
        onNavigate={onNavigate}
        onClose={backpack.toggle}
        transparentBody
      >
        {body}
      </MainMenuShell>
    )
  return shell(
      <div ref={pageBox} className={`${styles.page} ${modal ? styles.inModal : ''}`.trim()}>
        <div className={`${styles.backdrop} ${previewReady ? '' : styles.backdropShut}`.trim()} aria-hidden="true" />
        <TitleBar
          variant="backpack"
          headingLevel={1}
          className={`${styles.head} ${modal ? styles.headModal : ''} ${styles.headIn}`.trim()}
          sectionsLabel="Backpack sections"
          sections={BACKPACK_TABS}
          activeId={tab}
          onSelect={(id) => {
            if (id !== tab && (id === 'wearables' || id === 'emotes')) switchTab(id)
          }}
          controls={{
            filters: (
              <div className={styles.filterWrap}>
                <Button appearance="hud" variant="light" className={styles.filterBtn} aria-expanded={showFilter} disabled={inOutfits} onClick={() => setShowFilter((s) => !s)}>
                  <MaskIcon src={filterIcon} size={20} />
                  FILTER &amp; SORT
                  <MaskIcon src={arrowDownIcon} size={12} />
                </Button>
                {showFilter && (
                  <OptionMenu
                    className={styles.filterMenu}
                    onClose={() => setShowFilter(false)}
                    sections={[
                      { label: 'Sort by', options: SORTS, value: sortKey, onChange: (id) => setSortKey(id as SortKey) },
                      { label: 'View', options: VIEWS, value: view, onChange: (id) => setView(id as ViewKey) }
                    ]}
                  />
                )}
              </div>
            ),
            search: (
              <div className={`${styles.searchWrap} ${inOutfits ? styles.disabled : ''}`.trim()} aria-disabled={inOutfits}>
                <SearchField variant="light" value={query} onChange={(v) => { setQuery(v); setPage(0) }} placeholder="Search" />
              </div>
            )
          }}
        />

        <div className={styles.stage}>
          <div className={`${styles.frame} ${styles.fadeIn}`}>
            {/* The engine draws the avatar preview here, seen through the backdrop's hole. */}
            <div className={styles.preview}>
              <EngineViewport region="avatarPreview" report={setEngineViewport} focus={previewFocus} clip={modal ? pageBox : undefined} />
              <div ref={previewFocus} className={styles.previewFocus} />
            </div>
            <div className={styles.avatarDrag}>
              <AvatarDragSurface onRotate={backpack.rotate} onScroll={tab === 'wearables' ? backpack.scroll : undefined} onPan={tab === 'wearables' ? backpack.pan : undefined} />
            </div>
            <HintsButton className={styles.hints} hints={modal ? HINTS_MODAL : HINTS} />
            <RandomizeBar
              history={backpack.outfitHistory}
              locked={tab !== 'wearables' || backpack.bodyShape == null}
              onUndo={backpack.undoOutfit}
              onRandomize={backpack.randomizeOutfit}
              onRedo={backpack.redoOutfit}
            />
          <section className={`${styles.card} ${tab === 'emotes' ? styles.cardEmotes : ''}`.trim()}>
            {tab === 'wearables' && (
              <div className={styles.contentHead}>
                <Tabs variant="subtab" className={styles.sectionTabs} items={SECTION_TABS} value={section} onChange={setSection} aria-label="Wearables sections" />
                <Button appearance="hud" variant="outline" className={styles.shop} onClick={() => window.open(withUtm(SHOP_URL), '_blank', 'noopener,noreferrer')}>
                  <MaskIcon src={marketplaceIcon} />
                  SHOP
                </Button>
              </div>
            )}

            {tab === 'wearables' ? (
              // keyed, so the card clips each section again as it slides in
              <div key={section} className={styles.slideMask}>
              {section === 'outfits' ? (
                <div
                  key="outfits"
                  className={`${styles.outfits} ${styles.slideFromRight}`}
                  role="region"
                  aria-label="Saved outfits"
                  aria-busy={!backpack.outfitsLoaded}
                >
                  {backpack.warnAboutClearingExtraOutfits && (
                    <p className={styles.outfitNotice}>
                      Without a NAME, deleting any outfit in the second row clears the entire row.
                    </p>
                  )}
                  {[0, 1].map((row) => (
                    row === 1 && backpack.outfitSlots <= 5 ? <NameBanner key="banner" /> : (
                      <div key={row} className={styles.outfitRow}>
                        {Array.from({ length: 5 }, (_, k) => {
                          const i = row * 5 + k
                          const slot = backpack.outfits.find((o) => o.slot === i)
                          const saved = slot?.outfit ?? null
                          // Only the first slot invites saving, and only while no slot holds an outfit; any empty one does on hover.
                          const firstEmpty = i === 0 && !backpack.outfits.some((o) => o.outfit != null)
                          return (
                            <OutfitSlotCard
                              key={i}
                              index={i}
                              outfit={saved}
                              thumbnail={slot?.thumbnail}
                              firstEmpty={firstEmpty}
                              equipped={saved != null && outfitMatchesEquipped(saved)}
                              loading={!backpack.outfitsLoaded}
                              busy={backpack.outfitOperation?.slot === i ? backpack.outfitOperation.action : null}
                              equipping={backpack.outfitEquipping === i}
                              inert={outfitWorkSlot != null && outfitWorkSlot !== i}
                              onSave={() => backpack.saveOutfit(i)}
                              onPreview={() => backpack.previewOutfit(i)}
                              onEquip={() => backpack.equipOutfit(i)}
                              onDelete={() => confirmDeleteOutfit(i)}
                            />
                          )
                        })}
                      </div>
                    )
                  ))}
                  {backpack.outfitError != null && (
                    <p className={styles.outfitError} role="alert">{backpack.outfitError}</p>
                  )}
                </div>
              ) : (
              <div key="categories" className={`${styles.catalog} ${styles.slideFromLeft}`}>
                <div className={styles.catColumn}>
                  {categories.map((c) => {
                    const eq = equippedByCat.get(c)
                    return (
                      <CategoryTile
                        key={c}
                        cat={c}
                        active={cat === c}
                        equipped={eq}
                        onClick={() => pick(c)}
                        onUnequip={eq != null && !REQUIRED_CATEGORIES.has(c) ? () => toggleEquip(eq) : undefined}
                        hider={hiders.get(c)}
                        forced={backpack.forceRender.includes(c)}
                        onToggleHide={eq != null && hiders.has(c) ? () => toggleForceRender(c) : undefined}
                      />
                    )
                  })}
                </div>
                <div className={styles.gridArea} role="region" aria-label="Catalog" aria-busy={catalogBusy}>
                  {!backpack.failed && <div className={styles.breadcrumb}>
                    {/* All is pressed while it is the filter, but the design draws it as the breadcrumb's light root, never orange */}
                    <span className={styles.crumbRoot}>
                      <Chip label="All" icon={<MaskIcon src={allIcon} size={32} />} selected={cat === 'all' && query === ''} onClick={() => { pick('all'); setQuery('') }} />
                    </span>
                    {cat !== 'all' && (
                      <>
                        <span className={styles.crumbArrow} aria-hidden="true"><MaskIcon src={arrowLeftIcon} size={15} /></span>
                        <Chip label={humanize(cat)} icon={<CategoryIcon category={cat} size={32} />} selected onClear={() => pick('all')} clearLabel={`Clear ${humanize(cat)}`} />
                      </>
                    )}
                    {query !== '' && (
                      <>
                        <span className={styles.crumbArrow} aria-hidden="true"><MaskIcon src={arrowLeftIcon} size={15} /></span>
                        <Chip label={query} selected onClear={() => setQuery('')} clearLabel={`Clear "${query}"`} />
                      </>
                    )}
                    {colorTarget != null && color != null && (
                      <ColorPicker
                        label={COLOR_LABEL[colorTarget]}
                        value={color}
                        presets={COLOR_PRESETS[colorTarget]}
                        onChange={(hex) => backpack.setColor(colorTarget, hex)}
                      />
                    )}
                  </div>}
                  {backpack.loading ? (
                    <div className={styles.grid} aria-busy="true">
                      {Array.from({ length: PAGE_SIZE }, (_, i) => <Skeleton tone="sweep" key={i} className={styles.skeleton} />)}
                    </div>
                  ) : backpack.failed ? (
                    <EmptyState
                      className={styles.emptyState}
                      variant="inline"
                      tone="error"
                      title="Couldn't load your wearables"
                      subtitle="Please try again in a moment."
                      actions={[{ label: 'Retry', onClick: backpack.retry }]}
                    />
                  ) : pageItems.length === 0 ? (
                    <EmptyResults kind="wearable" search={searchDebounced !== ''} />
                  ) : (
                    <div className={styles.grid}>
                      {pageItems.map((w) => (
                        <WearableCard
                          key={w.urn}
                          thumbnail={w.thumbnail}
                          name={w.name}
                          rarity={asRarity(w.rarity)}
                          equipped={w.equipped}
                          isSmart={w.isSmart}
                          selected={selected != null && 'urn' in selected && selected.urn === w.urn}
                          selectedRing
                          size={120}
                          incompatible={!isCompatible(w, backpack.bodyShape)}
                          unequippable={!REQUIRED_CATEGORIES.has(w.category)}
                          categoryIcon={<CategoryIcon category={w.category} size={16} />}
                          onClick={() => select(w)}
                          onDoubleClick={() => {
                            if (w.equipped || !isCompatible(w, backpack.bodyShape)) return
                            toggleEquip(w)
                            playSound?.('backpackEquip')
                          }}
                          onEquip={() => toggleEquip(w)}
                        />
                      ))}
                    </div>
                  )}
                  {!backpack.loading && pageItems.length > 0 && <Pager className={styles.pager} page={safePage} count={pageCount} onChange={setPage} />}
                </div>
              </div>
              )}
              </div>
            ) : (
              <div className={styles.catalog}>
                <div className={styles.slotList}>
                  {Array.from({ length: 10 }, (_, k) => {
                    const num = (k + 1) % 10
                    const e = emotes.list.find((x) => x.slot === num) ?? null
                    return (
                      <div key={num} className={styles.emoteRow}>
                        {k > 0 && <span className={styles.emoteDivider} aria-hidden="true" />}
                        <button
                          type="button"
                          className={`${styles.emoteSlot} ${emoteSlot === num ? styles.emoteSlotActive : ''}`.trim()}
                          aria-pressed={emoteSlot === num}
                          onClick={() => {
                            setEmoteSlot(num)
                            if (e) selectEmote(e)
                          }}
                        >
                          <span className={styles.emoteSlotSelected} aria-hidden="true" />
                          <span className={styles.emoteSlotNum} style={{ backgroundImage: `url(${emotesDeck})` }}>{num}</span>
                          <span className={styles.emoteSlotName}>{e?.name ?? 'None'}</span>
                          <span className={styles.emoteSlotThumb} style={e ? { backgroundImage: `url(${rarityTile(e.rarity)})` } : undefined}>
                            {e && <CatalystImg urn={e.urn} />}
                            <span className={styles.emoteSlotHover} aria-hidden="true" />
                          </span>
                        </button>
                        {e && (
                          <button type="button" className={styles.emoteUnequip} aria-label={`Unequip ${e.name}`} data-ui-sound="unequip" onClick={() => emotes.equip(num, '')}>
                            <MaskIcon src={closeIcon} size={10} />
                          </button>
                        )}
                      </div>
                    )
                  })}
                </div>
                <div className={`${styles.gridArea} ${styles.gridAreaEmotes}`}>
                  <div className={styles.breadcrumb}>
                    <Chip
                      label={`Emote ${emoteSlot}`}
                      icon={<span className={styles.chipDeck} style={{ backgroundImage: `url(${emotesDeck})` }}>{emoteSlot}</span>}
                      selected={query === ''}
                      variant="dark"
                    />
                    {query !== '' && (
                      <>
                        <span className={styles.crumbArrow} aria-hidden="true"><MaskIcon src={arrowLeftIcon} size={15} /></span>
                        <Chip label={query} selected onClear={() => setQuery('')} clearLabel={`Clear "${query}"`} />
                      </>
                    )}
                  </div>
                  {emoteItems.length === 0 ? (
                    <EmptyResults kind="emote" search={emotes.list.length > 0} />
                  ) : (
                    <div className={styles.grid}>
                      {emoteItems.slice(safeEmotePage * PAGE_SIZE, (safeEmotePage + 1) * PAGE_SIZE).map((e) => (
                        <WearableCard
                          key={e.urn}
                          thumbnail={e.thumbnail ?? catalystThumbUrl(e.urn)}
                          name={e.name}
                          rarity={asRarity(e.rarity)}
                          equipped={e.slot != null}
                          slotNumber={e.slot ?? undefined}
                          selected={selected != null && 'urn' in selected && selected.urn === e.urn}
                          selectedRing
                          size={120}
                          categoryIcon={<MaskIcon src={emotesIcon} size={16} />}
                          onClick={() => selectEmote(e)}
                          onDoubleClick={() => {
                            if (e.slot != null) return
                            equipEmote(emoteSlot, e.urn)
                            playSound?.('backpackEquip')
                          }}
                          onEquip={() => (e.slot != null ? emotes.equip(e.slot, '') : equipEmote(emoteSlot, e.urn))}
                          onHoverChange={(on) => setHoveredEmote((h) => (on ? e.urn : h === e.urn ? null : h))}
                        />
                      ))}
                    </div>
                  )}
                  <Pager className={styles.pager} page={safeEmotePage} count={emotePageCount} onChange={setEmotePage} />
                </div>
              </div>
            )}

          {/* Right: the selected wearable/emote. Not in the lobby's modal, which has no room for it, nor in Saved Outfits, nor beside an empty grid. */}
          {!modal && !inOutfits && !(tab === 'wearables' && !backpack.loading && pageItems.length === 0) && !(tab === 'emotes' && emoteItems.length === 0) && <DetailPanel item={selected} />}
          </section>
          </div>
        </div>
      </div>
  )
}

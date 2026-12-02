// In-world Shop: the main menu's Shop page. The avatar on the left is the engine's preview (the
// Backpack's), wearing what the buyer selects or tries on, never saved to the look; the grid on the right
// reads the web Shop's catalogue through TanStack (catalogueQuery), a page at a time, and prices each
// row by the web Shop's own card rule. Selecting an item opens its panel beside the grid. BUY and BUY ITEM
// buy a primary sale with Credits through the web shell, which holds the wallet and shows the purchase
// dialog (purchaseQuery); resales, anything not sold in Credits, and buying outside the shell open on the
// web Shop. ADD TO CART keeps such a sale in the in-world cart (cartStore), whose popover under the
// header's cart button buys them all at once through the same dialog. Names is where a NAME is picked: the
// typed NAME shows over the avatar in the engine's nametag, as it will read once claimed, and CLAIM NAME registers it
// on the web Shop; RESALE NAME lists the NAMEs on resale, each bought on the web Marketplace. Where the shell
// rehearses NAME purchases (its capabilities' `namesMode: 'simulation'`, a testnet build that turned it on),
// CLAIM NAME opens that rehearsal instead, and its PREVIEW ON AVATAR shows the NAME over the avatar here,
// saving nothing to the profile.

import { useQueries, useQuery, useQueryClient } from '@tanstack/react-query'
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { CatalogItem } from '@shop/discovery/lib/catalogItem'
import { defaultWorn, wornUrns } from '@shop/discovery/lib/outfit'
import { BASE_FEMALE, BASE_MALE, type BodyShapeUrn } from '@shop/detail/lib/bodyShape'
import { hostOr } from '@shop-host'
import { REMOTE_FLAG } from '@shop/discovery/lib/rolloutFlags'
import { NAME_MAX_LENGTH, NAME_MIN_LENGTH, sanitizeNameInput } from '@shop/names/name'
import { Chip, ChevronDown, ChevronLeft, OptionMenu, Pager, SearchField, showConfirm, showToast, Tabs, type TabItem } from '@hud/design'
import { addressSuffix } from '@explorer-core/engine/profileEdit'
import type { EngineViewportRegion, PreviewFocus, PreviewNametag, PreviewStageFraming, Wearable } from '@explorer-core/engine/protocol'
import { registerCancelLayer } from '@explorer-core/lib/cancelLayers'
import { splitName } from '@explorer-core/lib/identity'
import { subscribeHudScale } from '@explorer-core/lib/hudScale'
import { AvatarDragSurface } from '@hud/features/engine/AvatarDragSurface'
import { EngineViewport } from '@hud/features/engine/EngineViewport'
import { MainMenuShell } from '@hud/features/menu/MainMenuShell'
import type { ProfileState, ShopState } from '@hud/features/session/useEngineSession'
import allIcon from '@hud/assets/category-icons/all.png'
import upperBodyIcon from '@hud/assets/category-icons/upper_body.png'
import emotesIcon from '@hud/assets/backpack/icon-emotes.webp'
import filterIcon from '@hud/assets/backpack/icon-filter.webp'
import emptySearchArt from '@hud/assets/backpack/empty-search.webp'
import cartIcon from './assets/cart.svg'
import namesIcon from './assets/names/names-tab.svg'
import { cartRequestLines, cartUnits, inWorldCart, inWorldCartInputFor, useInWorldCart } from './cartStore'
import { CATALOGUE_SORTS, categoriesFor, defaultFilters, pageCount, statusOf, useShopCatalogue, type CatalogueFilters, type CatalogueKind } from './catalogueQuery'
import { useShopFlag } from './flagsQuery'
import { homeQueries, useNewest, useShopOutfits, useTrending, type OutfitSummary } from './homeQuery'
import { tryOnUrn, webNameOfferUrl, webNameTokenUrl, webNameUrl, webOutfitUrl, webShopUrl } from './itemLinks'
import { NAME_RESALES_KEY, resalePageCount, useNameCheck, useNameResales, type NameResale } from './namesQuery'
import { purchaseQueries, useBuyCredits, useCreditsBalance, useManaBalance, useShopPurchase } from './purchaseQuery'
import { categoryGlyph, CreatorName, SelectedItemPanel, ShopCard } from './ShopItems'
import { Button, EmptyState, MaskIcon, ScrollThumb, ShopCardSkeleton, Spinner } from '@dcl/one-ui'
import { CreditsPill, EmoteControls, ManaPill, PriceTag, ShopCart, ShopCartBadge, ShopCartToast, ShopFilters, ShopHome, ShopNameCard, ShopNames, pressedWith, type PressedWith, type ShopHomeOutfitOffer, type ShopNamesTab } from './ui'
import styles from './InWorldShop.module.css'
import { inShell } from '@explorer-core/lib/shell'
import { trackShop } from '@explorer-core/features/shop/commerceAnalytics'

type Section = 'all' | 'wearables' | 'emotes' | 'names'
const SECTIONS: TabItem<Section>[] = [
  { id: 'all', label: 'All', icon: <MaskIcon src={allIcon} size={24} /> },
  { id: 'wearables', label: 'Wearables', icon: <MaskIcon src={upperBodyIcon} size={24} /> },
  { id: 'emotes', label: 'Emotes', icon: <MaskIcon src={emotesIcon} size={24} /> },
  { id: 'names', label: 'Names', icon: <MaskIcon src={namesIcon} size={24} /> }
]
/** The sections that list the catalogue; All and Names lead into the wearables one. */
type Catalogue = 'wearables' | 'emotes'
const KIND: Record<Catalogue, CatalogueKind> = { wearables: 'wearable', emotes: 'emote' }
const isCatalogue = (s: Section): s is Catalogue => s === 'wearables' || s === 'emotes'
/** The NAME field takes one letter past the limit, so typing past it shows it (the design's 16/15). */
const NAME_TYPED_MAX = NAME_MAX_LENGTH + 1
const SEARCH_DEBOUNCE_MS = 350
/** The design's scroll thumb: 203px, whatever the page's length. */
const THUMB_LENGTH = 203
/** The stage image (assets/stage.jpg) is the design's 1920×1080 frame, its top 70px under the top bar. */
const STAGE = { width: 1920, height: 1080, top: 70 }
/** What Names' nametag reads while no NAME is typed, in the design's silver (DCL/Silver, #a09ba8). The engine draws
 *  the tag, so the colour goes to it as numbers, which a CSS token can't reach. */
export const NAMETAG_PLACEHOLDER = 'YourName'
const NAMETAG_PLACEHOLDER_COLOR = { r: 160 / 255, g: 155 / 255, b: 168 / 255 }
/** How long "1 Item Added to Cart" stays up. */
const TOAST_MS = 3000
type Rect = { x: number; y: number; width: number; height: number }

export interface InWorldShopProps {
  shop: ShopState
  profile: ProfileState
  onNavigate: (page: string) => void
  setEngineViewport: (region: EngineViewportRegion, rect: { x: number; y: number; width: number; height: number } | null) => void
  /** The look the avatar wears now (empty until the engine has sent it): try-on swaps one category of it. */
  equipped: Wearable[]
  /** The Backpack's preview: a wearable set on the preview avatar, never saved; null restores the look. */
  preview: (urns: string[] | null) => void
  /** Frames the preview avatar, whose framing the Backpack shares. */
  focus: (focus: PreviewFocus) => void
  /** Where the page draws its stage image, for the engine to draw the same behind the avatar, and how the page
   *  draws the avatar; null restores the Backpack's backdrop. */
  stage: (rect: Rect | null, framing?: PreviewStageFraming) => void
  /** The nametag the engine draws over the preview avatar; null takes it away. */
  nametag: (nametag: PreviewNametag | null) => void
  /** Plays an emote on the preview avatar (again on every call); null stops it. */
  emote: (urn: string | null) => void
  /** Turns the preview avatar by these degrees (a drag over it). */
  rotate: (degrees: number) => void
  /** Zooms the preview avatar's camera to this many times its framing, keeping the height `anchor` of its view
   *  in place (the wheel over it). */
  zoom: (zoom: number, anchor: number) => void
  /** No engine draws the avatar (the UI-only mock): the stage shows whole, without the avatar's window. */
  noEngine?: boolean
  /** Emotes tried on on the avatar (TRY ON, playing on select, STOP EMOTE): on wherever an engine draws the
   *  avatar. The engine plays the emote once, then the avatar idles; STOP EMOTE stays until pressed, as the
   *  page doesn't hear when it ends. */
  emoteTryOn?: boolean
}

/** Asks first, then opens the item on the web Shop in the browser. */
async function openOnWeb(item: CatalogItem): Promise<void> {
  await openWebShop(webShopUrl(item))
}

/** Opens a page of the web Shop in the browser, once the player agrees to leave (a resale is the Marketplace's). */
async function openWebShop(url: string | null, where: 'Shop' | 'Marketplace' = 'Shop', onContinue?: () => void): Promise<void> {
  if (url == null) return
  const go = await showConfirm({
    title: `You will be redirected to the web ${where}`,
    body: (
      <>
        Continuing will open the link in your browser.
        <br />
        <span className={styles.link}>{url.split('?')[0]}</span>
      </>
    ),
    confirmLabel: 'CONTINUE',
    cancelLabel: 'CANCEL'
  })
  if (go) {
    onContinue?.()
    window.open(url, '_blank', 'noopener')
  }
}

export default function InWorldShop({ shop, profile, onNavigate, setEngineViewport, equipped, preview, focus, stage, nametag, emote, rotate, zoom, noEngine = false, emoteTryOn = !noEngine }: InWorldShopProps): React.JSX.Element | null {
  // The Shop opens on the wearables catalogue, as the design's every frame of this flow does.
  const [section, setSection] = useState<Section>('wearables')
  const queryClient = useQueryClient()
  const kind: CatalogueKind = section === 'emotes' ? 'emote' : 'wearable'
  const [filters, setFilters] = useState<CatalogueFilters>(() => defaultFilters('wearable'))
  const [draft, setDraft] = useState('')
  const [page, setPage] = useState(0)
  // A scene's request (openExplorerUi) opens the Shop on its section: the Shop's home, or Names where a
  // NAME is claimed. Taken while rendering, so the first frame of the Shop it opens is that section: the
  // stage's framing and the catalogue's reads never start from the section the player left. The Shop was
  // closed until then, so nothing is selected, tried on or playing; All and Names lead into the wearables
  // catalogue, whose filters they take.
  const requested = shop.request ?? null
  const [taken, setTaken] = useState<typeof requested>(null)
  if (requested !== taken) {
    setTaken(requested)
    if (requested != null) {
      setSection(requested.section === 'names' ? 'names' : 'all')
      setFilters((current) => ({ ...defaultFilters('wearable'), search: current.search }))
      setPage(0)
    }
  }
  const [menu, setMenu] = useState<'sort' | 'filters' | null>(null)
  const [selected, setSelected] = useState<CatalogItem | null>(null)
  const [tryingOn, setTryingOn] = useState<string | null>(null)
  // The emote playing on the avatar (an item id), which STOP EMOTE stops.
  const [playing, setPlaying] = useState<string | null>(null)
  const [cartOpen, setCartOpen] = useState(false)
  // Names: its tab, the NAME typed (letters and digits), whether its field has the focus, and RESALE NAME's page.
  const [nameTab, setNameTab] = useState<ShopNamesTab>('unique')
  const [resalePage, setResalePage] = useState(0)
  const resaleScroller = useRef<HTMLDivElement>(null)
  const [nameDraft, setNameDraft] = useState('')
  // Each ADD TO CART shows the toast again (its key restarts it).
  const [toast, setToast] = useState(0)
  const cartArea = useRef<HTMLDivElement>(null)
  const cartButton = useRef<HTMLButtonElement>(null)
  const backdrop = useRef<HTMLDivElement>(null)
  const scroller = useRef<HTMLDivElement>(null)
  const homeScroller = useRef<HTMLDivElement>(null)

  // Any change of what is listed starts again at its first page, at the top. From the All home or Names, a
  // filter or a sort is a way into the wearables catalogue.
  const patch = useCallback((next: Partial<CatalogueFilters>) => {
    setFilters((f) => ({ ...f, ...next }))
    setPage(0)
    setSection((s) => (isCatalogue(s) ? s : 'wearables'))
  }, [])
  useEffect(() => {
    const search = draft.trim().toLowerCase()
    const t = setTimeout(() => {
      // Only a typed search leaves the All home or Names; the debounce's first run (an empty box) doesn't.
      setFilters((f) => (f.search === search ? f : { ...f, search }))
      setPage(0)
      if (search !== '') setSection((s) => (isCatalogue(s) ? s : 'wearables'))
    }, SEARCH_DEBOUNCE_MS)
    return () => clearTimeout(t)
  }, [draft])
  useEffect(() => {
    if (scroller.current) scroller.current.scrollTop = 0
  }, [filters, page])

  // The listings wait for the creator-sales answer (or its failure): read before it, they'd come without
  // their sale prices and be read again once it lands.
  const creatorSalesFlag = useShopFlag(REMOTE_FLAG.creatorSales)
  // Resales, NAME resales and offers are the Marketplace's (shop/market/access.tsx): offered only while its rollout is
  // on (a host's declaration first, as on the web) and to a web3 wallet. In the web shell that is the shell's own
  // answer for the login (its capabilities' `marketplace`: a web3 sign-in it recorded, with a wallet here to sign), and
  // the listings wait for it. Elsewhere (the desktop and native HUDs) nothing here can buy: a signed-in player who is
  // not a guest may browse them, and the web Shop a resale opens decides again (AGENTS.md). Off, the rows and the
  // catalogue list creators' primary sales only.
  const capabilitiesQuery = useQuery(purchaseQueries.capabilities())
  // The answer is the login's: another login (a logout, then another account) asks again, so neither its buyer nor
  // its Marketplace answer outlives the account it was for.
  const loginAddress = profile.data?.address?.toLowerCase() ?? null
  useEffect(() => {
    void queryClient.invalidateQueries({ queryKey: ['shop', 'purchase'] })
  }, [loginAddress, queryClient])
  const capabilities = capabilitiesQuery.data
  const web3Player = inShell ? capabilities?.marketplace === true : profile.data != null && !profile.data.isGuest
  // Settled once the shell answers, or fails to (then without the Marketplace), so the listings never wait forever.
  const accessKnown = !inShell || capabilities !== undefined || capabilitiesQuery.isError
  const marketplaceFlag = hostOr('marketplaceFeatures', useShopFlag(REMOTE_FLAG.marketplaceFeatures) ?? null) === true && web3Player
  const flagsKnown = creatorSalesFlag !== undefined && accessKnown
  const creatorSales = creatorSalesFlag ?? false
  const grid = useShopCatalogue(filters, page, { creatorSales, marketplace: marketplaceFlag, enabled: shop.open && flagsKnown && isCatalogue(section) })
  const viewedPage = useRef<Section | null>(null)
  useEffect(() => {
    if (shop.open && viewedPage.current !== section) trackShop('Shop Viewed Page', { page: section === 'all' ? 'overview' : section })
    viewedPage.current = shop.open ? section : null
  }, [shop.open, section])
  const reportedSearch = useRef('')
  const reportedFilters = useRef<{ kind: CatalogueKind; criteria: string } | null>(null)
  useEffect(() => {
    if (!shop.open || !isCatalogue(section) || page !== 0 || !flagsKnown || grid.isPlaceholderData || grid.data == null) return
    const previousSearch = reportedSearch.current
    reportedSearch.current = filters.search
    if (filters.search) {
      if (previousSearch !== filters.search) trackShop('Shop Searched', { result_count: grid.data.total })
      return
    }

    const fields = {
      category: filters.kind,
      sub_category: filters.category,
      rarities: filters.rarities,
      min_price_credits: filters.minCredits,
      max_price_credits: filters.maxCredits,
      status: statusOf(filters),
      smart: filters.smart,
      deals: filters.deals,
      sort: filters.sort
    }
    const criteria = JSON.stringify(fields)
    const previous = reportedFilters.current
    reportedFilters.current = { kind: filters.kind, criteria }
    const changed = filters.category !== 'all' || fields.rarities.length > 0 || fields.min_price_credits != null ||
      fields.max_price_credits != null || filters.status != null || fields.smart || fields.deals || fields.sort !== 'newest'
    if (previous?.criteria !== criteria && (changed || previous?.kind === filters.kind)) {
      trackShop('Shop Applied Filter', { filters: fields, result_count: grid.data.total })
    }
  }, [shop.open, section, page, flagsKnown, grid.isPlaceholderData, grid.data, filters])
  // RESALE NAME is the Marketplace's: without it the section stays on UNIQUE NAME and the resale feed is never read.
  const namesTab: ShopNamesTab = marketplaceFlag ? nameTab : 'unique'
  const nameCheck = useNameCheck(nameDraft, shop.open && section === 'names' && namesTab === 'unique')
  const resales = useNameResales(resalePage, shop.open && section === 'names' && namesTab === 'resale')
  useEffect(() => {
    if (resaleScroller.current) resaleScroller.current.scrollTop = 0
  }, [resalePage])
  // A page past the end (its last NAMEs sold since the pager was drawn) goes back to the last one there is,
  // once an answer says how many are left: before it paints, so an emptied page never shows. The other
  // pages' cached answers still count the sold NAMEs, so they're read again. Kept, the page it goes back to
  // would offer the emptied page again, and send the player back from it, until that cache went stale. The
  // emptied page's own answer is dropped: kept, it would be shown at once if NAMEs listed later bring the
  // page back, and its old total would send the player back again before it was read anew.
  const resaleTotal = resales.data?.total
  useLayoutEffect(() => {
    if (resaleTotal == null) return
    const last = resalePageCount(resaleTotal) - 1
    if (resalePage <= last) return
    queryClient.removeQueries({ queryKey: [...NAME_RESALES_KEY, resalePage], exact: true })
    void queryClient.invalidateQueries({ queryKey: NAME_RESALES_KEY, refetchType: 'none' })
    setResalePage(last)
  }, [resaleTotal, resalePage, queryClient])
  const onHome = shop.open && section === 'all'
  const outfits = useShopOutfits(onHome)
  // Each outfit's items, for its tile's price (wearing it reads the same query).
  const outfitReads = useQueries({ queries: (onHome ? (outfits.data ?? []) : []).map((o) => homeQueries.outfitItems(o)) })
  const trending = useTrending({ creatorSales, marketplace: marketplaceFlag }, onHome && flagsKnown)
  const newest = useNewest({ creatorSales, marketplace: marketplaceFlag }, onHome && flagsKnown)
  // Escape closes the filters first, as the HUD's other popovers (OptionMenu registers its own).
  useEffect(() => (menu === 'filters' ? registerCancelLayer(() => setMenu(null)) : undefined), [menu])
  const items = grid.data?.items ?? []
  const total = grid.data?.total ?? 0
  const credits = useCreditsBalance(shop.open ? (capabilities?.buyer ?? null) : null)
  const buyCredits = useBuyCredits()
  const mana = useManaBalance(shop.open ? (capabilities?.buyer ?? null) : null)
  // A simulated NAME's PREVIEW ON AVATAR: the NAME in the nametag over the avatar, on UNIQUE NAME, as it
  // would read once claimed. Nothing is saved: the profile's name stays as it is. Only the player who
  // rehearsed it sees it: another account signed in meanwhile gets nothing.
  const playerRef = useRef<string | null>(null)
  playerRef.current = profile.data?.address?.toLowerCase() ?? null
  const previewName = useCallback((name: string, buyer: string | null) => {
    if (buyer == null || buyer !== playerRef.current) return
    setSection('names')
    setNameTab('unique')
    setNameDraft(name)
    showToast('Preview only: your profile’s name hasn’t changed.')
  }, [])
  const purchase = useShopPurchase(() => onNavigate('backpack'), { onPreviewName: previewName })
  // A guest login's cart is the signed-out one, which the account takes over once one signs in.
  const cart = useInWorldCart(capabilities?.reason === 'guest' ? null : (capabilities?.buyer ?? null))
  // Escape or the cart's X closes it, the focus back on the cart button; a press anywhere else closes it
  // where the press went.
  const closeCart = useCallback((refocus: boolean) => {
    setCartOpen(false)
    if (refocus) cartButton.current?.focus()
  }, [])
  useEffect(() => {
    if (!cartOpen) return
    const away = (e: PointerEvent): void => {
      if (!cartArea.current?.contains(e.target as Node)) closeCart(false)
    }
    document.addEventListener('pointerdown', away, true)
    const unregister = registerCancelLayer(() => closeCart(true))
    return () => {
      document.removeEventListener('pointerdown', away, true)
      unregister()
    }
  }, [cartOpen, closeCart])
  useEffect(() => {
    if (toast === 0) return
    const t = setTimeout(() => setToast(0), TOAST_MS)
    return () => clearTimeout(t)
  }, [toast])
  // The panel shows the selected item as the listings now read it (its stock after a purchase), and its
  // own copy only while no listing holds it.
  const shown = selected == null ? null : ([...items, ...(trending.data ?? []), ...(newest.data ?? [])].find((i) => i.id === selected.id) ?? selected)

  // Only a preview this page made is undone: the Backpack shares the preview avatar.
  const previewing = useRef(false)
  // Every preview this page starts takes the next ticket, and closing, taking off or starting another
  // retires the one before: an outfit whose items answer late applies only if its ticket is still current.
  const previewTicket = useRef(0)
  const restoreLook = useCallback(() => {
    previewTicket.current++
    if (!previewing.current) return
    previewing.current = false
    preview(null)
  }, [preview])
  // Likewise only an emote this page played is stopped.
  const emoting = useRef(false)
  const stopEmote = useCallback(() => {
    setPlaying(null)
    if (!emoting.current) return
    emoting.current = false
    emote(null)
  }, [emote])
  // Opening frames the whole avatar (the Backpack may have left it on the feet); closing gives the
  // avatar its own look back, and a reopen starts with nothing selected, tried on or playing.
  useEffect(() => {
    if (shop.open) {
      focus('body')
      return
    }
    setSelected(null)
    setTryingOn(null)
    setMenu(null)
    setCartOpen(false)
    setToast(0)
    setNameTab('unique')
    setResalePage(0)
    setNameDraft('')
    restoreLook()
    stopEmote()
  }, [shop.open, focus, restoreLook, stopEmote])
  useEffect(() => restoreLook, [restoreLook])
  useEffect(() => stopEmote, [stopEmote])

  // Names draws the avatar smaller and lower than the catalogue does, with room over its head for the nametag. A
  // change of page tells the engine again, the stage staying up (the effect below would take it down and back).
  const framing: PreviewStageFraming = section === 'names' ? 'names' : 'catalog'
  const framingRef = useRef(framing)
  const pushStage = useRef<(() => void) | null>(null)
  useLayoutEffect(() => {
    framingRef.current = framing
    pushStage.current?.()
  }, [framing])

  // The engine draws the stage image behind the avatar where the page draws it, so the avatar's window
  // shows no seam: the backdrop's top-left, the image 70px above it, at the reference canvas's scale.
  useLayoutEffect(() => {
    const el = backdrop.current
    if (!shop.open || noEngine || el == null) return
    const push = (): void => {
      const r = el.getBoundingClientRect()
      const scale = el.offsetHeight > 0 ? r.height / el.offsetHeight : 1
      stage({ x: r.left, y: r.top - STAGE.top * scale, width: STAGE.width * scale, height: STAGE.height * scale }, framingRef.current)
    }
    push()
    pushStage.current = push
    const ro = new ResizeObserver(push)
    ro.observe(el)
    const unsubscribe = subscribeHudScale(push)
    return () => {
      pushStage.current = null
      ro.disconnect()
      unsubscribe()
      stage(null)
    }
  }, [shop.open, noEngine, stage])

  // The nametag the engine draws over the avatar on Names. On UNIQUE NAME, the NAME being picked as it will read
  // once claimed (in a claimed NAME's colour), or the design's silver "YourName" while nothing is typed. On RESALE
  // NAME, the player's own name as it reads now: a claimed NAME in its chosen colour, else the engine's hue and the
  // end of the address. None there until the profile has a name: the placeholder's badge would show a claimed NAME
  // the player may not have.
  const own = splitName(profile.data?.name ?? '')
  const ownClaimed = profile.data?.hasClaimedName === true
  const ownColor = profile.data?.nameColor
  const tag: PreviewNametag | null =
    !shop.open || section !== 'names'
      ? null
      : namesTab === 'unique'
        ? nameDraft === ''
          ? { name: NAMETAG_PLACEHOLDER, claimed: true, color: NAMETAG_PLACEHOLDER_COLOR }
          : { name: nameDraft, claimed: true }
        : own.base === ''
          ? null
          : { name: own.base, claimed: ownClaimed, ...(ownClaimed && ownColor != null ? { color: ownColor } : {}) }
  const tagKey = tag == null ? null : JSON.stringify(tag)
  const tagRef = useRef(tag)
  tagRef.current = tag
  // Told once per change of what it reads, and taken away when the Shop closes or unmounts.
  useEffect(() => {
    nametag(tagKey == null ? null : tagRef.current)
  }, [nametag, tagKey])
  useEffect(() => () => nametag(null), [nametag])

  if (!shop.open) return null

  // The look arrives from the engine once asked for; until then a try-on would dress a bare avatar.
  const lookKnown = equipped.length > 0
  const wearOn = (item: CatalogItem): void => {
    const urn = tryOnUrn(item)
    if (urn == null || !lookKnown || item.category === 'emote') return
    previewTicket.current++
    setTryingOn(item.id)
    previewing.current = true
    preview([...equipped.filter((w) => w.category !== item.wearableCategory).map((w) => w.urn), urn])
  }
  const takeOff = (): void => {
    setTryingOn(null)
    restoreLook()
  }
  // An emote is tried on by playing it on the avatar, over whatever it wears.
  const playEmote = (item: CatalogItem): void => {
    const urn = tryOnUrn(item)
    if (urn == null || !emoteTryOn) return
    setPlaying(item.id)
    emoting.current = true
    emote(urn)
  }
  const toggleTryOn = (item: CatalogItem): void => {
    if (item.category === 'emote') {
      if (playing === item.id) stopEmote()
      else playEmote(item)
    } else if (tryingOn === item.id) takeOff()
    else wearOn(item)
  }
  // An outfit dresses the avatar in what of it fits the player's body shape, over nothing else.
  const wearOutfit = async (outfit: OutfitSummary): Promise<void> => {
    if (!lookKnown) return
    const ticket = ++previewTicket.current
    let items: CatalogItem[]
    try {
      items = await queryClient.fetchQuery(homeQueries.outfitItems(outfit))
    } catch {
      // The outfit's items didn't load: the avatar keeps what it wears.
      return
    }
    // Closed, taken off or replaced by another preview meanwhile.
    if (ticket !== previewTicket.current) return
    const body = equipped.find((w) => w.category === 'body_shape')?.urn ?? null
    // The engine's URN in whatever case it came; the outfit's fit is checked against the canonical one.
    const shape: BodyShapeUrn | null = body == null ? null : /basefemale$/i.test(body) ? BASE_FEMALE : BASE_MALE
    setSelected(null)
    setTryingOn(`outfit:${outfit.id}`)
    previewing.current = true
    preview([...(body != null ? [body] : []), ...wornUrns(items, defaultWorn(items, shape), shape)])
  }
  // In the web shell the purchase dialog opens over the page; anywhere else the web Shop sells it. A purchase
  // that couldn't open here (the shell refused it or didn't answer) is offered on the web; one the shell is
  // busy with another purchase for (open, or still opening) goes nowhere: that purchase's dialog is what the
  // buyer sees, as for every BUY, CHECKOUT and CLAIM NAME below.
  const buy = (item: CatalogItem, input: PressedWith): void => {
    const fallback = () => openWebShop(webShopUrl(item), 'Shop', () => {
      if (inShell) trackShop('credits_buy_fallback_web', { reason: 'checkout_unavailable', source: 'shop' })
    })
    if (purchase.available) void purchase.buy(item, input).then((opening) => (opening === 'unavailable' ? fallback() : undefined))
    else void fallback()
  }
  // The cart is bought where purchases run (the web shell); elsewhere ADD TO CART stays off.
  const addToCart = (item: CatalogItem): (() => void) | undefined => {
    const input = purchase.available ? inWorldCartInputFor(item) : null
    if (input == null || !inWorldCart.canAdd(input)) return undefined
    return () => {
      void inWorldCart.add(input).then((added) => {
        if (!added) return
        setToast((n) => n + 1)
        trackShop('Shop Added To Cart', { source: 'item_detail', cart_size: cartUnits(inWorldCart.getSnapshot()) })
      })
    }
  }
  const checkout = (input: PressedWith): void => {
    setCartOpen(false)
    void purchase.checkout(cartRequestLines(cart), input).then((opening) => {
      if (opening === 'unavailable') showToast("The purchase couldn't open. Try again in a moment.", { tone: 'error' })
    })
  }
  // An outfit's tile counts its items and prices them when every one of them has a credits price as a single
  // item's BUY reads it (cardPrice: sold out, a closed mint or no credits sale leave none), as the web Shop's
  // outfit page prices one; its overview card only checks each price. BUY buys the whole outfit in one
  // purchase where purchases run (the web shell) and it is priced so; not the cart's purchase, so what it buys
  // stays in the cart. Anywhere else, or when the shell can't open it, BUY opens the outfit on the web Shop, as
  // an item's BUY does.
  const outfitOffer = (outfit: OutfitSummary): ShopHomeOutfitOffer => {
    if (outfit.items.length === 0) return { items: 0 }
    const read = outfitReads[outfits.data?.indexOf(outfit) ?? -1]
    const items = read?.data
    const inputs = (items ?? []).map((item) => inWorldCartInputFor(item))
    const lines = inputs.flatMap((i) => (i == null ? [] : [{ contract: i.contract, itemId: i.itemId, quantity: 1 }]))
    const priced = items != null && items.length === outfit.items.length && lines.length === items.length
    const onWeb = (): void => void openWebShop(webOutfitUrl(outfit.id))
    const credits = inputs.reduce((n, i) => n + (i?.credits ?? 0), 0)
    return {
      items: outfit.items.length,
      price: priced ? <PriceTag price={{ kind: 'credits', credits, compareAt: null, mana: null }} /> : undefined,
      // In the shell, BUY waits for the items: it can't tell yet whether the purchase runs here.
      onBuy: !purchase.available
        ? onWeb
        : priced
          ? (input) => void purchase.buyAll(lines, input).then((opening) => (opening === 'unavailable' ? onWeb() : undefined))
          : read?.isPending === false
            ? onWeb
            : undefined
    }
  }
  const select = (item: CatalogItem): void => {
    // Whatever is picked now, an outfit still loading is no longer wanted.
    previewTicket.current++
    setSelected(item)
    if (item.category === 'emote') playEmote(item)
    else wearOn(item)
  }
  const closePanel = (): void => {
    setSelected(null)
    takeOff()
    stopEmote()
  }
  const enterSection = (next: Section): void => {
    reportedFilters.current = null
    setSection(next)
    setSelected(null)
    takeOff()
    stopEmote()
    setMenu(null)
    // The All home's and Names' filters and sort lead into the wearables catalogue, so they keep theirs.
    setFilters({ ...defaultFilters(isCatalogue(next) ? KIND[next] : 'wearable'), search: draft.trim().toLowerCase() })
    setPage(0)
  }
  // The tab already open keeps its filters, page, panel and try-on when clicked again.
  const pickSection = (next: Section): void => {
    if (next !== section) enterSection(next)
  }
  // As on the web Shop, both rows lead to the catalogue as it opens (its items grid, `/items`): on sale and
  // newest first, New's own order. No status is picked for the player, so a search still widens to all.
  const viewAll = (): void => {
    enterSection('wearables')
    setFilters({ ...defaultFilters('wearable'), search: draft.trim().toLowerCase() })
  }
  const pickSort = (id: string): void => {
    const next = CATALOGUE_SORTS.find((s) => s.id === id)
    if (next != null) patch({ sort: next.id })
    setMenu(null)
  }
  const clearSearch = (): void => {
    setDraft('')
    patch({ search: '' })
  }
  const exploreAll = (): void => {
    setDraft('')
    patch({ ...defaultFilters(kind) })
  }
  // The NAME field keeps letters and digits only (its edits cleaned and capped where they are made), one past
  // the limit at most.
  const cleanName = (raw: string): string => sanitizeNameInput(raw, Number.POSITIVE_INFINITY)
  const typeName = (value: string): void => setNameDraft(sanitizeNameInput(value, NAME_TYPED_MAX))
  // A NAME is registered on the web Shop, its NAMEs page opening on it; a taken one's owner takes an offer
  // on its bid page on the Marketplace, listed or not; RESALE NAME browses the NAMEs on sale there. Only the
  // shell's simulation runs here: this page has no way yet to wear a NAME registered for real once it is
  // indexed, so a shell that says `live` still sends the buyer to the web Shop, as one that can't, or that
  // refuses, does. A shell busy with another purchase sends nowhere: a second press while this one's dialog is
  // up, or one while an item's BUY is still opening, before its dialog shows.
  const claimName = (input: PressedWith): void => {
    const name = nameDraft
    const rehearse = capabilities?.namesMode === 'simulation' ? purchase.buyName(name, 'simulation', input) : Promise.resolve('unavailable' as const)
    void rehearse.then((opening) => {
      if (opening === 'unavailable') void openWebShop(webNameUrl(name))
    })
  }
  const makeNameOffer = (): void => void openWebShop(webNameOfferUrl(nameDraft), 'Marketplace')
  // A NAME on resale is bought on its page on the web Marketplace.
  const openNameResale = (resale: NameResale): void => void openWebShop(webNameTokenUrl(resale.contract, resale.tokenId), 'Marketplace')

  const p = profile.data
  const sortLabel = CATALOGUE_SORTS.find((s) => s.id === filters.sort)?.label ?? CATALOGUE_SORTS[0].label
  // A new page or filter set shows the last rows, dimmed, until it answers.
  const stale = grid.isPlaceholderData
  // Only a narrowed feed has somewhere wider to go. The status counts as it reads: "On sale" picked by hand
  // is the default, not a narrowing (exploring would land on the same page).
  const narrowed =
    JSON.stringify({ ...filters, sort: 'newest', status: statusOf(filters) }) !== JSON.stringify({ ...defaultFilters(kind), status: statusOf(defaultFilters(kind)) })
  const categories = categoriesFor(kind)
  return (
    <MainMenuShell
      active="shop"
      profileName={p?.name}
      profilePicture={p?.picture}
      profileAddress={p?.address}
      profileClaimed={p?.hasClaimedName}
      onNavigate={onNavigate}
      onClose={shop.toggle}
      transparentBody
    >
      <div className={styles.page}>
        <div ref={backdrop} className={`${styles.backdrop} ${noEngine ? '' : styles.cutout}`.trim()} aria-hidden="true" />
        <header className={styles.head}>
          <h1 className={styles.title}>Shop</h1>
          <Tabs variant="shop" items={SECTIONS} value={section} onChange={pickSection} aria-label="Shop sections" />
          <div className={styles.tools}>
            <>
                <div className={styles.menuWrap}>
                  <Button appearance="hud" variant="light" className={styles.toolBtn} aria-expanded={menu === 'filters'} onClick={() => setMenu((m) => (m === 'filters' ? null : 'filters'))}>
                    <MaskIcon src={filterIcon} size={24} />
                    Filters
                    <ChevronDown size={18} />
                  </Button>
                  {menu === 'filters' && (
                    <ShopFilters className={styles.menu} filters={{ ...filters, status: statusOf(filters) }} onChange={patch} onClose={() => setMenu(null)} showDeals={creatorSales} showSmart={kind === 'wearable'} />
                  )}
                </div>
                <div className={styles.menuWrap}>
                  <Button appearance="hud" variant="light" className={`${styles.toolBtn} ${styles.sortBtn}`} aria-label={`Sort by: ${sortLabel}`} aria-expanded={menu === 'sort'} onClick={() => setMenu((m) => (m === 'sort' ? null : 'sort'))}>
                    Sort by
                    <ChevronDown size={18} />
                  </Button>
                  {menu === 'sort' && (
                    <OptionMenu className={styles.menu} onClose={() => setMenu(null)} sections={[{ label: 'Sort by', options: CATALOGUE_SORTS, value: filters.sort, onChange: pickSort }]} />
                  )}
                </div>
            </>
            <div className={styles.searchWrap}>
              <SearchField variant="light" value={draft} onChange={setDraft} placeholder="Search" />
            </div>
            {credits != null && <CreditsPill credits={credits} onBuy={buyCredits && ((e) => buyCredits(pressedWith(e)))} />}
            {mana != null && <ManaPill mana={mana} />}
            <div ref={cartArea} className={styles.cartArea}>
              <button
                ref={cartButton}
                type="button"
                className={styles.cart}
                aria-label={cart.length > 0 ? `Cart, ${cartUnits(cart)} ${cartUnits(cart) === 1 ? 'item' : 'items'}` : 'Cart'}
                aria-expanded={cartOpen}
                disabled={!purchase.available}
                title={purchase.available ? undefined : 'The cart is in the web Explorer'}
                onClick={() => {
                  // The cart says what was added: the toast goes as it opens.
                  setToast(0)
                  if (!cartOpen) trackShop('shop_cart_opened', { source: 'shop', cart_size: cartUnits(cart) })
                  setCartOpen((o) => !o)
                }}
              >
                <MaskIcon src={cartIcon} size={24} />
              </button>
              {cart.length > 0 && <ShopCartBadge className={styles.cartBadge} count={cartUnits(cart)} />}
              {cartOpen && (
                <ShopCart
                  className={styles.cartPopover}
                  lines={cart.map((l) => ({
                    key: `${l.contract}:${l.itemId}`,
                    name: l.name,
                    creator: <CreatorName address={l.creator} />,
                    thumbnail: l.thumbnail,
                    rarity: l.rarity,
                    categoryIcon: categoryGlyph(l.category, 16),
                    quantity: l.quantity,
                    credits: l.credits,
                    canIncrement: inWorldCart.canAdd(l)
                  }))}
                  total={cart.reduce((n, l) => n + l.credits * l.quantity, 0)}
                  onClose={() => closeCart(true)}
                  onQuantity={(key, quantity) => {
                    const [contract, itemId] = key.split(':')
                    void inWorldCart.setQuantity({ contract, itemId }, quantity)
                  }}
                  onRemove={(key) => {
                    const [contract, itemId] = key.split(':')
                    void inWorldCart.remove({ contract, itemId }).then((removed) => {
                      if (removed) trackShop('Shop Removed From Cart', { cart_size: cartUnits(inWorldCart.getSnapshot()) })
                    })
                  }}
                  onCheckout={checkout}
                />
              )}
            </div>
          </div>
        </header>
        {/* Mounted while the page is, so a screen reader announces the toast as it lands in it. */}
        <div className={styles.toast} role="status" aria-live="polite">
          {toast > 0 && <ShopCartToast key={toast}>1 Item Added to Cart</ShopCartToast>}
        </div>

        <div className={styles.stage}>
          {/* The engine draws the avatar preview here, seen through the backdrop's hole. */}
          <div className={styles.preview}>
            <EngineViewport region="avatarPreview" report={setEngineViewport} />
            {/* Drag to turn the avatar, the wheel to zoom: wherever an engine draws it. */}
            {!noEngine && (
              <AvatarDragSurface
                onRotate={rotate}
                onZoom={zoom}
              />
            )}
          </div>
          {playing != null && (
            // The design's EMOTE controls, over the avatar while an emote plays.
            <EmoteControls className={styles.emoteControls} onStop={stopEmote} />
          )}
          {grid.isPending && isCatalogue(section) && (
            <div className={styles.avatarLoading} role="status" aria-label="Loading the avatar">
              <Spinner variant="thick" size={64} />
            </div>
          )}
          <section className={styles.content} aria-label={section === 'all' ? 'Shop home' : section === 'emotes' ? 'Emotes' : section === 'names' ? 'Names' : 'Wearables'}>
            {section === 'names' ? (
              <ShopNames
                tab={namesTab}
                onTab={setNameTab}
                resale={
                  marketplaceFlag ? (
                  <div className={styles.body}>
                    <div className={styles.scrollWrap}>
                      <div ref={resaleScroller} className={styles.scroller}>
                        {resales.isPending ? (
                          <div className={styles.nameGrid} role="status" aria-label="Loading the NAMEs on resale">
                            {Array.from({ length: 12 }, (_, i) => (
                              <ShopCardSkeleton key={i} />
                            ))}
                          </div>
                        ) : resales.isError && resales.data == null ? (
                          <EmptyState
                            variant="inline"
                            tone="error"
                            title="Couldn't load the NAMEs on resale"
                            subtitle="Please try again in a moment."
                            actions={[{ label: 'Retry', onClick: () => void resales.refetch() }]}
                          />
                        ) : resales.data.total === 0 ? (
                          <EmptyState variant="inline" title="No NAMEs on resale right now" subtitle="Check back soon." />
                        ) : (
                          <>
                            <div className={`${styles.nameGrid} ${resales.isPlaceholderData ? styles.stale : ''}`.trim()} aria-busy={resales.isPlaceholderData}>
                              {resales.data.items.map((r) => (
                                <ShopNameCard
                                  key={`${r.contract}:${r.tokenId}`}
                                  name={r.name}
                                  price={r.priceWei != null ? <PriceTag price={{ kind: 'mana', mana: r.priceWei, reasons: [] }} network="ethereum" /> : undefined}
                                  onSelect={() => openNameResale(r)}
                                />
                              ))}
                            </div>
                            <Pager variant="shop" className={styles.pager} page={resalePage} count={resalePageCount(resales.data.total)} onChange={setResalePage} />
                          </>
                        )}
                      </div>
                      <ScrollThumb target={resaleScroller} length={THUMB_LENGTH} className={styles.thumb} />
                    </div>
                  </div>
                  ) : undefined
                }
                value={nameDraft}
                onChange={typeName}
                clean={cleanName}
                maxLength={NAME_TYPED_MAX}
                minLength={NAME_MIN_LENGTH}
                limit={NAME_MAX_LENGTH}
                suffix={addressSuffix(p?.address ?? '') || null}
                status={nameCheck.status}
                price={nameCheck.price}
                onClaim={claimName}
                onMakeOffer={marketplaceFlag ? makeNameOffer : undefined}
                onRetry={nameCheck.retry}
              />
            ) : section === 'all' ? (
              <div className={`${styles.body} ${styles.homeBody} ${selected != null ? styles.withPanel : ''}`.trim()}>
                <div className={styles.scrollWrap}>
                <div ref={homeScroller} className={styles.scroller}>
                  <ShopHome
                    outfits={outfits.data}
                    // Loading until a row has items: its first read, and a retry after it failed.
                    trending={{ items: trending.data, pending: trending.data == null && (!flagsKnown || trending.fetchStatus === 'fetching'), error: trending.isError }}
                    newest={{ items: newest.data, pending: newest.data == null && (!flagsKnown || newest.fetchStatus === 'fetching'), error: newest.isError }}
                    onRetry={(row) => void (row === 'trending' ? trending : newest).refetch()}
                    onOutfit={(o) => void wearOutfit(o)}
                    outfitOffer={outfitOffer}
                    onViewAll={viewAll}
                    renderCard={(item: CatalogItem) => (
                      <ShopCard
                        item={item}
                        selected={selected?.id === item.id}
                        triedOn={item.category === 'emote' ? playing === item.id : tryingOn === item.id}
                        lookKnown={lookKnown}
                        onSelect={() => select(item)}
                        onTryOn={() => toggleTryOn(item)}
                        onOpenOnWeb={() => void openOnWeb(item)}
                        onBuy={(input) => buy(item, input)}
                        emoteTryOn={emoteTryOn}
                      />
                    )}
                  />
                </div>
                <ScrollThumb target={homeScroller} length={THUMB_LENGTH} className={styles.thumb} />
                </div>
                {shown != null && <SelectedItemPanel key={shown.id} item={shown} showMana={capabilities?.mana === true} onClose={closePanel} onOpenOnWeb={() => void openOnWeb(shown)} onBuy={(input) => buy(shown, input)} onAddToCart={addToCart(shown)} />}
              </div>
            ) : (
            <>
            <div className={styles.chips} role="group" aria-label="Categories">
              {categories.map((c) => (
                <Chip
                  key={c.key}
                  variant="dark"
                  label={c.label}
                  icon={c.icon != null ? <MaskIcon src={c.icon} size={26} /> : undefined}
                  selected={c.key === filters.category}
                  onClick={() => patch({ category: c.key })}
                />
              ))}
            </div>
            {filters.search !== '' && (
              <div className={styles.results}>
                <button type="button" className={styles.back} aria-label="Exit search" onClick={clearSearch}>
                  <ChevronLeft size={18} />
                </button>
                <span>
                  Results for ‘{filters.search}’{grid.data != null && !stale ? ` (${total})` : ''}
                </span>
              </div>
            )}
            <div className={`${styles.body} ${selected != null ? styles.withPanel : ''}`.trim()}>
              <div className={styles.scrollWrap}>
              <div ref={scroller} className={styles.scroller}>
                {grid.isPending ? (
                  <div className={styles.grid} role="status" aria-label="Loading the catalogue">
                    {Array.from({ length: 18 }, (_, i) => (
                      <ShopCardSkeleton key={i} />
                    ))}
                  </div>
                ) : grid.isError && items.length === 0 ? (
                  <EmptyState
                    variant="inline"
                    tone="error"
                    title="Couldn't load the Shop"
                    // The server's own message (a database error…) means nothing to a buyer.
                    subtitle="Please try again in a moment."
                    actions={[{ label: 'Retry', onClick: () => void grid.refetch() }]}
                  />
                ) : items.length === 0 ? (
                  narrowed ? (
                    <EmptyState
                      variant="inline"
                      icon={<img src={emptySearchArt} alt="" width={72} height={72} />}
                      title="No matches found"
                      subtitle="Try another search or explore what’s popular right now."
                      actions={[{ label: `EXPLORE ${kind === 'emote' ? 'EMOTES' : 'WEARABLES'}`, onClick: exploreAll }]}
                    />
                  ) : (
                    <EmptyState variant="inline" title="Nothing on sale right now" subtitle="Check back soon." />
                  )
                ) : (
                  <>
                    <div className={`${styles.grid} ${stale ? styles.stale : ''}`.trim()} aria-busy={stale}>
                      {items.map((item) => (
                        <ShopCard
                          key={item.id}
                          item={item}
                          selected={selected?.id === item.id}
                          triedOn={item.category === 'emote' ? playing === item.id : tryingOn === item.id}
                          lookKnown={lookKnown}
                          onSelect={() => select(item)}
                          onTryOn={() => toggleTryOn(item)}
                          onOpenOnWeb={() => void openOnWeb(item)}
                          onBuy={(input) => buy(item, input)}
                          emoteTryOn={emoteTryOn}
                        />
                      ))}
                    </div>
                    <Pager variant="shop" className={styles.pager} page={page} count={pageCount(total)} onChange={setPage} />
                  </>
                )}
              </div>
              <ScrollThumb target={scroller} length={THUMB_LENGTH} className={styles.thumb} />
              </div>
              {shown != null && <SelectedItemPanel key={shown.id} item={shown} showMana={capabilities?.mana === true} onClose={closePanel} onOpenOnWeb={() => void openOnWeb(shown)} onBuy={(input) => buy(shown, input)} onAddToCart={addToCart(shown)} />}
            </div>
            </>
            )}
          </section>
        </div>
      </div>
    </MainMenuShell>
  )
}

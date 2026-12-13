// In-world Shop: the main menu's Shop page. The avatar on the left is the engine's preview (the
// Backpack's), wearing what the buyer selects or tries on, never saved to the look; the grid on the right
// reads the web Shop's catalogue through TanStack (catalogueQuery), a page at a time, and prices each
// row by the web Shop's own card rule. Selecting an item opens its panel beside the grid. BUY and BUY ITEM
// buy a primary sale with Credits through the web shell, which holds the wallet and shows the purchase
// dialog (purchaseQuery); resales, anything not sold in Credits, and buying outside the shell open on the
// web Shop. ADD TO CART keeps such a sale in the in-world cart (cartStore), whose popover under the
// header's cart button buys them all at once through the same dialog. The panel's heart saves an item to the buyer's
// favourites (the web Shop's, favoritesQuery), which Favourites lists. Lands lists the LAND on sale (landsQuery), each
// bought on its page on the web Shop, in MANA, after the player agrees to leave. Names is where a NAME is picked: the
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
import { hostOr, shopClient } from '@shop-host'
import { REMOTE_FLAG } from '@shop/discovery/lib/rolloutFlags'
import { NAME_MAX_LENGTH, NAME_MIN_LENGTH, sanitizeNameInput, validateName } from '@shop/names/name'
import { Chip, ChevronDown, ChevronLeft, OptionMenu, openPopup, Pager, SearchField, showToast, Tabs, type TabItem } from '@hud/design'
import { addressSuffix } from '@explorer-core/engine/profileEdit'
import type { EngineViewportRegion, PreviewFocus, PreviewNametag, PreviewStageFraming, PreviewStageTheme, Wearable } from '@explorer-core/engine/protocol'
import { registerCancelLayer } from '@explorer-core/lib/cancelLayers'
import { splitName } from '@explorer-core/lib/identity'
import { subscribeHudScale } from '@explorer-core/lib/hudScale'
import { AvatarDragSurface } from '@hud/features/engine/AvatarDragSurface'
import { EngineViewport } from '@hud/features/engine/EngineViewport'
import { MainMenuShell } from '@hud/features/menu/MainMenuShell'
import { BackpackModal } from '@hud/features/backpack/BackpackModal'
import type { ProfileState, ShopState, TravelOutcome } from '@hud/features/session/useEngineSession'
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
import { homeQueries, useActiveCampaign, useCampaignRail, useNewest, useShopOutfits, useTrending, type OutfitSummary } from './homeQuery'
import { campaignArt, campaignContracts, campaignText } from '@shop/model/campaign'
import { tryOnUrn, webNameOfferUrl, webNameUrl, webOutfitUrl, webShopUrl, webTokenUrl } from './itemLinks'
import { DEFAULT_NAME_RESALE_FILTERS, NAME_RESALES_KEY, resalePageCount, useNameCheck, useNameResales, type NameResale, type NameResaleFilters } from './namesQuery'
import { ObservedNamePurchases, nameFallbackStatus, purchaseQueries, useBuyCredits, useCreditsBalance, useEthereumManaBalance, useManaBalance, useManaHeld, useShopPurchase } from './purchaseQuery'
import { categoryGlyph, CreatorName, LandCard, SelectedItemPanel, ShopCard } from './ShopItems'
import { isSaved, useFavoriteIds, useFavoritePage, useToggleFavorite } from './favoritesQuery'
import { DEFAULT_LANDS_FILTERS, LANDS_KEY, landPageCount, useLands, type LandsFilters, type ShopLand } from './landsQuery'
import { hiddenBy } from '@explorer-core/engine/avatarHides'
import { InWorldSearch } from './InWorldSearch'
import { listingKey, priceTerms, sameListing, samePrice } from './listingKey'
import { suggestedItemWithSale } from './searchSuggestions'
import { ClosedWidth, useCardColumns, useClosedWidth, type CardColumns } from './cardColumns'
import { Button, CampaignBanner, EmptyState, GeneralFavorites, GeneralMapPin, MaskIcon, ScrollThumb, ShopCardSkeleton, Spinner, Switch } from '@dcl/one-ui'
import { CreditsPill, EmoteControls, LandFilterMenu, ManaPill, NameFilterMenu, PriceTag, ShopCart, ShopCartBadge, ShopCartToast, ShopConfirm, ShopFilters, ShopHome, ShopItemPanel, ShopNameCard, ShopNames, ShopNameTile, pressedWith, type PressedWith, type ShopConfirmChoice, type ShopHomeOutfitOffer, type ShopNamesTab } from './ui'
import { HolidayLights } from './holiday/HolidayLights'
import { Snowfall } from './holiday/Snowfall'
import styles from './InWorldShop.module.css'
import { inShell } from '@explorer-core/lib/shell'
import { trackCreditsFallback, trackShop } from '@explorer-core/features/shop/commerceAnalytics'

type Section = 'all' | 'wearables' | 'emotes' | 'names' | 'lands' | 'favourites'
const SECTIONS: TabItem<Section>[] = [
  { id: 'all', label: 'All', icon: <MaskIcon src={allIcon} size={24} /> },
  { id: 'wearables', label: 'Wearables', icon: <MaskIcon src={upperBodyIcon} size={24} /> },
  { id: 'emotes', label: 'Emotes', icon: <MaskIcon src={emotesIcon} size={24} /> },
  { id: 'names', label: 'Names', icon: <MaskIcon src={namesIcon} size={24} /> },
  { id: 'lands', label: 'Lands', icon: <GeneralMapPin size={24} aria-hidden="true" /> },
  { id: 'favourites', label: 'Favourites', icon: <GeneralFavorites size={24} aria-hidden="true" /> }
]
const SECTION_LABELS: Record<Section, string> = { all: 'Shop home', wearables: 'Wearables', emotes: 'Emotes', names: 'Names', lands: 'Lands', favourites: 'Favourites' }
/** Lands is the Marketplace's: without its rollout (or a web3 player) the tab isn't there. */
const SECTIONS_WITHOUT_LANDS = SECTIONS.filter((s) => s.id !== 'lands')
/** The sections that list the catalogue; All and Names lead into the wearables one. */
type Catalogue = 'wearables' | 'emotes'
const KIND: Record<Catalogue, CatalogueKind> = { wearables: 'wearable', emotes: 'emote' }
const isCatalogue = (s: Section): s is Catalogue => s === 'wearables' || s === 'emotes'
/** The NAME field takes one letter past the limit, so typing past it shows it (the design's 16/15). */
const NAME_TYPED_MAX = NAME_MAX_LENGTH + 1
const SEARCH_DEBOUNCE_MS = 350
/** The design's scroll thumb: 203px, whatever the page's length. */
const THUMB_LENGTH = 203
/** The stage image (assets/stage.jpg) is the design's 1920×1080 frame, its foot on the canvas's foot. */
const STAGE = { width: 1920, height: 1080 }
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
  stage: (rect: Rect | null, framing?: PreviewStageFraming, theme?: PreviewStageTheme) => void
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
  /** Over the lobby: a modal with its own close and no menu bar, as the Backpack opens there. */
  modal?: boolean
  /** The engine has drawn the avatar in the preview. In the modal the backdrop stays whole until then, as the
   *  layers under the modal open their holes only once it has. */
  previewReady?: boolean
  /** Emotes tried on on the avatar (TRY ON, playing on select, STOP EMOTE): on wherever an engine draws the
   *  avatar. The engine plays the emote once, then the avatar idles; STOP EMOTE stays until pressed, as the
   *  page doesn't hear when it ends. */
  emoteTryOn?: boolean
  /** Takes the player to a parcel (the map's teleport): JUMP IN on a LAND card. Absent, LAND cards offer none. */
  jumpIn?: (x: number, y: number) => TravelOutcome
  /** The categories the Backpack forces to show over what would hide them (the engine draws them anyway). */
  forceRender?: readonly string[]
}

/**
 * Asks in the design system's Explorer modal (ui/ShopConfirm), on the HUD's popup layer: its scrim, focus trap and the
 * Cancel key. Resolves the choice's id, or null when dismissed (a click outside it, the Cancel key).
 */
function askShop(title: string, body: React.ReactNode, choices: readonly ShopConfirmChoice[]): Promise<string | null> {
  return new Promise((resolve) => {
    let settled = false
    const settle = (value: string | null): void => {
      if (settled) return
      settled = true
      resolve(value)
    }
    openPopup(
      (close) => (
        <ShopConfirm
          title={title}
          choices={choices}
          onChoose={(id) => {
            settle(id)
            close()
          }}
        >
          {body}
        </ShopConfirm>
      ),
      { onClose: () => settle(null) }
    )
  })
}

const NO_FORCE_RENDER: readonly string[] = []

/** Asks first, then opens the item on the web Shop in the browser. */
async function openOnWeb(item: CatalogItem): Promise<void> {
  await openWebShop(webShopUrl(item))
}

/** Opens a page of the web Shop in the browser, once the player agrees to leave (a resale is the Marketplace's). */
async function openWebShop(
  url: string | null,
  where: 'Shop' | 'Marketplace' = 'Shop',
  beforeLeaving?: () => boolean | Promise<boolean>,
  /** The confirmation's own words, for a purchase that says why it leaves (a LAND's); the link's otherwise. */
  copy?: { title: string; body: React.ReactNode }
): Promise<void> {
  if (url == null) return
  const go =
    (await askShop(
      copy?.title ?? `You will be redirected to the web ${where}`,
      copy?.body ?? (
        <>
          Continuing will open the link in your browser.
          <br />
          <span className={styles.link}>{url.split('?')[0]}</span>
        </>
      ),
      [
        { id: 'cancel', label: 'CANCEL' },
        { id: 'confirm', label: 'CONTINUE' }
      ]
    )) === 'confirm'
  if (go && (!beforeLeaving || await beforeLeaving())) window.open(url, '_blank', 'noopener')
}

/** How long an item asked for waits for the look to try it on before its panel opens without the try-on. */
const ASKED_LOOK_WAIT_MS = 3000

export default function InWorldShop({ shop, profile, onNavigate, setEngineViewport, equipped, preview, focus, stage, nametag, emote, rotate, zoom, noEngine = false, emoteTryOn = !noEngine, modal = false, previewReady = false, jumpIn, forceRender = NO_FORCE_RENDER }: InWorldShopProps): React.JSX.Element | null {
  // The Shop opens on the wearables catalogue, as the design's every frame of this flow does.
  const [section, setSection] = useState<Section>('wearables')
  const queryClient = useQueryClient()
  const kind: CatalogueKind = section === 'emotes' ? 'emote' : 'wearable'
  const [filters, setFilters] = useState<CatalogueFilters>(() => defaultFilters('wearable'))
  // the search the lists are read with, as of the last render, for the timers and handlers that run between renders
  const searchNow = useRef(filters.search)
  searchNow.current = filters.search
  const [draft, setDraft] = useState('')
  // A search the player types: an item asked for and not opened yet is no longer wanted, so a late answer never opens
  // it over the results. Only the field's own edits come here; the debounce below sets the draft itself.
  const typeSearch = (text: string): void => {
    setDraft(text)
    setAskedUrn(null)
  }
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
  // An item another HUD surface asked for (a passport card) opens the Shop on its catalogue, Wearables or Emotes as
  // the item is one, with the item's panel beside it once the item is read (below). Taken while rendering, as the
  // request is.
  const itemAsk = shop.item ?? null
  const [itemTaken, setItemTaken] = useState<typeof itemAsk>(null)
  // the urn of the item asked for, until its panel opens (or the catalogue turns out not to list it)
  const [askedUrn, setAskedUrn] = useState<string | null>(null)
  if (itemAsk !== itemTaken) {
    setItemTaken(itemAsk)
    if (itemAsk != null) {
      setSection(itemAsk.kind === 'emote' ? 'emotes' : 'wearables')
      setFilters((current) => ({ ...defaultFilters(itemAsk.kind), search: current.search }))
      setPage(0)
      setAskedUrn(itemAsk.urn)
    }
  }
  // Read while the Shop is open, so the catalogue's campaign toggle can name it too.
  const campaignRead = useActiveCampaign(shop.open)
  const campaign = campaignRead.data ?? null
  const campaignId = campaign?.id ?? null
  // The holiday campaign's decorations (lights under the bar, snow and a night stage), only while the catalogue shows
  // the campaign's collections: the rest of the Shop stays as it is.
  const holidays = campaign?.theme === 'holidays' && filters.contracts.length > 0
  const campaignScope = campaign != null ? [...campaignContracts(campaign)].sort() : []
  // A scope is the running campaign's collections as they were when it was opened: once the Shop reads others (another
  // campaign, an operator's edit, or none after it ended) the catalogue leaves it. Kept until the campaign is read, so a
  // reopened Shop does not drop it before it knows.
  if (campaignRead.data !== undefined && filters.contracts.length > 0 && filters.contracts.join() !== campaignScope.join()) {
    setFilters((f) => ({ ...f, contracts: [] }))
    setPage(0)
  }
  const [menu, setMenu] = useState<'sort' | 'filters' | null>(null)
  const [selected, setSelected] = useState<CatalogItem | null>(null)
  const [tryingOn, setTryingOn] = useState<string | null>(null)
  // A suggested item whose running sale is still being read (its listingKey): its panel shows, but BUY and ADD TO CART
  // wait for the price they would charge.
  const [pricing, setPricing] = useState<string | null>(null)
  // A suggested item's confirmed row: the price it is sold at, from a strict read of its own (searchSuggestions), and when
  // that read answered. Only the latest confirmation counts (`confirmRun`): an earlier one answering late changes nothing. Its panel shows this row, or a list's later copy that charges the same; a later copy that charges
  // otherwise is confirmed again (below) before BUY and ADD TO CART come back.
  const [confirmed, setConfirmed] = useState<{ key: string; item: CatalogItem; at: number } | null>(null)
  // The emote playing on the avatar (its listingKey), which STOP EMOTE stops.
  const [playing, setPlaying] = useState<string | null>(null)
  const [cartOpen, setCartOpen] = useState(false)
  // Names: its tab, the NAME typed (letters and digits), whether its field has the focus, and RESALE NAME's page.
  const [nameTab, setNameTab] = useState<ShopNamesTab>('unique')
  // RESALE NAME's page belongs to the search it was picked under: a new search, whoever applies it (the debounce, a
  // section change, Exit search, a campaign), shows the first page, and the same search keeps it across a visit elsewhere.
  const [resaleAt, setResaleAt] = useState<{ search: string; page: number }>({ search: '', page: 0 })
  // a new applied search starts the page over for good, so going back to an earlier search starts it over too; set while
  // rendering, so no frame reads the page of a search no longer applied
  if (resaleAt.search !== filters.search) setResaleAt({ search: filters.search, page: 0 })
  const resalePage = resaleAt.search === filters.search ? resaleAt.page : 0
  const setResalePage = useCallback((page: number) => setResaleAt({ search: searchNow.current, page }), [])
  // The NAME on resale the player picked: its nametag shows over the avatar, and its panel offers BUY RESALE.
  const [resalePicked, setResalePicked] = useState<NameResale | null>(null)
  const resaleScroller = useRef<HTMLDivElement>(null)
  const [nameDraft, setNameDraft] = useState('')
  // Each ADD TO CART shows the toast again (its key restarts it).
  const [toast, setToast] = useState(0)
  const cartArea = useRef<HTMLDivElement>(null)
  const cartButton = useRef<HTMLButtonElement>(null)
  const backdrop = useRef<HTMLDivElement>(null)
  // In the lobby's modal, what the engine may draw of the avatar's stage: the frame short of its rounded corners.
  const engineClip = useRef<HTMLDivElement>(null)
  const scroller = useRef<HTMLDivElement>(null)
  const homeScroller = useRef<HTMLDivElement>(null)
  // Favourites: its page, and its scroller.
  const [favouritesPage, setFavouritesPage] = useState(0)
  const favouritesScroller = useRef<HTMLDivElement>(null)
  // Lands: its page, and its scroller.
  const [landsPage, setLandsPage] = useState(0)
  // What the Lands and RESALE NAME FILTERS popovers picked: the web Shop's LAND and NAME browse filters. A change shows
  // the first page.
  const [landFilters, setLandFilters] = useState<LandsFilters>(DEFAULT_LANDS_FILTERS)
  const [nameFilters, setNameFilters] = useState<NameResaleFilters>(DEFAULT_NAME_RESALE_FILTERS)
  // whether a popover narrowed its list: an empty one then says so, not that nothing is on sale
  const landFiltered = JSON.stringify(landFilters) !== JSON.stringify(DEFAULT_LANDS_FILTERS)
  const nameFiltered = JSON.stringify(nameFilters) !== JSON.stringify(DEFAULT_NAME_RESALE_FILTERS)
  const landsScroller = useRef<HTMLDivElement>(null)

  // Any change of what is listed starts again at its first page, at the top, in the catalogue: the only section that
  // offers filters and sorts.
  const patch = useCallback((next: Partial<CatalogueFilters>) => {
    setFilters((f) => ({ ...f, ...next }))
    setPage(0)
    setSection((s) => (isCatalogue(s) ? s : 'wearables'))
  }, [])
  // The search box searches the section it is in (searchable): the catalogue's items, RESALE NAME's NAMEs, the LAND on
  // sale. From the All home a typed search goes into the wearables catalogue, and on Names into RESALE NAME (UNIQUE NAME's
  // own field is its search), only if the player has picked no section or NAMEs tab since typing it (`picks`): their
  // pick wins, even one that comes back to the same section. A search that has not changed is not applied again and
  // turns no page back: the debounce's first run (an empty box), and a box typed into and emptied again, leave the
  // player on the page they went to meanwhile; a non-empty one still leads from the All home or Names as above.
  const sectionNow = useRef(section)
  sectionNow.current = section
  const picks = useRef(0)
  useEffect(() => {
    const search = draft.trim().toLowerCase()
    const typedIn = sectionNow.current
    const picksThen = picks.current
    const t = setTimeout(() => {
      if (search !== searchNow.current) {
        setFilters((f) => (f.search === search ? f : { ...f, search }))
        setPage(0)
        setLandsPage(0)
      }
      if (search === '' || picks.current !== picksThen || sectionNow.current !== typedIn) return
      if (typedIn === 'all') setSection('wearables')
      if (typedIn === 'names') setNameTab('resale')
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
  const journalBuyer = profile.data?.isGuest === true ? null : loginAddress ?? undefined
  const [observedNames] = useState(() => new ObservedNamePurchases())
  const nameClaimSession = useRef({ buyer: journalBuyer })
  if (nameClaimSession.current.buyer !== journalBuyer) nameClaimSession.current = { buyer: journalBuyer }
  useEffect(() => () => { nameClaimSession.current = { ...nameClaimSession.current } }, [shop.open])
  // Each CLAIM NAME that asked the shell for a mainnet review, by the ID it sent: a Credits pick there, however late (its
  // answer timed out, or not yet in), continues once for that claim, its buyer, while its claim session is on screen.
  const nameClaims = useRef(new Map<string, { name: string; session: typeof nameClaimSession.current }>())
  /** The recorded CLAIM NAME `claim` for `name` and `buyer`, taken (so only once), while its session is on screen; or null. */
  const takeNameClaim = (claim: string | undefined, name: string, buyer: string | null | undefined): { session: typeof nameClaimSession.current } | null => {
    const asked = claim === undefined ? undefined : nameClaims.current.get(claim)
    if (claim === undefined || !asked || asked.name !== name.toLowerCase() || asked.session !== nameClaimSession.current || asked.session.buyer !== buyer) return null
    nameClaims.current.delete(claim)
    return asked
  }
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
  const asked = useQuery({ ...homeQueries.askedItem(askedUrn ?? '', creatorSales), enabled: shop.open && askedUrn != null && flagsKnown })
  const grid = useShopCatalogue(filters, page, { creatorSales, marketplace: marketplaceFlag, enabled: shop.open && flagsKnown && isCatalogue(section) })
  // The buyer's saved ids are read where a heart or Favourites shows them; only Favourites' page of them is read whole.
  const favouriteIds = useFavoriteIds(loginAddress, shop.open && (section === 'favourites' || selected != null))
  const favouritesPages = pageCount(favouriteIds.data?.length ?? 0)
  // Removing the last items of the last page shows the page before it.
  const favouritesShown = Math.min(favouritesPage, favouritesPages - 1)
  const favourites = useFavoritePage(loginAddress, favouriteIds.data, favouritesShown, creatorSales, shop.open && section === 'favourites' && flagsKnown)
  const toggleFavourite = useToggleFavorite(loginAddress, () => showToast("Your favourites couldn't be updated. Try again in a moment.", { tone: 'error' }))
  useEffect(() => {
    if (favouritesScroller.current) favouritesScroller.current.scrollTop = 0
  }, [favouritesShown])
  const lands = useLands(landsPage, shop.open && section === 'lands' && marketplaceFlag, filters.search, landFilters)
  useEffect(() => {
    if (landsScroller.current) landsScroller.current.scrollTop = 0
  }, [landsPage, landFilters])
  // A page past the end (its LAND sold since the pager was drawn) goes back to the last one there is, once its own answer
  // says how many are left, before it paints; the other pages are read again, as RESALE NAME's are.
  const landsTotal = lands.isPlaceholderData ? undefined : lands.data?.total
  useLayoutEffect(() => {
    if (landsTotal == null) return
    const last = landPageCount(landsTotal) - 1
    if (landsPage <= last) return
    queryClient.removeQueries({ queryKey: [...LANDS_KEY, filters.search, landFilters, landsPage], exact: true })
    void queryClient.invalidateQueries({ queryKey: LANDS_KEY, refetchType: 'none' })
    setLandsPage(last)
  }, [landsTotal, landsPage, filters.search, landFilters, queryClient])
  // Lands is left for the Shop home if the Marketplace goes away under it (another login, the rollout off).
  useEffect(() => {
    if (section === 'lands' && flagsKnown && !marketplaceFlag) setSection('all')
  }, [section, flagsKnown, marketplaceFlag])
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
    // A campaign's scope narrows both: its id goes with them, only while the catalogue is in it.
    const scope = filters.contracts.length > 0 && campaignId != null ? { campaign: campaignId } : {}
    if (filters.search) {
      if (previousSearch !== filters.search) trackShop('Shop Searched', { result_count: grid.data.total, ...scope })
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
    const criteria = JSON.stringify({ ...fields, ...scope })
    const previous = reportedFilters.current
    reportedFilters.current = { kind: filters.kind, criteria }
    const changed = filters.category !== 'all' || fields.rarities.length > 0 || fields.min_price_credits != null ||
      fields.max_price_credits != null || filters.status != null || fields.smart || fields.deals || fields.sort !== 'newest' ||
      'campaign' in scope
    if (previous?.criteria !== criteria && (changed || previous?.kind === filters.kind)) {
      trackShop('Shop Applied Filter', { filters: fields, result_count: grid.data.total, ...scope })
    }
  }, [shop.open, section, page, flagsKnown, grid.isPlaceholderData, grid.data, filters, campaignId])
  // RESALE NAME is the Marketplace's: without it the section stays on UNIQUE NAME and the resale feed is never read.
  const namesTab: ShopNamesTab = marketplaceFlag ? nameTab : 'unique'
  const nameCheck = useNameCheck(nameDraft, shop.open && section === 'names' && namesTab === 'unique')
  const resales = useNameResales(resalePage, shop.open && section === 'names' && namesTab === 'resale', filters.search, nameFilters)
  // The pick is its listing as the page on screen reads it now (a new asking price included), and holds only while the page
  // still lists it: one sold since (the page read again without it) is left behind, its nametag and panel with it. So is
  // one a sale on an earlier page moved onto another: rare, and the player picks it again where it now stands.
  const resaleShown = resalePicked == null ? null : (resales.data?.items.find((r) => r.contract === resalePicked.contract && r.tokenId === resalePicked.tokenId) ?? null)
  useEffect(() => {
    if (resalePicked != null && resaleShown == null && resales.data != null && !resales.isPlaceholderData) setResalePicked(null)
  }, [resalePicked, resaleShown, resales.data, resales.isPlaceholderData])
  useEffect(() => {
    if (resaleScroller.current) resaleScroller.current.scrollTop = 0
  }, [resalePage, nameFilters])
  // Another page, tab or section of the Shop leaves the pick behind (and its nametag with it).
  useEffect(() => {
    setResalePicked(null)
  }, [resalePage, namesTab, section, shop.open])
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
    queryClient.removeQueries({ queryKey: [...NAME_RESALES_KEY, filters.search, nameFilters, resalePage], exact: true })
    void queryClient.invalidateQueries({ queryKey: NAME_RESALES_KEY, refetchType: 'none' })
    setResalePage(last)
  }, [resaleTotal, resalePage, filters.search, nameFilters, queryClient, setResalePage])
  const onHome = shop.open && section === 'all'
  const outfits = useShopOutfits(onHome)
  // Each outfit's items, for its tile's price (wearing it reads the same query).
  const outfitReads = useQueries({ queries: (onHome ? (outfits.data ?? []) : []).map((o) => homeQueries.outfitItems(o)) })
  const trending = useTrending({ creatorSales, marketplace: marketplaceFlag }, onHome && flagsKnown)
  const newest = useNewest({ creatorSales, marketplace: marketplaceFlag }, onHome && flagsKnown)
  const campaignRail = useCampaignRail(campaign, creatorSales, onHome && flagsKnown)
  const campaignName = campaign != null ? campaignText(campaign.label, 'en') : ''
  // Escape closes the filters first, as the HUD's other popovers (OptionMenu registers its own).
  useEffect(() => (menu === 'filters' ? registerCancelLayer(() => setMenu(null)) : undefined), [menu])
  const items = grid.data?.items ?? []
  const total = grid.data?.total ?? 0
  const credits = useCreditsBalance(shop.open ? (capabilities?.buyer ?? null) : null)
  const buyCredits = useBuyCredits()
  const mana = useManaBalance(shop.open ? (capabilities?.buyer ?? null) : null)
  // A web3 wallet is shown MANA; a managed account while the header's read names some (capabilities' `manaWhenHeld`).
  const manaHeld = useManaHeld(shop.open ? (capabilities?.buyer ?? null) : null)
  const showMana = capabilities?.mana === true || (capabilities?.manaWhenHeld === true && manaHeld)
  const ethereumMana = useEthereumManaBalance(shop.open ? (capabilities?.buyer ?? null) : null)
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
  const purchase = useShopPurchase(() => onNavigate('backpack'), {
    onPreviewName: previewName,
    observed: observedNames,
    // The buyer picked Credits in a mainnet NAME's Choose your payment method: only for the claim that opened it, for its
    // buyer, while that claim is still the one on screen (no account change, the Shop not reopened).
    onCreditsName: (name, buyer, claim) => {
      const asked = takeNameClaim(claim, name, buyer)
      if (asked) void buyNameWithCredits(name, undefined, asked.session)
    }
  })
  // A guest login's cart is the signed-out one, which the account takes over once one signs in.
  const cartAccount = capabilities?.reason === 'guest' ? null : (capabilities?.buyer ?? null)
  const cart = useInWorldCart(cartAccount)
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
  const pin = selected != null && confirmed?.key === listingKey(selected) ? confirmed : null
  const copies: { list: readonly CatalogItem[] | undefined; at: number }[] = [
    { list: items, at: grid.dataUpdatedAt },
    { list: trending.data, at: trending.dataUpdatedAt },
    { list: newest.data, at: newest.dataUpdatedAt },
    { list: favourites.items, at: favourites.dataUpdatedAt }
  ]
  // A list's copy of the selected item; for a confirmed one, only a copy read after its confirmation.
  const copy = selected == null ? undefined : copies.flatMap(({ list, at }) => (pin == null || at > pin.at ? (list ?? []) : [])).find((i) => sameListing(i, selected))
  const disagrees = pin != null && copy != null && !samePrice(copy, pin.item)
  const shown = selected == null ? null : pin == null ? (copy ?? selected) : copy != null && !disagrees ? copy : pin.item
  // A later copy that charges otherwise than the confirmed row (a correct new price, or a browse read that lost the sale):
  // the strict read decides, once per such copy, the confirmed row shown and BUY held until it answers.
  const confirmPriceLatest = useRef<((item: CatalogItem) => void) | null>(null)
  const confirmRun = useRef(0)
  // The read of the confirmation on its way, aborted once it is retired: its answer would be dropped anyway.
  const confirmRead = useRef<AbortController | null>(null)
  // Leaving or replacing the selection (another pick, a card, closing the panel, another section) retires any
  // confirmation on its way: its answer, success or failure, then belongs to no panel.
  const retireConfirmation = (): void => {
    confirmRun.current++
    confirmRead.current?.abort()
    confirmRead.current = null
    setPricing(null)
    setConfirmed(null)
  }
  const recheck = disagrees ? copy : undefined
  const recheckLatest = useRef(recheck)
  recheckLatest.current = recheck
  const recheckKey = recheck == null || pin == null ? null : `${pin.key}@${pin.at}:${priceTerms(recheck)}`
  useEffect(() => {
    if (recheckKey != null && recheckLatest.current != null) confirmPriceLatest.current?.(recheckLatest.current)
  }, [recheckKey])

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
    // a confirmation on its way belongs to no panel once the Shop closed
    confirmRun.current++
    confirmRead.current?.abort()
    confirmRead.current = null
    setPricing(null)
    setConfirmed(null)
    // an item asked for and not opened yet is not wanted by the next opening
    setAskedUrn(null)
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
  // The holiday theme's night stage goes behind the avatar too, so its window shows the page's own stage.
  const stageTheme: PreviewStageTheme | undefined = holidays ? 'holidays' : undefined
  const stageThemeRef = useRef(stageTheme)
  useLayoutEffect(() => {
    stageThemeRef.current = stageTheme
    pushStage.current?.()
  }, [stageTheme])
  // LAND has no avatar to dress (the design's Lands frame): there the engine draws none, the backdrop has no hole for it and
  // the grid takes the page's width.
  const avatarShown = section !== 'lands'
  // While the avatar's window was gone the engine framed whatever is under the Shop (the lobby's stage): once it is back
  // (its region reported again, a child's effect running first), the page's framing is told again.
  useLayoutEffect(() => {
    if (avatarShown) pushStage.current?.()
  }, [avatarShown])

  // The engine draws the stage image behind the avatar where the page draws it, so the avatar's window
  // shows no seam: on the backdrop's foot at its left edge (70px above its top at 16:9), at the reference
  // canvas's scale.
  useLayoutEffect(() => {
    const el = backdrop.current
    if (!shop.open || noEngine || el == null) return
    const push = (): void => {
      const r = el.getBoundingClientRect()
      const scale = el.offsetHeight > 0 ? r.height / el.offsetHeight : 1
      stage({ x: r.left, y: r.bottom - STAGE.height * scale, width: STAGE.width * scale, height: STAGE.height * scale }, framingRef.current, stageThemeRef.current)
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
  // NAME, the NAME on resale the player picked, as it would read once bought; with none picked, the player's own name as
  // it reads now: a claimed NAME in its chosen colour, else the engine's hue and the end of the address. None there until
  // the profile has a name: the placeholder's badge would show a claimed NAME the player may not have.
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
        : // A picked NAME as the Marketplace lists it, where the registrar's rule takes it as it stands (2-15 letters or digits,
          // as UNIQUE NAME types them; no padding, which validateName trims); else the player's own.
          resaleShown != null && resaleShown.name === resaleShown.name.trim() && validateName(resaleShown.name).ok
          ? { name: resaleShown.name, claimed: true }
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
  // The selection as of the last render, for a read that answers between renders (a suggested item's sale).
  const selectedNow = useRef(selected)
  selectedNow.current = selected

  // The item asked for opens its panel once read, tried on as a pick is: an emote at once, a wearable once the look it
  // dresses is known. One the catalogue does not list, or a read that failed, leaves the Shop on its catalogue. The
  // pick (select, below) is the open Shop's own, so the effect reads the latest one through a ref.
  const selectLatest = useRef<((item: CatalogItem) => void) | null>(null)
  const askedItem = asked.data
  const askedFailed = asked.isError
  const askedLookKnown = equipped.length > 0
  useEffect(() => {
    if (askedUrn == null || !shop.open) return
    if (askedFailed || askedItem === null) {
      setAskedUrn(null)
      // the button that asked for it was a link to its page before: say why nothing opened
      showToast("This item couldn't be found in the Shop.", { tone: 'error' })
      return
    }
    if (askedItem == null || selectLatest.current == null) return
    if (askedItem.category !== 'emote' && !askedLookKnown) {
      // The look may never come (a passport opened before the player is ready): past a wait, the panel opens without
      // the try-on, as a pick does; a look that comes first cancels this and tries the item on.
      const timer = setTimeout(() => {
        setAskedUrn(null)
        selectLatest.current?.(askedItem)
      }, ASKED_LOOK_WAIT_MS)
      return () => clearTimeout(timer)
    }
    setAskedUrn(null)
    selectLatest.current(askedItem)
  }, [askedUrn, askedItem, askedFailed, askedLookKnown, shop.open])
  if (!shop.open) return null

  // The look arrives from the engine once asked for; until then a try-on would dress a bare avatar.
  const lookKnown = equipped.length > 0
  const wearOn = (item: CatalogItem): void => {
    const urn = tryOnUrn(item)
    if (urn == null || !lookKnown || item.category === 'emote') return
    previewTicket.current++
    setTryingOn(listingKey(item))
    previewing.current = true
    // Off with what it replaces, and with what would hide it (a skin, a one-piece that hides the legs): kept on, the
    // tried item would be worn but not seen, its card saying TAKE OFF over an avatar that doesn't show it. "Would hide"
    // as the engine draws it (hiddenBy): a category the Backpack forces to show is never hidden, so its hider stays on.
    const category = item.wearableCategory
    let look = equipped.filter((w) => w.category !== category)
    if (category != null) {
      const forced = [...forceRender]
      // Each pass takes one hider off (it is worn, so the look shrinks), until nothing left hides the category.
      for (let hider = hiddenBy(look, forced).get(category); hider != null; hider = hiddenBy(look, forced).get(category)) {
        const off = hider
        look = look.filter((w) => w.category !== off)
      }
    }
    preview([...look.map((w) => w.urn), urn])
  }
  const takeOff = (): void => {
    setTryingOn(null)
    restoreLook()
  }
  // An emote is tried on by playing it on the avatar, over whatever it wears.
  const playEmote = (item: CatalogItem): void => {
    const urn = tryOnUrn(item)
    if (urn == null || !emoteTryOn) return
    setPlaying(listingKey(item))
    emoting.current = true
    emote(urn)
  }
  // A card's TRY ON / STOP. Trying an item on picks it (its panel opens, any other card is left), so one card at a time
  // is selected; stopping leaves it picked.
  const toggleTryOn = (item: CatalogItem): void => {
    // the player tries something on themselves: an item asked for and not opened yet is no longer wanted
    setAskedUrn(null)
    if (item.category === 'emote' ? playing === listingKey(item) : tryingOn === listingKey(item)) {
      if (item.category === 'emote') stopEmote()
      else takeOff()
      return
    }
    select(item)
  }
  // An outfit dresses the avatar in what of it fits the player's body shape, over nothing else.
  const wearOutfit = async (outfit: OutfitSummary): Promise<void> => {
    setAskedUrn(null)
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
    retireConfirmation()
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
      if (inShell) trackCreditsFallback()
      return true
    })
    if (purchase.available) void purchase.buy(item, input).then((opening) => (opening === 'unavailable' ? fallback() : undefined))
    else void fallback()
  }
  // The cart is bought where purchases run (the web shell); elsewhere ADD TO CART stays off.
  const addToCart = (item: CatalogItem): (() => void) | undefined => {
    const input = purchase.available ? inWorldCartInputFor(item) : null
    if (input == null || !inWorldCart.canAdd(input)) return undefined
    return () => {
      // Priced at the press, not at the render: a sale that ended with the panel open adds at the price before it.
      void inWorldCart.add(inWorldCartInputFor(item) ?? input).then((added) => {
        if (!added) return
        setToast((n) => n + 1)
        trackShop('Shop Added To Cart', { source: 'item_detail', cart_size: cartUnits(inWorldCart.getSnapshot()) })
      })
    }
  }
  // CHECKOUT buys the cart as storage holds it, at its stamp, never the lines drawn here: a change of this page's not written
  // yet, or another tab's since this rendered, is what the shell is asked about, or nothing is.
  // A guest's CHECKOUT asks the shell to sign them in (its dialog's first step), with their cart left as it is: nothing is bought
  // from a cart without its buyer's stamp, so the CHECKOUT after signing in reads the buyer's own cart afresh.
  const checkout = (input: PressedWith): void => {
    setCartOpen(false)
    void (async () => {
      if (cartAccount == null) {
        const opening = await purchase.checkout({ lines: cartRequestLines(cart) }, input)
        if (opening === 'unavailable') showToast("The purchase couldn't open. Try again in a moment.", { tone: 'error' })
        return
      }
      const snapshot = await inWorldCart.checkoutSnapshot(cartAccount)
      if (snapshot === 'oneWindow') {
        showToast("This browser can't keep a purchase from your cart to one window, so nothing was bought. You can still buy it on the website.", { tone: 'error' })
        return
      }
      if (snapshot === 'unreadable') {
        showToast("This browser couldn't read your cart, so nothing was bought. Change your cart, then check out again.", { tone: 'error' })
        return
      }
      if (snapshot === 'unsaved') {
        showToast("Your cart couldn't be saved, so nothing was bought. Try again in a moment.", { tone: 'error' })
        return
      }
      const opening = await purchase.checkout(snapshot, input)
      if (opening === 'unavailable') showToast("The purchase couldn't open. Try again in a moment.", { tone: 'error' })
    })()
  }
  // An outfit's tile counts its items and prices them when every one of them has a credits price as a single
  // item's BUY reads it (cardPrice: sold out, a closed mint or no credits sale leave none), as the web Shop's
  // outfit page prices one; its overview card only checks each price. BUY buys the whole outfit in one
  // purchase where purchases run (the web shell) and it is priced so; not the cart's purchase, so what it buys
  // stays in the cart. Anywhere else, or when the shell can't open it, BUY opens the outfit on the web Shop, as
  // an item's BUY does. It is priced only with an item for every reference (homeQueries.outfitItems: none for one
  // that names no item or a network's twin it can't tell apart), each one a Polygon sale in credits.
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
    // Whatever is picked now, an outfit still loading, or an item asked for and not opened yet, is no longer wanted.
    previewTicket.current++
    setAskedUrn(null)
    retireConfirmation()
    setSelected(item)
    if (item.category === 'emote') playEmote(item)
    else wearOn(item)
  }
  selectLatest.current = select
  const closePanel = (): void => {
    setSelected(null)
    retireConfirmation()
    takeOff()
    stopEmote()
  }
  // Confirms a suggested item's price by a fresh strict read: BUY and ADD TO CART wait for it. Its answer becomes the
  // confirmed row while the item is still the one selected (not after another pick, nor once the Shop has closed and
  // cleared the panel); a read that fails closes the panel, rather than offer a price it couldn't confirm.
  const confirmPrice = (item: CatalogItem): void => {
    const key = listingKey(item)
    const run = ++confirmRun.current
    confirmRead.current?.abort()
    const reading = new AbortController()
    confirmRead.current = reading
    setPricing(key)
    void suggestedItemWithSale(item, reading.signal).then((read) => {
      // A later confirmation (another pick, this item picked again, a recheck) owns the panel now: this answer is not its.
      if (run !== confirmRun.current) return
      setPricing(null)
      if (selectedNow.current == null || !sameListing(selectedNow.current, item)) return
      if (read != null) {
        // Kept under the read row's own key: a suggestion that named no network is the read's network row from here on.
        setConfirmed({ key: listingKey(read.item), item: read.item, at: read.at })
        setSelected((now) => (now != null && sameListing(now, item) ? read.item : now))
      } else {
        closePanel()
        showToast("This item's price couldn't be loaded. Try again in a moment.", { tone: 'error' })
      }
    })
  }
  confirmPriceLatest.current = confirmPrice
  // A suggested item opens at once, as the suggestion has it, and is tried on (select retires any earlier confirmation,
  // this item's own included); its own confirmation starts after that change of selection.
  const pickSuggestion = (item: CatalogItem): void => {
    select(item)
    confirmPrice(item)
  }
  const enterSection = (next: Section): void => {
    // the player chose where to go: an item asked for and not opened yet is no longer wanted
    setAskedUrn(null)
    reportedFilters.current = null
    setSection(next)
    setSelected(null)
    retireConfirmation()
    takeOff()
    stopEmote()
    setMenu(null)
    // The All home's and Names' filters and sort lead into the wearables catalogue, so they keep theirs. A campaign's
    // scope follows the player between Wearables and Emotes, as its collections can hold both.
    setFilters((f) => ({
      ...defaultFilters(isCatalogue(next) ? KIND[next] : 'wearable'),
      search: draft.trim().toLowerCase(),
      contracts: isCatalogue(next) && isCatalogue(section) ? f.contracts : []
    }))
    setPage(0)
    setFavouritesPage(0)
    setLandsPage(0)
  }
  // The tab already open keeps its filters, page, panel and try-on when clicked again.
  const pickSection = (next: Section): void => {
    picks.current += 1
    if (next !== section) enterSection(next)
  }
  // UNIQUE NAME or RESALE NAME as the player picks it.
  const pickNameTab = (tab: ShopNamesTab): void => {
    picks.current += 1
    setNameTab(tab)
  }
  // As on the web Shop, both rows lead to the catalogue as it opens (its items grid, `/items`): on sale and
  // newest first, New's own order. No status is picked for the player, so a search still widens to all.
  // The campaign's call to action and its row's View All: the catalogue, scoped to the campaign's collections. A row of
  // emotes only opens on Emotes, where its items are; any other on Wearables.
  const campaignSection: Catalogue = campaignRail.data != null && campaignRail.data.length > 0 && campaignRail.data.every((i) => i.category === 'emote') ? 'emotes' : 'wearables'
  const openCampaign = (): void => {
    if (campaignScope.length === 0) return
    enterSection(campaignSection)
    // The scope opens on its own: a search left in the field would read as filtering it while it does not.
    setDraft('')
    setFilters({ ...defaultFilters(KIND[campaignSection]), contracts: campaignScope })
  }
  const art = campaign != null ? campaignArt(campaign, 'en') : null
  const image = (hash: string): string => shopClient().campaigns.imageUrl(hash)
  const homeCampaign =
    campaign != null
      ? {
          banner:
            art != null && campaign.banner != null ? (
              <CampaignBanner
                variant="inWorld"
                art={{ desktop: image(art.desktop), inWorld: image(art.inWorld) }}
                alt={campaignText(campaign.banner.alt, 'en')}
                ctaSide={campaign.banner.ctaSide}
                background={campaign.banner.background ?? undefined}
                // In-world, the call to action opens the campaign's scope: only an `event` target leads there, and with
                // no collections to scope there is nowhere to lead.
                cta={
                  campaign.banner.cta?.target === 'event' && campaignScope.length > 0
                    ? { label: campaignText(campaign.banner.cta.label, 'en'), onPress: openCampaign }
                    : undefined
                }
              />
            ) : null,
          title: campaignName,
          row: { items: campaignRail.data, pending: campaignRail.data == null && (!flagsKnown || campaignRail.fetchStatus === 'fetching'), error: campaignRail.isError },
          onViewAll: campaignScope.length > 0 ? openCampaign : undefined,
          onRetry: () => void campaignRail.refetch()
        }
      : undefined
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
  /**
   * Whether `name` may be bought now (no Ethereum NAME purchase of this buyer's holding it, in a journal read fresh), and
   * else the reason, shown; a held one reopens in the shell.
   */
  const nameClear = async (name: string, session: typeof nameClaimSession.current, input?: PressedWith): Promise<boolean> => {
    if (nameClaimSession.current !== session) return false
    const status = session.buyer === undefined ? 'unreadable' : await nameFallbackStatus(session.buyer, name, observedNames)
    if (nameClaimSession.current !== session) return false
    if (status === 'clear' || status === 'retry') return true
    if (status === 'held') {
      // Reopens the existing operation in the shell even when new sends are off.
      void purchase.buyName(name, 'live', input)
    }
    const message = status === 'held' ? 'Your Ethereum NAME purchase is still open. Check its status in the Shop.'
      : status === 'damaged' ? 'An Ethereum NAME checkout record is damaged. Keep this browser’s data and contact support before starting another checkout.'
      : status === 'registered' ? 'This NAME was registered to your address.'
      : 'Refresh the Explorer to check your Ethereum NAME purchases before continuing.'
    showToast(message)
    return false
  }
  /** `name` bought with Credits: their simulation where this build has one, else the web Shop. */
  const buyNameWithCredits = async (name: string, input: PressedWith | undefined, session: typeof nameClaimSession.current): Promise<void> => {
    if (nameClaimSession.current !== session) return
    const clear = (): Promise<boolean> => nameClear(name, session, input)
    if (capabilities?.namesMode === 'simulation') {
      const opening = await purchase.buyName(name, 'simulation', input)
      if (opening !== 'unavailable' || !await clear()) return
    }
    if (nameClaimSession.current !== session) return
    // An ended Ethereum checkout of this NAME the buyer allowed on the web: still checkable here, by its ID.
    const earlier = session.buyer === undefined ? undefined : observedNames.retryFor(session.buyer, name)
    if (!earlier) {
      await openWebShop(webNameUrl(name), 'Shop', clear)
      return
    }
    const url = webNameUrl(name)
    const choice = await askShop(
      'You will be redirected to the web Shop',
      <>
        Your earlier Ethereum checkout of this NAME is still followed in the Explorer. Continuing will open the link in your browser.
        <br />
        <span className={styles.link}>{url.split('?')[0]}</span>
      </>,
      [
        { id: 'cancel', label: 'CANCEL' },
        { id: 'check', label: 'CHECK EARLIER REQUEST' },
        { id: 'confirm', label: 'CONTINUE' }
      ]
    )
    if (choice === 'check') void purchase.buyName(name, 'live', input, { operation: earlier })
    else if (choice === 'confirm' && await clear()) window.open(url, '_blank', 'noopener')
  }
  const claimName = (input: PressedWith): void => {
    const name = nameDraft
    if (!inShell) { void openWebShop(webNameUrl(name)); return }
    const session = nameClaimSession.current
    void (async () => {
      if (!await nameClear(name, session, input)) return
      // A wallet that can pay a NAME with Ethereum MANA: the shell offers Choose your payment method where that MANA pays
      // it, and answers `credits` where it doesn't. Not for a NAME whose web retry the buyer already allowed: that one
      // goes to its own choice (the web, or checking the earlier request).
      const retrying = session.buyer != null && observedNames.retryFor(session.buyer, name) !== undefined
      if (capabilities?.nameEthereumMana && !retrying) {
        // Claims of an earlier sign-in or Shop opening can no longer continue.
        for (const [id, asked] of nameClaims.current) if (asked.session !== nameClaimSession.current) nameClaims.current.delete(id)
        const claim = crypto.randomUUID()
        nameClaims.current.set(claim, { name: name.toLowerCase(), session })
        let answered: { buyer: string | null; claim?: string } | undefined
        const opening = await purchase.buyName(name, 'live', input, {
          claim, onAnswer: (answer) => { answered = { buyer: answer.buyer, claim: answer.name !== undefined ? answer.claim : undefined } }
        })
        // Opened: its Credits pick, if any, arrives with the claim. No answer (a timeout, or no definite one): the review
        // may still be open in the shell, so nothing else starts; a hand-off from it still finds this claim.
        if (opening === 'opened') return
        if (opening === 'unavailable') {
          // Said only while the claim still waits: a hand-off that already arrived took it.
          if (nameClaims.current.has(claim) && nameClaimSession.current === session) showToast('We couldn’t open this NAME’s checkout. Try again in a moment.')
          return
        }
        if (opening === 'busy') {
          nameClaims.current.delete(claim)
          return
        }
        // Credits: this claim, through the same check as its event (for the buyer who asked, while on screen), so the
        // answer and the event continue once between them; an answer for another claim continues nothing.
        const asked = answered?.claim === claim ? takeNameClaim(claim, name, answered.buyer) : null
        if (asked) await buyNameWithCredits(name, input, asked.session)
        return
      }
      await buyNameWithCredits(name, input, session)
    })()
  }
  const makeNameOffer = (): void => void openWebShop(webNameOfferUrl(nameDraft), 'Marketplace')
  // A LAND is bought on its page on the web Shop, in MANA, once the player agrees to leave (Figma SHOP LAND).
  const openLand = (land: ShopLand): Promise<void> =>
    openWebShop(webTokenUrl(land.contract, land.tokenId), 'Shop', undefined, {
      title: 'You’ll Be Redirected to Your Browser',
      // LAND with no open sale order (listed For Rent, not for sale) is only viewed there
      body: land.priceWei != null ? 'LAND purchases require MANA and can only be completed in the web Shop.' : 'This LAND opens on its page in the web Shop.'
    })
  // JUMP IN on a LAND card: the player goes to its parcel and the Shop closes behind them. Over the lobby the pick closes
  // every page itself ('lobby'), and a refused one leaves the Shop open (the lobby says why).
  const jumpToLand = (land: ShopLand): void => {
    if (land.parcel == null || jumpIn == null) return
    if (jumpIn(land.parcel.x, land.parcel.y) === 'sent' && shop.open) shop.toggle()
  }
  // A NAME on resale is bought on its page on the web Marketplace.
  const openNameResale = (resale: NameResale): void => void openWebShop(webTokenUrl(resale.contract, resale.tokenId), 'Marketplace')

  const p = profile.data
  const sortLabel = CATALOGUE_SORTS.find((s) => s.id === filters.sort)?.label ?? CATALOGUE_SORTS[0].label
  // The search box's prompt in each section it searches; none where there is nothing it could search: Favourites, and
  // Names without RESALE NAME.
  const searchPlaceholder: string | null =
    section === 'names' ? (marketplaceFlag ? 'Search NAMEs' : null) : section === 'lands' ? 'Search LAND' : section === 'favourites' ? null : 'Search'
  // A new page or filter set shows the last rows, dimmed, until it answers.
  const stale = grid.isPlaceholderData
  // Only a narrowed feed has somewhere wider to go. The status counts as it reads: "On sale" picked by hand
  // is the default, not a narrowing (exploring would land on the same page).
  const narrowed =
    JSON.stringify({ ...filters, sort: 'newest', status: statusOf(filters) }) !== JSON.stringify({ ...defaultFilters(kind), status: statusOf(defaultFilters(kind)) })
  const categories = categoriesFor(kind)
  // The selected item's panel, in whichever section listed it. Its heart waits for the saved ids, so it never turns the
  // wrong way.
  const shownSaved = shown != null && isSaved(favouriteIds.data, shown)
  const itemPanel =
    shown != null ? (
      <SelectedItemPanel
        key={listingKey(shown)}
        item={shown}
        showMana={showMana}
        onClose={closePanel}
        onOpenOnWeb={() => void openOnWeb(shown)}
        onBuy={pricing === listingKey(shown) ? undefined : (input) => buy(shown, input)}
        onAddToCart={pricing === listingKey(shown) ? undefined : addToCart(shown)}
        saved={shownSaved}
        onSave={favouriteIds.data != null ? toggleFavourite(shown, shownSaved) : undefined}
      />
    ) : null
  // The picked NAME on resale, beside its grid as an item's panel: its art, its Ethereum MANA price, and BUY RESALE to
  // its page on the Marketplace. A NAME has no creator, rarity or heart.
  const resalePanel =
    resaleShown != null ? (
      <ShopItemPanel
        key={`${resaleShown.contract}:${resaleShown.tokenId}`}
        name={resaleShown.name}
        art={<ShopNameTile label={`${resaleShown.name}.dcl.eth`} className={styles.resaleArt} />}
        rarity="base"
        tag="Decentraland Name"
        icon={<MaskIcon src={namesIcon} size={28} />}
        price={resaleShown.priceWei != null ? { kind: 'mana', mana: resaleShown.priceWei, reasons: [] } : { kind: 'notForSale' }}
        network="ethereum"
        favourite={false}
        onClose={() => setResalePicked(null)}
        // BUY RESALE only for a NAME with an open order (On Sale off lists the others too)
        onOpenOnWeb={resaleShown.priceWei != null ? () => openNameResale(resaleShown) : undefined}
      />
    ) : null
  const shell = (body: React.ReactNode): React.JSX.Element =>
    modal ? (
      <BackpackModal label="Shop" size="wide" onClose={shop.toggle}>
        {body}
      </BackpackModal>
    ) : (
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
        {body}
      </MainMenuShell>
    )
  return shell(
      <div className={modal ? `${styles.page} ${styles.inModal}` : styles.page} data-theme={holidays ? 'holidays' : undefined}>
        <div ref={backdrop} className={`${styles.backdrop} ${avatarShown ? '' : styles.landBackdrop} ${noEngine || !avatarShown || (modal && !previewReady) ? '' : styles.cutout}`.trim()} aria-hidden="true" />
        {holidays && (
          <div className={styles.snow}>
            <Snowfall depth="back" area="parent" />
          </div>
        )}
        {modal && <div ref={engineClip} className={styles.engineClip} aria-hidden="true" />}
        <header className={styles.head}>
          <h1 className={styles.title}>Shop</h1>
          <Tabs variant="shop" items={marketplaceFlag ? SECTIONS : SECTIONS_WITHOUT_LANDS} value={section} onChange={pickSection} aria-label="Shop sections" />
          <div className={styles.tools}>
            {/* A running campaign's scope, first of the tools: Wearables and Emotes show only its collections while
                it is on, and keep it between them. A NAME or a LAND is in no campaign. */}
            {isCatalogue(section) && campaignScope.length > 0 && (
              <Switch
                appearance="hud"
                className={`${styles.campaignToggle} ${campaign?.theme === 'holidays' ? styles.campaignToggleHolidays : ''}`.trim()}
                label={campaignName || 'Campaign'}
                // Read as what it does, a scope over the whole Shop, the campaign's name kept as its visible label.
                aria-label={`Show only ${campaignName || 'Campaign'}`}
                checked={filters.contracts.length > 0}
                onCheckedChange={(on) => patch({ contracts: on ? campaignScope : [] })}
              />
            )}
            {/* Filters and Sort are the catalogue's: its rarities, prices and orders mean nothing to a NAME or a LAND. */}
            {isCatalogue(section) && (
            <>
                <div className={styles.menuWrap}>
                  <Button appearance="hud" variant="light" className={styles.toolBtn} aria-expanded={menu === 'filters'} onClick={() => setMenu((m) => (m === 'filters' ? null : 'filters'))}>
                    <MaskIcon src={filterIcon} size={24} />
                    Filters
                    <ChevronDown size={18} />
                  </Button>
                  {menu === 'filters' && (
                    <ShopFilters className={styles.menu} filters={{ ...filters, status: statusOf(filters) }} onChange={patch} onClose={() => setMenu(null)} showDeals={creatorSales} showSmart={kind === 'wearable'} showStatus={filters.contracts.length === 0} />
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
            )}
            {/* LAND and RESALE NAME filter by their own browse's filters (their FILTERS popovers). */}
            {(section === 'lands' || (section === 'names' && namesTab === 'resale')) && (
              <div className={styles.menuWrap}>
                <Button appearance="hud" variant="light" className={styles.toolBtn} aria-expanded={menu === 'filters'} onClick={() => setMenu((m) => (m === 'filters' ? null : 'filters'))}>
                  <MaskIcon src={filterIcon} size={24} />
                  Filters
                  <ChevronDown size={18} />
                </Button>
                {menu === 'filters' &&
                  (section === 'lands' ? (
                    <LandFilterMenu
                      className={styles.menu}
                      filters={landFilters}
                      onChange={(change) => {
                        setLandFilters((f) => ({ ...f, ...change }))
                        setLandsPage(0)
                      }}
                      onClose={() => setMenu(null)}
                    />
                  ) : (
                    <NameFilterMenu
                      className={styles.menu}
                      filters={nameFilters}
                      onChange={(change) => {
                        setNameFilters((f) => ({ ...f, ...change }))
                        setResalePage(0)
                      }}
                      onClose={() => setMenu(null)}
                    />
                  ))}
              </div>
            )}
            {searchPlaceholder != null &&
              (isCatalogue(section) || section === 'all' ? (
                <InWorldSearch
                  className={styles.searchWrap}
                  value={draft}
                  onChange={typeSearch}
                  placeholder={searchPlaceholder}
                  onPickItem={pickSuggestion}
                  // The grid's count once it answers this very text, in this section with its filters, as "Results for" says.
                  resultsCount={isCatalogue(section) && filters.search !== '' && filters.search === draft.trim().toLowerCase() && grid.data != null && !stale ? total : null}
                />
              ) : (
                <div className={styles.searchWrap}>
                  <SearchField variant="light" value={draft} onChange={typeSearch} placeholder={searchPlaceholder} />
                </div>
              ))}
            {credits != null && <CreditsPill credits={credits} onBuy={buyCredits && ((e) => buyCredits(pressedWith(e)))} />}
            {/* The MANA that pays for what the section sells: Ethereum's beside NAMEs and LAND, priced in it, once the buyer's
                wallet is read there (shown as any balance is: none under a hundredth); Polygon's elsewhere, and where no
                Ethereum balance was read. One MANA pill, so the header still fits the lobby's modal. */}
            {(section === 'names' || section === 'lands') && ethereumMana.read ? (
              ethereumMana.mana != null && <ManaPill mana={ethereumMana.mana} network="ethereum" />
            ) : (
              mana != null && <ManaPill mana={mana} />
            )}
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
          {holidays && <HolidayLights />}
        </header>
        {/* Mounted while the page is, so a screen reader announces the toast as it lands in it. */}
        <div className={styles.toast} role="status" aria-live="polite">
          {toast > 0 && <ShopCartToast key={toast}>1 Item Added to Cart</ShopCartToast>}
        </div>

        <div className={styles.stage}>
          {/* The engine draws the avatar preview here, seen through the backdrop's hole; gone (its region cleared), it draws none. */}
          {avatarShown && (
            <div className={styles.preview}>
              <EngineViewport region="avatarPreview" report={setEngineViewport} clip={modal ? engineClip : undefined} />
              {/* Drag to turn the avatar, the wheel to zoom: wherever an engine draws it. */}
              {!noEngine && (
                <AvatarDragSurface
                  onRotate={rotate}
                  onZoom={zoom}
                />
              )}
            </div>
          )}
          {playing != null && (
            // The design's EMOTE controls, over the avatar while an emote plays.
            <EmoteControls className={styles.emoteControls} onStop={stopEmote} />
          )}
          {grid.isPending && isCatalogue(section) && (
            <div className={styles.avatarLoading} role="status" aria-label="Loading the avatar">
              <Spinner variant="thick" size={64} />
            </div>
          )}
          <section className={`${styles.content} ${avatarShown ? '' : styles.contentWide}`.trim()} aria-label={SECTION_LABELS[section]}>
            {section === 'names' ? (
              <ShopNames
                fit={modal}
                tab={namesTab}
                onTab={pickNameTab}
                resale={
                  marketplaceFlag ? (
                  <SectionBody scroller={resaleScroller} panel={resalePanel}>
                    {resales.isPending ? (
                      <GridSkeleton className={styles.nameGrid} columns={NAME_COLUMNS} label="Loading the NAMEs on resale" />
                    ) : resales.isError && resales.data == null ? (
                      <LoadError title="Couldn't load the NAMEs on resale" onRetry={() => void resales.refetch()} />
                    ) : resales.data.total === 0 ? (
                      filters.search !== '' ? (
                        <EmptyState
                          variant="inline"
                          title={nameFiltered ? `No NAMEs match “${filters.search}” with these filters` : `No NAMEs on resale match “${filters.search}”`}
                          subtitle={nameFiltered ? 'Try another search or other filters.' : 'Try another search.'}
                        />
                      ) : (
                        nameFiltered ? (
                          <EmptyState variant="inline" title="No NAMEs match these filters" subtitle="Try other filters." />
                        ) : (
                          <EmptyState variant="inline" title="No NAMEs on resale right now" subtitle="Check back soon." />
                        )
                      )
                    ) : (
                      <>
                        <CardGrid className={styles.nameGrid} columns={NAME_COLUMNS} stale={resales.isPlaceholderData}>
                          {resales.data.items.map((r) => (
                            <ShopNameCard
                              key={`${r.contract}:${r.tokenId}`}
                              name={r.name}
                              price={r.priceWei != null ? <PriceTag price={{ kind: 'mana', mana: r.priceWei, reasons: [] }} network="ethereum" /> : undefined}
                              selected={resaleShown?.contract === r.contract && resaleShown.tokenId === r.tokenId}
                              // The last page's cards, still on screen while the next one loads, can't be picked: the pick
                              // would go as soon as that page answers.
                              disabled={resales.isPlaceholderData}
                              onSelect={() => setResalePicked(r)}
                            />
                          ))}
                        </CardGrid>
                        <Pager variant="shop" className={styles.pager} page={resalePage} count={resalePageCount(resales.data.total)} onChange={setResalePage} />
                      </>
                    )}
                  </SectionBody>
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
              <div className={`${styles.body} ${selected != null ? styles.withPanel : ''}`.trim()}>
                <div className={styles.scrollWrap}>
                <div ref={homeScroller} className={styles.scroller}>
                  <ShopHome
                    campaign={homeCampaign}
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
                        selected={selected != null && sameListing(selected, item)}
                        triedOn={item.category === 'emote' ? playing === listingKey(item) : tryingOn === listingKey(item)}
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
                {itemPanel}
              </div>
            ) : section === 'lands' ? (
              <SectionBody scroller={landsScroller}>
                {lands.isPending ? (
                  <GridSkeleton label="Loading the LAND on sale" className={styles.landGrid} columns={null} />
                ) : lands.isError && lands.data == null ? (
                  <LoadError title="Couldn't load the LAND on sale" onRetry={() => void lands.refetch()} />
                ) : lands.data.total === 0 ? (
                  filters.search !== '' ? (
                    <EmptyState
                      variant="inline"
                      title={landFiltered ? `No LAND matches “${filters.search}” with these filters` : `No LAND on sale matches “${filters.search}”`}
                      subtitle={landFiltered ? 'Try another search or other filters.' : 'Try another search.'}
                    />
                  ) : (
                    landFiltered ? (
                      <EmptyState variant="inline" title="No LAND matches these filters" subtitle="Try other filters." />
                    ) : (
                      <EmptyState variant="inline" title="No LAND on sale right now" subtitle="Check back soon." />
                    )
                  )
                ) : (
                  <>
                    <CardGrid stale={lands.isPlaceholderData} className={styles.landGrid} columns={null}>
                      {lands.data.lands.map((land) => (
                        <LandCard
                          key={`${land.contract}:${land.tokenId}`}
                          land={land}
                          onSelect={() => void openLand(land)}
                          onJumpIn={land.parcel != null && jumpIn != null ? () => jumpToLand(land) : undefined}
                        />
                      ))}
                    </CardGrid>
                    <Pager variant="shop" className={styles.pager} page={landsPage} count={landPageCount(lands.data.total)} onChange={setLandsPage} />
                  </>
                )}
              </SectionBody>
            ) : section === 'favourites' ? (
              <>
                <h2 className={styles.sectionTitle}>
                  Favourites
                  {/* The space keeps the title and its count two words when read; the flex gap spaces them on screen. */}
                  {favouriteIds.data != null && (
                    <>
                      {' '}
                      <span className={styles.sectionCount}>({favouriteIds.data.length})</span>
                    </>
                  )}
                </h2>
                <SectionBody scroller={favouritesScroller} panel={itemPanel}>
                  {loginAddress == null ? (
                    // No login to read favourites for (none yet, or signed out): nothing loads until there is one.
                    <EmptyState
                      size="lg"
                      iconWash
                      icon={<GeneralFavorites size={48} />}
                      title="Sign in to see your favourites"
                      subtitle="The items you save show here once you're signed in."
                      actions={[{ label: 'EXPLORE THE SHOP', onClick: () => enterSection('all') }]}
                    />
                  ) : favouriteIds.isError || (favourites.isError && favourites.data == null) ? (
                    <LoadError title="Couldn't load your favourites" onRetry={() => void (favouriteIds.isError ? favouriteIds.refetch() : favourites.refetch())} />
                  ) : favouriteIds.data != null && favouriteIds.data.length === 0 ? (
                    <EmptyState
                      size="lg"
                      iconWash
                      icon={<GeneralFavorites size={48} />}
                      title="Nothing saved yet"
                      subtitle="Tap the heart on any item to save it here and find it later."
                      actions={[{ label: 'EXPLORE THE SHOP', onClick: () => enterSection('all') }]}
                    />
                  ) : favouriteIds.data == null || favourites.data == null || (favourites.isPlaceholderData && favourites.items.length === 0) ? (
                    // Still loading, or another account's or page's items held while this one loads (none of them saved
                    // here): the skeleton, never "no longer in the Shop" for items that were never read.
                    <GridSkeleton label="Loading your favourites" />
                  ) : (
                    <>
                      {favourites.items.length === 0 ? (
                        <EmptyState variant="inline" title="These items are no longer in the Shop" subtitle="They were saved, but the Shop can't find them anymore." />
                      ) : (
                        <CardGrid stale={favourites.isPlaceholderData}>
                          {favourites.items.map((item) => (
                            <ShopCard
                              key={listingKey(item)}
                              item={item}
                              selected={selected != null && sameListing(selected, item)}
                              triedOn={item.category === 'emote' ? playing === listingKey(item) : tryingOn === listingKey(item)}
                              lookKnown={lookKnown}
                              onSelect={() => select(item)}
                              onTryOn={() => toggleTryOn(item)}
                              onOpenOnWeb={() => void openOnWeb(item)}
                              onBuy={(input) => buy(item, input)}
                              emoteTryOn={emoteTryOn}
                            />
                          ))}
                        </CardGrid>
                      )}
                      {/* The pager whenever the saved items span pages, a page the catalogue knows none of included. */}
                      {favouritesPages > 1 && <Pager variant="shop" className={styles.pager} page={favouritesShown} count={favouritesPages} onChange={setFavouritesPage} />}
                    </>
                  )}
                </SectionBody>
              </>
            ) : (
            <>
            <div className={styles.chips}>
              <div className={styles.categories} role="group" aria-label="Categories">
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
            </div>
            {filters.search !== '' && (
              <div className={styles.results}>
                <button type="button" className={styles.back} aria-label="Exit search" onClick={clearSearch}>
                  <ChevronLeft size={32} />
                </button>
                <span>
                  Results for ‘{filters.search}’{grid.data != null && !stale ? ` (${total})` : ''}
                </span>
              </div>
            )}
            <SectionBody scroller={scroller} panel={itemPanel}>
              {grid.isPending ? (
                <GridSkeleton label="Loading the catalogue" count={18} />
              ) : grid.isError && items.length === 0 ? (
                <LoadError title="Couldn't load the Shop" onRetry={() => void grid.refetch()} />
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
                  <CardGrid stale={stale}>
                    {items.map((item) => (
                      <ShopCard
                        key={listingKey(item)}
                        item={item}
                        selected={selected != null && sameListing(selected, item)}
                        triedOn={item.category === 'emote' ? playing === listingKey(item) : tryingOn === listingKey(item)}
                        lookKnown={lookKnown}
                        onSelect={() => select(item)}
                        onTryOn={() => toggleTryOn(item)}
                        onOpenOnWeb={() => void openOnWeb(item)}
                        onBuy={(input) => buy(item, input)}
                        emoteTryOn={emoteTryOn}
                      />
                    ))}
                  </CardGrid>
                  <Pager variant="shop" className={styles.pager} page={page} count={pageCount(total)} onChange={setPage} />
                </>
              )}
            </SectionBody>
            </>
            )}
          </section>
        </div>
        {holidays && (
          <div className={`${styles.snow} ${styles.snowFront}`}>
            <Snowfall depth="front" area="parent" />
          </div>
        )}
      </div>
  )
}

/**
 * A section's scrolling body, as every paged section draws it: the scroller (its thumb beside it), holding the section's
 * state or its grid and pager, and the item panel at its right while one is open.
 */
function SectionBody({ scroller, panel, children }: { scroller: React.RefObject<HTMLDivElement | null>; panel?: React.ReactNode; children: React.ReactNode }): React.JSX.Element {
  // The grids size their columns by the scroller's width with no panel open, which the sizer keeps whether one is open
  // or not (cardColumns.ts).
  const sizer = useRef<HTMLDivElement>(null)
  const closedWidth = useClosedWidth(sizer)
  return (
    <div className={`${styles.body} ${panel != null ? styles.withPanel : ''}`.trim()}>
      <div ref={sizer} className={styles.closedWidth} aria-hidden />
      <div className={styles.scrollWrap}>
        <div ref={scroller} className={styles.scroller}>
          <ClosedWidth.Provider value={closedWidth}>{children}</ClosedWidth.Provider>
        </div>
        <ScrollThumb target={scroller} length={THUMB_LENGTH} className={styles.thumb} />
      </div>
      {panel}
    </div>
  )
}

/** The grids' columns, as InWorldShop.module.css draws them: the catalogue's cards at least 187px wide and 32px apart (the
 *  design's Shop grid, six to the row), RESALE NAME's at least 197px and 20px apart. Null is a grid the CSS alone lays
 *  out (Lands', whose columns follow the row's current width). */
const CARD_COLUMNS: CardColumns = { min: 187, gap: 32 }
const NAME_COLUMNS: CardColumns = { min: 197, gap: 20 }

/** A grid's placeholder cards while its first page loads. */
function GridSkeleton({ label, count = 12, className = styles.grid, columns = CARD_COLUMNS }: { label: string; count?: number; className?: string; columns?: CardColumns | null }): React.JSX.Element {
  const style = useCardColumns(columns)
  return (
    <div className={className} style={style} role="status" aria-label={label}>
      {Array.from({ length: count }, (_, i) => (
        <ShopCardSkeleton key={i} />
      ))}
    </div>
  )
}

/** A read that failed with nothing to show: what couldn't load, and Retry. The server's own message means nothing to a buyer. */
function LoadError({ title, onRetry }: { title: string; onRetry: () => void }): React.JSX.Element {
  return <EmptyState variant="inline" tone="error" title={title} subtitle="Please try again in a moment." actions={[{ label: 'Retry', onClick: onRetry }]} />
}

/** A page of cards, dimmed and busy while the next page loads in its place. */
function CardGrid({ stale, className = styles.grid, columns = CARD_COLUMNS, children }: { stale: boolean; className?: string; columns?: CardColumns | null; children: React.ReactNode }): React.JSX.Element {
  const style = useCardColumns(columns)
  return (
    <div className={`${className} ${stale ? styles.stale : ''}`.trim()} style={style} aria-busy={stale}>
      {children}
    </div>
  )
}

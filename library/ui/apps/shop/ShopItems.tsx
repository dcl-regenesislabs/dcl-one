// The page's cards and item panel: the public ShopCard and the Shop UI (./ui) fed from the HUD — the creator's profile, the item's
// entity (description, hides), its price as the web Shop's card rule sets it and its category glyph.

import { useEffect, useReducer, useState } from 'react'
import { cardPrice, type CardPrice } from '@shop/discovery/cardPrice'
import { catalogNetwork, type CatalogItem } from '@shop/discovery/lib/catalogItem'
import { MAX_SUPPLY } from '@shop/discovery/lib/rarity'
import { isSaleActive, saleDiscountPct } from '@shop/discovery/lib/sale'
import { parseManaWei } from '@shop/model/money'
import { SIGNED_OUT } from '@shop/model/settlement'
import { GeneralMapPin, MaskIcon, ShopCard as CatalogueCard } from '@dcl/one-ui'
import { shortAddr, userColor } from '@explorer-core/lib/identity'
import emotesIcon from '@hud/assets/backpack/icon-emotes.webp'
import { CategoryIcon } from '@hud/features/backpack/categoryIcons'
import { useProfile } from '@hud/features/session/profileStore'
import { useItemEntity } from './itemEntity'
import type { ShopLand } from './landsQuery'
import { tryOnUrn, webShopUrl } from './itemLinks'
import { buyableInWorld, PriceTag, ShopCardActions, ShopItemPanel, ShopLandActions, type PressedWith } from './ui'
import styles from './ShopItems.module.css'

const CATEGORY_NAMES: Record<string, string> = { hands_wear: 'Handwear', body_shape: 'Body shape', upper_body: 'Upper body', lower_body: 'Lower body', top_head: 'Top head', facial_hair: 'Facial hair' }
const categoryName = (c: string): string => CATEGORY_NAMES[c] ?? c.replace(/[_-]+/g, ' ')

/** The network an item's MANA price is in, for its MANA mark: Ethereum for an Ethereum item, Polygon otherwise. */
function manaNetwork(item: CatalogItem): 'ethereum' | 'polygon' {
  return catalogNetwork(item) === 'ETHEREUM' ? 'ethereum' : 'polygon'
}

/**
 * An item's price as its card and panel show it, and its sale's tag ("-20%"). A creator's sale shows its price before it,
 * struck through, and its tag only while it runs. Once it has ended (or for an end that is no time), the item costs its
 * price before the sale again, which is shown alone, as the feed itself prices a sale it doesn't apply (discovery/api's
 * `withoutSale`). It is judged by the clock at each render, and a sale still running is redrawn at its end, whichever end
 * the latest read of the item gave.
 */
export function useShownPrice(item: CatalogItem): { price: CardPrice; tag?: string } {
  const price = cardPrice(item, SIGNED_OUT)
  const [tick, redraw] = useReducer((n: number) => n + 1, 0)
  const resale = item.tokenId != null || item.listingType === 'secondary'
  const sale = price.kind === 'credits' && price.compareAt != null && !resale ? { priceCredits: price.credits, compareAtCredits: price.compareAt, saleEndsAt: item.saleEndsAt } : null
  const end = item.saleEndsAt
  // An end that is no time at all (a malformed feed) is no sale: kept, it would pass the expiry check and redraw forever.
  const live = sale != null && (end == null || Number.isFinite(end)) && isSaleActive(sale, Date.now())
  useEffect(() => {
    if (!live || end == null) return
    const left = end - Date.now()
    // Ended between the render and now: drawn again without it.
    if (!(left > 0)) {
      redraw()
      return
    }
    // setTimeout runs at once past 2^31-1 ms (24.8 days): a later end is looked at again then (`tick`).
    const timer = setTimeout(redraw, Math.min(left + 50, 2_147_000_000))
    return () => clearTimeout(timer)
  }, [live, end, tick])
  if (price.kind !== 'credits' || price.compareAt == null) return { price }
  // A resale has no creator's sale: its price stands.
  if (resale) return { price: { ...price, compareAt: null } }
  if (!live) return { price: { ...price, credits: price.compareAt, compareAt: null } }
  return { price, tag: `-${saleDiscountPct(price.compareAt, price.credits)}%` }
}

/** An item's category glyph: the emote mark, or its wearable category's. */
function itemIcon(item: CatalogItem, size: number): React.ReactNode {
  if (item.category === 'emote') return <MaskIcon src={emotesIcon} size={size} />
  const category = item.wearableCategory ?? item.category
  return category ? <CategoryIcon category={category} size={size} /> : undefined
}

export function ShopCard({
  item,
  selected,
  triedOn,
  lookKnown,
  onSelect,
  onTryOn,
  onOpenOnWeb,
  onBuy,
  emoteTryOn = false
}: {
  item: CatalogItem
  selected: boolean
  triedOn: boolean
  lookKnown: boolean
  onSelect: () => void
  onTryOn: () => void
  onOpenOnWeb: () => void
  /** BUY: buys the item (the shell's purchase dialog). */
  onBuy: (input: PressedWith) => void
  /** Whether an emote can be tried on (InWorldShop's emoteTryOn). */
  emoteTryOn?: boolean
}): React.JSX.Element {
  const creator = useProfile(item.creator)
  const creatorName = creator?.name || shortAddr(item.creator)
  // Priced signed out: credits for primary sales, MANA for resales. The HUD's identity doesn't say how the
  // buyer signed in (features/auth/sso.ts forwards it whatever the method), so a web3 buyer's extra MANA
  // price waits for the Buy flow's wallet bridge, which knows.
  const { price, tag } = useShownPrice(item)
  const emote = item.category === 'emote'
  return (
    <CatalogueCard
      name={item.name}
      image={item.thumbnail}
      rarity={item.rarity ?? 'base'}
      creator={{ name: creatorName, picture: creator?.picture }}
      price={<PriceTag price={price} size={16} network={manaNetwork(item)} />}
      // Not for sale, sold out or unpriced: a status, not an amount (MANA at checkout keeps its mark, as an amount does).
      priceStatus={price.kind === 'notForSale' || price.kind === 'soldOut' || price.kind === 'creditsUnavailable'}
      discount={tag}
      // The design's large flap (explorer-shop-card), its glyph 26px.
      categoryIcon={item.category === 'emote' || item.wearableCategory != null ? itemIcon(item, 26) : undefined}
      flapSize="large"
      // The ring and aria-pressed are the panel's selection alone: a wearable tried on and an emote playing can both be on
      // while one card is open. Being tried on shows in the action (TAKE OFF, STOP).
      selected={selected}
      onSelect={onSelect}
      actions={
        <ShopCardActions
          tryOn={
            tryOnUrn(item) == null || (emote && !emoteTryOn)
              ? undefined
              : {
                  label: triedOn ? (emote ? 'STOP' : 'TAKE OFF') : 'TRY ON',
                  // An emote plays over any look; a wearable needs the look it swaps a piece of.
                  disabled: !emote && !lookKnown,
                  title: emote || lookKnown ? undefined : 'Loading your look…',
                  onClick: onTryOn
                }
          }
          buyInWorld={buyableInWorld(price)}
          onBuy={onBuy}
          onView={webShopUrl(item) != null ? onOpenOnWeb : undefined}
        />
      }
    />
  )
}

/**
 * A LAND on sale (Figma explorer-shop-card, type=land): its map filling the thumbnail, a pin in the corner, "Parcel x,y"
 * or the estate's name, its owner and its MANA price, with no rarity tag. On hover JUMP IN (to its parcel) and BUY take
 * the price row's place; selecting it, or BUY, offers its page on the web Shop, where LAND is bought.
 */
export function LandCard({ land, onSelect, onJumpIn }: { land: ShopLand; onSelect: () => void; onJumpIn?: () => void }): React.JSX.Element {
  const owner = useProfile(land.owner)
  return (
    <CatalogueCard
      name={land.name}
      artwork={land.image != null ? <LandMap key={land.image} src={land.image} /> : undefined}
      creator={{ name: owner?.name || shortAddr(land.owner), picture: owner?.picture }}
      price={land.priceWei != null ? <PriceTag price={{ kind: 'mana', mana: land.priceWei, reasons: [] }} size={16} network={land.network} /> : undefined}
      categoryIcon={<GeneralMapPin size={26} aria-hidden="true" />}
      flapSize="large"
      onSelect={onSelect}
      actions={<ShopLandActions onJumpIn={onJumpIn} onBuy={onSelect} onSale={land.priceWei != null} />}
    />
  )
}

/** A LAND's map, edge to edge in the card's thumbnail (the item card's art sits inset; a map has no edge to keep). Gone if it fails. */
function LandMap({ src }: { src: string }): React.JSX.Element | null {
  const [failed, setFailed] = useState(false)
  return failed ? null : <img className={styles.landMap} src={src} alt="" loading="lazy" onError={() => setFailed(true)} />
}

/** A creator's name, from their profile (their short address without one). */
export function CreatorName({ address }: { address: string }): React.JSX.Element {
  const creator = useProfile(address)
  return <>{creator?.name || shortAddr(address)}</>
}

/** An item's category glyph for a cart line (`category`: 'emote' or the wearable's). */
export function categoryGlyph(category: string | undefined, size: number): React.ReactNode {
  if (category === 'emote') return <MaskIcon src={emotesIcon} size={size} />
  return category ? <CategoryIcon category={category} size={size} /> : undefined
}

export function SelectedItemPanel({
  item,
  showMana = false,
  onClose,
  onOpenOnWeb,
  onBuy,
  onAddToCart,
  saved = false,
  onSave
}: {
  item: CatalogItem
  /** The buyer is shown MANA (capabilities' `mana`): the MANA equivalent goes under a credits price. */
  showMana?: boolean
  onClose: () => void
  onOpenOnWeb: () => void
  /** BUY ITEM; absent while its price is still being read. */
  onBuy?: (input: PressedWith) => void
  /** ADD TO CART; absent while the cart can't take it (or nothing is bought here). */
  onAddToCart?: () => void
  /** Whether the item is in the buyer's favourites. */
  saved?: boolean
  /** The heart: saves or removes the item; absent while it can't (its favourites not read yet). */
  onSave?: () => void
}): React.JSX.Element {
  const creator = useProfile(item.creator)
  const entity = useItemEntity(tryOnUrn(item))
  const rarity = item.rarity || 'base'
  const max = MAX_SUPPLY[rarity]
  const creatorName = creator?.name || shortAddr(item.creator)
  const { price, tag } = useShownPrice(item)
  return (
    <ShopItemPanel
      name={item.name}
      thumbnail={item.thumbnail}
      rarity={rarity}
      icon={itemIcon(item, 28)}
      price={price}
      discount={tag}
      network={manaNetwork(item)}
      manaPrice={showMana ? parseManaWei(item.manaWei ?? null) : null}
      stock={item.available != null && max != null ? `${item.available}/${max}` : undefined}
      creator={{ name: creatorName, picture: creator?.picture, color: userColor(item.creator, creatorName, creator?.hasClaimedName) }}
      description={entity.data?.description}
      hides={(entity.data?.hides ?? []).map((h) => ({ key: h, label: categoryName(h), icon: <CategoryIcon category={h} size={16} /> }))}
      onClose={onClose}
      onOpenOnWeb={webShopUrl(item) != null ? onOpenOnWeb : undefined}
      onBuy={onBuy}
      onAddToCart={onAddToCart}
      saved={saved}
      onSave={onSave}
    />
  )
}

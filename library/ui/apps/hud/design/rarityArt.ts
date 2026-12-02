// Rarity background textures for item tiles (cards, slots), keyed by rarity; base is the fallback.
import type { WearableCardRarity as Rarity } from '@dcl/one-ui'
import base from '../assets/backpack/rarity-base.webp'
import common from '../assets/backpack/rarity-common.webp'
import uncommon from '../assets/backpack/rarity-uncommon.webp'
import rare from '../assets/backpack/rarity-rare.webp'
import epic from '../assets/backpack/rarity-epic.webp'
import legendary from '../assets/backpack/rarity-legendary.webp'
import mythic from '../assets/backpack/rarity-mythic.webp'
import unique from '../assets/backpack/rarity-unique.webp'
import exotic from '../assets/backpack/rarity-exotic.webp'

import infoBase from '../assets/backpack/info-base.webp'
import infoCommon from '../assets/backpack/info-common.webp'
import infoUncommon from '../assets/backpack/info-uncommon.webp'
import infoRare from '../assets/backpack/info-rare.webp'
import infoEpic from '../assets/backpack/info-epic.webp'
import infoLegendary from '../assets/backpack/info-legendary.webp'
import infoMythic from '../assets/backpack/info-mythic.webp'
import infoUnique from '../assets/backpack/info-unique.webp'
import infoExotic from '../assets/backpack/info-exotic.webp'
import infoEmpty from '../assets/backpack/info-empty.webp'

const TILE: Record<string, string> = { base, common, uncommon, rare, epic, legendary, mythic, unique, exotic }
const PANEL: Record<string, string> = {
  base: infoBase, common: infoCommon, uncommon: infoUncommon, rare: infoRare, epic: infoEpic,
  legendary: infoLegendary, mythic: infoMythic, unique: infoUnique, exotic: infoExotic
}

/** Detail-panel background for a rarity (a 364px-wide 9-slice: 391px top, 200px bottom); no rarity = the empty panel. */
export function rarityPanel(rarity?: string | null): string {
  if (rarity == null) return infoEmpty
  return PANEL[rarity.toLowerCase()] ?? infoBase
}

// The panels fetched and decoded ahead, held so the browser keeps them: an item's panel art then shows
// with its name and description, not after them on the first item of each rarity.
let preloaded: HTMLImageElement[] | null = null

/** Fetches and decodes every detail-panel background once, ahead of the first item shown on one. */
export function preloadRarityPanels(): void {
  if (preloaded != null || typeof Image !== 'function') return
  preloaded = [infoEmpty, ...Object.values(PANEL)].map((src) => {
    const img = new Image()
    img.src = src
    // a failed fetch or decode only leaves that panel to load when it is first shown
    img.decode?.().catch(() => {})
    return img
  })
}

const RARITIES: readonly Rarity[] = ['base', 'common', 'uncommon', 'rare', 'epic', 'legendary', 'mythic', 'unique', 'exotic']

/** A rarity as a service names it (any case), or base for one it doesn't know. */
export function rarityOf(rarity?: string | null): Rarity {
  const r = (rarity ?? '').toLowerCase()
  return RARITIES.find((x) => x === r) ?? 'base'
}

export function rarityTile(rarity?: string): string {
  return TILE[(rarity ?? '').toLowerCase()] ?? base
}

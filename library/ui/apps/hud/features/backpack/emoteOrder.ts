import type { Emote } from '@explorer-core/engine/protocol'

// The catalyst's order, rarest last: the wearables grid is sorted there with the same ranks.
const RARITIES = ['common', 'uncommon', 'rare', 'epic', 'legendary', 'exotic', 'mythic', 'unique']
const rank = (e: Emote): number => RARITIES.indexOf(e.rarity ?? '')
const byUrn = (a: Emote, b: Emote): number => a.urn.localeCompare(b.urn)
const byName = (a: Emote, b: Emote): number => a.name.localeCompare(b.name) || byUrn(a, b)
const isBase = (e: Emote): boolean => (e.rarity ?? 'base') === 'base'

function newestFirst(a: Emote, b: Emote): number {
  if (a.lastAcquiredAt == null || b.lastAcquiredAt == null) return Number(a.lastAcquiredAt == null) - Number(b.lastAcquiredAt == null) || byUrn(a, b)
  return b.lastAcquiredAt - a.lastAcquiredAt || byUrn(a, b)
}

function oldestFirst(a: Emote, b: Emote): number {
  if (a.firstAcquiredAt == null || b.firstAcquiredAt == null) return Number(b.firstAcquiredAt == null) - Number(a.firstAcquiredAt == null) || byUrn(a, b)
  return a.firstAcquiredAt - b.firstAcquiredAt || byUrn(b, a)
}

/** The emotes grid's order: the owned emotes sorted as the catalyst sorts wearables, then the base
 *  emotes, which have no date or rarity to sort by and so follow the sort only by name. */
export function orderEmotes(list: Emote[], orderBy: 'date' | 'rarity' | 'name', direction: 'asc' | 'desc'): Emote[] {
  const flip = (compare: (a: Emote, b: Emote) => number) => (a: Emote, b: Emote): number => compare(b, a)
  const rarest = (a: Emote, b: Emote): number => rank(b) - rank(a) || byUrn(a, b)
  const owned =
    orderBy === 'date'
      ? direction === 'desc' ? newestFirst : oldestFirst
      : orderBy === 'rarity'
        ? direction === 'desc' ? rarest : flip(rarest)
        : direction === 'asc' ? byName : flip(byName)
  const base = list.filter(isBase)
  if (orderBy === 'name') base.sort(direction === 'asc' ? byName : flip(byName))
  return [...list.filter((e) => !isBase(e)).sort(owned), ...base]
}

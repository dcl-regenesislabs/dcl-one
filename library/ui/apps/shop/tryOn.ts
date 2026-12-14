// What the avatar wears to try a wearable on, wherever it is tried on (the in-world Shop's TRY ON, the purchase
// dialog's avatar): the look off the item's category, and off what would hide it (a skin, a one-piece that hides the
// legs), then the item. Kept on, the tried item would be worn but not seen. "Would hide" as the engine draws it
// (hiddenBy): a category the look forces to show is never hidden, so its hider stays on.

import { hiddenBy } from '@explorer-core/engine/avatarHides'
import type { Wearable } from '@explorer-core/engine/protocol'

type Worn = Pick<Wearable, 'urn' | 'category' | 'hides'>

/** The urns the avatar wears with `urn` (a wearable of `category`) tried on over `worn`. */
export function wornTryingOn(worn: readonly Worn[], forceRender: readonly string[], category: string | null | undefined, urn: string): string[] {
  let look = worn.filter((w) => w.category !== category)
  if (category != null) {
    const forced = [...forceRender]
    // Each pass takes one hider off (it is worn, so the look shrinks), until nothing left hides the category.
    for (let hider = hiddenBy(look, forced).get(category); hider != null; hider = hiddenBy(look, forced).get(category)) {
      const off = hider
      look = look.filter((w) => w.category !== off)
    }
  }
  return [...look.map((w) => w.urn), urn]
}

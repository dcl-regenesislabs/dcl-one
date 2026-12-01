// Opening the Backpack on a tab from a surface that holds no session: a popup's button, a notification's
// click. The app, which holds the Backpack's state, says how once.

export type BackpackTab = 'wearables' | 'emotes'

let opener: ((tab: BackpackTab) => void) | null = null

/** How the Backpack opens on a tab; the app sets it once. */
export function setBackpackOpener(fn: ((tab: BackpackTab) => void) | null): void {
  opener = fn
}

/** Opens the Backpack on `tab`. */
export function openBackpack(tab: BackpackTab): void {
  opener?.(tab)
}

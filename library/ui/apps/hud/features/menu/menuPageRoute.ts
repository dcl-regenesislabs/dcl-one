// What a press of the top navigation's page tabs (MainMenuShell) does, by where the HUD is: over the startup lobby only the
// pages a destination is found in open, LOBBY closes the menus, and the Shop goes where the lobby's own Shop pill takes it.

/** The pages that open over the startup lobby. */
export const STARTUP_LOBBY_PAGES: readonly string[] = ['backpack', 'settings', 'communities', 'map', 'places', 'events', 'shop', 'gallery', 'profile']

/**
 * `toggle`: the page toggles as it does in the world; `closeAll`: every menu closes; `drop`: nothing happens; `webShop`: the
 * web Shop opens in a new tab (over the startup lobby, where this HUD runs no in-world Shop: whereShopOpens).
 */
export type MenuPageRoute = 'toggle' | 'closeAll' | 'drop' | 'webShop'

export function menuPageRoute(phase: string, page: string, inWorldShop: boolean): MenuPageRoute {
  if (phase !== 'lobby') return 'toggle'
  if (page === 'lobby') return 'closeAll'
  if (!STARTUP_LOBBY_PAGES.includes(page)) return 'drop'
  return page === 'shop' && !inWorldShop ? 'webShop' : 'toggle'
}

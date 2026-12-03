// Where the HUD's Shop buttons (the navigation bar's, the lobby's) take the buyer: the in-world Shop where this
// HUD runs it (always, unless `?shop=old`), and in the mock HUD (`?mock=1`: no engine, no session to shop with),
// which draws it on a host without one too, so it can be seen; anywhere else, the web Shop in a new tab.

import { withUtm } from '@explorer-core/lib/utm'
import { IN_WORLD_SHOP, siteUrl } from '@hud-host'

/** Whether the Shop buttons open the in-world Shop here (else the web Shop). */
export const shopInWorld = (): boolean => IN_WORLD_SHOP || new URLSearchParams(location.search).get('mock') === '1'

/** The web Shop, in a new tab. */
export function openWebShop(): void {
  window.open(withUtm(siteUrl('/shop')), '_blank', 'noopener')
}

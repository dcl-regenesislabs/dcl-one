// Shop request: relays a scene's request to open the Shop on a section (`openExplorerUi` with
// `EU_SHOP` or `EU_SHOP_NAMES`) to the React HUD, and the HUD's refusal back. The engine has
// applied its gates. A HUD that opens the Shop says so in its uiFocus report (the bindings
// domain relays it), which is what answers the scene; only a refusal travels here.
//
// Nothing is kept in flight: the engine ends a request no page acted on after a short wait, so a
// page that starts late or reloads has nothing to settle.
// The Shop's name in the uiFocus report is this domain's too: `menuTheEngineKnows` keeps it from an
// engine that predates the stream.
//   from: SystemApi.getShopRequestStream / setShopRequestRefused.
import { BevyApi } from '../bevy-api'
import { relay } from '../system-helpers'
import type { Ctx } from '../bridge'

/** The open menu page as this engine can take it. One without the shop request stream does not know
 *  the Shop as a menu page either and would fail on its name, so it is told no page is open, as it
 *  was before the Shop was reported. */
export function menuTheEngineKnows(menu: string | null): string | null {
  return menu === 'Shop' && BevyApi.getShopRequestStream == null ? null : menu
}

export function registerShopRequest(ctx: Ctx): void {
  const open = BevyApi.getShopRequestStream
  if (open == null) return

  relay('shopRequest', open, (request) => ctx.send({ kind: 'shopRequest', id: request.id, section: request.section }))

  ctx.on('shopRequestRefused', (msg) => {
    BevyApi.setShopRequestRefused?.({ id: msg.id, reason: msg.reason })
  })
}

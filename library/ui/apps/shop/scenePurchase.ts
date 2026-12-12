// A purchase a scene asked for (the engine's item purchase request, library/ui/apps/hud/App.tsx): one
// collection item, bought through the web shell as the in-world Shop's BUY is (./shopProtocol). The shell
// reads the terms and shows its purchase dialog; this only follows the operation to what the scene is told:
// purchased, dismissed or failed. A purchase handed off and still settling is `dismissed`: the scene has no
// later word, and `dismissed` claims nothing about whether the item was bought. A purchase the buyer
// starts again from the dialog (a changed price) is a new operation, and the scene's request ended with
// the first. When the shell answers with an earlier purchase of the item that is still settling, not one
// this request opened, the request is `dismissed` at once: following it would hold every scene's next
// request until that purchase settles, with its view already closed.
// openItemPurchase opens the same dialog for a HUD surface (the passport's BUY), and follows it only to its Go to backpack.

import { onShellMessage, shellRequest } from '@explorer-core/lib/shell'
import { isShellError, ShellError } from '@explorer-core/lib/shellReply'
import type { ItemPurchaseState } from '@explorer-core/engine/generated'
import { LEGACY_SHOP_BUSY_MESSAGE, parseOperationEvent, SHOP_BUSY, SHOP_EVENT, SHOP_METHODS, SHOP_PROTOCOL, type ShopBuyRequest, type ShopOperation, type ShopOperationState } from './shopProtocol'

/** What the scene is told, in the engine's own words for it. */
export type SceneItemOutcome = Extract<ItemPurchaseState, 'purchased' | 'dismissed' | 'failed'>

/** The shell loads its purchase code on the first shop request; give opening the dialog that long. */
export const BUY_TIMEOUT_MS = 30_000
/** The request itself is given longer, so a silent shell is told apart from one that refuses. */
const REQUEST_TIMEOUT_MS = BUY_TIMEOUT_MS + 5_000

/** What the scene is told as an operation reaches `state`; null while its dialog is still deciding. */
export function sceneOutcome(state: ShopOperationState): SceneItemOutcome | null {
  switch (state) {
    case 'succeeded':
      return 'purchased'
    case 'failed':
      return 'failed'
    case 'cancelled':
    case 'pending':
      return 'dismissed'
    default:
      return null
  }
}

/** How this reaches the shell; the tests' own in its place. */
export interface SceneShell {
  request: typeof shellRequest
  listen: typeof onShellMessage
}

/**
 * Opens the shell's purchase dialog for one unit of `item`, paid in Credits, and resolves with how it ended.
 * `failed` when the shell refused to open the dialog: it won't take the item, or another purchase is open.
 * `dismissed` when the shell did not answer in time: it may still open the dialog once it has loaded, and
 * `dismissed` claims nothing about a purchase made there.
 */
export function purchaseSceneItem(item: { contract: string; itemId: string }, shell: SceneShell = { request: shellRequest, listen: onShellMessage }): Promise<SceneItemOutcome> {
  return new Promise((resolve) => {
    // The operation's events can arrive before the answer that names it.
    let operation: string | null = null
    const early: ShopOperation[] = []
    const stop = shell.listen(SHOP_EVENT, (message) => {
      const op = parseOperationEvent(message)
      if (!op) return
      if (operation == null) early.push(op)
      else follow(op)
    })
    // Ends once: the shell can still answer or refuse after the request was given up on.
    let done = false
    const end = (outcome: SceneItemOutcome): void => {
      if (done) return
      done = true
      clearTimeout(silent)
      stop()
      resolve(outcome)
    }
    const silent = setTimeout(() => end('dismissed'), BUY_TIMEOUT_MS)
    const follow = (op: { operation: string; state: ShopOperationState }): void => {
      if (op.operation !== operation) return
      const outcome = sceneOutcome(op.state)
      if (outcome) end(outcome)
    }
    const wanted = { contract: item.contract.toLowerCase(), itemId: item.itemId, quantity: 1 }
    const request: ShopBuyRequest = { v: SHOP_PROTOCOL, items: [wanted], method: 'credits' }
    shell.request<ShopOperation>(SHOP_METHODS.buy, request, REQUEST_TIMEOUT_MS).then(
      (opened) => {
        if (done) return
        const parsed = opened != null && typeof opened === 'object' ? parseOperationEvent({ ...opened, type: SHOP_EVENT }) : null
        if (!parsed) return end('failed')
        // The shell's answer must be a purchase of this item, and nothing else.
        const [line, ...others] = parsed.items
        if (line === undefined || others.length > 0 || line.contract !== wanted.contract || line.itemId !== wanted.itemId) return end('failed')
        // A purchase this request opened starts in review; anything else is an earlier one of the item.
        if (parsed.state !== 'reviewing') return end('dismissed')
        clearTimeout(silent)
        operation = parsed.operation
        for (const op of early) follow(op)
      },
      (e: unknown) => {
        if (done) return
        console.warn('[shop] the purchase a scene asked for could not open', e)
        end('failed')
      }
    )
  })
}

/** How opening a purchase for a HUD surface went: the shell's dialog took it (`opened`), another purchase holds the
 *  dialog (`busy`), or the shell would not take it or did not answer (`unavailable`). */
export type ItemPurchaseOpening = 'opened' | 'busy' | 'unavailable'

/** The operation a HUD surface opened and follows to its Go to backpack, until it opens the next one. */
let followed: { operation: string; stop: () => void } | null = null

/** Whether a HUD surface follows `operation`'s Go to backpack itself (openItemPurchase), so the Shop's page leaves it. */
export function followedByHud(operation: string): boolean {
  return followed?.operation === operation
}

/**
 * Opens the shell's purchase dialog for one unit of `item`, paid in Credits, over whatever the player is looking at (the
 * passport's BUY), as the in-world Shop's BUY opens it. Resolves once the shell answers: the dialog takes it from there.
 * `input` is how BUY was pressed: the dialog rings its first focus only for the keyboard. `onBackpack` runs on the
 * purchase's Go to backpack, which the Shop's page (mounted only once the Shop has opened) then leaves alone.
 */
export async function openItemPurchase(
  item: { contract: string; itemId: string },
  input?: 'pointer' | 'keyboard',
  onBackpack?: () => void,
  shell: SceneShell = { request: shellRequest, listen: onShellMessage }
): Promise<ItemPurchaseOpening> {
  const request: ShopBuyRequest = {
    v: SHOP_PROTOCOL,
    items: [{ contract: item.contract.toLowerCase(), itemId: item.itemId, quantity: 1 }],
    method: 'credits',
    ...(input ? { input } : {})
  }
  try {
    const answer = await shell.request<ShopOperation>(SHOP_METHODS.buy, request, BUY_TIMEOUT_MS)
    if (answer?.v !== SHOP_PROTOCOL) throw new Error(`the shell answered shop protocol ${String(answer?.v)}`)
    if (onBackpack != null && typeof answer.operation === 'string') follow(answer.operation, onBackpack, shell)
    return 'opened'
  } catch (e) {
    // A shell from before coded refusals says busy in words only.
    if (isShellError(e, SHOP_BUSY) || (e instanceof Error && !(e instanceof ShellError) && e.message === LEGACY_SHOP_BUSY_MESSAGE)) return 'busy'
    console.warn('[shop] the purchase could not open', e)
    return 'unavailable'
  }
}

/** Hears `operation`'s Go to backpack once. It stays followed after that, so a later event repeating the step is still
 *  not the Shop's; the next purchase a HUD surface opens takes its place. */
function follow(operation: string, onBackpack: () => void, shell: SceneShell): void {
  followed?.stop()
  const stop = shell.listen(SHOP_EVENT, (message) => {
    const event = parseOperationEvent(message)
    if (event?.operation !== operation || event.next !== 'backpack') return
    stop()
    onBackpack()
  })
  followed = { operation, stop }
}

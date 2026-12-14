// A purchase a scene asked for (the engine's item purchase request, library/ui/apps/hud/App.tsx): one
// collection item, bought through the web shell as the in-world Shop's BUY is (./shopProtocol). The shell
// reads the terms and shows its purchase dialog; this only follows the operation to what the scene is told:
// purchased, dismissed or failed. A purchase handed off and still settling is `dismissed`: the scene has no
// later word, and `dismissed` claims nothing about whether the item was bought. A purchase the buyer
// starts again from the dialog (a changed price) is a new operation, and the scene's request ended with
// the first. When the shell answers with an earlier purchase of the item that is still settling, not one
// this request opened, the request is `dismissed` at once: following it would hold every scene's next
// request until that purchase settles.
// openItemPurchase opens the same dialog for a HUD surface (the passport's BUY), and follows it only to its Go to backpack:
// through a purchase started again from the dialog, and no longer once it ends without that step or the surface goes.
// An earlier purchase holding the item, still settling, which the shell shows again, is `busy`, and the operation the shell
// answers with is followed the same way. For a checkout of several parts, that is the part holding the item, while the
// checkout's Go to backpack is said on its last part, naming all its parts (`parts`): it reaches this surface whichever
// part it follows.

import { onShellMessage, shellRequest } from '@explorer-core/lib/shell'
import { isShellError, ShellError } from '@explorer-core/lib/shellReply'
import type { ItemPurchaseState } from '@explorer-core/engine/generated'
import { LEGACY_SHOP_BUSY_MESSAGE, parseOperationEvent, sameItem, SHOP_BUSY, SHOP_EVENT, SHOP_METHODS, SHOP_PROTOCOL, type ShopBuyRequest, type ShopOperation, type ShopOperationState } from './shopProtocol'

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
 *  dialog or an earlier one holding the item is still settling, shown again (`busy`), or the shell would not take it or
 *  did not answer (`unavailable`). */
export type ItemPurchaseOpening = 'opened' | 'busy' | 'unavailable'

/** The operation a HUD surface opened and follows to its Go to backpack: until it ends without the step, the surface
 *  goes, or the surface opens the next one. `operation` moves to the one that carries the purchase on when it restarts. */
let followed: { operation: string; stop: () => void } | null = null

/** Whether a HUD surface follows `operation`'s Go to backpack itself (openItemPurchase), so the Shop's page leaves it: that
 *  operation's, or, said on a checkout's last part, one of its `parts` (ShopItemOperation.parts). */
export function followedByHud(operation: string, parts?: readonly string[]): boolean {
  return followed != null && (followed.operation === operation || parts?.includes(followed.operation) === true)
}

/**
 * Opens the shell's purchase dialog for one unit of `item`, paid in Credits, over whatever the player is looking at (the
 * passport's BUY), as the in-world Shop's BUY opens it. Resolves once the shell answers: the dialog takes it from there.
 * `input` is how BUY was pressed: the dialog rings its first focus only for the keyboard. `onBackpack` runs on the
 * purchase's Go to backpack, which the Shop's page (mounted only once the Shop has opened) then leaves alone, while
 * `signal` (the surface's life) lasts.
 */
export async function openItemPurchase(
  item: { contract: string; itemId: string },
  input?: 'pointer' | 'keyboard',
  onBackpack?: () => void,
  signal?: AbortSignal,
  shell: SceneShell = { request: shellRequest, listen: onShellMessage }
): Promise<ItemPurchaseOpening> {
  const wanted = { contract: item.contract.toLowerCase(), itemId: item.itemId, quantity: 1 }
  const request: ShopBuyRequest = { v: SHOP_PROTOCOL, items: [wanted], method: 'credits', ...(input ? { input } : {}) }
  try {
    const answer = await shell.request<ShopOperation>(SHOP_METHODS.buy, request, BUY_TIMEOUT_MS)
    const opened = answer != null && typeof answer === 'object' ? parseOperationEvent({ ...answer, type: SHOP_EVENT }) : null
    if (opened == null) throw new Error(`the shell answered no purchase it can read (shop protocol ${String(answer?.v)})`)
    // The shell's answer must hold this item (a NAME's holds no items), as the shell matches it.
    if (!opened.items.some((line) => sameItem(line, wanted))) throw new Error('the shell answered with a purchase of something else')
    if (opened.state === 'reviewing') {
      // A purchase this BUY opened: in review, for the one unit asked, and nothing else.
      const [line, ...others] = opened.items
      if (line === undefined || others.length > 0 || line.quantity !== 1) throw new Error('the shell answered with a purchase of more than the item')
      if (onBackpack != null && signal?.aborted !== true) follow(opened.operation, onBackpack, shell, signal)
      return 'opened'
    }
    // An earlier purchase holding the item, still settling: nothing new opened. The shell shows its dialog again, over this
    // surface, and this follows the operation it answered with, as one this BUY opened: the item alone, a cart bought in
    // one operation, or the part of a checkout of several that holds the item, whose Go to backpack (said on the last part,
    // naming every part) is followed too. One already ended is not on screen, and is not followed.
    if ((opened.state === 'processing' || opened.state === 'pending') && onBackpack != null && signal?.aborted !== true) follow(opened.operation, onBackpack, shell, signal)
    return 'busy'
  } catch (e) {
    // A shell from before coded refusals says busy in words only.
    if (isShellError(e, SHOP_BUSY) || (e instanceof Error && !(e instanceof ShellError) && e.message === LEGACY_SHOP_BUSY_MESSAGE)) return 'busy'
    console.warn('[shop] the purchase could not open', e)
    return 'unavailable'
  }
}

/**
 * Hears `operation`'s Go to backpack once. It stays followed after that, so a later event repeating the step is still not
 * the Shop's; the next purchase a HUD surface opens takes its place. A purchase started again from its dialog is followed
 * on in the operation that carries it on. One that ends without the step (cancelled, or failed, with nothing to carry
 * it on), or a surface gone (`signal`), is no longer followed: its Go to backpack, if any, is the Shop's.
 */
function follow(operation: string, onBackpack: () => void, shell: SceneShell, signal?: AbortSignal): void {
  followed?.stop()
  const own = { operation, stop: (): void => {} }
  const end = (): void => {
    own.stop()
    if (followed === own) followed = null
  }
  const stopListening = shell.listen(SHOP_EVENT, (message) => {
    const event = parseOperationEvent(message)
    if (event == null) return
    // A checkout's Go to backpack, said on its last part, is every part's.
    if (event.next === 'backpack' && (event.operation === own.operation || event.parts?.includes(own.operation) === true)) {
      own.stop()
      onBackpack()
      return
    }
    if (event.operation !== own.operation) return
    if (event.state === 'cancelled' || event.state === 'failed') {
      if (event.name === undefined && event.restartedAs !== undefined) own.operation = event.restartedAs
      else end()
    }
  })
  own.stop = () => {
    stopListening()
    signal?.removeEventListener('abort', end)
  }
  followed = own
  signal?.addEventListener('abort', end, { once: true })
}

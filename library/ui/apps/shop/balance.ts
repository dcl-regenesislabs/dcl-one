// The signed-in account's balance as the web shell reads it (shopProtocol's `shop.balance`): the one read behind
// the Shop page's balance query (./purchaseQuery) and the HUD's Credits (the /play host's `credits`). It is its own
// module so the host can ask for it without loading the Shop page's code.
import { shellRequest } from '@explorer-core/lib/shell'
import { SHOP_METHODS, SHOP_PROTOCOL, type ShopBalance, type ShopBalanceParams, type ShopManaBalance } from './shopProtocol'

/** Reading the balance signs a request in the shell; give it longer than an identity answer. */
const BALANCE_TIMEOUT_MS = 15_000

/**
 * The shell's Credits answer: null where there is no account to read for (signed out, a guest). The Credits alone
 * (ShopBalanceParams' `mana: false`), so it never waits on the chain. Throws when the shell fails or answers in another
 * protocol version, which is no answer this app can read.
 */
export async function readBalance(): Promise<ShopBalance | null> {
  const params: ShopBalanceParams = { mana: false }
  const answer = await shellRequest<ShopBalance | null>(SHOP_METHODS.balance, params, BALANCE_TIMEOUT_MS)
  if (answer != null && answer.v !== SHOP_PROTOCOL) throw new Error('the shell answered shop protocol ' + String(answer.v))
  return answer
}

/**
 * The MANA the Shop's header shows (ShopManaBalance, ShopBalanceParams' `mana: true`), read apart from the Credits: null
 * where there is no account to read for. Throws as readBalance does.
 */
export async function readManaBalance(): Promise<ShopManaBalance | null> {
  const params: ShopBalanceParams = { mana: true }
  const answer = await shellRequest<ShopManaBalance | null>(SHOP_METHODS.balance, params, BALANCE_TIMEOUT_MS)
  if (answer != null && answer.v !== SHOP_PROTOCOL) throw new Error('the shell answered shop protocol ' + String(answer.v))
  return answer
}

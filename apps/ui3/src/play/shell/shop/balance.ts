// The signed-in account's Credits, read by the shell without the Shop's purchase code (./purchase), its dialog or
// the wallet: the answer to `shop.balance` while that code isn't loaded (the lobby asks as it shows, at every
// start), and the read ./purchase makes itself once it is.

import { createShopClient, type ShopClient } from '@shop/api/shop'
import type { ShopSigner } from '@shop/api/signer'
import { getUsdBalance, type UsdBalance } from '@shop/credits/credits'
import { loginExpired, rootAddress, type StoredLogin } from '@explorer-core/features/auth/sso'
import { SHOP_PROTOCOL, type ShopBalance } from '@dcl/one-ui/apps/shop/shopProtocol'
import { hostApiOptions } from '../../../shop/api/host'
import { loginSigner } from '../loginSigner'

/** The login the shell reads and buys as: not a guest's, not expired, with its key. `buyer` is its account, lowercased. */
export function signedInBuyer(login: StoredLogin | null): { login: StoredLogin; buyer: string } | null {
  if (!login || login.guest || loginExpired(login) || !login.identity.ephemeralIdentity.privateKey) return null
  return { login, buyer: rootAddress(login.identity).toLowerCase() }
}

/** What the read asks of the node, injectable for tests. */
export interface ShellBalanceReads {
  client(signer: () => ShopSigner | null): ShopClient
  balance(account: string, client: ShopClient): Promise<UsdBalance>
}

const LIVE: ShellBalanceReads = {
  client: (signer) => createShopClient(hostApiOptions({ signer })),
  balance: (account, client) => getUsdBalance(account, client)
}

/**
 * The balance of the login `login()` holds, null where there is no account to read for (nobody, a guest, an
 * expired login). The request is signed by the current login while it is still that account's, never as another.
 */
export async function readShellBalance(login: () => StoredLogin | null, reads: Partial<ShellBalanceReads> = {}): Promise<ShopBalance | null> {
  const svc: ShellBalanceReads = { ...LIVE, ...reads }
  const who = signedInBuyer(login())
  if (!who) return null
  const client = svc.client(() => {
    const now = login()
    return now && rootAddress(now.identity).toLowerCase() === who.buyer ? loginSigner(now) : null
  })
  return { v: SHOP_PROTOCOL, credits: (await svc.balance(who.buyer, client)).credits }
}

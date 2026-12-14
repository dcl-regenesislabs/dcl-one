// The in-world Shop's host (`@shop-host`, typed by library/ui/apps/shop/hostContract.ts): what it takes from
// this page, the web Shop's own client, reads, switches, LAND/NAME chain and credits mark.

import type { ShopHostContract } from '@dcl/one-ui/apps/shop/hostContract'
import type { ShopWalletKind } from '@dcl/one-ui/apps/shop/shopProtocol'
import { hostApiOptions, shopClient as webShopClient } from './shop/api/host'
import { createShopClient, type ShopClient } from '@shop/api/shop'
import type { ShopSigner } from '@shop/api/signer'
import { AUTH_CHAIN_HEADER_PREFIX, AUTH_METADATA_HEADER, AUTH_TIMESTAMP_HEADER, buildRequestPayload } from '@web-core/auth/signerCore'
import type { StoredLogin } from '@explorer-core/features/auth/sso'
import type { SignMessage } from '@explorer-core/features/editorHost/host/sign'
import { ShopCreditMark } from '@dcl/one-ui'
import { shopReads as webShopReads } from '../../../sites/src/features/shop/discovery/reads'
import { hostOr as webHostOr } from '@dcl/one-ui/apps/shop/flags'
import { primeRemoteFlags as webPrimeRemoteFlags, readRemoteFlags as webReadRemoteFlags } from '@dcl/one-ui/apps/shop/remote-flags'
import { landChainId as webLandChainId } from '@dcl/one-ui/apps/shop/land/chain'
import { rpcReader as webRpcReader } from '@dcl/one-ui/apps/shop/land/evm'
import { readBannedNames as webReadBannedNames } from '../../../sites/src/features/shop/names/reads'
import type { WalletKind } from '@dcl/one-ui/apps/shop/session'

/**
 * What signing needs: the shell, the stored login and the local signer. Sites renders this module on the server too (it
 * is its `@shop-host`), and these read `window` as they load, so they load only once a request is signed, in a browser.
 */
const signing = () => Promise.all([import('@explorer-core/lib/shell'), import('@explorer-core/features/auth/sso'), import('@explorer-core/features/editorHost/host/sign')])

/**
 * Signs as exactly `address`, the HUD's login, as Places' signed reads do: with the active login (the shell's, or the one stored for it), its key
 * used only where it is kept (the shell signs each request; this page never reads it). A login whose chain's root
 * (SIGNER) isn't `address` signs nothing: the signer throws, so the request is never sent, signed by another account or
 * read without a signature.
 */
export function accountSigner(address: string): () => Promise<ShopSigner> {
  return async () => {
    const owner = address.toLowerCase()
    const [{ inShell, shellRequest }, { getStoredLoginFor, rootAddress }, { localSigner }] = await signing()
    // The login that signs. In the web shell it is the shell's: the shell keeps the key and signs, and hands this page
    // only the public identity. Elsewhere (a page that holds its own sign-in) it is the one stored for this account,
    // whichever other sign-in the browser holds, guest sign-out included.
    const login = await (inShell ? shellRequest<StoredLogin | null>('identity') : getStoredLoginFor(owner))
    if (!login || rootAddress(login.identity).toLowerCase() !== owner) throw new Error('Sign in again to continue.')
    const signMessage: SignMessage = inShell ? (signer, message) => shellRequest<string>('sign', { signer, message }) : localSigner(login.identity)
    return {
      address: owner,
      async sign(method, path, metadata) {
        const timestamp = String(Date.now())
        const meta = JSON.stringify(metadata)
        const payload = buildRequestPayload(method, path, timestamp, meta)
        const signature = await signMessage(login.identity.ephemeralIdentity.address, payload)
        const chain = [...login.identity.authChain, { type: 'ECDSA_SIGNED_ENTITY', payload, signature }]
        const headers: Record<string, string> = { [AUTH_TIMESTAMP_HEADER]: timestamp, [AUTH_METADATA_HEADER]: meta }
        chain.forEach((link, i) => (headers[`${AUTH_CHAIN_HEADER_PREFIX}${i}`] = JSON.stringify(link)))
        return headers
      }
    }
  }
}

const accountClients = new Map<string, ShopClient>()

/** A client for one account: every request it may sign is signed as that account (accountSigner), or not sent. */
function accountClient(address: string): ShopClient {
  const key = address.toLowerCase()
  let client = accountClients.get(key)
  if (!client) accountClients.set(key, (client = createShopClient(hostApiOptions({ signer: accountSigner(key) }))))
  return client
}

/** This page's host, checked against the contract. */
const shopHost: ShopHostContract = {
  shopClient: webShopClient,
  accountShopClient: accountClient,
  shopReads: webShopReads,
  hostOr: webHostOr,
  readRemoteFlags: webReadRemoteFlags,
  primeRemoteFlags: webPrimeRemoteFlags,
  landChainId: webLandChainId,
  rpcReader: (chainId) => webRpcReader(chainId),
  readBannedNames: webReadBannedNames,
  CreditMark: ShopCreditMark
}

// What the in-world Shop imports: the contract's members, typed as the contract types them, so it compiles
// against the contract and not against this page's wider implementations.
export const { shopClient, accountShopClient, shopReads, hostOr, readRemoteFlags, primeRemoteFlags, landChainId, rpcReader, readBannedNames, CreditMark } = shopHost

// The in-world Shop names the web Shop's wallet kinds itself (shopProtocol): this fails to compile when they part.
type Same<A, B> = [A] extends [B] ? ([B] extends [A] ? true : never) : never
const walletKindsMatch: Same<ShopWalletKind, WalletKind> = true
void walletKindsMatch

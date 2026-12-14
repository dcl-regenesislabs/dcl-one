/** Keys shared by existing Shop tabs and persisted carts. */
export const CART_KEY_PREFIX = "dcl-shop-cart:v1:";
export const CHECKOUT_KEY_PREFIX = "dcl-shop-checkout:v1:";
export const ANONYMOUS = "anonymous";
export const RESUME_CART_KEY = "dcl_shop_resume_cart";

export type GrantTarget = { chainId: number; contractAddress: string; spenderAddress: string };

function grantScope(auth: GrantTarget, account: string): string {
  return `${account.toLowerCase()}:${auth.chainId}:${auth.contractAddress.toLowerCase()}:${auth.spenderAddress.toLowerCase()}`;
}

export function pendingGrantKey(auth: GrantTarget, account: string): string {
  return `dcl-shop-exact-grant:v2:${grantScope(auth, account)}`;
}

/** A direct approval (off the relay's chain, from the buyer's wallet) handed to the wallet and not answered yet. */
export function directGrantKey(auth: GrantTarget, account: string): string {
  return `dcl-shop-direct-grant:v1:${grantScope(auth, account)}`;
}

export function exactGrantLock(auth: GrantTarget, account: string): string {
  return `dcl-shop-exact-grant:${grantScope(auth, account)}`;
}

export function splitHoldKey(account: string | null, lineId: string): string {
  return `dcl-shop-buynow-split:v1:${account?.toLowerCase() ?? ANONYMOUS}:${lineId}`;
}

export function splitHoldLockName(account: string, lineId: string): string {
  return `dcl-shop-buynow-split:${account.toLowerCase()}:${lineId}`;
}

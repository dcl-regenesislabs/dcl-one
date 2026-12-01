import { pageLocalStorage } from "@web-core/pageStorage";
import { useSyncExternalStore } from "react";
import { createCartStore as createStoredCart, type CartStorage, type CartSnapshot, type CartStore } from "@shop/cart/store";
export { cartLineId, type CartAddInput, type CartStorage, type CartSnapshot, type CartStore } from "@shop/cart/store";
export { ANONYMOUS, CART_KEY_PREFIX, CHECKOUT_KEY_PREFIX } from "@shop/checkout/persistenceKeys";

export function createCartStore(opts: { storage?: () => CartStorage | null; now?: () => number } = {}): CartStore {
  return createStoredCart({ ...opts, storage: opts.storage ?? pageLocalStorage });
}

/** The Shop's cart: one per document, shared by every Shop surface. */
export const shopCart = createCartStore();

export function useCart<T>(select: (snapshot: CartSnapshot) => T, store: CartStore = shopCart): T {
  return select(useSyncExternalStore(store.subscribe, store.getSnapshot, store.getServerSnapshot));
}

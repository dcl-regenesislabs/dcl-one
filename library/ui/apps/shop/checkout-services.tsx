import { createContext, useContext, useMemo, useState, type Context, type ComponentType, type ReactNode } from "react";

import type { ShopClient } from "../../../shop/api/shop";
import type { ShopSigner } from "../../../shop/api/signer";
import type { OfferSource } from "../../../shop/checkout/offer-source";
import type { OfferFetcher } from "../../../shop/cart/revalidate";
import type { CartStore } from "../../../shop/cart/store";
import { liveResolvers, type SettlementResolvers, type ReceiptWaitOptions } from "../../../shop/checkout/settlement-resolvers";
import type { ChainReader } from "../../../web-core/shop-rpc";
import { pageLocks } from "../../../web-core/web-lock";
import { shopCart } from "./wallet-account";

export type ShopServices = {
  client: ShopClient;
  reader: ChainReader;
  cart: CartStore;
  /** Override cart quoting; undefined uses the shared live offer source, null explicitly disables it. */
  fetchOffers: OfferFetcher | null | undefined;
  offerSource?: OfferSource;
  resolvers: SettlementResolvers;
  relayerUrl?: string;
  fetchImpl?: typeof fetch;
  gasless?: boolean;
  wait?: ReceiptWaitOptions;
  /** Leaves the page for Stripe or a card provider. The Explorer opens its own browser instead. */
  openExternal: (url: string) => void;
  /** Signs the credits balance stream; without one the balance polls while credits are held. */
  signer?: ShopSigner | null;
  /** A page on setting up a web3 wallet, for the MANA guidance. */
  walletSetupUrl?: string;
  /** The browser's Web Locks (the page's by default): one tab at a time runs a credits + MANA sale of an item. */
  locks?: LockManager | null;
  /** How long a read of the chain's finalized time (what proves a credit expired) may take; FINALIZED_TIME_MS unless set. */
  finalizedTimeMs?: number;
  /** How long a Credits and MANA purchase may take to read its listing again after its approval; 10 s unless set. */
  listingReadMs?: number;
  /** How long the wallet may take to say its active account when a Credits and MANA purchase starts; 10 s unless set. */
  accountReadMs?: number;
};

const Ctx = createContext<Partial<ShopServices>>({});

function defaults(partial: Partial<ShopServices>, getClient: () => ShopClient, getReader: () => ChainReader): ShopServices {
  const client = partial.client ?? getClient();
  return {
    client,
    reader: partial.reader ?? getReader(),
    cart: partial.cart ?? shopCart,
    fetchOffers: partial.fetchOffers,
    offerSource: partial.offerSource,
    resolvers: partial.resolvers ?? liveResolvers(client),
    relayerUrl: partial.relayerUrl,
    fetchImpl: partial.fetchImpl,
    gasless: partial.gasless,
    wait: partial.wait,
    openExternal:
      partial.openExternal ??
      ((url: string) => {
        window.location.assign(url);
      }),
    signer: partial.signer ?? null,
    walletSetupUrl: partial.walletSetupUrl ?? "https://decentraland.org/help/wallets/",
    locks: partial.locks !== undefined ? partial.locks : pageLocks(),
    finalizedTimeMs: partial.finalizedTimeMs,
    listingReadMs: partial.listingReadMs,
    accountReadMs: partial.accountReadMs,
  };
}

/** Provide some or all services to the Shopping and Credits pages below. */
export function ShopServicesProvider({ value, children }: { value: Partial<ShopServices>; children: ReactNode }) {
  const parent = useContext(Ctx);
  const merged = useMemo(() => ({ ...parent, ...value }), [parent, value]);
  return <Ctx.Provider value={merged}>{children}</Ctx.Provider>;
}

export function useCheckoutServices(getClient: () => ShopClient, getReader: () => ChainReader): ShopServices {
  const partial = useContext(Ctx);
  return useMemo(() => defaults(partial, getClient, getReader), [partial, getClient, getReader]);
}

/** Use the host's query client, or scope a private client to this standalone mount. */
export function StandaloneShopQueries<Client>({
  context,
  provider: Provider,
  createClient,
  children,
}: {
  context: Context<Client | undefined>;
  provider: ComponentType<{ client: Client; children?: ReactNode }>;
  createClient: () => Client;
  children: ReactNode;
}) {
  const existing = useContext(context);
  const [own] = useState(() => existing ? null : createClient());
  return existing || !own ? <>{children}</> : <Provider client={own}>{children}</Provider>;
}

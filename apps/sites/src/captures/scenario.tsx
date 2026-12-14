// One buy flow's world: the real Shop route in the web Shop frame, over the checkout's in-memory stand-ins (createDemo)
// and the catalogue fixtures, for one buyer. The page and the checkout share it: one router, one buyer, asset, chain,
// balances, offer and flags. Gates hold the wallet's prompts and the relay's answers until a step releases them, so the
// screens between are captured; what the flow sent, signed and got back is read from the stand-ins' own records.
import type { ReactNode } from "react";
import { decodeFunctionData, type Hex } from "viem";
import { MemoryRouter, Route, Routes, useLocation } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { setShopClient } from "@shop/api/document-client";
import { createShopClient } from "@shop/api/shop";
import type { ShopTransport } from "@shop/api/signer";
import { DEFAULT_LIST_ID } from "@shop/market/lib/favorites";
import { resetShopQueries } from "@shop/discovery/queryCache";
import type { OfferSource } from "@shop/checkout/offer-source";
import { BOOK } from "@shop/payment/fixtures";
import {
  COLLECTION_STORE_ABI,
  CREDITS_MANAGER_ABI,
  ERC20_ABI,
  ERC721_ABI,
  MARKETPLACE_ABI,
  NATIVE_META_TX_ABI,
  OFFCHAIN_META_TX_ABI,
} from "@shop/checkout/chain/abi";
import { primeRemoteFlags } from "@dcl/one-ui/apps/shop/remote-flags";
import { CurrencyTips } from "@dcl/one-ui";
import { selectEthereumChain, selectSettlementChain } from "@shop/checkout/chain/selection";
import { shopChainEnvironment } from "@web-core/shop-chain-env";
import type { ShopWalletHost } from "@dcl/one-ui/apps/shop/session";
import { shopCart } from "@dcl/one-ui/apps/shop/wallet-account";
import type { HostShopFlags } from "@dcl/one-ui/apps/shop/flags";
import { setShopChainReader } from "@/data/lib/shop/checkout/chain/rpc";
import type { OfferFetcher } from "@shop/cart/revalidate";
import { setRpcTransport } from "@/features/shop/market/lib/rpc";
import { LEGACY_MARKETPLACE_ABI } from "@shop/market/lib/contracts";
import { ShopProviders, ShopTopBar } from "@/routes/shop/host";
import ShopChromeHost from "@/routes/shop/frames/ShopChrome";
import { ItemDetailRoute } from "@/features/shop/detail/ItemDetail";
import CartPage from "@/features/shop/checkout/CartPage";
import { createDemo, type DemoScenario } from "@/features/shop/checkout/demo";
import { catalogTransport, type CatalogAnswers, type SessionKind } from "@/features/shop/discovery/fixtures";

export type BuyScenario = {
  session: SessionKind;
  /** The page the flow opens: an item (`/shop/item/<contract>/<item>`) or a token (`/shop/token/<contract>/<token>`). */
  entry: string;
  /** What the server quotes for the asset, as the page and the checkout ask it. */
  offers: OfferSource;
  /** What it quotes when the checkout asks again, if not the same (a price changed meanwhile, the item sold). */
  checked?: OfferSource;
  /** Catalogue answers over the fixtures' defaults. */
  catalog?: CatalogAnswers;
  /** MANA the buyer holds, by chain. */
  mana?: Partial<Record<137 | 1, bigint>>;
  /** The checkout's stand-ins: Credits balance, card switch, authorization, relay, receipts, the wallet's chain. */
  checkout?: Omit<DemoScenario, "session" | "lines" | "path" | "storage">;
  /** Gates held until a step releases them: each wallet prompt (signature or transaction), each relay answer. */
  holds?: ("wallet" | "relay")[];
  /** The `dapps` rollout flags the page reads as on (`dapps-shop-credits-mana-split`); every other one is off. */
  flags?: string[];
  /** What the host declares over the flags file (`window.__SHOP_FLAGS__`): the Marketplace's switch. */
  declared?: HostShopFlags;
  /** How each transaction the wallet sends itself ends on chain, in order (the relay's are `checkout.confirm`): mined, unless said. */
  mined?: ("success" | "reverted")[];
  /** The wallet refuses its first prompt, as a buyer pressing Reject. */
  declines?: boolean;
  /**
   * The effects' negative controls only: what the app sends, changed on its way to the stand-ins, as a bug sending it
   * elsewhere would. `to` swaps a transaction's destination (one address for another), `chain` the chain a signature is
   * for, `relayed` an address inside the call the relay is given.
   */
  tamper?: { to?: readonly [string, string]; chain?: number; relayed?: readonly [string, string] };
  /**
   * The flow ends on the cart with nothing on screen to say what its last press did (a checkout that sends nothing): its
   * effects also read the cart off the page, the lines it still lists and whether it still shows the repricing notice
   * that a Checkout press clears.
   */
  endsOnCart?: boolean;
  /** The effects' negative controls only: the `press`th press of the button named `button` never reaches the page. */
  swallow?: { button: RegExp; press: number };
};

/** What the page shows of the cart: the lines it lists, and whether its repricing notice is up. */
function cartShown() {
  return {
    lines: [...document.querySelectorAll(".shop-cartline")].map((line) => line.getAttribute("aria-label")),
    repriced: document.querySelector('[data-testid="cart-repriced"]') !== null,
  };
}

// The listener the last mounted scenario's `swallow` added, removed when the next one mounts.
let swallowing: AbortController | null = null;

/** Stops the `press`th press of the button named `button` before React's root sees it, as a button that does nothing. */
function swallowPress({ button, press }: NonNullable<BuyScenario["swallow"]>) {
  swallowing = new AbortController();
  let presses = 0;
  window.addEventListener(
    "click",
    (event) => {
      const pressed = event.target instanceof Element ? event.target.closest("button") : null;
      if (!pressed || !button.test((pressed.getAttribute("aria-label") ?? pressed.textContent ?? "").trim())) return;
      presses += 1;
      if (presses !== press) return;
      event.stopPropagation();
      event.preventDefault();
    },
    { capture: true, signal: swallowing.signal },
  );
}

/**
 * A fake's transport that says so when it has no answer: the capture runner fails the step on a console error, so a read
 * the scenario forgot never passes as the page's own failure state.
 */
function loud(transport: ShopTransport, fake: string): ShopTransport {
  return async (request) => {
    const answer = await transport(request);
    // The fakes' own words for a request they have no answer for, as opposed to an answer a scenario gives (a 404 the
    // node means).
    if (/no fixture for|no fake for|not a Shop route/.test(answer.body)) {
      const { pathname } = new URL(request.url, "http://fake.invalid");
      console.error(`${fake} has no answer for ${request.method} ${pathname}`);
    }
    return answer;
  };
}

/** What the catalogue answers beyond the fixtures: nobody has saved the item, and the buyer has saved nothing. */
const PAGE_READS: CatalogAnswers = {
  "/v1/picks/stats": [],
  [`/v1/lists/${DEFAULT_LIST_ID}/picks`]: { results: [], total: 0 },
};

/** A gate: the n-th wait passes once the gate is released n times. */
function gate() {
  let released = 0;
  const waiting: { n: number; go: () => void }[] = [];
  let asked = 0;
  return {
    wait: () =>
      new Promise<void>((go) => {
        const n = ++asked;
        if (released >= n) go();
        else waiting.push({ n, go });
      }),
    release: () => {
      released++;
      for (const w of waiting.splice(0)) (w.n <= released ? w.go : () => waiting.push(w))();
    },
  };
}

const SIGNING = new Set(["eth_sendTransaction", "eth_signTypedData_v4", "personal_sign"]);

const CALLS = [LEGACY_MARKETPLACE_ABI, MARKETPLACE_ABI, CREDITS_MANAGER_ABI, COLLECTION_STORE_ABI, OFFCHAIN_META_TX_ABI, NATIVE_META_TX_ABI, ERC20_ABI, ERC721_ABI];

/** MANA's token on each chain: the one contract an approval of MANA is an approval at. */
const MANA_TOKEN: Record<number, string> = {
  137: "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4",
  1: "0x0f5d2fb29fb7d3cfee444a200298f468908cc942",
};

const address = (value: unknown) => String(value).toLowerCase();

/** A call as the effects compare it. */
type Call = { fn: string } & Record<string, unknown>;

/**
 * A call as the effects compare it: its function, and the arguments that say what is bought, from where, at what price
 * and for whom, every address in full. The Credits' external call is the sale itself, read the same way.
 */
function callOf(data: string | undefined): Call {
  if (!data || data === "0x") return { fn: "none" };
  for (const abi of CALLS) {
    let call: { functionName: string; args?: readonly unknown[] };
    try {
      call = decodeFunctionData({ abi, data: data as Hex });
    } catch {
      continue;
    }
    const args = call.args ?? [];
    switch (call.functionName) {
      case "executeMetaTransaction":
        return { fn: "executeMetaTransaction", from: address(args[0]), call: callOf(args[1] as string) };
      case "useCredits": {
        const external = (args[0] as { externalCall: { target: string; selector: Hex; data: Hex } }).externalCall;
        return { fn: "useCredits", target: address(external.target), call: callOf(external.selector + external.data.slice(2)) };
      }
      case "executeOrder":
        return { fn: "executeOrder", nft: address(args[0]), asset: String(args[1]), price: String(args[2]) };
      case "buy":
        return {
          fn: "buy",
          items: (args[0] as { collection: string; ids: readonly bigint[]; prices: readonly bigint[]; beneficiaries: readonly string[] }[]).map((item) => ({
            collection: address(item.collection),
            ids: item.ids.map(String),
            prices: item.prices.map(String),
            beneficiaries: item.beneficiaries.map(address),
          })),
        };
      case "accept":
      case "acceptWithCoupon":
        return { fn: call.functionName, trades: (args[0] as unknown[]).length };
      case "approve":
        return { fn: "approve", spender: address(args[0]), amount: String(args[1]) };
      default:
        return { fn: call.functionName };
    }
  }
  return { fn: data.slice(0, 10) };
}

/** The chain a meta-transaction's domain names, by its salt (Decentraland's) or its chainId. */
function domainChain(domain: { salt?: string; chainId?: number | string }): number | null {
  if (domain.chainId !== undefined) return Number(domain.chainId);
  return domain.salt ? Number(BigInt(domain.salt)) : null;
}

/** `data` (hex) with every occurrence of the address `from` written as `to`, as calldata carries it. */
function swapAddress(data: string, [from, to]: readonly [string, string]): string {
  return data.split(from.slice(2).toLowerCase()).join(to.slice(2).toLowerCase());
}

function Elsewhere() {
  const location = useLocation();
  return <p data-capture-elsewhere>{location.pathname}</p>;
}

/** Sets up `scenario` and gives the tree to mount, the gates, the host callbacks it called and what it did. */
export function buyWorld(scenario: BuyScenario) {
  swallowing?.abort();
  swallowing = null;
  if (scenario.swallow) swallowPress(scenario.swallow);
  resetShopQueries();
  primeRemoteFlags(Object.fromEntries((scenario.flags ?? []).map((flag) => [flag, true])));
  window.__SHOP_FLAGS__ = scenario.declared;
  const catalog = loud(catalogTransport("ok", { ...PAGE_READS, ...scenario.catalog }), "The catalogue");
  setShopClient(createShopClient({ base: "http://shop.test", mode: "canonical", transport: catalog, signer: null }));
  const demo = createDemo({ session: scenario.session, ...scenario.checkout });
  // The checkout's node, as createDemo builds it, over a transport that says what it has no answer for.
  const node = createShopClient({
    base: "https://node.test",
    mode: "canonical",
    transport: loud(demo.shop.transport, "The node"),
    signer: { address: BOOK.buyer, sign: async () => ({ "x-identity-auth-chain-0": "fake" }) },
  });
  setShopChainReader(demo.chain);
  for (const [chainId, wei] of Object.entries(scenario.mana ?? {}))
    demo.chain.manaBalances.set(`${chainId}:${BOOK.buyer.toLowerCase()}`, wei);

  const handoffs: string[] = [];
  const gates = { wallet: gate(), relay: gate() };
  const holds = new Set(scenario.holds ?? []);
  // The wallet's prompts are recorded and held where the stand-in answers them, so the page keeps the wallet it was given.
  const wallet = demo.wallet;
  const answer = wallet.request.bind(wallet);
  const tamper = scenario.tamper ?? {};
  const prompted: unknown[] = [];
  /** Each signed meta-transaction: the chain and contract it is for, and the call it carries, as signed. */
  const signed: { chain: number | null; contract: string; from: string; data: string }[] = [];
  if (scenario.declines) wallet.next = "reject";
  wallet.request = async (args) => {
    if (args.method === "wallet_switchEthereumChain") prompted.push({ switch: Number.parseInt((args.params?.[0] as { chainId: string }).chainId, 16) });
    if (!SIGNING.has(args.method)) return answer(args);
    const chainId = wallet.chainId;
    if (args.method === "eth_sendTransaction") {
      const sent = args.params?.[0] as { to?: string; data?: Hex };
      const tx = tamper.to && address(sent.to) === address(tamper.to[0]) ? { ...sent, to: tamper.to[1] } : sent;
      args = { ...args, params: [tx, ...(args.params ?? []).slice(1)] };
      prompted.push({ send: { chain: chainId, to: tx.to ? address(tx.to) : null, call: callOf(tx.data) } });
      if (holds.has("wallet")) await gates.wallet.wait();
      const result = await answer(args);
      if (tx.data) mine(chainId, result as string, tx.to, tx.data);
      return result;
    }
    if (args.method === "eth_signTypedData_v4") {
      const [from, json] = args.params as [string, string];
      const typed = JSON.parse(json) as { domain: { salt?: string; chainId?: number; verifyingContract: string }; message: Record<string, string>; primaryType: string };
      if (tamper.chain !== undefined) {
        typed.domain = { ...typed.domain, salt: `0x${tamper.chain.toString(16).padStart(64, "0")}` };
        args = { ...args, params: [from, JSON.stringify(typed)] };
      }
      const data = typed.message.functionSignature ?? typed.message.functionData;
      const entry = { chain: domainChain(typed.domain), contract: address(typed.domain.verifyingContract), from: address(typed.message.from ?? from) };
      if (data) signed.push({ ...entry, data: data.toLowerCase() });
      prompted.push({ sign: { ...entry, call: data ? callOf(data) : { fn: typed.primaryType } } });
    } else prompted.push({ personalSign: chainId });
    if (holds.has("wallet")) await gates.wallet.wait();
    return answer(args);
  };
  // A transaction the wallet sent, as the chain mines it: its receipt, and an approval's allowance read back after it,
  // only for an approval at the chain's MANA: one sent to another contract approves nothing the checkout reads.
  let sends = 0;
  const mine = (chainId: number, hash: string, to: string | undefined, data: Hex) => {
    const status = scenario.mined?.[sends++] ?? "success";
    demo.chain.receipts.set(hash.toLowerCase(), status);
    if (status !== "success" || data.slice(0, 10) !== "0x095ea7b3" || !to || address(to) !== MANA_TOKEN[chainId]) return;
    const { args } = decodeFunctionData({ abi: ERC20_ABI, data });
    demo.chain.allowances.set(`${chainId}:${wallet.account.toLowerCase()}:${address(args[0])}`, args[1] as bigint);
  };
  // The market's own reads (an order's allowance, its receipts) go to the same chain, never a public RPC.
  setRpcTransport(async (chainId, method, params) => {
    if (method === "eth_call") {
      const [{ to, data }] = params as [{ to: string; data: Hex }];
      try {
        return await demo.chain.call(chainId, to, data);
      } catch (error) {
        console.error(`The chain has no answer for ${data.slice(0, 10)} on ${to} (${chainId})`);
        throw error;
      }
    }
    if (method === "eth_getTransactionReceipt") {
      const receipt = await demo.chain.receipt(chainId, (params as [string])[0]);
      return receipt && { status: receipt.status === "success" ? "0x1" : "0x0", transactionHash: receipt.transactionHash };
    }
    console.error(`The chain has no answer for ${method} on ${chainId}`);
    throw new Error(`unsupported ${method}`);
  });
  const relayed = demo.services.fetchImpl!;
  const host: ShopWalletHost = {
    ...demo.host,
    onSignIn: () => void handoffs.push("host:sign-in"),
    onConnectWallet: () => void handoffs.push("host:connect-wallet"),
    onSwitchAccount: () => void handoffs.push("host:switch-account"),
  };
  const services = {
    ...demo.services,
    // The web Shop's cart, which the page's Buy puts a line in and its checkout reads (not the demo's own).
    cart: shopCart,
    client: node,
    offerSource: scenario.offers,
    // The checkout prices the line with the same offers the page shows.
    fetchOffers: ((lines, signal) =>
      (scenario.checked ?? scenario.offers)(lines.map((line) => ({ key: line.id, asset: line.asset, listing: line.listing })), demo.session, signal)) satisfies OfferFetcher,
    fetchImpl: (async (url: string, init?: RequestInit) => {
      if (holds.has("relay")) await gates.relay.wait();
      if (tamper.relayed && typeof init?.body === "string") init = { ...init, body: swapAddress(init.body, tamper.relayed) };
      return relayed(url, init);
    }) as typeof fetch,
    openExternal: (url: string) => {
      const parsed = new URL(url);
      handoffs.push(`${parsed.origin}${parsed.pathname}`);
    },
  };
  const queries = new QueryClient({ defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } } });

  // The currency marks' hover names, as the Sites root mounts them for every page.
  const chains = shopChainEnvironment();
  const tree: ReactNode = (
    <QueryClientProvider client={queries}>
      <CurrencyTips chains={{ ethereum: selectEthereumChain(chains), polygon: selectSettlementChain(chains) }}>
        <MemoryRouter initialEntries={[scenario.entry]}>
          <ShopProviders host={host} services={services as never}>
            <ShopChromeHost topbar={<ShopTopBar />}>
              <Routes>
                <Route path="/shop/item/:contractAddress/:itemId" element={<ItemDetailRoute />} />
                <Route path="/shop/token/:contractAddress/:tokenId" element={<ItemDetailRoute />} />
                {/* Where Buy goes for a line the page does not buy over itself: the cart's checkout. */}
                <Route path="/shop/cart" element={<CartPage />} />
                <Route path="*" element={<Elsewhere />} />
              </Routes>
            </ShopChromeHost>
          </ShopProviders>
        </MemoryRouter>
      </CurrencyTips>
    </QueryClientProvider>
  );

  return {
    node: tree,
    release: (name: string) => {
      if (name !== "wallet" && name !== "relay") throw new Error(`No gate ${name}`);
      gates[name].release();
    },
    handoffs: () => [...handoffs],
    /**
     * What the flow did, in order: what the wallet was asked to sign (the chain and contract of the signature) or send
     * (the chain it was on and the destination), what the relay was given to send (where to, and the chain of the
     * signature it carries), the receipts the chain gave, and what the node was told (its writes; reads change nothing).
     * Every address is in full, so a sale at another contract, on another chain or of another collection is another
     * effect.
     */
    effects: () => ({
      wallet: prompted,
      relayed: demo.relay.posts.map((post) => {
        const [to, data] = (post as { transactionData?: { params?: [string, string] } })?.transactionData?.params ?? [];
        const call = callOf(data);
        // The chain an execution runs on is the one its signature was made for: the relay itself names none.
        const inner = call.fn === "executeMetaTransaction" ? { from: String(call.from), call: call.call as Call } : null;
        const signature = inner ? signed.find((sign) => sign.contract === address(to) && sign.from === inner.from && JSON.stringify(callOf(sign.data)) === JSON.stringify(inner.call)) : undefined;
        return { chain: signature?.chain ?? null, to: to ? address(to) : null, call };
      }),
      receipts: [...demo.chain.receipts.values()],
      node: demo.shop.log.filter((request) => request.req.method !== "GET").map((request) => request.name),
      ...(scenario.endsOnCart ? { cart: cartShown() } : {}),
    }),
  };
}

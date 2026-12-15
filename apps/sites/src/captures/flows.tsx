// The buy flows Sites' capture page mounts: each one the real item or token route for one buyer (scenario.tsx), walked
// through real input by library/ui's capture runner. Their `shows` are the texts the page renders, as drawn (CSS case).
import type { CaptureAnswer, CaptureFlowInfo } from "../../../../library/ui/captures/flow.ts";
import { BOOK, serverOffer, storeMint, TOKEN } from "@shop/payment/fixtures";
import { itemAsset, tokenAsset } from "@shop/model/asset";
import { evmAddress } from "@shop/model/address";
import { LEGACY_MARKETPLACE } from "@shop/market/lib/contracts";
import { CHAIN } from "@shop/model/chain";
import { manaFromWhole } from "@shop/model/money";
import { withCreditsOutage } from "@/features/shop/detail/fixtures";
import { batchAuthorization, type FakeHandlers } from "@dcl/one-ui/apps/shop/checkout/fakes";
import { COLLECTION, ITEM_ID, ITEM_META, L1_MINT, TOKEN_ID, tokenNft, type CatalogAnswers } from "@/features/shop/discovery/fixtures";
import type { OfferSource } from "@shop/checkout/offer-source";
import type { PurchaseOffer } from "@shop/model/purchase";
import type { Session } from "@shop/model/settlement";
import type { BuyScenario } from "./scenario";

export type BuyFlow = CaptureFlowInfo & { scenario: () => BuyScenario };

/** What the page reads straight from its own origin, answered as a node with nothing more to say would. */
const READS: CaptureAnswer[] = [
  // The item's photos from the camera reel: none, so the page draws no reel.
  { path: "/camera-reel/api/wearables/*", body: { images: [] } },
  // Creator faces: none, so each creator shows the default face.
  { path: "/shop-api/v1/profiles/faces", body: [] },
  { path: "/lambdas/profiles", body: [] },
  { path: "/lambdas/profile/*", body: { avatars: [] } },
  { path: "/content/entities/active", body: [] },
];

// A dialog of the page's own (role) or a native one.
const DIALOG = '[role="dialog"], dialog';
const ITEM_PAGE = `/shop/item/${COLLECTION}/${ITEM_ID}`;
const TOKEN_PAGE = `/shop/token/${COLLECTION}/${TOKEN_ID}`;

/** Ethereum's legacy marketplace, the one contract the Shop executes an Ethereum order on. */
const ETHEREUM_LEGACY = { ...BOOK.ethLegacy, contract: evmAddress(LEGACY_MARKETPLACE[CHAIN.ETHEREUM]!.address) };

/** Token 42 as the NFT index answers it on Ethereum, on an order of Ethereum's legacy marketplace at 12 MANA. */
const ETHEREUM_TOKEN: CatalogAnswers = {
  "/v1/sales": { data: [], total: 0 },
  "/v1/nfts": (url: URL) => {
    if (!url.searchParams.get("tokenId") || url.searchParams.get("owner")) return { data: [], total: 0 };
    const row = tokenNft();
    const order = { id: "order-ethereum-42", marketplaceAddress: ETHEREUM_LEGACY.contract, price: (12n * MANA).toString(), chainId: CHAIN.ETHEREUM, tradeId: null, owner: row.nft.owner };
    return { data: [{ ...row, nft: { ...row.nft, chainId: CHAIN.ETHEREUM, network: "ETHEREUM" }, order }], total: 1 };
  },
};

/** The node's offer for that order: MANA alone, on Ethereum, the buyer's own executeOrder. */
function ethereumOrder(session: Session): PurchaseOffer {
  const asset = tokenAsset(CHAIN.ETHEREUM, BOOK.collection, TOKEN);
  return serverOffer({ asset, kind: "wearable", sale: "secondary", price: { manaWei: manaFromWhole(12) }, venues: { mana: ETHEREUM_LEGACY }, call: { kind: "one", asset } }, session);
}

const MANA = 10n ** 18n;

const L1_ITEM_PAGE = `/shop/item/${COLLECTION}/${L1_MINT.itemId}`;
/** The Ethereum mint's item as the catalogue's metadata names it: on Ethereum, where the listing is. */
const ETHEREUM_ITEM: CatalogAnswers = {
  "/v1/sales": { data: [], total: 0 },
  "/v1/items": { data: [{ ...ITEM_META, name: L1_MINT.name, urn: undefined, chainId: 1, network: "ETHEREUM" }], total: 1 },
};

/** The node's offer for the Ethereum mint: MANA alone, at a store on Ethereum (the fixtures' L1 mint, for its item). */
function ethereumMint(session: Session): PurchaseOffer {
  const asset = itemAsset(CHAIN.ETHEREUM, BOOK.collection, L1_MINT.itemId!);
  return serverOffer({ asset, kind: "wearable", sale: "primaryMint", price: { manaWei: manaFromWhole(12) }, venues: { mana: { chainId: CHAIN.ETHEREUM, contract: L1_STORE } }, call: { kind: "storeBuy" } }, session);
}
/** The store the fixtures' L1 mint names on Ethereum: no store of the Shop's, so the checkout sends nothing to it. */
const L1_STORE = evmAddress("0x0000000000000000000000000000000000005701");

/** The server's offer for the asking buyer, for every line asked. */
function offering(build: (session: Session) => PurchaseOffer | null): OfferSource {
  return async (queries, session) => Object.fromEntries(queries.map((query) => [query.key, build(session)]));
}

/** The same offer at a higher price: 20 cents more in Credits, 0.1 MANA more. */
function repriced(offer: PurchaseOffer): PurchaseOffer {
  return {
    ...offer,
    quotes: offer.quotes.map((quote) =>
      quote.method === "credits" ? { ...quote, quoted: (quote.quoted + 20) as typeof quote.quoted } : { ...quote, amount: (quote.amount + MANA / 10n) as typeof quote.amount },
    ),
  };
}

/** The node's credit for a split's Credits part: the part's cents, worth 1 MANA, as CombinedBuy's tests answer it. */
const creditPart: NonNullable<FakeHandlers["authorizeCredit"]> = ({ body }) => {
  const cents = (body as { creditsCents: number }).creditsCents;
  const one = batchAuthorization([{ usdPriceCents: cents }]);
  return { ...one, credit: { ...one.credit, amount: MANA.toString(), availableAmount: MANA.toString() }, maxCreditedValue: MANA.toString(), usdCents: cents };
};
// What the flows send, in full (scenario.tsx's effects): the contracts as library/shop/checkout/chain/contracts.ts names
// them, and the fixtures' buyer and collection.
const POLYGON_MANA = "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4";
const STORE = "0x214ffc0f0103735728dc66b61a22e4f163e275ae";
const CREDITS_MANAGER = "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5";
const ETHEREUM_MANA = "0x0f5d2fb29fb7d3cfee444a200298f468908cc942";
const ETHEREUM_MARKETPLACE = "0x8e5660b4ab70168b5a6feea0e0315cb49c8cd539";
const BUYER = "0x0000000000000000000000000000000000000b0b";
const NACHO = "0x000000000000000000000000000000000000c011";
/** An approval of every MANA there is. */
const ALL_MANA = (2n ** 256n - 1n).toString();

const approve = (spender: string, amount: string) => ({ fn: "approve", spender, amount });
/** The store's sale of item 7 to the buyer, at the store's price. */
const STORE_BUY = { fn: "buy", items: [{ collection: NACHO, ids: ["7"], prices: ["2300000000000000000"], beneficiaries: [BUYER] }] };
/** The Credits paying the store for that sale. */
const CREDITS_BUY = { fn: "useCredits", target: STORE, call: STORE_BUY };
/** The buyer's signature, on Polygon, of `call` executed at `contract`. */
const signed = (contract: string, call: object) => ({ sign: { chain: 137, contract, from: BUYER, call } });
/** What the relay is given: the buyer's signed `call`, executed at `to` on Polygon. */
const relayed = (to: string, call: object) => ({ chain: 137, to, call: { fn: "executeMetaTransaction", from: BUYER, call } });
/** A transaction the wallet sends itself on Ethereum. */
const sent = (to: string, call: object) => ({ send: { chain: 1, to, call } });
const ETHEREUM_APPROVE = sent(ETHEREUM_MANA, approve(ETHEREUM_MARKETPLACE, "12000000000000000000"));
const ETHEREUM_ORDER = sent(ETHEREUM_MARKETPLACE, { fn: "executeOrder", nft: NACHO, asset: "42", price: "12000000000000000000" });
/** Nothing signed, sent, relayed or written. */
const NOTHING = { node: [], receipts: [], relayed: [], wallet: [] };

/** A MANA purchase of the store item: the store approved to take the MANA, then the store's sale, both relayed on Polygon. */
const MANA_SALE = {
  node: [],
  receipts: ["success", "success"],
  relayed: [relayed(POLYGON_MANA, approve(STORE, ALL_MANA)), relayed(STORE, STORE_BUY)],
  wallet: [signed(POLYGON_MANA, approve(STORE, ALL_MANA)), signed(STORE, STORE_BUY)],
};
/** A Credits purchase of the store item: authorized by the node, signed on Polygon, relayed as the Credits paying the store. */
const CREDITS_SALE = {
  node: ["authorizeCreditBatch", "reportCreditSubmission"],
  receipts: ["success"],
  relayed: [relayed(CREDITS_MANAGER, CREDITS_BUY)],
  wallet: [signed(CREDITS_MANAGER, CREDITS_BUY)],
};
const OPEN = { id: "item", title: "The item page", shows: ["Nacho Hat"] };
const TOKEN_OPEN = { id: "token", title: "The token page", shows: ["Nacho Hat #42"] };
// The dialog's Polygon MANA row. Picking it adds no text (the row's name is on the dialog either way), so the step that
// picks it requires the row checked: a press that never picks it fails there, not at the Buy after it.
const MANA_ROW = { pattern: "^polygon mana", flags: "i" };
/**
 * The page's Buy, where the buyer sees it: the payment panel's on a desktop, and on a phone the bar pinned to the bottom
 * while the panel's buttons are below the fold. Both are drawn on a phone, so the flow names which by viewport.
 */
const BUY_NOW = { click: { role: "button", name: { pattern: "^buy", flags: "i" }, within: { desktop: '[data-testid="payment-panel"]', mobile: '[data-testid="buy-bar"]' } } } as const;

export const FLOWS: BuyFlow[] = [
  {
    id: "shop/buy/polygon-web2-credits",
    title: "An email account buys a Polygon item with Credits",
    answers: READS,
    effects: CREDITS_SALE,
    scenario: () => ({ session: "web2", entry: ITEM_PAGE, offers: offering((s) => storeMint(s)), holds: ["relay"] }),
    steps: [
      OPEN,
      { id: "dialog", title: "Buy opens the dialog", act: BUY_NOW, shows: ["Buy Item"], within: DIALOG },
      { id: "processing", title: "Buy sends it", act: { click: { role: "button", name: { pattern: "^buy$", flags: "i" }, within: DIALOG } }, shows: ["Completing your purchase…"], within: DIALOG, release: "relay" },
      { id: "complete", title: "The purchase completes", shows: ["Purchase complete!"], within: DIALOG },
    ],
  },
  {
    id: "shop/buy/polygon-signed-out",
    title: "A visitor who is not signed in presses Buy",
    answers: READS,
    effects: NOTHING,
    scenario: () => ({ session: "signedOut", entry: ITEM_PAGE, offers: offering((s) => storeMint(s)) }),
    steps: [OPEN, { id: "sign-in", title: "Buy asks them to sign in", act: BUY_NOW, shows: ["Nacho Hat"], handoff: "host:sign-in" }],
  },
  {
    id: "shop/buy/polygon-web2-short",
    title: "An email account short on Credits buys a pack first",
    answers: READS,
    effects: { ...NOTHING, node: ["createPackOrder"] },
    scenario: () => ({ session: "web2", entry: ITEM_PAGE, offers: offering((s) => storeMint(s)), checkout: { balanceCents: 50 } }),
    steps: [
      OPEN,
      { id: "packs", title: "Buy shows the shortfall and the packs", act: BUY_NOW, shows: ["Buy Credits and Item", "Insufficient Funds."], within: DIALOG },
      { id: "pack", title: "They pick a pack", act: { click: { role: "button", name: { pattern: "^100", flags: "i" }, within: DIALOG } }, shows: ["$11.99"], within: DIALOG },
      { id: "card", title: "Buy goes to pay by card", act: { click: { role: "button", name: { pattern: "^buy$", flags: "i" }, within: DIALOG } }, shows: ["Buy Credits and Item"], within: DIALOG, handoff: "https://checkout.stripe.com/c/pay/demo" },
    ],
  },
  {
    id: "shop/buy/polygon-web2-mana",
    title: "An email account holding MANA pays with MANA",
    answers: READS,
    effects: MANA_SALE,
    scenario: () => ({ session: "web2", entry: ITEM_PAGE, offers: offering((s) => storeMint(s)), mana: { 137: 100n * MANA }, holds: ["relay"] }),
    steps: [
      OPEN,
      { id: "method", title: "Buy asks how to pay", act: BUY_NOW, shows: ["Buy Item", "Credits Balance:", "Polygon MANA"], within: DIALOG },
      { id: "mana", title: "They pick MANA", act: { click: { role: "checkbox", name: MANA_ROW, within: DIALOG } }, shows: ["Polygon MANA"], within: DIALOG, checked: { role: "checkbox", name: MANA_ROW, within: DIALOG } },
      { id: "approve", title: "Buy asks to approve the MANA", act: { click: { role: "button", name: { pattern: "^buy$", flags: "i" }, within: DIALOG } }, shows: ["Approve MANA spending", "Decentraland Collection Store"], within: DIALOG },
      { id: "approving", title: "Approve sends the approval", act: { click: { role: "button", name: { pattern: "^approve$", flags: "i" }, within: DIALOG } }, shows: ["Confirm in your wallet…"], within: DIALOG, release: "relay" },
      { id: "processing", title: "The sale is sent", shows: ["Completing your purchase…"], within: DIALOG, release: "relay" },
      { id: "complete", title: "The purchase completes", shows: ["Purchase complete!"], within: DIALOG },
    ],
  },
  {
    id: "shop/buy/polygon-web3-credits",
    title: "A wallet holding MANA pays with Credits",
    answers: READS,
    effects: CREDITS_SALE,
    scenario: () => ({ session: "web3", entry: ITEM_PAGE, offers: offering((s) => storeMint(s)), mana: { 137: 100n * MANA }, holds: ["wallet"] }),
    steps: [
      OPEN,
      { id: "method", title: "Buy asks how to pay, Credits first", act: BUY_NOW, shows: ["Buy Item", "Credits Balance:", "Polygon MANA"], within: DIALOG },
      { id: "signing", title: "Buy asks the wallet to sign", act: { click: { role: "button", name: { pattern: "^buy$", flags: "i" }, within: DIALOG } }, shows: ["Completing your purchase…"], within: DIALOG, release: "wallet" },
      { id: "complete", title: "The purchase completes", shows: ["Purchase complete!"], within: DIALOG },
    ],
  },
  {
    id: "shop/buy/polygon-web3-mana",
    title: "A wallet pays with MANA",
    answers: READS,
    effects: MANA_SALE,
    scenario: () => ({ session: "web3", entry: ITEM_PAGE, offers: offering((s) => storeMint(s)), mana: { 137: 100n * MANA }, holds: ["wallet"] }),
    steps: [
      OPEN,
      { id: "method", title: "Buy asks how to pay", act: BUY_NOW, shows: ["Buy Item", "Credits Balance:", "Polygon MANA"], within: DIALOG },
      { id: "mana", title: "They pick MANA", act: { click: { role: "checkbox", name: MANA_ROW, within: DIALOG } }, shows: ["Polygon MANA"], within: DIALOG, checked: { role: "checkbox", name: MANA_ROW, within: DIALOG } },
      { id: "approve", title: "Buy asks to approve the MANA", act: { click: { role: "button", name: { pattern: "^buy$", flags: "i" }, within: DIALOG } }, shows: ["Approve MANA spending", "Decentraland Collection Store"], within: DIALOG },
      { id: "approving", title: "Approve asks the wallet", act: { click: { role: "button", name: { pattern: "^approve$", flags: "i" }, within: DIALOG } }, shows: ["Confirm in your wallet…"], within: DIALOG, release: "wallet" },
      { id: "signing", title: "The wallet signs the sale", shows: ["Completing your purchase…"], within: DIALOG, release: "wallet" },
      { id: "complete", title: "The purchase completes", shows: ["Purchase complete!"], within: DIALOG },
    ],
  },
  {
    id: "shop/buy/polygon-web3-split",
    title: "A wallet short on Credits pays the rest with MANA",
    answers: READS,
    effects: {
      node: ["authorizeCredit", "reportCreditSubmission"],
      receipts: ["success", "success"],
      relayed: [relayed(POLYGON_MANA, approve(CREDITS_MANAGER, "1300000000000000000")), relayed(CREDITS_MANAGER, CREDITS_BUY)],
      wallet: [signed(POLYGON_MANA, approve(CREDITS_MANAGER, "1300000000000000000")), signed(CREDITS_MANAGER, CREDITS_BUY)],
    },
    scenario: () => ({ session: "web3", entry: ITEM_PAGE, offers: offering((s) => storeMint(s)), mana: { 137: 100n * MANA }, checkout: { balanceCents: 50, handlers: { authorizeCredit: creditPart } }, flags: ["dapps-shop-credits-mana-split"], holds: ["wallet"] }),
    steps: [
      OPEN,
      { id: "method", title: "Buy offers the Credits with MANA for the rest", act: BUY_NOW, shows: ["Buy Item", "Credits Balance:", "Polygon MANA"], within: DIALOG },
      { id: "approve", title: "Buy asks to approve the MANA", act: { click: { role: "button", name: { pattern: "^buy$", flags: "i" }, within: DIALOG } }, shows: ["Approve MANA spending", "Decentraland Credits"], within: DIALOG },
      { id: "approving", title: "Approve asks the wallet", act: { click: { role: "button", name: { pattern: "^approve$", flags: "i" }, within: DIALOG } }, shows: ["Confirm in your wallet…"], within: DIALOG, release: "wallet" },
      { id: "signing", title: "The wallet signs the sale", shows: ["Completing your purchase…"], within: DIALOG, release: "wallet" },
      { id: "complete", title: "The purchase completes", shows: ["Purchase complete!"], within: DIALOG },
    ],
  },
  {
    id: "shop/buy/polygon-reverted",
    title: "The sale is mined and reverts",
    answers: READS,
    effects: { ...CREDITS_SALE, node: ["authorizeCreditBatch", "reportCreditSubmission", "cancelCreditAuthorizations"], receipts: ["reverted"] },
    scenario: () => ({ session: "web2", entry: ITEM_PAGE, offers: offering((s) => storeMint(s)), checkout: { confirm: "reverted" }, holds: ["relay"] }),
    steps: [
      OPEN,
      { id: "dialog", title: "Buy opens the dialog", act: BUY_NOW, shows: ["Buy Item"], within: DIALOG },
      { id: "processing", title: "Buy sends it", act: { click: { role: "button", name: { pattern: "^buy$", flags: "i" }, within: DIALOG } }, shows: ["Completing your purchase…"], within: DIALOG, release: "relay" },
      { id: "failed", title: "The dialog says it failed", shows: ["Oops! Something went wrong"], within: DIALOG },
    ],
  },
  {
    id: "shop/buy/polygon-relay-down",
    title: "The relay cannot be reached: the purchase may have gone out, so it waits",
    answers: READS,
    effects: { ...CREDITS_SALE, node: ["authorizeCreditBatch"], receipts: [] },
    scenario: () => ({ session: "web2", entry: ITEM_PAGE, offers: offering((s) => storeMint(s)), checkout: { relay: "down" } }),
    steps: [
      OPEN,
      { id: "dialog", title: "Buy opens the dialog", act: BUY_NOW, shows: ["Buy Item"], within: DIALOG },
      { id: "pending", title: "Buy says it is still being confirmed", act: { click: { role: "button", name: { pattern: "^buy$", flags: "i" }, within: DIALOG } }, shows: ["Your purchase is still being confirmed."], within: DIALOG },
    ],
  },
  {
    id: "shop/buy/polygon-repriced",
    title: "The price changed since the page showed it",
    answers: READS,
    effects: NOTHING,
    scenario: () => ({ session: "web2", entry: ITEM_PAGE, offers: offering((s) => storeMint(s)), checked: offering((s) => repriced(storeMint(s))) }),
    steps: [OPEN, { id: "notice", title: "Buy shows the new price to agree to", act: BUY_NOW, shows: ["The price for this item changed while you were here."], within: DIALOG }],
  },
  {
    id: "shop/buy/polygon-sold",
    title: "The item sold out since the page showed it",
    answers: READS,
    effects: NOTHING,
    scenario: () => ({ session: "web2", entry: ITEM_PAGE, offers: offering((s) => storeMint(s)), checked: offering(() => null) }),
    steps: [OPEN, { id: "gone", title: "Buy says it is gone", act: BUY_NOW, shows: ["This item is no longer available."], within: DIALOG }],
  },
  {
    id: "shop/buy/polygon-outage",
    title: "The Credits price cannot be checked",
    answers: READS,
    effects: NOTHING,
    scenario: () => ({ session: "web2", entry: ITEM_PAGE, offers: offering((s) => withCreditsOutage(storeMint(s))) }),
    steps: [OPEN, { id: "unpriced", title: "Buy says prices can't be checked", act: BUY_NOW, shows: ["Prices can't be checked right now."], within: DIALOG }],
  },
  {
    id: "shop/buy/ethereum-web3",
    title: "A wallet on Ethereum buys a token on Ethereum's legacy marketplace",
    answers: READS,
    effects: { ...NOTHING, receipts: ["success", "success"], wallet: [ETHEREUM_APPROVE, ETHEREUM_ORDER] },
    scenario: () => ({ session: "web3", entry: TOKEN_PAGE, offers: offering(ethereumOrder), catalog: ETHEREUM_TOKEN, mana: { 1: 100n * MANA }, declared: { marketplaceFeatures: true }, checkout: { walletChainId: CHAIN.ETHEREUM }, holds: ["wallet"] }),
    steps: [
      TOKEN_OPEN,
      { id: "review", title: "Buy opens the order's review", act: BUY_NOW, shows: ["Buy Item", "Nacho Hat", "Paid with MANA from your wallet on Ethereum"], within: DIALOG },
      { id: "approving", title: "Buy asks the wallet to approve the MANA", act: { click: { role: "button", name: { pattern: "^buy$", flags: "i" }, within: DIALOG } }, shows: ["Allow the marketplace to use your MANA in your wallet…"], within: DIALOG, release: "wallet" },
      { id: "confirming", title: "Then to send the purchase", shows: ["Confirm the purchase in your wallet…"], within: DIALOG, release: "wallet" },
      { id: "complete", title: "The purchase completes", shows: ["Purchase complete!", "Your purchase was successful! Nacho Hat is on its way to your wallet."], within: DIALOG },
    ],
  },
  {
    id: "shop/buy/ethereum-other-network",
    title: "A wallet on Polygon is asked to switch to Ethereum",
    answers: READS,
    effects: { ...NOTHING, wallet: [{ switch: 1 }] },
    scenario: () => ({ session: "web3", entry: TOKEN_PAGE, offers: offering(ethereumOrder), catalog: ETHEREUM_TOKEN, mana: { 1: 100n * MANA }, declared: { marketplaceFeatures: true }, checkout: { walletChainId: CHAIN.POLYGON } }),
    steps: [
      TOKEN_OPEN,
      { id: "review", title: "Buy says the wallet is on another network", act: BUY_NOW, shows: ["Your wallet is on Polygon. This purchase runs on Ethereum."], within: DIALOG },
      { id: "switched", title: "Switching to Ethereum lets them buy", act: { click: { role: "button", name: { pattern: "^switch to ethereum$", flags: "i" }, within: DIALOG } }, shows: ["Paid with"], within: DIALOG },
    ],
  },
  {
    id: "shop/buy/ethereum-declined",
    title: "The wallet rejects the approval",
    answers: READS,
    effects: { ...NOTHING, wallet: [ETHEREUM_APPROVE] },
    scenario: () => ({ session: "web3", entry: TOKEN_PAGE, offers: offering(ethereumOrder), catalog: ETHEREUM_TOKEN, mana: { 1: 100n * MANA }, declared: { marketplaceFeatures: true }, checkout: { walletChainId: CHAIN.ETHEREUM }, declines: true }),
    steps: [
      TOKEN_OPEN,
      { id: "review", title: "Buy opens the order's review", act: BUY_NOW, shows: ["Buy Item", "Nacho Hat"], within: DIALOG },
      { id: "declined", title: "Buy, and the wallet says no: nothing was bought", act: { click: { role: "button", name: { pattern: "^buy$", flags: "i" }, within: DIALOG } }, shows: ["You cancelled the request in your wallet. Nothing was bought."], within: DIALOG },
    ],
  },
  {
    id: "shop/buy/ethereum-reverted",
    title: "The purchase is mined and reverts",
    answers: READS,
    effects: { ...NOTHING, receipts: ["success", "reverted"], wallet: [ETHEREUM_APPROVE, ETHEREUM_ORDER] },
    scenario: () => ({ session: "web3", entry: TOKEN_PAGE, offers: offering(ethereumOrder), catalog: ETHEREUM_TOKEN, mana: { 1: 100n * MANA }, declared: { marketplaceFeatures: true }, checkout: { walletChainId: CHAIN.ETHEREUM }, mined: ["success", "reverted"] }),
    steps: [
      TOKEN_OPEN,
      { id: "review", title: "Buy opens the order's review", act: BUY_NOW, shows: ["Buy Item", "Nacho Hat"], within: DIALOG },
      { id: "failed", title: "Buy, and the sale reverts on chain: nothing was bought", act: { click: { role: "button", name: { pattern: "^buy$", flags: "i" }, within: DIALOG } }, shows: ["The purchase failed on-chain: the listing may have been sold or cancelled. Nothing was bought."], within: DIALOG },
    ],
  },
  {
    id: "shop/buy/ethereum-item",
    title: "A wallet on Ethereum buys an item minted on Ethereum: the cart takes it and its checkout sends nothing",
    answers: READS,
    // The press reached the cart (its repricing notice is gone), and the cart stays open with its line.
    effects: { ...NOTHING, cart: { lines: ["Genesis Boots"], repriced: false } },
    scenario: () => ({ session: "web3", entry: L1_ITEM_PAGE, offers: offering(ethereumMint), catalog: ETHEREUM_ITEM, mana: { 1: 100n * MANA }, declared: { marketplaceFeatures: true }, checkout: { walletChainId: CHAIN.ETHEREUM }, endsOnCart: true }),
    steps: [
      { id: "item", title: "The item page", shows: ["Genesis Boots"] },
      { id: "cart", title: "Buy puts it in the cart", act: BUY_NOW, shows: ["Genesis Boots", "Paid in MANA on Ethereum"] },
      { id: "priced", title: "Checkout prices the cart for MANA on Ethereum", act: { click: { role: "button", name: { pattern: "^checkout$", flags: "i" } } }, shows: ["Your cart is now priced for this payment. Check the total, then pay."] },
      // A known gap, kept as the Shop behaves today: on an Ethereum mint, this second Checkout sends nothing and the cart
      // gives no reason. The effects prove the press landed (it clears the repricing notice step 3 showed) and that
      // nothing was sent. When the cart gives a reason or completes the purchase, revisit this flow's expected effects
      // and the shop/control/dead-checkout control (CONTROLS) together: both are built on this silence.
      { id: "refused", title: "Checkout again: the cart stays open and nothing is sent", act: { click: { role: "button", name: { pattern: "^checkout$", flags: "i" } } }, shows: ["Genesis Boots", "Paid in MANA on Ethereum"] },
    ],
  },
  {
    id: "shop/buy/ethereum-web2",
    title: "An email account on a token for sale on Ethereum",
    answers: READS,
    effects: NOTHING,
    scenario: () => ({ session: "web2", entry: TOKEN_PAGE, offers: offering(ethereumOrder), catalog: ETHEREUM_TOKEN, mana: { 137: 100n * MANA }, declared: { marketplaceFeatures: true } }),
    steps: [
      TOKEN_OPEN,
      { id: "guide", title: "Buy says what buying on Ethereum takes", act: BUY_NOW, shows: ["Some ETH on Ethereum, to pay the network fee (gas)"], within: DIALOG },
    ],
  },
];

/**
 * `of`, with one thing changed (scenario.tsx's `tamper`, something the app sends changed on its way out, or `swallow`, a
 * press that never reaches the page): its effects differ only there.
 */
function control(id: string, title: string, of: string, change: Pick<BuyScenario, "tamper" | "swallow">): BuyFlow {
  const flow = FLOWS.find((candidate) => candidate.id === of);
  if (!flow) throw new Error(`No buy flow ${of}`);
  return { ...flow, id, title, scenario: () => ({ ...flow.scenario(), ...change }) };
}

/**
 * The negative controls (buy.browser.test.ts, with `?controls`): each one of the flows above with one thing changed, so
 * its run must fail. Sending one thing elsewhere, or losing a press the effects tell, fails on the flow's own effects (the
 * addresses keep the first and last digits of the ones they stand in for); losing the press that picks the Polygon MANA
 * row fails at the step that picks it.
 */
export const CONTROLS: BuyFlow[] = [
  control("shop/control/destination", "The Ethereum order sent to another contract", "shop/buy/ethereum-web3", {
    tamper: { to: [ETHEREUM_MARKETPLACE, "0x8e5600000000000000000000000000000000d539"] },
  }),
  control("shop/control/relay-chain", "The Credits purchase signed for Ethereum", "shop/buy/polygon-web2-credits", { tamper: { chain: 1 } }),
  control("shop/control/collection", "The Credits purchase of another collection", "shop/buy/polygon-web2-credits", {
    tamper: { relayed: [NACHO, "0x0000ffffffffffffffffffffffffffffffffc011"] },
  }),
  control("shop/control/dead-checkout", "The cart's second Checkout press never reaching the cart", "shop/buy/ethereum-item", {
    swallow: { button: /^checkout$/i, press: 2 },
  }),
  control("shop/control/unpicked-mana-web2", "The email account's MANA row never picked", "shop/buy/polygon-web2-mana", {
    swallow: { button: /^polygon mana/i, press: 1 },
  }),
  control("shop/control/unpicked-mana-web3", "The wallet's MANA row never picked", "shop/buy/polygon-web3-mana", {
    swallow: { button: /^polygon mana/i, press: 1 },
  }),
];

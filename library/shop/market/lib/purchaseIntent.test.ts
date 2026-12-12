import { readFileSync } from "node:fs";
import { join } from "node:path";
import { encodeAbiParameters, encodeFunctionData, parseAbi, type Hex } from "viem";
import { describe, expect, it, vi } from "vitest";

import { COLLECTION_STORE_ABI, CREDITS_MANAGER_ABI, MARKETPLACE_ABI } from "../../checkout/chain/abi";
import { createShopContracts, type ContractInfo } from "../../checkout/chain/contracts";
import { CHAIN } from "../../model/chain";
import type { ManaWei, UsdCents } from "../../model/money";
import type { Quote } from "../../model/settlement";
import {
  NAME_ROUTE_SELECTOR,
  nameRouteBinding,
  PUBLICATION,
  PURCHASE_SELECTORS,
  USE_CREDITS_SELECTOR,
  type NameIntent,
  type PurchaseIntent,
  type PurchaseUnit,
} from "./purchaseIntent";
import { boundKind, checkSigningIntent, IntentMismatchError, type MismatchReason } from "./signingIntent";

// A NAME route as the node builds and signs it (services/catalyst/shop/src/credits/name_route), for the NAME pin.
const ROUTE_FIXTURE = "../../../../services/catalyst/tests/fixtures/shop/across-name-route/signed-route.json";
type SignedRoute = {
  name: string;
  beneficiary: string;
  binding: string;
  chainId: number;
  creditsManager: string;
  executor: string;
  externalCall: { target: string; selector: Hex; data: Hex; expiresAt: number; salt: Hex };
};
const SIGNED_ROUTE = JSON.parse(readFileSync(join(__dirname, ROUTE_FIXTURE), "utf8")) as SignedRoute;

// The book lists no NAME executor while the registry lists none: here the route's executor is paired with its manager.
vi.mock("../../checkout/chain/contracts", async (original) => {
  const real = await original<typeof import("../../checkout/chain/contracts")>();
  const { readFileSync } = await import("node:fs");
  const route = JSON.parse(readFileSync(new URL("../../../../services/catalyst/tests/fixtures/shop/across-name-route/signed-route.json", import.meta.url), "utf8"));
  return {
    ...real,
    createShopContracts: (configured: Parameters<typeof real.createShopContracts>[0]) =>
      real.createShopContracts(configured, (chainId) => (chainId === route.chainId ? { executor: route.executor, creditsManager: route.creditsManager } : null)),
  };
});

const ACCOUNT = "0x00000000000000000000000000000000000000a1";
const ATTACKER = "0x00000000000000000000000000000000000000ee";
const SELLER = "0x00000000000000000000000000000000000000b2";
const COLLECTION = "0x00000000000000000000000000000000000000c0";
// The coupon contract (a CollectionDiscountCoupon), never the coupon manager that verifies it.
const DISCOUNT_COUPON = "0x00000000000000000000000000000000000c0cc0";
const OTHER_COUPON = "0x00000000000000000000000000000000000c0cc1";
const OTHER_COLLECTION = "0x00000000000000000000000000000000000000c1";
const CHAIN_ID = CHAIN.POLYGON;
const SALT = `0x${CHAIN_ID.toString(16).padStart(64, "0")}`;
const BOOK = createShopContracts(() => null).requireContracts(CHAIN_ID);
const MANAGER = BOOK.creditsManager!;
const STORE = BOOK.collectionStore!;
const MARKET = BOOK.offChainMarketplaces[0]!;
const OLDER_MARKET = BOOK.offChainMarketplaces[1]!;
const MANA = BOOK.mana.address;
const MANA_WEI = 10n ** 18n;
const PRICE = 100n * MANA_WEI;
const ROOT = `0x${"77".repeat(32)}` as Hex;

const credits = (cents: number): Quote => ({ method: "credits", quoted: cents as UsdCents });
const mana = (wei: bigint): Quote => ({ method: "mana", amount: wei as ManaWei });
/** A USD-pegged trade's MANA quote: its amount, and the USD price the node quoted with it. */
const manaAt = (wei: bigint, cents: number): Quote => ({ method: "mana", amount: wei as ManaWei, usdCents: cents as UsdCents });

type Json = Record<string, any>;

/** The meta-transaction a rail hands the wallet for `target`, through JSON as every wallet receives it. */
function metaTx(target: ContractInfo, data: Hex, opts: { from?: string; nonce?: string | number } = {}): Json {
  const style = target.metaTx!;
  return JSON.parse(
    JSON.stringify({
      types: {
        EIP712Domain: [
          { name: "name", type: "string" },
          { name: "version", type: "string" },
          { name: "verifyingContract", type: "address" },
          { name: "salt", type: "bytes32" },
        ],
        MetaTransaction: [
          { name: "nonce", type: "uint256" },
          { name: "from", type: "address" },
          { name: style, type: "bytes" },
        ],
      },
      domain: { name: target.name, version: target.version, verifyingContract: target.address, salt: SALT },
      primaryType: "MetaTransaction",
      message: { nonce: opts.nonce ?? "7", from: opts.from ?? ACCOUNT, [style]: data },
    }),
  );
}

function storeBuy(items: { collection?: string; itemId?: bigint; price?: bigint; beneficiary?: string }[]): Hex {
  return encodeFunctionData({
    abi: COLLECTION_STORE_ABI,
    functionName: "buy",
    args: [
      items.map((i) => ({
        collection: (i.collection ?? COLLECTION) as Hex,
        ids: [i.itemId ?? 5n],
        prices: [i.price ?? PRICE],
        beneficiaries: [(i.beneficiary ?? ACCOUNT) as Hex],
      })),
    ],
  });
}

const CHECKS = {
  uses: 1n,
  expiration: 2_000_000_000n,
  effective: 0n,
  salt: `0x${"ab".repeat(32)}` as Hex,
  contractSignatureIndex: 0n,
  signerSignatureIndex: 0n,
  allowedRoot: `0x${"00".repeat(32)}` as Hex,
  allowedProof: [] as Hex[],
  externalChecks: [] as never[],
};

type AssetIn = { assetType: bigint; contractAddress: string; value: bigint; beneficiary?: string; extra?: Hex };

/** A listing as it settles: its NFT sent (to the account, unless said), its price received (by the seller). */
function listing(opts: { sent?: AssetIn[]; received?: AssetIn[] } = {}) {
  const sent = opts.sent ?? [{ assetType: 3n, contractAddress: COLLECTION, value: 42n }];
  const received = opts.received ?? [{ assetType: 1n, contractAddress: MANA, value: PRICE, beneficiary: SELLER }];
  const asset = (a: AssetIn, beneficiary: string) => ({
    assetType: a.assetType,
    contractAddress: a.contractAddress as Hex,
    value: a.value,
    beneficiary: (a.beneficiary ?? beneficiary) as Hex,
    extra: a.extra ?? "0x",
  });
  return { signer: SELLER as Hex, signature: `0x${"11".repeat(65)}` as Hex, checks: CHECKS, sent: sent.map((a) => asset(a, ACCOUNT)), received: received.map((a) => asset(a, SELLER)) };
}

function coupon(opts: { discountPpm?: bigint; discountType?: bigint; address?: string; data?: Hex } = {}) {
  return {
    signature: `0x${"22".repeat(65)}` as Hex,
    checks: CHECKS,
    couponAddress: (opts.address ?? DISCOUNT_COUPON) as Hex,
    data: opts.data ?? encodeAbiParameters([{ type: "uint256" }, { type: "uint256" }, { type: "bytes32" }], [opts.discountType ?? 1n, opts.discountPpm ?? 100_000n, ROOT]),
    callerData: encodeAbiParameters([{ type: "tuple", components: [{ name: "proofs", type: "bytes32[][]" }] }], [{ proofs: [[ROOT]] }]),
  };
}

const accept = (trades: ReturnType<typeof listing>[]): Hex => encodeFunctionData({ abi: MARKETPLACE_ABI, functionName: "accept", args: [trades] });
const acceptWithCoupon = (trades: ReturnType<typeof listing>[], coupons: ReturnType<typeof coupon>[]): Hex =>
  encodeFunctionData({ abi: MARKETPLACE_ABI, functionName: "acceptWithCoupon", args: [trades, coupons] });

/** `call` run by the CreditsManager's useCredits, at `target`, as the rails wrap it. */
function useCredits(
  call: Hex,
  target: string,
  opts: {
    maxUncreditedValue?: bigint;
    maxCreditedValue?: bigint;
    credits?: number;
    signatures?: number;
    custom?: Hex;
    selector?: Hex;
    trailing?: string;
    expiresAt?: bigint;
    salt?: Hex;
  } = {},
): Hex {
  const count = opts.credits ?? 1;
  const signatures = opts.signatures ?? count;
  const data = encodeFunctionData({
    abi: CREDITS_MANAGER_ABI,
    functionName: "useCredits",
    args: [
      {
        credits: Array.from({ length: count }, (_, i) => ({ value: PRICE, expiresAt: 2_000_000_000n, salt: `0x${String(i + 1).padStart(64, "0")}` as Hex })),
        creditsSignatures: Array.from({ length: signatures }, () => `0x${"33".repeat(65)}` as Hex),
        externalCall: {
          target: target as Hex,
          selector: opts.selector ?? (call.slice(0, 10) as Hex),
          data: `0x${call.slice(10)}${opts.trailing ?? ""}` as Hex,
          expiresAt: opts.expiresAt ?? 2_000_000_000n,
          salt: opts.salt ?? (`0x${"44".repeat(32)}` as Hex),
        },
        customExternalCallSignature: opts.custom ?? "0x",
        maxUncreditedValue: opts.maxUncreditedValue ?? 0n,
        maxCreditedValue: opts.maxCreditedValue ?? PRICE,
      },
    ],
  });
  return data;
}

function mint(over: Partial<PurchaseUnit> = {}): PurchaseUnit {
  const method = over.method ?? "credits";
  return {
    venue: "store",
    contract: STORE.address,
    asset: { kind: "item", contract: COLLECTION, itemId: 5n },
    method,
    quote: method === "credits" ? credits(120) : mana(PRICE),
    usdQuote: credits(120),
    manaQuote: mana(PRICE),
    coupon: null,
    bundle: false,
    manaFromWallet: 0n,
    ...over,
  };
}

function resale(over: Partial<PurchaseUnit> = {}): PurchaseUnit {
  const method = over.method ?? "credits";
  return {
    venue: "market",
    contract: MARKET.address,
    asset: { kind: "token", contract: COLLECTION, tokenId: 42n },
    method,
    quote: method === "credits" ? credits(120) : mana(PRICE),
    usdQuote: credits(120),
    manaQuote: mana(PRICE),
    coupon: null,
    bundle: false,
    manaFromWallet: 0n,
    ...over,
  };
}

const purchase = (units: PurchaseUnit[], over: Partial<PurchaseIntent> = {}): PurchaseIntent => ({
  kind: "purchase",
  account: ACCOUNT,
  chainId: CHAIN_ID,
  manager: MANAGER.address,
  units,
  ...over,
});

/** Why the check refuses `typed` under `intent`, or the units it settles. */
function outcome(intent: PurchaseIntent | NameIntent, typed: unknown, spent?: ReadonlySet<number>): MismatchReason | number[] {
  try {
    return checkSigningIntent(intent, typed, spent);
  } catch (e) {
    if (e instanceof IntentMismatchError) return e.reason;
    throw e;
  }
}

describe("boundKind of a purchase", () => {
  it("names each call that buys by its selector, in either call field, whatever the domain names", () => {
    expect([...PURCHASE_SELECTORS].sort()).toEqual(["0x1863572d", "0x961a547e", "0xa4fdc78a", "0xad1e8700"]);
    expect(USE_CREDITS_SELECTOR).toBe("0x1863572d");
    const calls = [storeBuy([{}]), accept([listing()]), acceptWithCoupon([listing()], [coupon()]), useCredits(storeBuy([{}]), STORE.address)];
    for (const call of calls) {
      for (const field of ["functionData", "functionSignature"]) {
        // Even under MANA's domain, or none: where it is sent is the check's to read, not the classification's.
        expect(boundKind({ primaryType: "MetaTransaction", domain: { name: "(PoS) Decentraland MANA" }, message: { [field]: call } })).toBe("purchase");
        expect(boundKind({ primaryType: "MetaTransaction", message: { [field]: call } })).toBe("purchase");
      }
    }
  });
});

describe("a purchase paid with Credits", () => {
  it("signs a mint of the confirmed item, to the account, through the Shop's CreditsManager", () => {
    const typed = metaTx(MANAGER, useCredits(storeBuy([{}]), STORE.address));
    expect(outcome(purchase([mint()]), typed)).toEqual([0]);
  });

  it("signs a resale of the confirmed token on the listing's marketplace, an older one included", () => {
    expect(outcome(purchase([resale()]), metaTx(MANAGER, useCredits(accept([listing()]), MARKET.address)))).toEqual([0]);
    const older = resale({ contract: OLDER_MARKET.address });
    expect(outcome(purchase([older]), metaTx(MANAGER, useCredits(accept([listing()]), OLDER_MARKET.address)))).toEqual([0]);
  });

  it("signs through the CreditsManager the intent names: the Shop's current one, under its own domain", () => {
    const current = "0x00000000000000000000000000000000000c0de1";
    const typed = metaTx({ ...MANAGER, address: current as ContractInfo["address"] }, useCredits(storeBuy([{}]), STORE.address));
    expect(outcome(purchase([mint()], { manager: current }), typed)).toEqual([0]);
    // The one it replaced, or none named, and nothing is spent through it.
    expect(outcome(purchase([mint()]), typed)).toBe("domain");
    expect(outcome(purchase([mint()], { manager: null }), metaTx(MANAGER, useCredits(storeBuy([{}]), STORE.address)))).toBe("domain");
  });

  it("refuses another item, collection, recipient or venue", () => {
    const intent = purchase([mint()]);
    expect(outcome(intent, metaTx(MANAGER, useCredits(storeBuy([{ itemId: 6n }]), STORE.address)))).toBe("units");
    expect(outcome(intent, metaTx(MANAGER, useCredits(storeBuy([{ collection: OTHER_COLLECTION }]), STORE.address)))).toBe("units");
    expect(outcome(intent, metaTx(MANAGER, useCredits(storeBuy([{ beneficiary: ATTACKER }]), STORE.address)))).toBe("units");
    // A token, not the item; on the marketplace, not the store.
    expect(outcome(purchase([resale()]), metaTx(MANAGER, useCredits(accept([listing({ sent: [{ assetType: 3n, contractAddress: COLLECTION, value: 43n }] })]), MARKET.address)))).toBe("units");
    expect(outcome(purchase([resale({ contract: OLDER_MARKET.address })]), metaTx(MANAGER, useCredits(accept([listing()]), MARKET.address)))).toBe("units");
  });

  it("pairs the store with buy and a marketplace with accept or acceptWithCoupon, never across", () => {
    expect(outcome(purchase([mint()]), metaTx(MANAGER, useCredits(accept([listing()]), STORE.address)))).toBe("call");
    expect(outcome(purchase([resale()]), metaTx(MANAGER, useCredits(storeBuy([{}]), MARKET.address)))).toBe("call");
    // The selector the envelope names is the one decoded: a buy named over accept's bytes reads as neither.
    expect(outcome(purchase([resale()]), metaTx(MANAGER, useCredits(accept([listing()]), MARKET.address, { selector: "0xa4fdc78a" })))).toBe("call");
    // Anywhere else: the older marketplace's executeOrder, the CreditsManager itself, the account.
    const executeOrder = encodeFunctionData({ abi: parseAbi(["function executeOrder(address nftAddress, uint256 assetId, uint256 price)"]), functionName: "executeOrder", args: [COLLECTION, 42n, PRICE] });
    const legacy = BOOK.legacyMarketplace!.address;
    expect(outcome(purchase([resale()]), metaTx(MANAGER, useCredits(executeOrder, legacy)))).toBe("call");
    for (const target of [MANAGER.address, ACCOUNT, ATTACKER]) expect(outcome(purchase([resale()]), metaTx(MANAGER, useCredits(accept([listing()]), target)))).toBe("call");
  });

  it("refuses trailing bytes on every layer: the meta-transaction's call, the venue's call and a coupon's terms", () => {
    const intent = purchase([mint()]);
    expect(outcome(intent, metaTx(MANAGER, `${useCredits(storeBuy([{}]), STORE.address)}00` as Hex))).toBe("call");
    expect(outcome(intent, metaTx(MANAGER, useCredits(storeBuy([{}]), STORE.address, { trailing: "00" })))).toBe("call");
    expect(outcome(purchase([resale()]), metaTx(MANAGER, useCredits(accept([listing()]), MARKET.address, { trailing: "00" })))).toBe("call");
    expect(outcome(purchase([resale({ method: "mana" })]), metaTx(MARKET, `${accept([listing()])}00` as Hex))).toBe("call");
    const discounted = resale({ coupon: { couponAddress: DISCOUNT_COUPON, discountPpm: 100_000 }, manaQuote: mana(PRICE - (PRICE * 100_000n) / 1_000_000n) });
    const longTerms = `${encodeAbiParameters([{ type: "uint256" }, { type: "uint256" }, { type: "bytes32" }], [1n, 100_000n, ROOT])}${"00".repeat(32)}` as Hex;
    expect(outcome(purchase([discounted]), metaTx(MANAGER, useCredits(acceptWithCoupon([listing()], [coupon({ data: longTerms })]), MARKET.address)))).toBe("call");
    expect(outcome(purchase([discounted]), metaTx(MANAGER, useCredits(acceptWithCoupon([listing()], [coupon()]), MARKET.address)))).toEqual([0]);
  });

  it("takes nothing from the wallet for Credits alone: not one wei", () => {
    expect(outcome(purchase([mint()]), metaTx(MANAGER, useCredits(storeBuy([{}]), STORE.address, { maxUncreditedValue: 1n })))).toBe("credits");
  });

  it("takes no more from the wallet than a split's gap, for the units the call settles", () => {
    const gap = 30n * MANA_WEI;
    const split = mint({ method: "split", quote: mana(PRICE), manaFromWallet: gap });
    expect(outcome(purchase([split]), metaTx(MANAGER, useCredits(storeBuy([{}]), STORE.address, { maxUncreditedValue: gap })))).toEqual([0]);
    expect(outcome(purchase([split]), metaTx(MANAGER, useCredits(storeBuy([{}]), STORE.address, { maxUncreditedValue: gap + 1n })))).toBe("credits");
    // Another unit's gap can't cover this call's: only the units it settles count.
    const other = mint({ method: "split", quote: mana(PRICE), manaFromWallet: gap, asset: { kind: "item", contract: OTHER_COLLECTION, itemId: 5n } });
    expect(outcome(purchase([split, other]), metaTx(MANAGER, useCredits(storeBuy([{}]), STORE.address, { maxUncreditedValue: 2n * gap })))).toBe("credits");
    // A split's sale is held to its MANA price.
    expect(outcome(purchase([split]), metaTx(MANAGER, useCredits(storeBuy([{ price: PRICE + 1n }]), STORE.address, { maxUncreditedValue: gap })))).toBe("units");
  });

  it("holds a listing paid with Credits alone to the offer's MANA quote, after its coupon, whichever trade it is", () => {
    // Another trade of the item at the same price signs (the accepted residual: the same item, at the same price); at
    // another price it doesn't.
    const sameItem = (value: bigint) => ({ ...listing({ received: [{ assetType: 1n, contractAddress: MANA, value }] }), signature: `0x${"33".repeat(65)}` as Hex });
    expect(outcome(purchase([resale()]), metaTx(MANAGER, useCredits(accept([sameItem(PRICE)]), MARKET.address)))).toEqual([0]);
    expect(outcome(purchase([resale()]), metaTx(MANAGER, useCredits(accept([sameItem(2n * PRICE)]), MARKET.address)))).toBe("units");
    // With a coupon, the price after it: a MANA quote that isn't the discounted price refuses.
    const discount = { couponAddress: DISCOUNT_COUPON, discountPpm: 100_000 };
    const off = PRICE - (PRICE * 100_000n) / 1_000_000n;
    const settle = useCredits(acceptWithCoupon([listing()], [coupon()]), MARKET.address);
    expect(outcome(purchase([resale({ coupon: discount, manaQuote: mana(off) })]), metaTx(MANAGER, settle))).toEqual([0]);
    expect(outcome(purchase([resale({ coupon: discount, manaQuote: mana(PRICE) })]), metaTx(MANAGER, settle))).toBe("units");
    expect(outcome(purchase([resale({ coupon: discount, manaQuote: mana(off - 1n) })]), metaTx(MANAGER, settle))).toBe("units");
  });

  it("holds a mint paid with Credits alone to the offer's MANA quote, and refuses one without", () => {
    expect(outcome(purchase([mint()]), metaTx(MANAGER, useCredits(storeBuy([{}]), STORE.address)))).toEqual([0]);
    expect(outcome(purchase([mint()]), metaTx(MANAGER, useCredits(storeBuy([{ price: PRICE + 1n }]), STORE.address)))).toBe("units");
    expect(outcome(purchase([mint({ manaQuote: null })]), metaTx(MANAGER, useCredits(storeBuy([{}]), STORE.address)))).toBe("units");
  });

  it("bounds what Credits pay by the prices it holds, not by the credit's ceiling: a credit sized above them signs", () => {
    // The CreditsManager spends what the call costs; the node sizes a credit above it on purpose.
    expect(outcome(purchase([mint()]), metaTx(MANAGER, useCredits(storeBuy([{}]), STORE.address, { maxCreditedValue: 2n * PRICE })))).toEqual([0]);
    expect(outcome(purchase([mint()]), metaTx(MANAGER, useCredits(storeBuy([{ price: 2n * PRICE }]), STORE.address, { maxCreditedValue: 2n * PRICE })))).toBe("units");
  });

  it("refuses a node's signature over the call: only a NAME's route carries one", () => {
    expect(outcome(purchase([mint()]), metaTx(MANAGER, useCredits(storeBuy([{}]), STORE.address, { custom: `0x${"55".repeat(65)}` })))).toBe("credits");
  });

  it("holds no credit count: a group's credits are deduplicated", () => {
    expect(outcome(purchase([mint(), mint()]), metaTx(MANAGER, useCredits(storeBuy([{}, {}]), STORE.address, { credits: 3 })))).toEqual([0, 1]);
  });

  it("refuses MANA paid in place of Credits, and Credits in place of MANA", () => {
    expect(outcome(purchase([mint({ method: "mana" })]), metaTx(MANAGER, useCredits(storeBuy([{}]), STORE.address)))).toBe("units");
    expect(outcome(purchase([mint()]), metaTx(STORE, storeBuy([{}])))).toBe("units");
  });

  it("refuses a meta-transaction for someone else, another type or extra message fields", () => {
    const intent = purchase([mint()]);
    const typed = metaTx(MANAGER, useCredits(storeBuy([{}]), STORE.address));
    expect(outcome(intent, metaTx(MANAGER, useCredits(storeBuy([{}]), STORE.address), { from: ATTACKER }))).toBe("from");
    expect(outcome(intent, { ...typed, message: { ...typed.message, extra: "1" } })).toBe("message");
    expect(outcome(intent, { ...typed, types: { ...typed.types, Extra: [] } })).toBe("types");
    expect(outcome(intent, { ...typed, domain: { ...typed.domain, salt: `0x${"1".padStart(64, "0")}` } })).toBe("domain");
    expect(outcome(intent, { ...typed, domain: { ...typed.domain, name: "Decentraland Credits V2" } })).toBe("domain");
    // The store's meta-transaction names its call `functionSignature`, the manager's `functionData`.
    const swapped = { ...typed, types: { ...typed.types, MetaTransaction: metaTx(STORE, "0x").types.MetaTransaction } };
    expect(outcome(intent, swapped)).toBe("types");
  });
});

describe("a listing bought", () => {
  it("signs the price the offer quoted: MANA exactly, a USD price to its Credits quote", () => {
    // Credits alone: a MANA price is held to the offer's MANA quote (the Credits quote is in USD), and refused with none;
    // a USD price is held to the Credits quote, MANA quote or not.
    expect(outcome(purchase([resale()]), metaTx(MANAGER, useCredits(accept([listing()]), MARKET.address)))).toEqual([0]);
    const pricier = listing({ received: [{ assetType: 1n, contractAddress: MANA, value: PRICE + 1n }] });
    expect(outcome(purchase([resale()]), metaTx(MANAGER, useCredits(accept([pricier]), MARKET.address)))).toBe("units");
    expect(outcome(purchase([resale({ manaQuote: null })]), metaTx(MANAGER, useCredits(accept([listing()]), MARKET.address)))).toBe("units");
    const usd = listing({ received: [{ assetType: 2n, contractAddress: MANA, value: 12n * 10n ** 17n }] });
    expect(outcome(purchase([resale()]), metaTx(MANAGER, useCredits(accept([usd]), MARKET.address)))).toEqual([0]);
    expect(outcome(purchase([resale({ manaQuote: null })]), metaTx(MANAGER, useCredits(accept([usd]), MARKET.address)))).toEqual([0]);
    expect(outcome(purchase([resale({ quote: credits(121) })]), metaTx(MANAGER, useCredits(accept([usd]), MARKET.address)))).toBe("units");
    // MANA: the exact amount; a USD price against the offer's Credits quote, or with none, the MANA quote's own USD price.
    expect(outcome(purchase([resale({ method: "mana" })]), metaTx(MARKET, accept([listing()])))).toEqual([0]);
    expect(outcome(purchase([resale({ method: "mana", quote: mana(PRICE - 1n) })]), metaTx(MARKET, accept([listing()])))).toBe("units");
    expect(outcome(purchase([resale({ method: "mana" })]), metaTx(MARKET, accept([usd])))).toEqual([0]);
    expect(outcome(purchase([resale({ method: "mana", usdQuote: credits(121) })]), metaTx(MARKET, accept([usd])))).toBe("units");
  });

  it("holds a USD-priced listing paid in MANA with no Credits quote to the MANA quote's own USD price, and refuses one without", () => {
    // $1.20 signed: held to the cents the node quoted with the MANA amount, rounded up as the node rounds them.
    const usd = (value: bigint) => listing({ received: [{ assetType: 2n, contractAddress: MANA, value }] });
    const pegged = (usdCents?: number) => resale({ method: "mana", quote: usdCents === undefined ? mana(PRICE) : manaAt(PRICE, usdCents), usdQuote: null });
    expect(outcome(purchase([pegged(120)]), metaTx(MARKET, accept([usd(12n * 10n ** 17n)])))).toEqual([0]);
    expect(outcome(purchase([pegged(121)]), metaTx(MARKET, accept([usd(12n * 10n ** 17n + 1n)])))).toEqual([0]);
    expect(outcome(purchase([pegged(120)]), metaTx(MARKET, accept([usd(12n * 10n ** 17n + 1n)])))).toBe("units");
    expect(outcome(purchase([pegged(121)]), metaTx(MARKET, accept([usd(12n * 10n ** 17n)])))).toBe("units");
    // With no USD price on the offer, the check can't tell which listing the line named: it signs none.
    expect(outcome(purchase([pegged()]), metaTx(MARKET, accept([usd(12n * 10n ** 17n)])))).toBe("units");
    // A listing priced in MANA needs none: its amount is the quote's.
    expect(outcome(purchase([pegged()]), metaTx(MARKET, accept([listing()])))).toEqual([0]);
  });

  it("refuses anything asked of the account but MANA: an NFT, another token, a second price", () => {
    const intent = purchase([resale()]);
    const asks = [
      [{ assetType: 3n, contractAddress: OTHER_COLLECTION, value: 1n }],
      [{ assetType: 3n, contractAddress: MANA, value: 1n }],
      [{ assetType: 1n, contractAddress: OTHER_COLLECTION, value: PRICE }],
      [{ assetType: 1n, contractAddress: MANA, value: PRICE, extra: "0x01" as Hex }],
      [
        { assetType: 1n, contractAddress: MANA, value: PRICE },
        { assetType: 1n, contractAddress: MANA, value: PRICE },
      ],
      [],
    ];
    for (const received of asks) expect(outcome(intent, metaTx(MANAGER, useCredits(accept([listing({ received })]), MARKET.address)))).toBe("units");
  });

  it("sends every item of a bundle to the account, and only a bundle sends more than one", () => {
    const sent = [
      { assetType: 3n, contractAddress: COLLECTION, value: 42n },
      { assetType: 3n, contractAddress: COLLECTION, value: 43n },
    ];
    const bundle = metaTx(MANAGER, useCredits(accept([listing({ sent })]), MARKET.address));
    expect(outcome(purchase([resale({ bundle: true })]), bundle)).toEqual([0]);
    expect(outcome(purchase([resale()]), bundle)).toBe("units");
    const halfAway = metaTx(MANAGER, useCredits(accept([listing({ sent: [sent[0]!, { ...sent[1]!, beneficiary: ATTACKER }] })]), MARKET.address));
    expect(outcome(purchase([resale({ bundle: true })]), halfAway)).toBe("units");
    const away = metaTx(MANAGER, useCredits(accept([listing({ sent: [{ ...sent[0]!, beneficiary: ATTACKER }] })]), MARKET.address));
    expect(outcome(purchase([resale()]), away)).toBe("units");
  });

  it("settles a coupon unit only with that coupon, and a plain one only without", () => {
    const priced = { couponAddress: DISCOUNT_COUPON, discountPpm: 100_000 };
    const discounted = resale({ method: "mana", quote: mana(90n * MANA_WEI), coupon: priced });
    expect(outcome(purchase([discounted]), metaTx(MARKET, acceptWithCoupon([listing()], [coupon()])))).toEqual([0]);
    // Plain where a coupon was priced, a coupon where none was.
    expect(outcome(purchase([discounted]), metaTx(MARKET, accept([listing()])))).toBe("units");
    expect(outcome(purchase([resale({ method: "mana" })]), metaTx(MARKET, acceptWithCoupon([listing()], [coupon()])))).toBe("units");
    // Another discount, kind or coupon contract than the reviewed one: the manager's address isn't the coupon's either.
    for (const other of [coupon({ discountPpm: 200_000n }), coupon({ discountType: 2n }), coupon({ address: ATTACKER }), coupon({ address: MARKET.couponManager! })]) {
      expect(outcome(purchase([discounted]), metaTx(MARKET, acceptWithCoupon([listing()], [other])))).toBe("units");
    }
    expect(outcome(purchase([{ ...discounted, coupon: { ...priced, couponAddress: ATTACKER } }]), metaTx(MARKET, acceptWithCoupon([listing()], [coupon()])))).toBe("units");
    // The coupon contract the offer named is the one bound; the manager's allow-list decides whether it runs on chain.
    const named = { ...discounted, coupon: { ...priced, couponAddress: OTHER_COUPON } };
    expect(outcome(purchase([named]), metaTx(MARKET, acceptWithCoupon([listing()], [coupon({ address: OTHER_COUPON })])))).toEqual([0]);
    // The discounted MANA price, as the contract takes it.
    expect(outcome(purchase([{ ...discounted, quote: mana(PRICE) }]), metaTx(MARKET, acceptWithCoupon([listing()], [coupon()])))).toBe("units");
  });

  it("refuses a coupon list that doesn't pair one coupon with each listing, and a call that buys nothing", () => {
    const discounted = resale({ coupon: { couponAddress: DISCOUNT_COUPON, discountPpm: 100_000 } });
    expect(outcome(purchase([discounted, discounted]), metaTx(MANAGER, useCredits(acceptWithCoupon([listing(), listing()], [coupon()]), MARKET.address)))).toBe("call");
    expect(outcome(purchase([discounted]), metaTx(MANAGER, useCredits(acceptWithCoupon([listing()], [coupon(), coupon()]), MARKET.address)))).toBe("call");
    expect(outcome(purchase([resale()]), metaTx(MANAGER, useCredits(accept([]), MARKET.address)))).toBe("call");
    expect(outcome(purchase([mint()]), metaTx(MANAGER, useCredits(storeBuy([]), STORE.address)))).toBe("call");
    expect(outcome(purchase([mint({ method: "mana" })]), metaTx(STORE, storeBuy([])))).toBe("call");
  });

  it("refuses a store sale whose ids, prices and recipients don't line up", () => {
    const uneven = encodeFunctionData({
      abi: COLLECTION_STORE_ABI,
      functionName: "buy",
      args: [[{ collection: COLLECTION, ids: [5n], prices: [PRICE, PRICE], beneficiaries: [ACCOUNT as Hex] }]],
    });
    expect(outcome(purchase([mint()]), metaTx(MANAGER, useCredits(uneven, STORE.address)))).toBe("call");
  });
});

describe("a purchase paid in MANA", () => {
  it("signs the venue's own call, under its own domain, at the quoted price", () => {
    expect(outcome(purchase([mint({ method: "mana" })]), metaTx(STORE, storeBuy([{}])))).toEqual([0]);
    expect(outcome(purchase([mint({ method: "mana" })]), metaTx(STORE, storeBuy([{ price: PRICE + 1n }])))).toBe("units");
    // The call under the other venue's domain, or the CreditsManager's.
    expect(outcome(purchase([mint({ method: "mana" })]), metaTx(MARKET, storeBuy([{}])))).toBe("call");
    expect(outcome(purchase([resale({ method: "mana" })]), metaTx(STORE, accept([listing()])))).toBe("call");
    expect(outcome(purchase([mint({ method: "mana" })]), metaTx(MANAGER, storeBuy([{}])))).toBe("call");
  });
});

describe("the units a call settles", () => {
  it("pairs each item with its own unit, a mint's quantity one by one", () => {
    const two = purchase([mint({ method: "mana" }), mint({ method: "mana" })]);
    expect(outcome(two, metaTx(STORE, storeBuy([{}, {}])))).toEqual([0, 1]);
    expect(outcome(two, metaTx(STORE, storeBuy([{}, {}, {}])))).toBe("units");
  });

  it("finds a pairing when a greedy one would miss it", () => {
    // Unit 0 fits both listings (its Credits bound a MANA price, and its quote is the USD price's); unit 1 only the MANA
    // one. Taking unit 0 for the first listing would leave the second none: it moves to unit 1.
    const usd = listing({ received: [{ assetType: 2n, contractAddress: MANA, value: 12n * 10n ** 17n }] });
    const typed = metaTx(MANAGER, useCredits(accept([listing(), usd]), MARKET.address));
    expect(outcome(purchase([resale({ quote: credits(120) }), resale({ quote: credits(999) })]), typed)).toEqual([1, 0]);
    expect(outcome(purchase([resale({ quote: credits(999) }), resale({ quote: credits(999) })]), typed)).toBe("units");
  });

  it("settles only units not signed for yet", () => {
    const two = purchase([mint(), mint({ asset: { kind: "item", contract: OTHER_COLLECTION, itemId: 5n } })]);
    const first = metaTx(MANAGER, useCredits(storeBuy([{}]), STORE.address));
    expect(outcome(two, first)).toEqual([0]);
    expect(outcome(two, first, new Set([0]))).toBe("units");
    expect(outcome(two, metaTx(MANAGER, useCredits(storeBuy([{ collection: OTHER_COLLECTION }]), STORE.address)), new Set([0]))).toEqual([1]);
  });
});

describe("a purchase intent", () => {
  it("is refused when it can't hold a call: no units, a store selling a token, a malformed coupon or account", () => {
    const typed = metaTx(MANAGER, useCredits(storeBuy([{}]), STORE.address));
    const bad: PurchaseIntent[] = [
      purchase([]),
      purchase([mint({ asset: { kind: "token", contract: COLLECTION, tokenId: 5n } })]),
      purchase([mint({ coupon: { couponAddress: DISCOUNT_COUPON, discountPpm: 100_000 } })]),
      purchase([resale({ coupon: { couponAddress: DISCOUNT_COUPON, discountPpm: 0 } })]),
      purchase([resale({ coupon: { couponAddress: DISCOUNT_COUPON, discountPpm: 1_000_000 } })]),
      purchase([resale({ coupon: { couponAddress: DISCOUNT_COUPON, discountPpm: 0.5 } })]),
      purchase([resale({ coupon: { couponAddress: "not an address", discountPpm: 100_000 } })]),
      purchase([mint()], { account: "someone" }),
      purchase([mint()], { manager: "not an address" }),
      purchase([mint({ method: "credits", quote: mana(PRICE) })]),
      purchase([mint({ method: "mana", quote: credits(120) })]),
      purchase([mint({ manaFromWallet: 1n })]),
      purchase([mint({ method: "split", quote: mana(PRICE), manaFromWallet: 0n })]),
      purchase([resale({ method: "mana", quote: manaAt(PRICE, 0) })]),
      purchase([resale({ method: "mana", quote: manaAt(PRICE, 1.5) })]),
      purchase([mint({ manaQuote: credits(120) })]),
      purchase([mint({ manaQuote: mana(0n) })]),
    ];
    for (const intent of bad) expect(outcome(intent, typed)).toBe("intent");
  });

  it("signs only a purchase, and a purchase intent signs nothing else", () => {
    const transfer = encodeFunctionData({ abi: parseAbi(["function transferFrom(address from, address to, uint256 tokenId)"]), functionName: "transferFrom", args: [ACCOUNT, ATTACKER, 42n] });
    expect(outcome(purchase([resale()]), metaTx(MARKET, transfer))).toBe("kind");
    expect(outcome(purchase([resale()]), { primaryType: "Trade", message: {} })).toBe("kind");
  });
});

describe("a NAME bought with Credits", () => {
  const SIGNED = `0x${"66".repeat(65)}` as Hex;
  // The node's own route: its manager (the deployment's), its buyer and NAME, and the call it signed.
  const OWN: ContractInfo = { ...MANAGER, address: SIGNED_ROUTE.creditsManager as ContractInfo["address"] };
  const BUYER = SIGNED_ROUTE.beneficiary;
  const CALL = SIGNED_ROUTE.externalCall;
  const ROUTE_CALL = `${CALL.selector}${CALL.data.slice(2)}` as Hex;
  const name = (over: Partial<NameIntent> = {}): NameIntent => ({
    kind: "name",
    account: BUYER,
    chainId: CHAIN_ID,
    manager: OWN.address,
    priceWei: PRICE,
    manaWei: 0n,
    name: SIGNED_ROUTE.name,
    ...over,
  });
  const route = (opts: Parameters<typeof useCredits>[2] = {}, target: string = CALL.target, manager: ContractInfo = OWN) =>
    metaTx(manager, useCredits(ROUTE_CALL, target, { custom: SIGNED, expiresAt: BigInt(CALL.expiresAt), salt: CALL.salt, ...opts }), { from: BUYER });
  const random = CALL.salt.slice(34);

  it("reads the node's route as the node built it: its executor, the executor's execute, and the binding in its salt", () => {
    expect(NAME_ROUTE_SELECTOR).toBe("0xfd165a73");
    expect(CALL.selector).toBe(NAME_ROUTE_SELECTOR);
    expect(CALL.target).toBe(SIGNED_ROUTE.executor);
    expect(SIGNED_ROUTE.chainId).toBe(CHAIN_ID);
    expect(nameRouteBinding(SIGNED_ROUTE.name, BUYER)).toBe(SIGNED_ROUTE.binding);
    expect(CALL.salt.slice(0, 34)).toBe(SIGNED_ROUTE.binding);
  });

  it("signs one credit for the confirmed price, the node's route for the confirmed NAME and account, and no MANA beyond the rail's", () => {
    expect(outcome(name(), route())).toEqual([]);
    const gap = 25n * MANA_WEI;
    expect(outcome(name({ manaWei: gap }), route({ maxUncreditedValue: gap }))).toEqual([]);
    expect(outcome(name({ manaWei: gap }), route({ maxUncreditedValue: gap - 1n }))).toEqual([]);
    // The account however it is cased: the binding is over the address.
    expect(outcome(name({ account: BUYER.toUpperCase().replace("0X", "0x") }), route())).toEqual([]);
  });

  it("refuses another price, more MANA, two credits or no route signature", () => {
    expect(outcome(name(), route({ maxCreditedValue: PRICE + 1n }))).toBe("credits");
    expect(outcome(name(), route({ maxCreditedValue: PRICE - 1n }))).toBe("credits");
    expect(outcome(name(), route({ maxUncreditedValue: 1n }))).toBe("credits");
    expect(outcome(name({ manaWei: 5n }), route({ maxUncreditedValue: 6n }))).toBe("credits");
    expect(outcome(name(), route({ credits: 2 }))).toBe("credits");
    expect(outcome(name(), route({ credits: 2, signatures: 1 }))).toBe("credits");
    expect(outcome(name(), route({ signatures: 2 }))).toBe("credits");
    expect(outcome(name(), route({ custom: "0x" }))).toBe("credits");
  });

  it("refuses another CreditsManager, account or call", () => {
    expect(outcome(name({ manager: "0x00000000000000000000000000000000000c0de1" }), route())).toBe("domain");
    expect(outcome(name(), metaTx(OWN, useCredits(ROUTE_CALL, CALL.target, { custom: SIGNED, salt: CALL.salt }), { from: ATTACKER }))).toBe("from");
    expect(outcome(name(), metaTx(STORE, storeBuy([{}]), { from: BUYER }))).toBe("domain");
    expect(outcome(name(), metaTx(OWN, storeBuy([{}]), { from: BUYER }))).toBe("call");
  });

  it("refuses a route for another NAME or another account", () => {
    // The route's own NAME is not what is pinned: the confirmed one is, as typed.
    for (const other of ["DclOne2", "dclone1", "DCLONE1", "DclOne"]) expect(outcome(name({ name: other }), route()), other).toBe("call");
    // A salt bound to another NAME, or to another account, however the rest of the route reads.
    expect(outcome(name(), route({ salt: `${nameRouteBinding("Someone", BUYER)}${random}` as Hex }))).toBe("call");
    expect(outcome(name(), route({ salt: `${nameRouteBinding(SIGNED_ROUTE.name, ATTACKER)}${random}` as Hex }))).toBe("call");
    expect(outcome(name({ account: ATTACKER }), metaTx(OWN, useCredits(ROUTE_CALL, CALL.target, { custom: SIGNED, salt: CALL.salt }), { from: ATTACKER }))).toBe("call");
    // The binding is the salt's first half; the second is the node's random half, read by nothing here.
    expect(outcome(name(), route({ salt: `${SIGNED_ROUTE.binding}${"00".repeat(16)}` as Hex }))).toEqual([]);
    expect(outcome(name(), route({ salt: `0x${random}${SIGNED_ROUTE.binding.slice(2)}` as Hex }))).toBe("call");
  });

  it("refuses a route through another executor, or another call on it", () => {
    for (const target of ["0x00000000000000000000000000000000000000d0", OWN.address, STORE.address, ATTACKER]) {
      expect(outcome(name(), route({}, target)), target).toBe("call");
    }
    expect(outcome(name(), route({ selector: "0x12345678" }))).toBe("call");
    expect(outcome(name(), route({ selector: USE_CREDITS_SELECTOR }))).toBe("call");
  });

  it("refuses even the node's route when the book pairs no executor with the intent's CreditsManager", () => {
    // The registry's CreditsManager has no NAME executor: a credit spent through it registers no NAME.
    expect(outcome(name({ manager: MANAGER.address }), route({}, CALL.target, MANAGER))).toBe("call");
  });

  it("refuses a store or marketplace call as its route, whatever sits in the custom signature", () => {
    // The manager settles these by the venue's own checks, not by the node's signature, so a NAME's route is never one.
    const legacy = BOOK.legacyMarketplace!.address;
    const executeOrder = encodeFunctionData({ abi: parseAbi(["function executeOrder(address nftAddress, uint256 assetId, uint256 price)"]), functionName: "executeOrder", args: [COLLECTION, 42n, PRICE] });
    const safeExecuteOrder = encodeFunctionData({
      abi: parseAbi(["function safeExecuteOrder(address nftAddress, uint256 assetId, uint256 price, bytes fingerprint)"]),
      functionName: "safeExecuteOrder",
      args: [COLLECTION, 42n, PRICE, "0x"],
    });
    const venues: [Hex, string][] = [
      [storeBuy([{ beneficiary: ATTACKER }]), STORE.address],
      [accept([listing()]), MARKET.address],
      [accept([listing()]), OLDER_MARKET.address],
      [acceptWithCoupon([listing()], [coupon()]), MARKET.address],
      [executeOrder, legacy],
      [safeExecuteOrder, legacy],
      // On the executor itself, with the route's own salt: still a venue's call, refused as one.
      [storeBuy([{ beneficiary: ATTACKER }]), CALL.target],
    ];
    for (const [call, target] of venues) {
      for (const custom of [`0x${"01".repeat(65)}` as Hex, SIGNED, "0x01" as Hex]) {
        expect(outcome(name(), metaTx(OWN, useCredits(call, target, { custom, salt: CALL.salt }), { from: BUYER }))).toBe("call");
        expect(outcome(name({ manaWei: 5n }), metaTx(OWN, useCredits(call, target, { custom, salt: CALL.salt, maxUncreditedValue: 5n }), { from: BUYER }))).toBe("call");
      }
    }
    // The route the node signed, on the executor that takes the custom path, still signs.
    expect(outcome(name(), route())).toEqual([]);
  });

  it("is refused when it can't hold a call", () => {
    const bad = [
      name({ priceWei: 0n }),
      name({ manaWei: -1n }),
      name({ manaWei: PRICE + 1n }),
      name({ account: "someone" }),
      name({ manager: "nope" }),
      name({ name: "a" }),
      name({ name: "Dcl One" }),
      name({ name: "DclOne1234567890" }),
      name({ name: 7 as unknown as string }),
    ];
    for (const intent of bad) expect(outcome(intent, route())).toBe("intent");
  });
});

describe("a creator's publication paid with a credit", () => {
  const SIGNED = `0x${"66".repeat(65)}` as Hex;
  const collectionManager = PUBLICATION.collectionManagers[CHAIN_ID]!;
  const createCollection = `${PUBLICATION.createCollectionSelector}${"00".repeat(64)}` as Hex;
  const published = (opts: Parameters<typeof useCredits>[2] = {}, target = collectionManager, manager: ContractInfo = MANAGER) =>
    metaTx(manager, useCredits(createCollection, target, { custom: SIGNED, ...opts }));

  it("stays unbound, on any CreditsManager address: the in-app wallet's own check holds the address to the Shop's", () => {
    expect(boundKind(published())).toBeNull();
    expect(boundKind(published({}, collectionManager, { ...MANAGER, address: "0x00000000000000000000000000000000000c0de1" as ContractInfo["address"] }))).toBeNull();
  });

  it("is a purchase once any of its fields changes", () => {
    const changed = [
      published({}, ATTACKER),
      published({ selector: "0x12345678" }),
      published({ custom: "0x" }),
      published({ maxUncreditedValue: 1n }),
      published({ credits: 2 }),
      published({ credits: 2, signatures: 1 }),
      published({ signatures: 2 }),
      metaTx(MANAGER, `${useCredits(createCollection, collectionManager, { custom: SIGNED })}00` as Hex),
      { ...published(), domain: { ...published().domain, name: "Decentraland Credits V2" } },
      { ...published(), domain: { ...published().domain, version: "2.0.0" } },
      { ...published(), domain: { ...published().domain, salt: `0x${"1".padStart(64, "0")}` } },
      { ...published(), message: { nonce: "7", from: ACCOUNT, functionSignature: published().message.functionData } },
      // Both call fields: the second one could carry anything.
      { ...published(), message: { ...published().message, functionSignature: published().message.functionData } },
    ];
    for (const typed of changed) expect(boundKind(typed)).toBe("purchase");
  });

  it("is never what a purchase intent signs", () => {
    expect(outcome(purchase([mint()]), published())).toBe("kind");
  });
});

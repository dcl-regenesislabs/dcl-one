// Ports the payment-rule tests of src/shop/policy.rs and tests/shop/policy.rs to the presentation
// mirror, then checks that presentPayment renders the server's answer and reports an inconsistent one.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ASSET_KINDS, SALE_KINDS, type AssetKind, type SaleKind } from "../model/asset";
import { CHAIN } from "../model/chain";
import { manaFromWhole, manaWei, usdCents, type ManaWei } from "../model/money";
import type { PurchaseOffer } from "../model/purchase";
import { CREDIT_REASONS, type Session } from "../model/settlement";
import { optionStateText, reasonText } from "./copy";
import {
  BOOK,
  SESSIONS,
  SIGNED_OUT,
  bundleOrder,
  creatorOrder,
  foreignMint,
  l1Mint,
  legacyOrder,
  nameRegistration,
  nameResale,
  offerFor,
  parcelResale,
  rental,
  storeMint,
  web2,
  web3,
  wearableResale,
} from "./fixtures";
import { presentPayment, setSplitPaymentForTests, shownRule, type Inconsistency } from "./present";
import { manaChainOf, present, restrictions } from "./rule";

function quiet() {
  const issues: Inconsistency[] = [];
  return { issues, report: (issue: Inconsistency) => void issues.push(issue) };
}

function show(offer: PurchaseOffer, session: Session, ctx: Parameters<typeof presentPayment>[2] = {}) {
  const sink = quiet();
  const view = presentPayment(offer, session, { report: sink.report, ...ctx });
  return { view, issues: sink.issues };
}

const methods = (offer: PurchaseOffer, session: Session) => show(offer, session).view.options.map((o) => o.method);


// The split (Credits and MANA together) follows its rollout (`dapps-shop-credits-mana-split`), off unless a render says
// on: these tests cover it as it runs once it is offered.
let undoSplit: () => void = () => {};
beforeEach(() => {
  undoSplit = setSplitPaymentForTests(true);
});
afterEach(() => undoSplit());

/** Who may pay a credits-eligible line in MANA settling on `chainId`, written out rather than read from `paysManaOn`: a
 *  web3 wallet anywhere, a web2 account only on Polygon (its in-app signer holds no gas), signed out nowhere. */
function paysManaExpected(session: Session, chainId: number): boolean {
  if (session.kind === "web3") return true;
  if (session.kind === "signedOut") return false;
  if (chainId === CHAIN.POLYGON) return true;
  if (chainId === CHAIN.ETHEREUM) return false;
  throw new Error(`no expectation for chain ${chainId}`);
}

describe("the rule mirror (src/shop/policy.rs tests)", () => {
  it("the_rule_table_is_exhaustive: every AssetKind x SaleKind x session, Polygon and Ethereum, single and bundled", () => {
    for (const kind of ASSET_KINDS) {
      for (const sale of SALE_KINDS) {
        for (const chainId of [CHAIN.POLYGON, CHAIN.ETHEREUM]) {
          for (const bundle of [false, true]) {
            for (const [session, relayed] of SESSIONS.flatMap((s) => [[s, true], [s, false]] as const)) {
              const eligible =
                !bundle &&
                (((sale === "primaryMint" && (kind === "wearable" || kind === "emote")) && chainId === CHAIN.POLYGON) ||
                  (sale === "primaryNameRegistration" && kind === "name"));
              const got = present(restrictions(kind, sale, chainId, bundle), session, chainId, relayed);
              const kase = `${kind} ${sale} ${chainId} bundle=${bundle} ${session.kind} relayed=${relayed}`;
              if (eligible) {
                expect(got.default, kase).toBe("credits");
                expect(got.guidance, kase).toBeNull();
                // MANA second where the session can pay it: a web3 wallet, or a web2 account on a gasless (Polygon) settlement.
                expect(got.allowed, kase).toEqual(paysManaExpected(session, chainId) ? ["credits", "mana"] : ["credits"]);
                expect(got.reasons, kase).toEqual(
                  paysManaExpected(session, chainId) ? ["creditsFirst", "manaSecond"] : session.kind === "signedOut" ? ["creditsFirst", "signInForCredits"] : ["creditsFirst"],
                );
              } else {
                expect(got.allowed, kase).toEqual(["mana"]);
                expect(got.default, kase).toBe("mana");
                expect(got.reasons.length, kase).toBeGreaterThan(0);
                expect(got.reasons.some((r) => CREDIT_REASONS.includes(r)), `${kase}: a MANA-only line never mentions credits`).toBe(false);
                // a wallet is asked for where the session can't pay the MANA, written out: web2 off Polygon, or on a route
                // the relay doesn't take (the buyer's own transaction), which also needs gas wherever it settles
                const asks = session.kind !== "web3" && (!relayed || !paysManaExpected(session, chainId));
                expect(got.guidance !== null, kase).toBe(asks);
                if (got.guidance) expect(got.guidance.nativeGasRequired, kase).toBe(chainId === CHAIN.ETHEREUM || !relayed);
                if (kind === "parcel" || kind === "estate" || kind === "rental") expect(got.reasons, kase).toContain("landOrRental");
                if (sale === "secondary") expect(got.reasons, kase).toContain("secondarySale");
              }
            }
          }
        }
      }
    }
  });

  it("web2_guidance_names_the_network_gas_and_account", () => {
    expect(present(["secondarySale"], web2(), CHAIN.ETHEREUM).guidance).toEqual({
      chainId: CHAIN.ETHEREUM,
      nativeGasRequired: true,
      account: BOOK.buyer,
    });
    expect(present(["landOrRental"], SIGNED_OUT, CHAIN.POLYGON).guidance).toEqual({
      chainId: CHAIN.POLYGON,
      nativeGasRequired: false,
      account: null,
    });
  });
});

describe("presentPayment renders the server's answer (tests/shop/policy.rs)", () => {
  it("the_derived_table_matches_the_confirmed_rule: eleven derivable pairs, three sessions each", () => {
    let derived = 0;
    for (const kind of ASSET_KINDS) {
      for (const sale of SALE_KINDS) {
        for (const session of SESSIONS) {
          const offer = offerFor(kind as AssetKind, sale as SaleKind, session);
          if (!offer) continue;
          const kase = `${kind} ${sale} ${session.kind}`;
          const { view, issues } = show(offer, session);
          expect(issues, kase).toEqual([]);
          const eligible =
            ((kind === "wearable" || kind === "emote") && sale === "primaryMint") ||
            (kind === "name" && sale === "primaryNameRegistration");
          if (eligible) {
            // Every method the rule offers, as the check of a chosen method sees them (`everyMethod`).
            const pays = paysManaExpected(session, manaChainOf(offer));
            expect(show(offer, session, { everyMethod: true }).view.options.map((o) => o.method), kase).toEqual(pays ? ["credits", "mana"] : ["credits"]);
            // No balance passed: a web2 account is shown Credits only, as before.
            expect(view.options.map((o) => o.method), kase).toEqual(session.kind === "web3" ? ["credits", "mana"] : ["credits"]);
            expect(view.primary, kase).toBe("credits");
            expect(view.guidance, kase).toBeNull();
            // What a buyer is shown: a web2 account sees MANA only while it holds some.
            const shown = (manaBalance: bigint | null) => show(offer, session, { manaBalance: manaBalance as never }).view.options.map((o) => o.method);
            const web2Holds = session.kind === "web3" || (session.kind === "web2" && pays);
            expect(shown(null), `${kase}: balance unknown`).toEqual(session.kind === "web3" ? ["credits", "mana"] : ["credits"]);
            expect(shown(0n), `${kase}: no MANA`).toEqual(session.kind === "web3" ? ["credits", "mana"] : ["credits"]);
            expect(shown(manaFromWhole(5)), `${kase}: holds MANA`).toEqual(web2Holds ? ["credits", "mana"] : ["credits"]);
          } else {
            expect(view.options.map((o) => o.method), kase).toEqual(["mana"]);
            expect(view.primary, kase).toBe("mana");
            expect(view.manaOnly, kase).toBe(true);
            expect(view.guidance !== null, kase).toBe(!paysManaExpected(session, manaChainOf(offer)));
            // a session that can pay the MANA here is not asked for a wallet; one that can't is
            expect(view.options[0]!.state.kind === "walletRequired", kase).toBe(!paysManaExpected(session, manaChainOf(offer)));
            expect(view.reasons, kase).not.toContain("creditsFirst");
            expect(view.options[0]!.mixed, `${kase}: no credits+MANA option`).toBeNull();
          }
          derived += 1;
        }
      }
    }
    expect(derived).toBe(11 * 3);
  });

  it("a_creator_reselling_a_minted_token_is_a_secondary_sale", () => {
    const { view } = show(wearableResale(web3()), web3());
    expect(view.options.map((o) => o.method)).toEqual(["mana"]);
    expect(view.reasons).toEqual(["secondarySale"]);
    // $1 at RATE, and its $1: a USD-pegged trade's MANA quote carries its USD price.
    expect(view.options[0]!.quote).toEqual({ method: "mana", amount: manaFromWhole(2), usdCents: 100 });
  });

  it("LAND, estates and rentals are MANA only, with network, gas and account guidance for web2", () => {
    const { view } = show(parcelResale(web2()), web2());
    expect(view.guidance).toEqual({ chainId: CHAIN.ETHEREUM, nativeGasRequired: true, account: BOOK.buyer });
    expect(view.options).toEqual([
      { method: "mana", quote: { method: "mana", amount: manaFromWhole(4000) }, charge: null, state: { kind: "walletRequired" }, mixed: null },
    ]);
    expect(show(rental(SIGNED_OUT), SIGNED_OUT).view.guidance).toEqual({ chainId: CHAIN.ETHEREUM, nativeGasRequired: true, account: null });
    expect(show(rental(web3()), web3()).view.guidance).toBeNull();
  });

  it("NAME registration is credits first with the registrar second for web3; a NAME resale is MANA only", () => {
    expect(methods(nameRegistration(web3()), web3())).toEqual(["credits", "mana"]);
    expect(methods(nameRegistration(web2()), web2())).toEqual(["credits"]);
    const resale = show(nameResale(web2()), web2()).view;
    expect(resale.options.map((o) => o.method)).toEqual(["mana"]);
    expect(resale.guidance?.chainId).toBe(CHAIN.ETHEREUM);
  });

  it("a web2 account pays a Polygon resale or bundle's MANA with no wallet, and is asked for one on Ethereum", () => {
    // a Polygon wearable resale and a creator-order bundle: MANA ready (the balance read says whether it pays)
    for (const offer of [wearableResale(web2()), bundleOrder(web2())]) {
      const { view } = show(offer, web2(), { manaBalance: manaFromWhole(1000) as never });
      expect(view.options.map((o) => [o.method, o.state.kind])).toEqual([["mana", "ready"]]);
      expect(view.guidance).toBeNull();
    }
    // a legacy order on the Polygon marketplace is the buyer's own wallet's executeOrder: a wallet is asked for
    const legacy = legacyOrder(web2());
    const { view: legacyView } = show(legacy, web2(), { manaBalance: manaFromWhole(1000) as never });
    expect(legacyView.options.map((o) => [o.method, o.state.kind])).toEqual([["mana", "walletRequired"]]);
    // the wallet sends its executeOrder itself, so it pays the gas, on Polygon too
    expect(legacyView.guidance).toMatchObject({ chainId: CHAIN.POLYGON, nativeGasRequired: true });
    // a relayed trade on the same chain keeps the fee-free path (no guidance at all for a web2 account)
    expect(show(wearableResale(web2()), web2(), { manaBalance: manaFromWhole(1000) as never }).view.guidance).toBeNull();
    expect(show(legacyOrder(web3()), web3()).view.options.map((o) => o.state.kind)).toEqual(["ready"]);
    // a NAME resale and LAND settle on Ethereum, which needs gas: a wallet is asked for, with its guidance
    for (const offer of [nameResale(web2()), parcelResale(web2())]) {
      const { view } = show(offer, web2(), { manaBalance: manaFromWhole(1000) as never });
      expect(view.options.map((o) => [o.method, o.state.kind])).toEqual([["mana", "walletRequired"]]);
      expect(view.guidance?.nativeGasRequired).toBe(true);
    }
  });

  it("bundles, foreign contracts and L1 mints are MANA only", () => {
    expect(show(bundleOrder(web3()), web3()).view.reasons).toEqual(["bundle"]);
    expect(show(foreignMint(web3()), web3()).view.reasons).toEqual(["notDecentralandItem"]);
    expect(show(l1Mint(web3()), web3()).view.reasons).toEqual(["creditsChainUnsupported"]);
  });

  it("signed out: credits first, sign in to pay", () => {
    const { view } = show(storeMint(SIGNED_OUT), SIGNED_OUT);
    expect(view.reasons).toEqual(["creditsFirst", "signInForCredits"]);
    expect(view.options[0]!.state).toEqual({ kind: "signInRequired" });
  });
});

describe("inconsistent server answers are rendered safely and reported", () => {
  it("a server quote offering credits on a resale is rendered MANA only and reported", () => {
    const honest = wearableResale(web3());
    const crafted: PurchaseOffer = {
      ...honest,
      eligibility: { allowed: ["credits", "mana"], default: "credits", reasons: ["creditsFirst", "manaSecond"], guidance: null },
      quotes: [{ method: "credits", quoted: usdCents(100) }, ...honest.quotes],
    };
    const { view, issues } = show(crafted, web3());
    expect(view.options.map((o) => o.method)).toEqual(["mana"]);
    expect(view.primary).toBe("mana");
    expect(view.reasons).toEqual(["secondarySale"]);
    expect(issues.map((i) => i.code)).toEqual(
      expect.arrayContaining(["creditsOnRestricted", "defaultMismatch", "creditsQuoteOnRestricted", "creditReasonOnRestricted"]),
    );
  });

  it("credits offered on LAND are dropped, and web2 still gets the MANA guidance", () => {
    const honest = parcelResale(web2());
    const crafted: PurchaseOffer = {
      ...honest,
      eligibility: { allowed: ["credits"], default: "credits", reasons: ["creditsFirst"], guidance: null },
      quotes: [{ method: "credits", quoted: usdCents(200_000) }],
    };
    const { view, issues } = show(crafted, web2());
    expect(view.options.map((o) => [o.method, o.state.kind])).toEqual([["mana", "unavailable"]]);
    expect(view.guidance).toEqual({ chainId: CHAIN.ETHEREUM, nativeGasRequired: true, account: BOOK.buyer });
    expect(issues.map((i) => i.code)).toEqual(expect.arrayContaining(["creditsOnRestricted", "serverNarrower", "guidanceMismatch"]));
  });

  it("credits the server withholds on an eligible primary line stay the unavailable main action, never a silent MANA", () => {
    for (const session of [web3(), web2()]) {
      const honest = storeMint(session);
      const narrowed: PurchaseOffer = { ...honest, eligibility: { ...honest.eligibility, allowed: honest.eligibility.allowed.filter((m) => m !== "credits") } };
      const { view, issues } = show(narrowed, session);
      expect(view.primary).toBe("credits");
      expect(view.options[0]).toMatchObject({ method: "credits", quote: null, state: { kind: "unavailable", withheld: true } });
      expect(optionStateText("credits", view.options[0]!.state)).toBe("Paying with Credits is unavailable right now. Try again in a moment.");
      // A web2 account without MANA (none passed) is never moved to it: the withheld Credits stay its only option.
      expect(view.options.slice(1).map((o) => [o.method, o.state.kind])).toEqual(session.kind === "web3" ? [["mana", "ready"]] : []);
      expect(issues.map((i) => i.code)).toContain("serverNarrower");
      // Holding MANA, it stays second for a web2 account too, on this Polygon mint.
      if (session.kind === "web2") {
        expect(show(narrowed, session, { manaBalance: manaFromWhole(50) }).view.options.slice(1).map((o) => [o.method, o.state.kind])).toEqual([["mana", "ready"]]);
      }
    }
  });

  it("a primary sale claimed for an existing token is judged by its identity: a resale", () => {
    const honest = storeMint(web3());
    const crafted: PurchaseOffer = { ...wearableResale(web3()), sale: "primaryMint", eligibility: honest.eligibility, quotes: honest.quotes };
    const { view, issues } = show(crafted, web3());
    expect(view.manaOnly).toBe(true);
    expect(view.options.map((o) => o.method)).toEqual(["mana"]);
    expect(issues.map((i) => i.code)).toContain("saleIdentityMismatch");
  });

  it("an eligible line keeps credits as the main action whatever default the server names", () => {
    const honest = creatorOrder(web3());
    const { view, issues } = show({ ...honest, eligibility: { ...honest.eligibility, default: "mana" } }, web3());
    expect(view.primary).toBe("credits");
    expect(issues.map((i) => i.code)).toEqual(["defaultMismatch"]);
  });

  it("MANA on an eligible line is shown to a web2 buyer only while it holds some, and never on a line that needs gas", () => {
    const honest = storeMint(web2());
    const shown = (manaBalance: bigint | null) => show(honest, web2(), { manaBalance: manaBalance as never });
    expect(shown(null).view.options.map((o) => o.method)).toEqual(["credits"]);
    expect(shown(0n).view.options.map((o) => o.method)).toEqual(["credits"]);
    expect(shown(null).view.reasons).toEqual(["creditsFirst"]);
    const holds = shown(manaFromWhole(50));
    expect(holds.view.options.map((o) => [o.method, o.state.kind])).toEqual([
      ["credits", "ready"],
      ["mana", "ready"],
    ]);
    expect(holds.view.reasons).toEqual(["creditsFirst", "manaSecond"]);
    expect(holds.issues).toEqual([]);
    // Too little MANA is still MANA shown, short of the price.
    expect(shown(1n).view.options.map((o) => [o.method, o.state.kind])).toEqual([
      ["credits", "ready"],
      ["mana", "insufficientMana"],
    ]);
    // A web2 account holding MANA never sees the credits+MANA option: that stays a web3 wallet's.
    expect(holds.view.options[1]!.mixed).toBeNull();
    // Offered to a session that can't pay it (signed out), MANA is reported and not shown.
    const out = show(storeMint(web3()), SIGNED_OUT, { manaBalance: manaFromWhole(50) as never });
    expect(out.view.options.map((o) => o.method)).toEqual(["credits"]);
    expect(out.issues.map((i) => i.code)).toContain("manaWithoutWallet");
  });

  it("a chosen method is checked against every method the rule offers, none hidden for a balance (everyMethod)", () => {
    const offer = storeMint(web2());
    expect(show(offer, web2(), { everyMethod: true }).view.options.map((o) => o.method)).toEqual(["credits", "mana"]);
    expect(show(offer, web2(), { everyMethod: true, manaBalance: 0n as never }).view.options.map((o) => o.method)).toEqual(["credits", "mana"]);
    expect(show(offer, web2()).view.options.map((o) => o.method)).toEqual(["credits"]);
  });

  it("an unpriced line shows a web2 buyer MANA only while it holds some (shownRule)", () => {
    const rule = present([], web2(), CHAIN.POLYGON);
    expect(shownRule(rule, web2(), null).allowed).toEqual(["credits"]);
    expect(shownRule(rule, web2(), null).reasons).toEqual(["creditsFirst"]);
    expect(shownRule(rule, web2(), manaFromWhole(1)).allowed).toEqual(["credits", "mana"]);
    expect(shownRule(present([], web3(), CHAIN.POLYGON), web3(), null).allowed).toEqual(["credits", "mana"]);
    // A MANA-only line keeps MANA whoever the buyer is.
    expect(shownRule(present(["secondarySale"], web2(), CHAIN.POLYGON), web2(), null).allowed).toEqual(["mana"]);
  });

  it("the default reporter is used when none is passed", async () => {
    const { setPaymentInconsistencyReporter } = await import("./present");
    const seen = vi.fn();
    const restore = setPaymentInconsistencyReporter(seen);
    const honest = creatorOrder(web3());
    presentPayment({ ...honest, eligibility: { ...honest.eligibility, default: "mana" } }, web3());
    restore();
    expect(seen).toHaveBeenCalledWith(expect.objectContaining({ code: "defaultMismatch" }));
  });
});

describe("balances decide an option's state, never its method", () => {
  it("insufficient credits is an explicit top-up; the main action stays credits and web2 without MANA sees none", () => {
    const { view } = show(storeMint(web2()), web2(), { creditsBalance: usdCents(100), manaBalance: 0n as never });
    expect(view.primary).toBe("credits");
    expect(view.options).toHaveLength(1);
    expect(view.options[0]!.charge).toBe(120);
    expect(view.options[0]!.state).toEqual({ kind: "topUpRequired", balance: 100, required: 120, short: 20 });
    expect(optionStateText("credits", view.options[0]!.state)).toMatch(/Top up/);
  });

  it("a web3 buyer short of credits still defaults to credits; MANA stays second", () => {
    const { view } = show(storeMint(web3()), web3(), { creditsBalance: usdCents(0), manaBalance: manaFromWhole(50) });
    expect(view.primary).toBe("credits");
    expect(view.options.map((o) => [o.method, o.state.kind])).toEqual([
      ["credits", "topUpRequired"],
      ["mana", "ready"],
    ]);
  });

  it("credits+MANA lives inside the MANA option: 327c held on a 410c mint is 32 credits and 9 MANA, of the whole 410c price", () => {
    const offer = storeMint(web3());
    const priced: PurchaseOffer = {
      ...offer,
      quotes: [{ method: "credits", quoted: usdCents(410) }, { method: "mana", amount: manaWei(41n * 10n ** 18n) }],
    };
    const { view } = show(priced, web3(), { creditsBalance: usdCents(327), manaBalance: manaFromWhole(10) });
    const mana = view.options.find((o) => o.method === "mana")!;
    expect(mana.mixed).toEqual({ priceCents: 410, creditsCents: 320, credits: 32, manaWei: manaFromWhole(9) });
    expect(view.options[0]!.state.kind).toBe("topUpRequired");
    expect(show(priced, web3(), { creditsBalance: usdCents(327), manaBalance: manaFromWhole(8) }).view.options[1]!.mixed).toBeNull();
  });

  it("offers the credits+MANA split only when the render's rollout is on AND the node marks the offer splittable", () => {
    const offer = storeMint(web3());
    const priced: PurchaseOffer = {
      ...offer,
      quotes: [{ method: "credits", quoted: usdCents(410) }, { method: "mana", amount: manaWei(41n * 10n ** 18n) }],
    };
    expect(priced.splittable).toBe(true);
    const balances = { creditsBalance: usdCents(327), manaBalance: manaFromWhole(10) };
    const mixed = (o: PurchaseOffer, ctx: Parameters<typeof presentPayment>[2]) => show(o, web3(), ctx).view.options.find((v) => v.method === "mana")!.mixed;
    // As this file runs (its tests turn it on), the node's mark is enough.
    expect(mixed(priced, balances)).not.toBeNull();
    undoSplit();
    // The rollout not said, or off for this render: the mark alone offers nothing, and credits stay a top-up.
    expect(mixed(priced, balances)).toBeNull();
    expect(mixed(priced, { ...balances, split: false })).toBeNull();
    expect(show(priced, web3(), balances).view.options[0]!.state.kind).toBe("topUpRequired");
    // On for this render: offered, and only for this render.
    expect(mixed(priced, { ...balances, split: true })).not.toBeNull();
    expect(mixed(priced, balances)).toBeNull();
    // On, for an offer the node does not mark (an older node, or its rollout off): nothing.
    expect(mixed({ ...priced, splittable: false }, { ...balances, split: true })).toBeNull();
  });

  it("offers no credits+MANA split when the wallet's MANA cannot cover the rest", () => {
    const offer = storeMint(web3());
    const mixed = (manaBalance: ManaWei | null) => show(offer, web3(), { creditsBalance: usdCents(50), manaBalance }).view.options.find((v) => v.method === "mana")!.mixed;
    // 5 Credits paid, 1.3 MANA left for the wallet.
    expect(mixed(null)).toEqual(expect.objectContaining({ credits: 5, creditsCents: 50, manaWei: 13n * 10n ** 17n }));
    expect(mixed(manaWei(13n * 10n ** 17n))).not.toBeNull();
    expect(mixed(manaFromWhole(1))).toBeNull();
  });

  it("a USD-pegged listing offers no credits+MANA split: its MANA is only fixed at settlement", () => {
    const { view } = show(creatorOrder(web3()), web3(), { creditsBalance: usdCents(30), manaBalance: manaFromWhole(10) });
    expect(view.options.map((o) => o.method)).toEqual(["credits", "mana"]);
    expect(view.options.find((o) => o.method === "mana")!.mixed).toBeNull();
    expect(view.options[0]!.state.kind).toBe("topUpRequired");
  });

  it("a NAME registration offers no credits+MANA split: the credits node authorizes no part of one", () => {
    const offer = nameRegistration(web3());
    const priced: PurchaseOffer = {
      ...offer,
      quotes: [{ method: "credits", quoted: usdCents(410) }, { method: "mana", amount: manaWei(41n * 10n ** 18n) }],
    };
    const { view } = show(priced, web3(), { creditsBalance: usdCents(327), manaBalance: manaFromWhole(10) });
    expect(view.options.map((o) => o.method)).toEqual(["credits", "mana"]);
    expect(view.options.find((o) => o.method === "mana")!.mixed).toBeNull();
    expect(view.options[0]!.state.kind).toBe("topUpRequired");
  });

  it("not enough MANA is stated on the MANA option", () => {
    const { view } = show(parcelResale(web3()), web3(), { manaBalance: manaFromWhole(3999) });
    expect(view.options[0]!.state).toEqual({
      kind: "insufficientMana",
      balance: manaFromWhole(3999),
      required: manaFromWhole(4000),
      short: manaFromWhole(1),
    });
  });
});

describe("outages keep the correct choices with an explanation", () => {
  const outage = (offer: PurchaseOffer): PurchaseOffer => ({
    ...offer,
    quotes: offer.quotes.filter((q) => q.method !== "credits"),
    unavailable: [{ method: "credits", missing: "manaUsdRate" }],
  });

  it("web3: credits stays the unavailable main action and MANA stays second", () => {
    const { view, issues } = show(outage(storeMint(web3())), web3());
    expect(issues).toEqual([]);
    expect(view.primary).toBe("credits");
    expect(view.options.map((o) => [o.method, o.state.kind])).toEqual([
      ["credits", "unavailable"],
      ["mana", "ready"],
    ]);
    expect(optionStateText("credits", view.options[0]!.state)).toBe(
      "The Credits price is unavailable right now: the MANA price feed is not answering. Try again in a moment.",
    );
  });

  it("web2: a Polygon resale whose MANA can't be priced is unavailable, not a wallet's to pay, with no rule mismatch", () => {
    // the server sends no MANA settlement when the MANA quote is incomplete: no call to read the route from
    const manaOutage = (offer: PurchaseOffer): PurchaseOffer => ({
      ...offer,
      quotes: offer.quotes.filter((q) => q.method !== "mana"),
      settlement: offer.settlement.filter((x) => x.method !== "mana"),
      unavailable: [{ method: "mana", missing: "manaUsdRate" }],
    });
    for (const offer of [wearableResale(web2()), bundleOrder(web2())]) {
      const { view, issues } = show(manaOutage(offer), web2(), { manaBalance: manaFromWhole(1000) as never });
      expect(issues).toEqual([]);
      expect(view.guidance).toBeNull();
      expect(view.options.map((o) => [o.method, o.state.kind])).toEqual([["mana", "unavailable"]]);
    }
    const { view, issues } = show(manaOutage(legacyOrder(web2())), web2(), { manaBalance: manaFromWhole(1000) as never });
    expect(issues).toEqual([]);
    // a legacy order reads the same during the outage: MANA unavailable, the server and the rule agreeing
    expect(view.options.map((o) => [o.method, o.state.kind])).toEqual([["mana", "unavailable"]]);
  });

  it("web2: the credits option stays, unavailable, and MANA is not offered in its place without MANA held", () => {
    const { view } = show(outage(storeMint(web2())), web2(), { manaBalance: null });
    expect(view.options.map((o) => [o.method, o.state.kind])).toEqual([["credits", "unavailable"]]);
    expect(view.guidance).toBeNull();
    // Holding MANA, it stays second, as for a web3 wallet.
    const holds = show(outage(storeMint(web2())), web2(), { manaBalance: manaFromWhole(50) });
    expect(holds.view.primary).toBe("credits");
    expect(holds.view.options.map((o) => [o.method, o.state.kind])).toEqual([
      ["credits", "unavailable"],
      ["mana", "ready"],
    ]);
  });

  it("a missing quote with no stated outage is still unavailable, and reported", () => {
    const offer = storeMint(web2());
    const { view, issues } = show({ ...offer, quotes: [] }, web2(), { manaBalance: null });
    expect(view.options[0]!.state).toEqual({ kind: "unavailable", missing: null });
    expect(issues.map((i) => i.code)).toEqual(["missingQuote"]);
  });
});

describe("the words", () => {
  it("MANA-only explanations never mention credits", () => {
    for (const reason of ["secondarySale", "landOrRental", "notDecentralandItem", "bundle", "creditsChainUnsupported", "unsupportedCombination"] as const) {
      expect(reasonText(reason)).not.toMatch(/credit/i);
    }
    expect(optionStateText("mana", { kind: "walletRequired" })).not.toMatch(/credit/i);
  });
});

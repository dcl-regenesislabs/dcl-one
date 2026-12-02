import { getAddress } from "viem";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  acceptCall,
  BUYER,
  COLLECTION,
  COLLECTION_STORE,
  CREDIT_SALT,
  CREDITS_MANAGER,
  creditsTypedData,
  MARKETPLACE_V3,
  NOW_SECONDS,
  POLYGON_MANA,
  SELLER,
  storeBuyCall,
  trade,
  creditsCall,
  ZERO_BYTES32,
} from "./auth-credits-fixtures";
import { RefusedDecentralandCall } from "./auth-request-route";
import {
  checkCreditsMetaTransaction,
  purchaseCounterparties,
  recognizeCreditsPurchase,
  toCredits,
  type CreditsRecognition,
} from "./auth-credits-purchase";
import { CREDITS_MANAGER_ABI } from "./auth-credits-abis";
import { AMOY, POLYGON, decodeCanonicalCall } from "./auth-relay-contracts";

const recognize = (typedData: unknown = creditsTypedData(), signer = BUYER): CreditsRecognition | null => {
  // The call read straight off the calldata: what recognizeCreditsPurchase makes of it, before any gate.
  const functionData = (typedData as { message?: { functionData?: string } }).message?.functionData ?? "0x";
  const call = decodeCanonicalCall(CREDITS_MANAGER_ABI, functionData);
  return call ? recognizeCreditsPurchase(CREDITS_MANAGER, call, { signer, chainId: POLYGON, nowSeconds: NOW_SECONDS }) : null;
};
const reasonOf = (functionData: string) => {
  const result = recognize(creditsTypedData(functionData));
  return result?.status === "unsupported" ? result.reason : result?.status;
};

describe("toCredits", () => {
  it("rounds a USD-pegged price up to the next whole credit (one credit is 1e17 USD wei)", () => {
    expect(toCredits(5n * 10n ** 17n)).toBe(5n);
    expect(toCredits(5n * 10n ** 17n + 1n)).toBe(6n);
    expect(toCredits(1n)).toBe(1n);
  });
});

describe("a credits purchase on a marketplace", () => {
  it("is read out of the signed bytes: the item, the buyer, the price, the credit and the soonest deadline", () => {
    expect(recognize()).toEqual({
      status: "recognized",
      purchase: {
        creditsManagerAddress: CREDITS_MANAGER,
        via: "marketplace",
        settlementAddress: MARKETPLACE_V3,
        asset: { kind: "collection_item", contractAddress: COLLECTION, itemId: "7" },
        recipient: BUYER,
        seller: SELLER,
        paymentBeneficiary: SELLER,
        paymentTokenAddress: POLYGON_MANA,
        price: { kind: "usd_pegged", usdWei: 5n * 10n ** 17n, credits: 5n },
        maxCreditedValueWei: 6n * 10n ** 18n,
        creditSalt: CREDIT_SALT,
        tradeExpiresAt: BigInt(NOW_SECONDS + 3600),
        creditExpiresAt: BigInt(NOW_SECONDS + 600),
        expiresAt: BigInt(NOW_SECONDS + 600),
      },
    });
  });

  it("reads a MANA price as MANA, a resold token as one, and a zero payment beneficiary as the seller", () => {
    const resale = trade({
      sent: [{ assetType: 3n, contractAddress: COLLECTION, value: 42n, beneficiary: BUYER, extra: "0x" }],
      received: [
        { assetType: 1n, contractAddress: POLYGON_MANA, value: 10n ** 18n, beneficiary: "0x0000000000000000000000000000000000000000", extra: "0x" },
      ],
    });
    const result = recognize(creditsTypedData(creditsCall({ externalCallData: acceptCall([resale]) })));
    expect(result).toMatchObject({
      status: "recognized",
      purchase: {
        asset: { kind: "erc721", tokenId: "42" },
        price: { kind: "mana", manaWei: 10n ** 18n },
        paymentBeneficiary: SELLER,
      },
    });
  });

  it("is not one this screen describes when anything about it isn't the single plain purchase", () => {
    const later = BigInt(NOW_SECONDS + 600);
    const withTrade = (t: Parameters<typeof trade>[0]) => creditsCall({ externalCallData: acceptCall([trade(t)]) });
    const cases: Array<[string, string]> = [
      [creditsCall({ customExternalCallSignature: "0x1234" }), "custom_external_call"],
      [creditsCall({ maxUncreditedValue: 1n }), "own_wallet_spend"],
      [
        creditsCall({
          credits: [
            { value: 1n, expiresAt: later, salt: CREDIT_SALT },
            { value: 1n, expiresAt: later, salt: CREDIT_SALT },
          ],
          creditsSignatures: ["0x01", "0x02"],
        }),
        "credit_count",
      ],
      [creditsCall({ credits: [{ value: 1n, expiresAt: BigInt(NOW_SECONDS), salt: CREDIT_SALT }] }), "expired"],
      [creditsCall({ externalCallData: acceptCall([trade(), trade()]) }), "multiple_trades"],
      [withTrade({ allowedRoot: `0x${"11".repeat(32)}` }), "gated_trade"],
      [withTrade({ externalChecks: [{ contractAddress: COLLECTION, selector: "0x70a08231", value: "0x", required: true }] }), "external_checks"],
      [withTrade({ expiration: BigInt(NOW_SECONDS) }), "expired"],
      [withTrade({ effective: BigInt(NOW_SECONDS + 10) }), "expired"],
      [withTrade({ sent: [{ assetType: 4n, contractAddress: COLLECTION, value: 7n, beneficiary: SELLER, extra: "0x" }] }), "another_recipient"],
      [withTrade({ sent: [{ assetType: 4n, contractAddress: COLLECTION, value: 7n, beneficiary: BUYER, extra: "0x01" }] }), "asset_type"],
      [
        withTrade({ received: [{ assetType: 1n, contractAddress: COLLECTION, value: 1n, beneficiary: SELLER, extra: "0x" }] }),
        "payment_token",
      ],
      [withTrade({ received: [{ assetType: 1n, contractAddress: POLYGON_MANA, value: 1n, beneficiary: BUYER, extra: "0x" }] }), "self_payment"],
      [withTrade({ received: [{ assetType: 2n, contractAddress: POLYGON_MANA, value: 0n, beneficiary: SELLER, extra: "0x" }] }), "no_price"],
      [creditsCall({ target: COLLECTION }), "not_a_marketplace"],
      [creditsCall({ externalCallData: storeBuyCall() }), "not_an_accept"],
    ];
    for (const [functionData, reason] of cases) {
      expect(reasonOf(functionData), reason).toBe(reason);
    }
  });
});

describe("a credits purchase from the collection store", () => {
  it("is one item minted to the buyer at a MANA price, deadline the credit's", () => {
    const result = recognize(creditsTypedData(creditsCall({ target: COLLECTION_STORE, externalCallData: storeBuyCall() })));
    expect(result).toMatchObject({
      status: "recognized",
      purchase: {
        via: "collection_store",
        settlementAddress: COLLECTION_STORE,
        asset: { kind: "collection_item", contractAddress: COLLECTION, itemId: "7" },
        price: { kind: "mana", manaWei: 10n ** 18n },
        seller: null,
        paymentBeneficiary: null,
        tradeExpiresAt: null,
        expiresAt: BigInt(NOW_SECONDS + 600),
      },
    });
  });

  it("is not one for another beneficiary, or several items", () => {
    const toOther = storeBuyCall([{ collection: COLLECTION, ids: [7n], prices: [1n], beneficiaries: [SELLER] }]);
    expect(reasonOf(creditsCall({ target: COLLECTION_STORE, externalCallData: toOther }))).toBe("another_recipient");
    const two = storeBuyCall([{ collection: COLLECTION, ids: [7n, 8n], prices: [1n, 1n], beneficiaries: [BUYER, BUYER] }]);
    expect(reasonOf(creditsCall({ target: COLLECTION_STORE, externalCallData: two }))).toBe("multiple_items");
  });
});

// What the check reads as a purchase's call, and nothing for anything it doesn't (left to the generic review or refused).
function readCreditsMetaTransaction(typedData: unknown, signer: string, chainId: number, nowSeconds: number) {
  try {
    return checkCreditsMetaTransaction(typedData, signer, chainId, "eth_signTypedData_v4", nowSeconds);
  } catch {
    return null;
  }
}

describe("reading the MetaTransaction a credits purchase signs", () => {
  it("reads the typed data as a JSON string too", () => {
    expect(readCreditsMetaTransaction(JSON.stringify(creditsTypedData()), BUYER, POLYGON, NOW_SECONDS)?.functionName).toBe("useCredits");
  });

  it("reads nothing that isn't exactly the MetaTransaction the CreditsManager hashes, for this signer and chain", () => {
    const base = creditsTypedData();
    const variants: Array<[string, unknown]> = [
      ["an extra top-level key", { ...base, note: "unsigned" }],
      ["an extra struct", { ...base, types: { ...base.types, Extra: [] } }],
      ["another domain name", { ...base, domain: { ...base.domain, name: "Decentraland Credits " } }],
      ["another version", { ...base, domain: { ...base.domain, version: "2.0.0" } }],
      ["another contract", { ...base, domain: { ...base.domain, verifyingContract: MARKETPLACE_V3 } }],
      ["another chain", { ...base, domain: { ...base.domain, salt: `0x${(80002).toString(16).padStart(64, "0")}` } }],
      ["an extra domain field", { ...base, domain: { ...base.domain, chainId: 137 } }],
      ["a reordered struct", { ...base, types: { ...base.types, MetaTransaction: [...base.types.MetaTransaction].reverse() } }],
      ["an undeclared message field", { ...base, message: { ...base.message, functionSignature: "0x" } }],
      ["another sender", creditsTypedData(creditsCall(), SELLER)],
      ["a fractional nonce", { ...base, message: { ...base.message, nonce: 1.5 } }],
      ["calldata that isn't useCredits", creditsTypedData(acceptCall())],
      ["not JSON", "{"],
    ];
    for (const [what, typedData] of variants) {
      expect(readCreditsMetaTransaction(typedData, BUYER, POLYGON, NOW_SECONDS), what).toBeNull();
    }
    expect(readCreditsMetaTransaction(base, BUYER, AMOY, NOW_SECONDS), "the Amoy manager").toBeNull();
    expect(readCreditsMetaTransaction(base, BUYER, 1, NOW_SECONDS), "a chain with no manager").toBeNull();
  });

  it("accepts checksummed addresses, as wallets send them", () => {
    const checksummed = creditsTypedData(creditsCall(), getAddress(BUYER));
    const typedData = { ...checksummed, domain: { ...checksummed.domain, verifyingContract: getAddress(CREDITS_MANAGER) } };
    expect(readCreditsMetaTransaction(typedData, getAddress(BUYER), POLYGON, NOW_SECONDS)?.functionName).toBe("useCredits");
  });
});

describe("purchaseCounterparties", () => {
  it("lists every address the purchase reaches once, without the zero address", () => {
    const result = recognize();
    if (result?.status !== "recognized") throw new Error("expected a purchase");
    expect(purchaseCounterparties(result.purchase).sort()).toEqual([MARKETPLACE_V3, COLLECTION, BUYER, POLYGON_MANA, SELLER].sort());
    expect(ZERO_BYTES32).toHaveLength(66);
  });
});

describe("checkCreditsMetaTransaction", () => {
  const AMOY_MANAGER = "0x8052a560e6e6ac86eeb7e711a4497f639b322fb3";
  const amoySalt = `0x${(80002).toString(16).padStart(64, "0")}`;
  const refusal = (typedData: unknown) => {
    try {
      checkCreditsMetaTransaction(typedData, BUYER, POLYGON, "eth_signTypedData_v4", NOW_SECONDS);
    } catch (err) {
      expect(err).toBeInstanceOf(RefusedDecentralandCall);
      return (err as RefusedDecentralandCall).rejection;
    }
    throw new Error("expected a refusal");
  };

  it("leaves typed data aimed at no Credits contract to the generic review", () => {
    // Another contract's typed data, whatever its primary type, is not the Credits contract's business here.
    expect(
      checkCreditsMetaTransaction(
        { ...creditsTypedData(), primaryType: "Permit", domain: { ...creditsTypedData().domain, verifyingContract: POLYGON_MANA } },
        BUYER,
        POLYGON,
        "eth_signTypedData_v4",
        NOW_SECONDS,
      ),
    ).toBeNull();
    const toMana = creditsTypedData();
    expect(
      checkCreditsMetaTransaction({ ...toMana, domain: { ...toMana.domain, verifyingContract: POLYGON_MANA } }, BUYER, POLYGON, "eth_signTypedData_v4", NOW_SECONDS),
    ).toBeNull();
    expect(checkCreditsMetaTransaction("not json", BUYER, POLYGON, "eth_signTypedData_v4", NOW_SECONDS)).toBeNull();
  });

  it("refuses anything but a MetaTransaction signed for the Credits contract", () => {
    for (const primaryType of ["Permit", "Order", "metatransaction"]) {
      expect(refusal({ ...creditsTypedData(), primaryType }), primaryType).toEqual({
        code: -32602,
        kind: "unrelayed_call",
        message:
          'The "eth_signTypedData_v4" request signs something other than a MetaTransaction for the Decentraland Credits contract, which this page doesn\'t sign',
      });
    }
  });

  it("passes the exact purchase signature", () => {
    expect(checkCreditsMetaTransaction(creditsTypedData(), BUYER, POLYGON, "eth_signTypedData_v4", NOW_SECONDS)?.functionName).toBe("useCredits");
  });

  it("refuses the Credits contract of another chain, or this one's under another chain's salt", () => {
    const base = creditsTypedData();
    expect(refusal({ ...base, domain: { ...base.domain, verifyingContract: AMOY_MANAGER, salt: amoySalt } })).toMatchObject({
      kind: "wrong_chain",
      code: -32602,
      message:
        'The "eth_signTypedData_v4" request is for the Decentraland Credits contract on chain 80002, but this site\'s purchases are on chain 137',
    });
    expect(refusal({ ...base, domain: { ...base.domain, salt: amoySalt } }).kind).toBe("wrong_chain");
  });

  it("refuses another function on the Credits contract", () => {
    expect(refusal(creditsTypedData(`0x12345678${"00".repeat(32)}`))).toMatchObject({
      kind: "unrelayed_call",
      message:
        'The "eth_signTypedData_v4" request calls a function other than useCredits on the Decentraland Credits contract, which this page doesn\'t sign',
    });
  });

  it("refuses an exact useCredits that isn't the single plain purchase the Explorer sends", () => {
    const later = BigInt(NOW_SECONDS + 600);
    const cases: Array<[string, string]> = [
      [creditsCall({ customExternalCallSignature: "0x1234" }), "custom_external_call"],
      [creditsCall({ maxUncreditedValue: 1n }), "own_wallet_spend"],
      [
        creditsCall({
          credits: [
            { value: 1n, expiresAt: later, salt: CREDIT_SALT },
            { value: 1n, expiresAt: later, salt: CREDIT_SALT },
          ],
          creditsSignatures: ["0x01", "0x02"],
        }),
        "credit_count",
      ],
      [creditsCall({ credits: [{ value: 1n, expiresAt: BigInt(NOW_SECONDS), salt: CREDIT_SALT }] }), "expired"],
      [creditsCall({ target: COLLECTION }), "not_a_marketplace"],
    ];
    for (const [functionData, reason] of cases) {
      expect(refusal(creditsTypedData(functionData)), reason).toEqual({
        code: -32602,
        kind: "unrelayed_call",
        message: `The "eth_signTypedData_v4" request's useCredits call is not a purchase this page signs (${reason})`,
      });
    }
  });

  it("refuses anything about it the SDK wouldn't build", () => {
    const base = creditsTypedData();
    for (const typedData of [
      { ...base, note: "unsigned" },
      { ...base, types: { ...base.types, Extra: [] } },
      { ...base, domain: { ...base.domain, name: "Decentraland Credits " } },
      { ...base, message: { ...base.message, extra: 1 } },
      creditsTypedData(creditsCall(), SELLER),
      creditsTypedData(`${creditsCall()}00`),
    ]) {
      expect(refusal(typedData).kind).toBe("malformed_signature");
    }
  });
});

describe("when the build settles credits through its own CreditsManager", () => {
  const OWN = "0xb65fd692d15c30c3adcacdd5ccf80e1facecfc7c";
  const aimedAt = (verifyingContract: string) => {
    const base = creditsTypedData();
    return { ...base, domain: { ...base.domain, verifyingContract } };
  };

  beforeEach(() => {
    vi.stubEnv("VITE_SHOP_CHAIN_ID", "137");
    vi.stubEnv("VITE_SHOP_CREDITS_MANAGER", OWN);
  });

  afterEach(() => vi.unstubAllEnvs());

  it("should read the purchase signed for the manager the build names", () => {
    expect(checkCreditsMetaTransaction(aimedAt(OWN), BUYER, POLYGON, "eth_signTypedData_v4", NOW_SECONDS)?.functionName).toBe("useCredits");
  });

  it("should refuse a purchase signed for the manager it replaced, never leave it to the generic review", () => {
    try {
      checkCreditsMetaTransaction(aimedAt(CREDITS_MANAGER), BUYER, POLYGON, "eth_signTypedData_v4", NOW_SECONDS);
    } catch (err) {
      expect((err as RefusedDecentralandCall).rejection).toEqual({
        code: -32602,
        kind: "unrelayed_call",
        message: `The "eth_signTypedData_v4" request is for a Decentraland Credits contract this site does not purchase through`,
      });
      return;
    }
    throw new Error("expected a refusal");
  });
});

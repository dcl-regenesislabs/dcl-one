import { encodeFunctionData, parseAbi } from "viem";
import { describe, expect, it } from "vitest";

import { CHAIN } from "../../model/chain";
import { deployedOffChainMarketplaces, latestOffChainMarketplace, manaToken } from "./contracts";
import { boundKind, checkSigningIntent, IntentMismatchError, type BidIntent, type ListingIntent, type TransferIntent } from "./signingIntent";

const ACCOUNT = "0x00000000000000000000000000000000000000a1";
const ATTACKER = "0x00000000000000000000000000000000000000ee";
const FRIEND = "0x00000000000000000000000000000000000000f1";
const COLLECTION = "0x00000000000000000000000000000000000000c0";
const CHAIN_ID = CHAIN.POLYGON;
const MARKET = latestOffChainMarketplace(CHAIN_ID);
const MANA = manaToken(CHAIN_ID).address;
const SALT = `0x${CHAIN_ID.toString(16).padStart(64, "0")}`;
const EXPIRES_MS = Date.UTC(2027, 0, 1);
const EXPIRES_S = String(EXPIRES_MS / 1000);
const PRICE = 100n * 10n ** 18n;

// The Trade typed data as the Shop's `tradeTypedData` and the creators' `tradeSigner` hand it to the wallet: through
// JSON, so every uint256 is a decimal string.
const TYPES = {
  EIP712Domain: [
    { name: "name", type: "string" },
    { name: "version", type: "string" },
    { name: "verifyingContract", type: "address" },
    { name: "salt", type: "bytes32" },
  ],
  Trade: [
    { name: "checks", type: "Checks" },
    { name: "sent", type: "AssetWithoutBeneficiary[]" },
    { name: "received", type: "Asset[]" },
  ],
  Asset: [
    { name: "assetType", type: "uint256" },
    { name: "contractAddress", type: "address" },
    { name: "value", type: "uint256" },
    { name: "extra", type: "bytes" },
    { name: "beneficiary", type: "address" },
  ],
  AssetWithoutBeneficiary: [
    { name: "assetType", type: "uint256" },
    { name: "contractAddress", type: "address" },
    { name: "value", type: "uint256" },
    { name: "extra", type: "bytes" },
  ],
  Checks: [
    { name: "uses", type: "uint256" },
    { name: "expiration", type: "uint256" },
    { name: "effective", type: "uint256" },
    { name: "salt", type: "bytes32" },
    { name: "contractSignatureIndex", type: "uint256" },
    { name: "signerSignatureIndex", type: "uint256" },
    { name: "allowedRoot", type: "bytes32" },
    { name: "externalChecks", type: "ExternalCheck[]" },
  ],
  ExternalCheck: [
    { name: "contractAddress", type: "address" },
    { name: "selector", type: "bytes4" },
    { name: "value", type: "bytes" },
    { name: "required", type: "bool" },
  ],
};

type Json = Record<string, any>;

function trade(sent: Json[], received: Json[], checks: Partial<Json> = {}): Json {
  return JSON.parse(
    JSON.stringify({
      types: TYPES,
      domain: { name: MARKET.name, version: MARKET.version, verifyingContract: MARKET.address, salt: SALT },
      primaryType: "Trade",
      message: {
        checks: {
          uses: "1",
          expiration: EXPIRES_S,
          effective: "1765000000",
          salt: `0x${"ab".repeat(32)}`,
          contractSignatureIndex: "0",
          signerSignatureIndex: "0",
          allowedRoot: `0x${"0".repeat(64)}`,
          externalChecks: [],
          ...checks,
        },
        sent,
        received,
      },
    }),
  );
}

const token = (tokenId = "42", extra = "0x") => ({ assetType: "3", contractAddress: COLLECTION, value: tokenId, extra });
const item = (itemId = "7") => ({ assetType: "4", contractAddress: COLLECTION, value: itemId, extra: "0x" });
const mana = (wei: bigint, assetType = "1") => ({ assetType, contractAddress: MANA, value: wei.toString(), extra: "0x" });
const to = (asset: Json, beneficiary: string) => ({ ...asset, beneficiary });

const listing: ListingIntent = {
  kind: "listing",
  account: ACCOUNT,
  chainId: CHAIN_ID,
  asset: { kind: "token", contract: COLLECTION, tokenId: 42n },
  price: { kind: "mana", wei: PRICE },
  beneficiary: ACCOUNT,
  uses: 1,
  expiresAtMs: EXPIRES_MS,
};
const listed = () => trade([token()], [to(mana(PRICE), ACCOUNT)]);

const bid: BidIntent = {
  kind: "bid",
  account: ACCOUNT,
  chainId: CHAIN_ID,
  asset: { kind: "token", contract: COLLECTION, tokenId: 42n },
  priceWei: PRICE,
  expiresAtMs: EXPIRES_MS,
};
const bidded = () => trade([mana(PRICE)], [to(token(), ACCOUNT)]);

const ok = (intent: Parameters<typeof checkSigningIntent>[0], typed: unknown) => expect(() => checkSigningIntent(intent, typed)).not.toThrow();
const refused = (intent: Parameters<typeof checkSigningIntent>[0], typed: unknown) => expect(() => checkSigningIntent(intent, typed)).toThrow(IntentMismatchError);
const reason = (intent: Parameters<typeof checkSigningIntent>[0], typed: unknown) => {
  try {
    checkSigningIntent(intent, typed);
  } catch (e) {
    return (e as IntentMismatchError).reason;
  }
  return null;
};

describe("a listing", () => {
  it("signs exactly the confirmed token, price, payee, uses and expiry", () => {
    ok(listing, listed());
  });

  it("refuses another price, payee, token, collection or price kind", () => {
    refused(listing, trade([token()], [to(mana(1n), ACCOUNT)]));
    refused(listing, trade([token()], [to(mana(PRICE + 1n), ACCOUNT)]));
    refused(listing, trade([token()], [to(mana(PRICE), ATTACKER)]));
    refused(listing, trade([token("43")], [to(mana(PRICE), ACCOUNT)]));
    refused(listing, trade([{ ...token(), contractAddress: ATTACKER }], [to(mana(PRICE), ACCOUNT)]));
    refused(listing, trade([token()], [to(mana(PRICE, "2"), ACCOUNT)]));
    refused(listing, trade([token()], [to({ ...mana(PRICE), contractAddress: ATTACKER }, ACCOUNT)]));
  });

  it("refuses a later expiry, other uses, an allow-list root or an external check, and accepts an earlier expiry", () => {
    ok(listing, trade([token()], [to(mana(PRICE), ACCOUNT)], { expiration: String(EXPIRES_MS / 1000 - 1) }));
    refused(listing, trade([token()], [to(mana(PRICE), ACCOUNT)], { expiration: String(EXPIRES_MS / 1000 + 1) }));
    refused(listing, trade([token()], [to(mana(PRICE), ACCOUNT)], { uses: "2" }));
    refused(listing, trade([token()], [to(mana(PRICE), ACCOUNT)], { allowedRoot: `0x${"1".padStart(64, "0")}` }));
    refused(
      listing,
      trade([token()], [to(mana(PRICE), ACCOUNT)], { externalChecks: [{ contractAddress: ATTACKER, selector: "0x12345678", value: "0x", required: true }] }),
    );
  });

  it("names what differs, for the report", () => {
    expect(reason(listing, trade([token()], [to(mana(1n), ACCOUNT)]))).toBe("received");
    expect(reason(listing, trade([token("43")], [to(mana(PRICE), ACCOUNT)]))).toBe("sent");
    expect(reason(listing, trade([token()], [to(mana(PRICE), ACCOUNT)], { uses: "2" }))).toBe("uses");
    expect(reason(listing, trade([token()], [to(mana(PRICE), ACCOUNT)], { expiration: String(EXPIRES_MS / 1000 + 1) }))).toBe("expiration");
    expect(reason(listing, { ...listed(), primaryType: "Other" })).toBe("kind");
  });

  it("takes the trade's salt only as one word", () => {
    refused(listing, trade([token()], [to(mana(PRICE), ACCOUNT)], { salt: "0xab" }));
    refused(listing, trade([token()], [to(mana(PRICE), ACCOUNT)], { salt: `0x${"ab".repeat(33)}` }));
  });

  it("refuses a second asset sent or received, and extra fields", () => {
    refused(listing, trade([token(), token("43")], [to(mana(PRICE), ACCOUNT)]));
    refused(listing, trade([token()], [to(mana(PRICE), ACCOUNT), to(mana(1n), ATTACKER)]));
    refused(listing, trade([token()], []));
    refused(listing, trade([{ ...token(), beneficiary: ACCOUNT }], [to(mana(PRICE), ACCOUNT)]));
    const extraKey = listed();
    extraKey.message.note = "x";
    refused(listing, extraKey);
  });

  it("binds the estate fingerprint the screen confirmed", () => {
    const fingerprint = `0x${"cd".repeat(32)}` as const;
    const estate: ListingIntent = { ...listing, asset: { kind: "token", contract: COLLECTION, tokenId: 42n, extra: fingerprint } };
    ok(estate, trade([token("42", fingerprint)], [to(mana(PRICE), ACCOUNT)]));
    refused(estate, trade([token("42", `0x${"ce".repeat(32)}`)], [to(mana(PRICE), ACCOUNT)]));
    refused(estate, listed());
    refused(listing, trade([token("42", fingerprint)], [to(mana(PRICE), ACCOUNT)]));
  });

  it("refuses another marketplace, chain or schema", () => {
    const other = listed();
    other.domain.verifyingContract = ATTACKER;
    refused(listing, other);
    const chain = listed();
    chain.domain.salt = `0x${CHAIN.AMOY.toString(16).padStart(64, "0")}`;
    refused(listing, chain);
    const named = listed();
    named.domain.name = "Something Else";
    refused(listing, named);
    const schema = listed();
    schema.types.Asset = schema.types.Asset.slice(0, 4);
    refused(listing, schema);
    const extraType = listed();
    extraType.types.Extra = [{ name: "x", type: "uint256" }];
    refused(listing, extraType);
    const chainField = listed();
    chainField.domain.chainId = String(CHAIN_ID);
    refused(listing, chainField);
    const domainType = listed();
    domainType.types.EIP712Domain = domainType.types.EIP712Domain.slice(0, 3);
    refused(listing, domainType);
    const noDomainType = listed();
    delete noDomainType.types.EIP712Domain;
    ok(listing, noDomainType);
  });

  it("accepts the older marketplaces deployed on the chain", () => {
    for (const venue of deployedOffChainMarketplaces(CHAIN_ID)) {
      const typed = listed();
      typed.domain = { name: venue.name, version: venue.version, verifyingContract: venue.address, salt: SALT };
      ok(listing, typed);
    }
  });

  it("binds a creator's primary sale: the item, its uses, the USD price and the chosen beneficiary", () => {
    const primary: ListingIntent = {
      ...listing,
      asset: { kind: "item", contract: COLLECTION, itemId: 7n },
      price: { kind: "usdPegged", wei: 5n * 10n ** 18n },
      beneficiary: FRIEND,
      uses: 100,
    };
    const typed = (over: Partial<Json> = {}, received = [to(mana(5n * 10n ** 18n, "2"), FRIEND)], sent = [item()]) => trade(sent, received, { uses: "100", ...over });
    ok(primary, typed());
    refused(primary, typed({ uses: "101" }));
    refused(primary, typed({}, [to(mana(5n * 10n ** 18n, "2"), ACCOUNT)]));
    refused(primary, typed({}, [to(mana(5n * 10n ** 18n, "1"), FRIEND)]));
    refused(primary, typed({}, undefined, [item("8")]));
    refused(primary, typed({}, undefined, [token("7")]));
  });

  it("binds a free item to nothing paid, to nobody", () => {
    const free: ListingIntent = { ...listing, asset: { kind: "item", contract: COLLECTION, itemId: 7n }, price: { kind: "free" }, uses: 10 };
    const zero = "0x0000000000000000000000000000000000000000";
    ok(free, trade([item()], [to(mana(0n), zero)], { uses: "10" }));
    refused(free, trade([item()], [to(mana(1n), zero)], { uses: "10" }));
    refused(free, trade([item()], [to(mana(0n), ATTACKER)], { uses: "10" }));
  });
});

describe("a bid", () => {
  it("signs exactly the confirmed MANA for the confirmed token, to the account", () => {
    ok(bid, bidded());
  });

  it("refuses more MANA, another token, or the token sent to someone else", () => {
    refused(bid, trade([mana(PRICE + 1n)], [to(token(), ACCOUNT)]));
    refused(bid, trade([mana(PRICE)], [to(token("43"), ACCOUNT)]));
    refused(bid, trade([mana(PRICE)], [to(token(), ATTACKER)]));
    refused(bid, trade([mana(PRICE), token()], [to(token(), ACCOUNT)]));
    refused(bid, trade([mana(PRICE)], [to(token(), ACCOUNT)], { uses: "2" }));
  });

  it("is not a listing, and a listing is not a bid", () => {
    refused(bid, listed());
    refused(listing, bidded());
  });
});

describe("a transfer", () => {
  const ERC721 = parseAbi([
    "function transferFrom(address from, address to, uint256 tokenId)",
    "function safeTransferFrom(address from, address to, uint256 tokenId, bytes data)",
  ]);
  const transfer: TransferIntent = { kind: "transfer", account: ACCOUNT, chainId: CHAIN_ID, contract: COLLECTION, tokenId: 42n, to: FRIEND };
  const call = (from = ACCOUNT, recipient = FRIEND, tokenId = 42n) =>
    encodeFunctionData({ abi: ERC721, functionName: "transferFrom", args: [from as `0x${string}`, recipient as `0x${string}`, tokenId] });
  const metaTx = (data: string, opts: { field?: string; contract?: string; from?: string; salt?: string } = {}) => ({
    types: {
      EIP712Domain: TYPES.EIP712Domain,
      MetaTransaction: [
        { name: "nonce", type: "uint256" },
        { name: "from", type: "address" },
        { name: opts.field ?? "functionSignature", type: "bytes" },
      ],
    },
    domain: { name: "Decentraland Collection", version: "2", verifyingContract: opts.contract ?? COLLECTION, salt: opts.salt ?? SALT },
    primaryType: "MetaTransaction",
    message: { nonce: "3", from: opts.from ?? ACCOUNT, [opts.field ?? "functionSignature"]: data },
  });

  it("signs exactly the confirmed token to the confirmed recipient", () => {
    ok(transfer, metaTx(call()));
    ok(transfer, metaTx(call(), { field: "functionData" }));
  });

  it("refuses another recipient, token, sender, collection or chain", () => {
    refused(transfer, metaTx(call(ACCOUNT, ATTACKER)));
    refused(transfer, metaTx(call(ACCOUNT, FRIEND, 43n)));
    refused(transfer, metaTx(call(ATTACKER, FRIEND)));
    refused(transfer, metaTx(call(), { from: ATTACKER }));
    refused(transfer, metaTx(call(), { contract: ATTACKER }));
    refused(transfer, metaTx(call(), { salt: `0x${CHAIN.AMOY.toString(16).padStart(64, "0")}` }));
  });

  it("refuses safeTransferFrom, trailing bytes and a second call field", () => {
    const safe = encodeFunctionData({ abi: ERC721, functionName: "safeTransferFrom", args: [ACCOUNT, FRIEND, 42n, "0x"] });
    refused(transfer, metaTx(safe));
    // The three-argument overload is as long as transferFrom, and still not what the flows send.
    const safe3 = encodeFunctionData({
      abi: parseAbi(["function safeTransferFrom(address from, address to, uint256 tokenId)"]),
      functionName: "safeTransferFrom",
      args: [ACCOUNT, FRIEND, 42n],
    });
    refused(transfer, metaTx(safe3));
    refused(transfer, metaTx(`${call()}00`));
    // Both call fields, the confirmed call in either: the other one could be the one signed.
    for (const [confirmedIn, otherIn] of [
      ["functionSignature", "functionData"],
      ["functionData", "functionSignature"],
    ] as const) {
      const both = metaTx(call(), { field: confirmedIn });
      (both.message as Record<string, string>)[otherIn] = call(ACCOUNT, ATTACKER);
      refused(transfer, both);
    }
  });

  it("never signs a batch: an intent names one token", () => {
    const BATCHES = parseAbi([
      "function batchTransferFrom(address from, address to, uint256[] tokenIds)",
      "function safeBatchTransferFrom(address from, address to, uint256[] tokenIds, bytes data)",
    ]);
    refused(transfer, metaTx(encodeFunctionData({ abi: BATCHES, functionName: "batchTransferFrom", args: [ACCOUNT, FRIEND, [42n]] })));
    refused(transfer, metaTx(encodeFunctionData({ abi: BATCHES, functionName: "safeBatchTransferFrom", args: [ACCOUNT, FRIEND, [42n], "0x"] })));
  });

  it("is not a trade", () => {
    refused(transfer, listed());
    refused(listing, metaTx(call()));
  });
});

describe("an older venue's order, bid or purchase", () => {
  // MarketplaceV2's createOrder, BidV2's placeBid (each overload), and MarketplaceV2's executeOrder and safeExecuteOrder: a
  // listing, a bid and a purchase no intent describes.
  const LEGACY = parseAbi([
    "function createOrder(address nftAddress, uint256 assetId, uint256 priceInWei, uint256 expiresAt)",
    "function createOrder(uint256 assetId, uint256 priceInWei, uint256 expiresAt)",
    "function placeBid(address tokenAddress, uint256 tokenId, uint256 price, uint256 duration)",
    "function placeBid(address tokenAddress, uint256 tokenId, uint256 price, uint256 duration, bytes fingerprint)",
    "function executeOrder(address nftAddress, uint256 assetId, uint256 price)",
    "function safeExecuteOrder(address nftAddress, uint256 assetId, uint256 price, bytes fingerprint)",
  ]);
  const calls = [
    encodeFunctionData({ abi: LEGACY, functionName: "createOrder", args: [COLLECTION, 42n, 10n ** 18n, 1n] }),
    encodeFunctionData({ abi: LEGACY, functionName: "createOrder", args: [42n, 10n ** 18n, 1n] }),
    encodeFunctionData({ abi: LEGACY, functionName: "placeBid", args: [COLLECTION, 42n, 10n ** 18n, 1n] }),
    encodeFunctionData({ abi: LEGACY, functionName: "placeBid", args: [COLLECTION, 42n, 10n ** 18n, 1n, "0x"] }),
    encodeFunctionData({ abi: LEGACY, functionName: "executeOrder", args: [COLLECTION, 42n, 10n ** 18n] }),
    encodeFunctionData({ abi: LEGACY, functionName: "safeExecuteOrder", args: [COLLECTION, 42n, 10n ** 18n, "0x"] }),
  ];

  it("is bound, in either call field, and no intent signs it", () => {
    expect(calls.map((call) => call.slice(0, 10))).toEqual(["0x6f652e1a", "0xa1ba444d", "0x81281be8", "0xac063725", "0xae7b0333", "0x9b214f77"]);
    const transfer: TransferIntent = { kind: "transfer", account: ACCOUNT, chainId: CHAIN_ID, contract: COLLECTION, tokenId: 42n, to: FRIEND };
    for (const call of calls) {
      for (const field of ["functionData", "functionSignature"]) {
        const typed = { primaryType: "MetaTransaction", message: { [field]: call } };
        expect(boundKind(typed)).toBe("legacy");
        refused(listing, typed);
        refused(transfer, typed);
      }
    }
  });
});

describe("boundKind", () => {
  it("names a trade, an NFT transfer and a purchase, and nothing else", () => {
    expect(boundKind(listed())).toBe("trade");
    const transfer = encodeFunctionData({
      abi: parseAbi(["function transferFrom(address from, address to, uint256 tokenId)"]),
      functionName: "transferFrom",
      args: [ACCOUNT, FRIEND, 1n],
    });
    expect(boundKind({ primaryType: "MetaTransaction", message: { functionData: transfer } })).toBe("transfer");
    expect(boundKind({ primaryType: "MetaTransaction", message: { functionSignature: transfer } })).toBe("transfer");
    const safe = encodeFunctionData({
      abi: parseAbi(["function safeTransferFrom(address from, address to, uint256 tokenId)"]),
      functionName: "safeTransferFrom",
      args: [ACCOUNT, FRIEND, 1n],
    });
    expect(boundKind({ primaryType: "MetaTransaction", message: { functionData: safe } })).toBe("transfer");
    for (const batch of [
      encodeFunctionData({ abi: parseAbi(["function batchTransferFrom(address from, address to, uint256[] tokenIds)"]), functionName: "batchTransferFrom", args: [ACCOUNT, FRIEND, [1n]] }),
      encodeFunctionData({
        abi: parseAbi(["function safeBatchTransferFrom(address from, address to, uint256[] tokenIds, bytes data)"]),
        functionName: "safeBatchTransferFrom",
        args: [ACCOUNT, FRIEND, [1n], "0x"],
      }),
    ]) {
      expect(boundKind({ primaryType: "MetaTransaction", message: { functionSignature: batch } })).toBe("transfer");
    }
    const approve = encodeFunctionData({ abi: parseAbi(["function approve(address spender, uint256 amount)"]), functionName: "approve", args: [FRIEND, 1n] });
    expect(boundKind({ primaryType: "MetaTransaction", message: { functionData: approve } })).toBeNull();
    expect(boundKind({ primaryType: "Coupon", message: {} })).toBeNull();
    expect(boundKind(null)).toBeNull();
  });
});

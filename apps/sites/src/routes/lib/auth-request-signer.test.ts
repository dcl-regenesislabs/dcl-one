import { concat, encodeAbiParameters, keccak256, stringToHex, type Hex } from "viem";
import { privateKeyToAccount } from "viem/accounts";
import { describe, expect, it, vi } from "vitest";

import type { AuthIdentity } from "@/data/lib/auth/types";

import {
  approvalSignerFor,
  checkTypedDataDomain,
  checkTypedDataMessage,
  failureCode,
  readableMessageText,
  inAppRequestProvider,
  inAppTypedData,
  isWalletConnectMethod,
  magicRequestProvider,
  pairsPhoneWallet,
  PhoneWalletDidNotSign,
  SignedByAnotherAccount,
  UNSUPPORTED_METHOD,
  type SessionFacts,
  walletConnectApprovalChain,
  walletConnectChainFor,
  walletConnectRequestProvider,
  walletConnectVerifiable,
} from "./auth-request-signer";

const ACCOUNT = "0x1234567890abcdef1234567890abcdef12345678";
const OTHER = "0x9999999999999999999999999999999999999999";
const NOW = Date.parse("2026-11-30T12:00:00Z");

function identity(signer = ACCOUNT, lifetimeMs = 60 * 60 * 1000): AuthIdentity {
  return {
    signer,
    ephemeral: { address: "0x2222222222222222222222222222222222222222", privateKey: `0x${"11".repeat(32)}` },
    expiration: new Date(NOW + lifetimeMs).toISOString(),
    authChain: [],
  };
}

function facts(overrides: Partial<SessionFacts> = {}): SessionFacts {
  return {
    identity: identity(),
    kind: () => "managed",
    inAppSessionFor: () => false,
    hasMagicSession: () => false,
    now: NOW,
    ...overrides,
  };
}

async function rejection(promise: Promise<unknown>): Promise<{ code?: number; message: string }> {
  try {
    await promise;
  } catch (err) {
    return err as { code?: number; message: string };
  }
  throw new Error("expected a rejection");
}

describe("approvalSignerFor", () => {
  it("signs in the page for the session's own email or social account", () => {
    expect(approvalSignerFor(ACCOUNT, facts({ inAppSessionFor: () => true }))).toEqual({ kind: "in-app", account: ACCOUNT });
    expect(approvalSignerFor(ACCOUNT.toUpperCase().replace("0X", "0x"), facts({ hasMagicSession: () => true }))).toEqual({
      kind: "magic",
      account: ACCOUNT,
    });
    // A request that names no sender is the session's own.
    expect(approvalSignerFor(null, facts({ inAppSessionFor: () => true }))).toEqual({ kind: "in-app", account: ACCOUNT });
  });

  it("prefers the in-app session over Magic's marker when both are there", () => {
    expect(approvalSignerFor(ACCOUNT, facts({ inAppSessionFor: () => true, hasMagicSession: () => true })).kind).toBe("in-app");
  });

  it("leaves every other case to a browser wallet", () => {
    const managed = { inAppSessionFor: () => true, hasMagicSession: () => true };
    expect(approvalSignerFor(ACCOUNT, facts({ ...managed, identity: null }))).toEqual({ kind: "browser" });
    expect(approvalSignerFor(ACCOUNT, facts({ ...managed, identity: identity(ACCOUNT, -1) }))).toEqual({ kind: "browser" });
    expect(approvalSignerFor(OTHER, facts(managed))).toEqual({ kind: "browser" });
    expect(approvalSignerFor(ACCOUNT, facts({ ...managed, kind: () => "web3" }))).toEqual({ kind: "browser" });
    expect(approvalSignerFor(ACCOUNT, facts({ ...managed, kind: () => null }))).toEqual({ kind: "browser" });
    expect(approvalSignerFor(ACCOUNT, facts())).toEqual({ kind: "browser" });
  });
});

describe("readableMessageText", () => {
  it("passes readable text on, decoded from hex when it came as hex", () => {
    expect(readableMessageText(stringToHex("Sign this to tip 10 MANA"))).toBe("Sign this to tip 10 MANA");
    expect(readableMessageText("Hello, Decentraland")).toBe("Hello, Decentraland");
  });

  it("refuses raw bytes, text that would read as hex, and hex whose text drops bytes", async () => {
    const withByteOrderMark = `0xefbbbf${stringToHex("Hello").slice(2)}`;
    for (const param of [`0x${"ab".repeat(32)}`, stringToHex("0xdeadbeef"), withByteOrderMark, 42]) {
      const err = await rejection(Promise.resolve().then(() => readableMessageText(param)));
      expect(err.code).toBe(UNSUPPORTED_METHOD);
    }
  });
});

describe("inAppTypedData", () => {
  const base = { types: { Permit: [{ name: "spender", type: "address" }] }, primaryType: "Permit", message: {} };

  it("signs on the domain's chain, passed on as a number however it came", () => {
    for (const chainId of [137, "137", "0x89"]) {
      const { typedData, chainId: chain } = inAppTypedData({ ...base, domain: { name: "Token", chainId } });
      expect(chain).toBe(137);
      expect(typedData.domain.chainId).toBe(137);
    }
    const unnamed = inAppTypedData(JSON.stringify({ ...base, domain: { name: "Token" } }));
    expect(unnamed.chainId).toBe(1);
    expect("chainId" in unnamed.typedData.domain).toBe(false);
  });

  it("refuses a chain id it can't read exactly", async () => {
    for (const chainId of ["1e3", "0x", -1, 1.5, "abc", null]) {
      const err = await rejection(Promise.resolve().then(() => inAppTypedData({ ...base, domain: { chainId } })));
      expect(err.code).toBe(UNSUPPORTED_METHOD);
    }
  });
});

describe("inAppRequestProvider", () => {
  const typedData = {
    domain: { name: "Token", version: "1", chainId: 137 },
    types: { Permit: [{ name: "spender", type: "address" }] },
    primaryType: "Permit",
    message: { spender: OTHER },
  };

  function provider() {
    const signer = {
      personalSign: vi.fn(async (message: string) => `sig:${message}`),
      signTypedData: vi.fn(async (_data: unknown, chainId: number) => `typed:${chainId}`),
    };
    return { signer, provider: inAppRequestProvider(ACCOUNT, signer) };
  }

  it("signs its own account's messages and v4 typed data through the in-app signer", async () => {
    const { signer, provider: p } = provider();
    expect(await p.request({ method: "eth_accounts" })).toEqual([ACCOUNT]);
    expect(await p.request({ method: "personal_sign", params: [stringToHex("hi there"), ACCOUNT] })).toBe("sig:hi there");
    expect(await p.request({ method: "eth_signTypedData_v4", params: [ACCOUNT, JSON.stringify(typedData)] })).toBe("typed:137");
    expect(signer.signTypedData).toHaveBeenCalledWith(typedData, 137);
    const hexChain = { ...typedData, domain: { ...typedData.domain, chainId: "0x89" } };
    expect(await p.request({ method: "eth_signTypedData_v4", params: [ACCOUNT, hexChain] })).toBe("typed:137");
    const noChain = { ...typedData, domain: { name: "Token" } };
    expect(await p.request({ method: "eth_signTypedData_v4", params: [ACCOUNT, noChain] })).toBe("typed:1");
  });

  it("reports the in-app signer's failures as one plain message", async () => {
    const signer = {
      personalSign: vi.fn(async () => {
        throw new Error("thirdweb: 401 invalid token abc123");
      }),
      signTypedData: vi.fn(),
    };
    const err = await rejection(inAppRequestProvider(ACCOUNT, signer).request({ method: "personal_sign", params: ["hi there", ACCOUNT] }));
    expect(err.message).toBe("Your account couldn't sign this request. Try again, or sign in again on this site.");
    expect(err.message).not.toContain("abc123");
  });

  it("refuses another account, v3 typed data and transactions, with the unsupported-method code", async () => {
    const { signer, provider: p } = provider();
    expect((await rejection(p.request({ method: "personal_sign", params: ["hi", OTHER] }))).code).toBe(4100);
    expect((await rejection(p.request({ method: "eth_signTypedData_v3", params: [ACCOUNT, typedData] }))).code).toBe(UNSUPPORTED_METHOD);
    expect((await rejection(p.request({ method: "eth_sendTransaction", params: [{ to: OTHER }] }))).code).toBe(UNSUPPORTED_METHOD);
    expect((await rejection(p.request({ method: "eth_sign", params: [] }))).code).toBe(UNSUPPORTED_METHOD);
    expect(signer.personalSign).not.toHaveBeenCalled();
    expect(signer.signTypedData).not.toHaveBeenCalled();
  });
});

describe("magicRequestProvider", () => {
  function magic(loggedIn = true, account = ACCOUNT) {
    const rpc = {
      request: vi.fn(async ({ method }: { method: string }) => (method === "eth_accounts" ? [account] : "0xsig")),
    };
    return { rpc, provider: magicRequestProvider(ACCOUNT, { rpcProvider: rpc, user: { isLoggedIn: async () => loggedIn } }) };
  }

  it("hands its own account's signatures to Magic as they came", async () => {
    const { rpc, provider: p } = magic();
    const personal = { method: "personal_sign", params: [stringToHex("hi"), ACCOUNT] };
    expect(await p.request(personal)).toBe("0xsig");
    const data = { domain: { name: "Token" }, types: { Note: [{ name: "text", type: "string" }] }, primaryType: "Note", message: { text: "hi" } };
    const typed = { method: "eth_signTypedData_v3", params: [ACCOUNT, JSON.stringify(data)] };
    expect(await p.request(typed)).toBe("0xsig");
    const signing = rpc.request.mock.calls.map(([args]) => args).filter((args) => args.method !== "eth_accounts");
    expect(signing).toEqual([personal, typed]);
  });

  it("says so when Magic's session has ended, and refuses transactions and another account", async () => {
    const ended = magic(false);
    const endedErr = await rejection(ended.provider.request({ method: "personal_sign", params: ["0x6869", ACCOUNT] }));
    expect(endedErr.message).toMatch(/sign-in has ended/);
    expect(endedErr.code).toBe(4100);
    const { rpc, provider: p } = magic();
    expect((await rejection(p.request({ method: "eth_sendTransaction", params: [{ to: OTHER }] }))).code).toBe(UNSUPPORTED_METHOD);
    expect((await rejection(p.request({ method: "eth_signTypedData_v4", params: [OTHER, "{}"] }))).code).toBe(4100);
    expect(rpc.request).not.toHaveBeenCalled();
    expect(ended.rpc.request).not.toHaveBeenCalled();
  });

  it("never signs while Magic's session is another account's, whatever the site's marker says", async () => {
    const { rpc, provider: p } = magic(true, OTHER);
    const err = await rejection(p.request({ method: "personal_sign", params: [stringToHex("hi"), ACCOUNT] }));
    expect(err.message).toMatch(/sign-in has ended/);
    expect(rpc.request.mock.calls.map(([args]) => args.method)).toEqual(["eth_accounts"]);
  });
});

describe("failureCode", () => {
  it("reports the wallet's own code, or a generic one", () => {
    expect(failureCode({ code: 4200 })).toBe(4200);
    expect(failureCode(new Error("boom"))).toBe(999);
    expect(failureCode({ code: "4200" })).toBe(999);
    expect(failureCode(null)).toBe(999);
  });
});

describe("checkTypedDataDomain", () => {
  const base = { types: { Permit: [{ name: "spender", type: "address" }] }, primaryType: "Permit", message: {} };
  const withDomain = (domain: Record<string, unknown>, fields?: Array<{ name: string; type: string }>) => ({
    ...base,
    domain,
    types: fields ? { ...base.types, EIP712Domain: fields } : base.types,
  });

  it("accepts each domain field holding a value of its kind", () => {
    const domain = { name: "Token", version: "1", chainId: "0x89", verifyingContract: OTHER, salt: `0x${"00".repeat(31)}89` };
    expect(() => checkTypedDataDomain(withDomain(domain))).not.toThrow();
    expect(() => checkTypedDataDomain({ ...base } as never)).not.toThrow();
  });

  it("accepts a domain whose declared fields cover its chain, and undeclared or chainless domains", () => {
    expect(() =>
      checkTypedDataDomain(withDomain({ name: "Token", chainId: 137 }, [{ name: "name", type: "string" }, { name: "chainId", type: "uint256" }])),
    ).not.toThrow();
    expect(() => checkTypedDataDomain(withDomain({ name: "Token", chainId: 137 }))).not.toThrow();
    expect(() => checkTypedDataDomain(withDomain({ name: "Token" }, [{ name: "name", type: "string" }]))).not.toThrow();
    expect(() =>
      checkTypedDataDomain(
        withDomain({ name: "Token", version: "1", verifyingContract: OTHER }, [
          { name: "name", type: "string" },
          { name: "version", type: "string" },
          { name: "verifyingContract", type: "address" },
        ]),
      ),
    ).not.toThrow();
  });

  it("refuses a shown chain the signed domain leaves out, declares with another type, or declares without a value", async () => {
    const cases = [
      withDomain({ name: "Token", chainId: 137 }, [{ name: "name", type: "string" }]),
      withDomain({ name: "Token", chainId: 137 }, [{ name: "name", type: "string" }, { name: "chainId", type: "uint8" }]),
      withDomain({ name: "Token" }, [{ name: "name", type: "string" }, { name: "chainId", type: "uint256" }]),
      { ...withDomain({ chainId: 137 }), types: { ...base.types, EIP712Domain: "chainId" } },
      // A verifying contract the card shows but the declaration leaves out isn't signed.
      withDomain(
        { name: "Token", chainId: 137, verifyingContract: OTHER },
        [{ name: "name", type: "string" }, { name: "chainId", type: "uint256" }],
      ),
      // A field declared twice, or one EIP-712 doesn't define.
      withDomain({ name: "Token" }, [{ name: "name", type: "string" }, { name: "name", type: "string" }]),
      withDomain({ name: "Token", color: "red" }),
      // Values that wouldn't be signed as shown: an object or a number for the name, an empty or numeric version, a
      // chain, contract or salt that isn't one, and a domain that isn't an object.
      withDomain({ name: { text: "Token", note: "official" } }),
      withDomain({ name: 7 }),
      withDomain({ name: "Token", version: "" }),
      withDomain({ name: "Token", version: 1 }),
      withDomain({ name: "Token", chainId: { id: 137 } }),
      withDomain({ name: "Token", verifyingContract: "0x1234" }),
      withDomain({ name: "Token", salt: "0x12" }),
      { ...base, domain: "Token on Polygon" },
      { ...base, domain: [137] },
    ];
    for (const typedData of cases) {
      const err = await rejection(Promise.resolve().then(() => checkTypedDataDomain(typedData as never)));
      expect(err.code).toBe(UNSUPPORTED_METHOD);
    }
  });
});

describe("checkTypedDataMessage", () => {
  const types = {
    Order: [
      { name: "buyer", type: "address" },
      { name: "item", type: "Item" },
      { name: "extras", type: "Item[]" },
    ],
    Item: [
      { name: "id", type: "uint256" },
      { name: "price", type: "uint256" },
    ],
  };
  const order = (message: Record<string, unknown>) => ({ domain: { name: "Shop" }, types, primaryType: "Order", message });
  const signed = { buyer: OTHER, item: { id: "1", price: "10" }, extras: [{ id: "2", price: "5" }] };

  it("accepts a message holding only declared fields, at any depth, and one that leaves some out", () => {
    expect(() => checkTypedDataMessage(order(signed))).not.toThrow();
    const withDomain = { ...order(signed), types: { ...types, EIP712Domain: [{ name: "name", type: "string" }] } };
    expect(() => checkTypedDataMessage(withDomain)).not.toThrow();
    expect(() => checkTypedDataMessage(order({ buyer: OTHER }))).not.toThrow();
    expect(() => checkTypedDataMessage(order({ ...signed, extras: [] }))).not.toThrow();
    // Names built from letters, digits and underscores, referenced with any array dimensions, an empty array included.
    const renamed = {
      Order_v2: [
        { name: "buyer_1", type: "address" },
        { name: "extras", type: "Item_v2[2][]" },
      ],
      Item_v2: types.Item,
    };
    const renamedOrder = { domain: { name: "Shop" }, types: renamed, primaryType: "Order_v2" };
    expect(() => checkTypedDataMessage({ ...renamedOrder, message: { buyer_1: OTHER, extras: [] } } as never)).not.toThrow();
    const extras = [[{ id: "2", price: "5" }, { id: "3", price: "6" }]];
    expect(() => checkTypedDataMessage({ ...renamedOrder, message: { buyer_1: OTHER, extras } } as never)).not.toThrow();
  });

  it("accepts each EIP-712 atomic and dynamic type holding a plain value of its kind", () => {
    const leaves = {
      Leaves: [
        { name: "flag", type: "bool" },
        { name: "amount", type: "uint256" },
        { name: "count", type: "uint8" },
        { name: "delta", type: "int" },
        { name: "hash", type: "bytes32" },
        { name: "data", type: "bytes" },
        { name: "note", type: "string" },
        { name: "who", type: "address" },
        { name: "amounts", type: "uint256[]" },
      ],
    };
    const message = { flag: true, amount: "1000000000000000000", count: 3, delta: "-1", hash: `0x${"ab".repeat(32)}`, data: "0x", note: "hi", who: OTHER, amounts: ["1", 2] };
    expect(() => checkTypedDataMessage({ domain: { name: "Shop" }, types: leaves, primaryType: "Leaves", message } as never)).not.toThrow();
  });

  it("refuses a field its types don't declare, at the root, in a nested struct or in an array of structs", async () => {
    const cases = [
      order({ ...signed, refundable: "never" }),
      order({ ...signed, item: { ...signed.item, discount: "90%" } }),
      order({ ...signed, extras: [{ id: "2", price: "5", note: "free" }] }),
      // A struct that isn't one, an array that isn't one, and no primary type to read the message by.
      order({ ...signed, item: "1" }),
      order({ ...signed, extras: { id: "2" } }),
      { ...order(signed), primaryType: "Missing" },
      { ...order(signed), primaryType: undefined },
      // A top-level member the card shows that no signer is handed.
      { ...order(signed), conditions: "refundable for 30 days" },
      // An object or array where a plain value is declared: its members have nothing to bind them.
      order({ ...signed, buyer: { address: OTHER, note: "and a free item" } }),
      order({ ...signed, item: { id: ["1", "2"], price: "10" } }),
      order({ ...signed, extras: [{ id: "2", price: { amount: "5", currency: "USD" } }] }),
      // A value of another kind than its type's, and types EIP-712 doesn't define.
      order({ ...signed, item: { id: "1", price: true } }),
      { ...order(signed), types: { ...types, Order: [{ name: "buyer", type: "Account" }] } },
      { ...order({ buyer: "1" }), types: { Order: [{ name: "buyer", type: "uint7" }] } },
      { ...order({ buyer: "0x00" }), types: { Order: [{ name: "buyer", type: "bytes33" }] } },
      { ...order({ buyer: "true" }), types: { Order: [{ name: "buyer", type: "bool" }] } },
      // Schema the card shows but the signature doesn't cover: more than a field's name and type, a declaration the
      // primary type doesn't reach, a field declared twice or without a string name, and types that aren't declarations.
      { ...order(signed), types: { ...types, Item: [{ name: "id", type: "uint256", note: "refundable" }, types.Item[1]] } },
      { ...order(signed), types: { ...types, Terms: [{ name: "refundable", type: "bool" }] } },
      { ...order(signed), types: { ...types, EIP712Domain: [{ name: "name", type: "string", label: "Official store" }] } },
      { ...order(signed), types: { ...types, Item: [...types.Item, types.Item[0]] } },
      { ...order(signed), types: { ...types, Item: [{ name: 1, type: "uint256" }, types.Item[1]] } },
      { ...order(signed), types: { ...types, Item: "id uint256" } },
      { ...order(signed), types: [types.Order] },
      // The domain as the primary type: the signature covers the domain alone, the card still shows the message.
      {
        domain: { name: "Shop" },
        types: { ...types, EIP712Domain: [{ name: "name", type: "string" }] },
        primaryType: "EIP712Domain",
        message: signed,
      },
      // Names an encoder reads differently from the card: it takes a referenced type's leading letters, digits and
      // underscores as its name, so `Item.v2[]` or `Item$[]` encodes without the declaration the card shows.
      ...["Item.v2", "Item$", "Item-v2", "Item v2"].map((name) => ({
        ...order({ buyer: OTHER, extras: [] }),
        types: { Order: [types.Order[0], { name: "extras", type: `${name}[]` }], [name]: types.Item },
      })),
      { ...order({ buyer: OTHER }), types: { "2Order": [types.Order[0]] }, primaryType: "2Order" },
      // A field name that would read as more fields in the encoded type.
      { ...order({ "buyer,address seller": OTHER }), types: { Order: [{ name: "buyer,address seller", type: "address" }] } },
    ];
    for (const typedData of cases) {
      const err = await rejection(Promise.resolve().then(() => checkTypedDataMessage(typedData as never)));
      expect(err.code).toBe(UNSUPPORTED_METHOD);
      expect(err.message).toMatch(/fields its signature wouldn't cover/);
    }
  });
});

describe("typed data that shows a field its signature wouldn't cover is never signed for a page-signed account", () => {
  const types = {
    Permit: [
      { name: "spender", type: "address" },
      { name: "terms", type: "Terms" },
    ],
    Terms: [{ name: "amount", type: "uint256" }],
  };
  const typedData = (message: Record<string, unknown>) => ({
    domain: { name: "Token", chainId: 137 },
    types,
    primaryType: "Permit",
    message,
  });
  const valid = typedData({ spender: OTHER, terms: { amount: "1" } });
  const extraRoot = typedData({ spender: OTHER, terms: { amount: "1" }, expires: "never" });
  const extraNested = typedData({ spender: OTHER, terms: { amount: "1", revocable: "yes" } });
  const outerMember = { ...valid, conditions: "refundable for 30 days" };
  const objectInScalar = typedData({ spender: { address: OTHER, note: "and a free item" }, terms: { amount: "1" } });
  const domainOnly = {
    ...valid,
    types: { ...types, EIP712Domain: [{ name: "name", type: "string" }, { name: "chainId", type: "uint256" }] },
    primaryType: "EIP712Domain",
  };
  const extraSchema = { ...valid, types: { ...types, Terms: [{ name: "amount", type: "uint256", note: "refundable for 30 days" }] } };
  const unreachable = { ...valid, types: { ...types, Refund: [{ name: "days", type: "uint256" }] } };
  const objectName = { ...valid, domain: { name: { text: "Token", note: "official store" }, chainId: 137 } };
  // A struct array the card reads as `Terms.v2` and an encoder as `Terms`, which isn't declared: its definition would
  // go unsigned, and with the array empty nothing else binds it.
  const misreadArray = {
    ...typedData({ spender: OTHER, terms: [] }),
    types: { Permit: [types.Permit[0], { name: "terms", type: "Terms.v2[]" }], "Terms.v2": types.Terms },
  };
  const refused = [
    ...[extraRoot, extraNested, outerMember, objectInScalar, domainOnly, extraSchema, unreachable, objectName],
    misreadArray,
  ];
  // The same array, declared under a name every encoder reads alike, is signed even when empty.
  const emptyArray = {
    ...misreadArray,
    types: { Permit: [types.Permit[0], { name: "terms", type: "Terms[]" }], Terms: types.Terms },
  };

  it("the in-app signer", async () => {
    const signer = { personalSign: vi.fn(), signTypedData: vi.fn(async () => "0xsig") };
    const p = inAppRequestProvider(ACCOUNT, signer);
    for (const data of refused) {
      const err = await rejection(p.request({ method: "eth_signTypedData_v4", params: [ACCOUNT, JSON.stringify(data)] }));
      expect(err.code, JSON.stringify(data)).toBe(UNSUPPORTED_METHOD);
    }
    expect(signer.signTypedData).not.toHaveBeenCalled();
    expect(await p.request({ method: "eth_signTypedData_v4", params: [ACCOUNT, JSON.stringify(valid)] })).toBe("0xsig");
    expect(await p.request({ method: "eth_signTypedData_v4", params: [ACCOUNT, JSON.stringify(emptyArray)] })).toBe("0xsig");
    expect(signer.signTypedData).toHaveBeenCalledTimes(2);
  });

  it("Magic", async () => {
    const rpc = { request: vi.fn(async ({ method }: { method: string }) => (method === "eth_accounts" ? [ACCOUNT] : "0xsig")) };
    const p = magicRequestProvider(ACCOUNT, { rpcProvider: rpc, user: { isLoggedIn: async () => true } });
    for (const method of ["eth_signTypedData_v3", "eth_signTypedData_v4"]) {
      for (const data of refused) {
        const err = await rejection(p.request({ method, params: [ACCOUNT, JSON.stringify(data)] }));
        expect(err.code, `${method} ${JSON.stringify(data)}`).toBe(UNSUPPORTED_METHOD);
      }
    }
    expect(rpc.request).not.toHaveBeenCalled();
    for (const data of [valid, emptyArray]) {
      const params = [ACCOUNT, JSON.stringify(data)];
      expect(await p.request({ method: "eth_signTypedData_v4", params })).toBe("0xsig");
      expect(rpc.request).toHaveBeenLastCalledWith({ method: "eth_signTypedData_v4", params });
    }
  });
});

describe("what a page-signed approval refuses before any signing call", () => {
  const badDomain = {
    domain: { name: "Token", chainId: 137, verifyingContract: OTHER },
    types: {
      EIP712Domain: [
        { name: "name", type: "string" },
        { name: "chainId", type: "uint256" },
      ],
      Permit: [{ name: "spender", type: "address" }],
    },
    primaryType: "Permit",
    message: { spender: OTHER },
  };

  it("Magic: unreadable messages, and typed data whose declared domain leaves a shown field out", async () => {
    const rpc = { request: vi.fn(async ({ method }: { method: string }) => (method === "eth_accounts" ? [ACCOUNT] : "0xsig")) };
    const p = magicRequestProvider(ACCOUNT, { rpcProvider: rpc, user: { isLoggedIn: async () => true } });
    const opaque = await rejection(p.request({ method: "personal_sign", params: [`0x${"ab".repeat(32)}`, ACCOUNT] }));
    expect(opaque.code).toBe(UNSUPPORTED_METHOD);
    const domain = await rejection(p.request({ method: "eth_signTypedData_v4", params: [ACCOUNT, JSON.stringify(badDomain)] }));
    expect(domain.code).toBe(UNSUPPORTED_METHOD);
    expect(rpc.request).not.toHaveBeenCalled();
  });

  it("the in-app signer: typed data whose domain doesn't cover its chain", async () => {
    const signer = { personalSign: vi.fn(), signTypedData: vi.fn() };
    const err = await rejection(
      inAppRequestProvider(ACCOUNT, signer).request({ method: "eth_signTypedData_v4", params: [ACCOUNT, badDomain] }),
    );
    expect(err.code).toBe(UNSUPPORTED_METHOD);
    expect(signer.signTypedData).not.toHaveBeenCalled();
  });

  it("either account, when the guard says what authorized the signature no longer holds", async () => {
    const changed = () => {
      throw Object.assign(new Error("Your sign-in on this site changed before signing."), { code: 4100 });
    };
    const signer = { personalSign: vi.fn(async () => "0xsig"), signTypedData: vi.fn() };
    const inApp = await rejection(inAppRequestProvider(ACCOUNT, signer, changed).request({ method: "personal_sign", params: ["hi there", ACCOUNT] }));
    expect(inApp.code).toBe(4100);
    expect(signer.personalSign).not.toHaveBeenCalled();

    const rpc = { request: vi.fn(async ({ method }: { method: string }) => (method === "eth_accounts" ? [ACCOUNT] : "0xsig")) };
    const magic = await rejection(
      magicRequestProvider(ACCOUNT, { rpcProvider: rpc, user: { isLoggedIn: async () => true } }, changed).request({
        method: "personal_sign",
        params: [stringToHex("hi there"), ACCOUNT],
      }),
    );
    expect(magic.code).toBe(4100);
    expect(rpc.request.mock.calls.map(([args]) => args.method)).toEqual(["eth_accounts"]);
  });
});

describe("walletConnectRequestProvider", () => {
  // Throwaway test keys: the account the phone wallet pairs as, and another one.
  const phone = privateKeyToAccount(`0x${"ab".repeat(32)}`);
  const stranger = privateKeyToAccount(`0x${"cd".repeat(32)}`);
  const ACCOUNT = phone.address.toLowerCase();
  const mail = {
    types: {
      EIP712Domain: [
        { name: "name", type: "string" },
        { name: "chainId", type: "uint256" },
      ],
      Mail: [
        { name: "contents", type: "string" },
        { name: "amount", type: "uint256" },
      ],
    },
    domain: { name: "Mail", chainId: "1" },
    primaryType: "Mail",
    message: { contents: "hi", amount: "100" },
  };

  /** A phone wallet that signs with `key` whatever account it claims. */
  const wallet = (key = phone) =>
    vi.fn(async (method: string, params: unknown[]) => {
      if (method === "personal_sign") return key.signMessage({ message: { raw: params[0] as Hex } });
      const typed = (typeof params[1] === "string" ? JSON.parse(params[1]) : params[1]) as typeof mail;
      const { EIP712Domain: _domain, ...types } = typed.types;
      return key.signTypedData({
        domain: { ...typed.domain, chainId: BigInt(typed.domain.chainId) },
        types,
        primaryType: "Mail",
        message: { contents: typed.message.contents, amount: BigInt(typed.message.amount) },
      });
    });

  const setup = (send: (method: string, params: unknown[]) => Promise<unknown> = wallet()) => {
    const order: string[] = [];
    const sending = vi.fn(async (method: string, params: unknown[]) => {
      order.push(`send:${method}`);
      return send(method, params);
    });
    const beforeSign = vi.fn(() => {
      order.push("beforeSign");
    });
    return { order, send: sending, beforeSign, provider: walletConnectRequestProvider(ACCOUNT, sending, beforeSign) };
  };

  it("forwards exactly the reviewed signature request to the paired wallet, after the last check", async () => {
    const { order, send, provider } = setup();
    const signed = await provider.request({ method: "personal_sign", params: ["0x6869", ACCOUNT] });
    expect(signed).toBe(await phone.signMessage({ message: { raw: "0x6869" } }));
    expect(send).toHaveBeenCalledWith("personal_sign", ["0x6869", ACCOUNT]);
    const typed = JSON.stringify(mail);
    expect(await provider.request({ method: "eth_signTypedData_v4", params: [ACCOUNT.toUpperCase().replace("0X", "0x"), typed] })).toMatch(
      /^0x[0-9a-f]{130}$/,
    );
    expect(await provider.request({ method: "eth_signTypedData_v3", params: [ACCOUNT, mail] })).toMatch(/^0x[0-9a-f]{130}$/);
    expect(order).toEqual([
      "beforeSign",
      "send:personal_sign",
      "beforeSign",
      "send:eth_signTypedData_v4",
      "beforeSign",
      "send:eth_signTypedData_v3",
    ]);
    expect(await provider.request({ method: "eth_accounts" })).toEqual([ACCOUNT]);
  });

  it("uses no answer signed by another account than the one the wallet paired as, nor one that isn't a signature", async () => {
    // Whoever scans the pairing code can pair a wallet that claims the request's account.
    const { provider } = setup(wallet(stranger));
    await expect(provider.request({ method: "personal_sign", params: ["0x6869", ACCOUNT] })).rejects.toBeInstanceOf(
      SignedByAnotherAccount,
    );
    await expect(provider.request({ method: "eth_signTypedData_v4", params: [ACCOUNT, JSON.stringify(mail)] })).rejects.toBeInstanceOf(
      SignedByAnotherAccount,
    );
    for (const answer of ["0xsigned", "", null, { signature: "0x" }]) {
      const garbage = setup(vi.fn(async () => answer));
      await expect(garbage.provider.request({ method: "personal_sign", params: ["0x6869", ACCOUNT] })).rejects.toBeInstanceOf(
        SignedByAnotherAccount,
      );
    }
  });

  it("signs for the paired account only, and sends nothing once the review no longer holds", async () => {
    const { send, provider } = setup();
    await expect(provider.request({ method: "personal_sign", params: ["0x6869", "0x9999999999999999999999999999999999999999"] })).rejects.toThrow(
      "signs only for itself",
    );
    const stale = walletConnectRequestProvider(ACCOUNT, send, () => {
      throw new Error("This request expired before it was signed.");
    });
    await expect(stale.request({ method: "personal_sign", params: ["0x6869", ACCOUNT] })).rejects.toThrow("expired");
    expect(send).not.toHaveBeenCalled();
  });

  it("refuses a transaction, as the email and social accounts do", async () => {
    const { send, provider } = setup();
    await expect(provider.request({ method: "eth_sendTransaction", params: [{ to: ACCOUNT }] })).rejects.toMatchObject({ code: 4200 });
    await expect(provider.request({ method: "wallet_switchEthereumChain", params: [] })).rejects.toMatchObject({ code: 4200 });
    expect(send).not.toHaveBeenCalled();
  });
});

describe("a phone wallet's typed-data signature, checked against digests computed by hand", () => {
  const phone = privateKeyToAccount(`0x${"ab".repeat(32)}`);
  const ACCOUNT = phone.address.toLowerCase();
  const typeHash = (type: string) => keccak256(stringToHex(type));
  const words = (types: string[], values: unknown[]) =>
    keccak256(encodeAbiParameters(types.map((type) => ({ type })), values));
  // Mail(contents, amount) for { contents: "hi", amount: 100 }, per EIP-712's hashStruct.
  const mailHash = words(["bytes32", "bytes32", "uint256"], [typeHash("Mail(string contents,uint256 amount)"), keccak256(stringToHex("hi")), 100n]);
  const digest = (domainSeparator: Hex) => keccak256(concat(["0x1901", domainSeparator, mailHash]));
  // The domain the wallet signs: its name and chain 137, which a wallet hashes the same whether it was given 137, "137"
  // or "0x89"; and the same domain without the chain.
  const onPolygon = digest(
    words(["bytes32", "bytes32", "uint256"], [typeHash("EIP712Domain(string name,uint256 chainId)"), keccak256(stringToHex("Mail")), 137n]),
  );
  const chainless = digest(words(["bytes32", "bytes32"], [typeHash("EIP712Domain(string name)"), keccak256(stringToHex("Mail"))]));
  // No EIP712Domain declared: the domain's fields are inferred from what it holds.
  const mailOn = (chainId: unknown) =>
    JSON.stringify({
      types: { Mail: [{ name: "contents", type: "string" }, { name: "amount", type: "uint256" }] },
      domain: { name: "Mail", chainId },
      primaryType: "Mail",
      message: { contents: "hi", amount: "100" },
    });
  const providerAnswering = (signature: string) => walletConnectRequestProvider(ACCOUNT, async () => signature);

  it("takes a signature over the chain the request names, however it spells it, for v3 and v4", async () => {
    const signature = await phone.sign({ hash: onPolygon });
    for (const method of ["eth_signTypedData_v3", "eth_signTypedData_v4"]) {
      for (const chainId of [137, "137", "0x89"]) {
        expect(await providerAnswering(signature).request({ method, params: [ACCOUNT, mailOn(chainId)] }), `${method} ${String(chainId)}`).toBe(
          signature,
        );
      }
    }
  });

  it("refuses a signature that never covered the chain the request names, which leaves the request open", async () => {
    const signature = await phone.sign({ hash: chainless });
    for (const method of ["eth_signTypedData_v3", "eth_signTypedData_v4"]) {
      for (const chainId of [137, "137", "0x89"]) {
        await expect(providerAnswering(signature).request({ method, params: [ACCOUNT, mailOn(chainId)] })).rejects.toBeInstanceOf(
          SignedByAnotherAccount,
        );
      }
    }
  });

  it("refuses the right account's signature written with a byte missing or a digit too many", async () => {
    const signature = await phone.sign({ hash: onPolygon });
    // The first is 129 digits that viem still recovers to this account: v written as one digit.
    const oddLength = signature.endsWith("1c") ? signature.slice(0, -1) : `${signature.slice(0, -2)}0`;
    for (const malformed of [oddLength, `${signature}0`, signature.slice(0, -2)]) {
      await expect(providerAnswering(malformed).request({ method: "eth_signTypedData_v4", params: [ACCOUNT, mailOn(137)] })).rejects.toBeInstanceOf(
        SignedByAnotherAccount,
      );
    }
  });

  it("passes on a refusal or an error from the wallet as what it is: no signature", async () => {
    const declined = Object.assign(new Error("User rejected the request."), { code: 4001 });
    const provider = walletConnectRequestProvider(ACCOUNT, async () => Promise.reject(declined));
    const error = await provider.request({ method: "personal_sign", params: ["0x6869", ACCOUNT] }).then(
      () => null,
      (err: unknown) => err,
    );
    expect(error).toBeInstanceOf(PhoneWalletDidNotSign);
    expect((error as PhoneWalletDidNotSign).walletError).toBe(declined);
  });

  it("is asked of a phone only for a message, or typed data whose signature can be checked", () => {
    expect(walletConnectVerifiable("personal_sign", ["0x6869", ACCOUNT])).toBe(true);
    expect(walletConnectVerifiable("eth_signTypedData_v4", [ACCOUNT, mailOn("137")])).toBe(true);
    // A message field its types don't declare: the signature wouldn't cover what the card shows.
    const unbound = JSON.parse(mailOn(137)) as { message: Record<string, unknown> };
    unbound.message.note = "not signed";
    expect(walletConnectVerifiable("eth_signTypedData_v4", [ACCOUNT, JSON.stringify(unbound)])).toBe(false);
    expect(walletConnectVerifiable("eth_signTypedData_v4", [ACCOUNT, "{"])).toBe(false);
  });
});

describe("isWalletConnectMethod", () => {
  it("reads every spelling upstream accepts, in any case, and nothing else", () => {
    for (const method of ["walletconnect", "WalletConnect", "wallet-connect", "WALLET_CONNECT", "wallet_connect"]) {
      expect(isWalletConnectMethod(method)).toBe(true);
    }
    for (const method of ["", "metamask", "wallet connect", "walletconnectv2"]) expect(isWalletConnectMethod(method)).toBe(false);
  });
});

describe("pairsPhoneWallet", () => {
  const base = { offered: true, loginMethod: "", browserWallet: false, relayed: false, method: "personal_sign" };

  it("pairs a phone when the app asked for WalletConnect, or this browser has no wallet", () => {
    expect(pairsPhoneWallet(base)).toBe(true);
    expect(pairsPhoneWallet({ ...base, browserWallet: true })).toBe(false);
    expect(pairsPhoneWallet({ ...base, browserWallet: true, loginMethod: "wallet-connect" })).toBe(true);
    expect(pairsPhoneWallet({ ...base, offered: false })).toBe(false);
  });

  it("keeps a plain transaction with this browser's wallet, even when the app asked for WalletConnect", () => {
    const transaction = { ...base, loginMethod: "walletconnect", method: "eth_sendTransaction" };
    expect(pairsPhoneWallet({ ...transaction, browserWallet: true })).toBe(false);
    // A relayed call is a MetaTransaction signature, which a phone can give.
    expect(pairsPhoneWallet({ ...transaction, browserWallet: true, relayed: true })).toBe(true);
    // With no wallet here, the phone path is the one that says why it can't approve it.
    expect(pairsPhoneWallet({ ...transaction, browserWallet: false })).toBe(true);
  });

  it("labels the approval before the request is read as the phone path when it would be one", () => {
    expect(pairsPhoneWallet({ ...base, method: null, browserWallet: true, loginMethod: "walletconnect" })).toBe(true);
    expect(pairsPhoneWallet({ ...base, method: null, browserWallet: true })).toBe(false);
  });
});

describe("walletConnectChainFor", () => {
  const typed = (domain: Record<string, unknown>) => ({ types: {}, domain, primaryType: "Mail", message: {} });

  it("pairs on the typed data's own chain, and on mainnet for a message or a domain naming none", () => {
    expect(walletConnectChainFor("personal_sign", ["0x6869", OTHER])).toBe(1);
    for (const chainId of [137, "137", "0x89"]) {
      expect(walletConnectChainFor("eth_signTypedData_v4", [OTHER, JSON.stringify(typed({ chainId }))])).toBe(137);
    }
    expect(walletConnectChainFor("eth_signTypedData_v4", [OTHER, typed({ chainId: 1 })])).toBe(1);
    expect(walletConnectChainFor("eth_signTypedData_v3", [OTHER, typed({ name: "Token" })])).toBe(1);
    expect(walletConnectChainFor("eth_signTypedData_v4", [OTHER, typed({ chainId: 80002 })])).toBe(80002);
  });

  it("pairs on no chain Decentraland doesn't sign for, nor for typed data it can't read", () => {
    expect(walletConnectChainFor("eth_signTypedData_v4", [OTHER, typed({ chainId: 56 })])).toBeNull();
    expect(walletConnectChainFor("eth_signTypedData_v4", [OTHER, typed({ chainId: "1e3" })])).toBeNull();
    expect(walletConnectChainFor("eth_signTypedData_v4", [OTHER, "{"])).toBeNull();
    expect(walletConnectChainFor("eth_signTypedData_v4", [OTHER])).toBeNull();
  });
});

describe("walletConnectApprovalChain", () => {
  const typed = (domain: Record<string, unknown>) => JSON.stringify({ types: {}, domain, primaryType: "Mail", message: {} });
  const none = { relayedChainId: null, purchaseChainId: null };

  it("asks a relayed call's MetaTransaction on the relay's chain, whatever the request says", () => {
    const transaction = { method: "eth_sendTransaction", params: [{ to: OTHER }] };
    expect(walletConnectApprovalChain({ ...transaction, relayedChainId: 80002, purchaseChainId: null })).toBe(80002);
    expect(walletConnectApprovalChain({ ...transaction, relayedChainId: 137, purchaseChainId: 80002 })).toBe(137);
  });

  it("asks a credits purchase on the chain it was validated for, not the one its domain names", () => {
    const params = [OTHER, typed({ name: "Decentraland Credits" })];
    expect(walletConnectApprovalChain({ method: "eth_signTypedData_v4", params, relayedChainId: null, purchaseChainId: 137 })).toBe(137);
  });

  it("reads any other signature's chain as walletConnectChainFor does", () => {
    expect(walletConnectApprovalChain({ method: "personal_sign", params: ["0x6869", OTHER], ...none })).toBe(1);
    expect(walletConnectApprovalChain({ method: "eth_signTypedData_v4", params: [OTHER, typed({ chainId: "0x89" })], ...none })).toBe(137);
    expect(walletConnectApprovalChain({ method: "eth_signTypedData_v3", params: [OTHER, typed({ chainId: 56 })], ...none })).toBeNull();
  });

  it("has no chain for a plain transaction a phone wallet can't send from here", () => {
    expect(walletConnectApprovalChain({ method: "eth_sendTransaction", params: [{ to: OTHER }], ...none })).toBeNull();
  });
});

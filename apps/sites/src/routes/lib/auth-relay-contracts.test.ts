import { encodeFunctionData, getAddress, parseAbi } from "viem";
import { describe, expect, it, vi } from "vitest";

import { COLLECTION_ABI, MANA_ABI } from "./auth-relay-abis";
import {
  AMOY,
  POLYGON,
  collectionFactories,
  decodeCanonicalCall,
  isDecentralandCollection,
  manaContract,
  relayChainFor,
  resolveRelayContract,
  trustedRpc,
  type RpcCall,
} from "./auth-relay-contracts";

const RECIPIENT = "0x00000000000000000000000000000000000000aa";
const COLLECTION = "0x00000000000000000000000000000000000c011e";
const POLYGON_MANA = "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4";
const TRUE_WORD = `0x${"0".repeat(63)}1`;
const FALSE_WORD = `0x${"0".repeat(64)}`;

const transfer = (to = RECIPIENT, amount = 10n ** 19n) =>
  encodeFunctionData({ abi: MANA_ABI, functionName: "transfer", args: [to, amount] });

describe("relayChainFor", () => {
  // decentraland.today is staging, which relays on mainnet: upstream's getMetaTransactionChainId maps production and
  // staging to Polygon, and the Unity Explorer's tips (DonationsService) and credits (CreditsChainConfig) use Polygon on
  // Org and Today alike. Relaying a .today tip on Amoy would leave Polygon's MANA unrecognized there.
  it("relays on Amoy only for the development environment, and on Polygon everywhere else", () => {
    expect(relayChainFor("decentraland.zone")).toBe(AMOY);
    expect(relayChainFor("auth.decentraland.zone")).toBe(AMOY);
    expect(relayChainFor("decentraland.zone:443")).toBe(AMOY);
    for (const host of ["decentraland.org", "decentraland.today", "auth.decentraland.today", "dcl.dev", "localhost:5173"]) {
      expect(relayChainFor(host), host).toBe(POLYGON);
    }
  });

  it("doesn't take a look-alike host for the development environment", () => {
    expect(relayChainFor("decentraland.zone.example.com")).toBe(POLYGON);
    expect(relayChainFor("notdecentraland.zone")).toBe(POLYGON);
  });
});

describe("the relay contracts", () => {
  it("knows MANA on the relay chains only", () => {
    expect(manaContract(POLYGON)).toMatchObject({
      kind: "mana",
      address: POLYGON_MANA,
      name: "(PoS) Decentraland MANA",
      version: "1",
      chainId: POLYGON,
    });
    expect(manaContract(AMOY)?.address).toBe("0x7ad72b9f944ea9793cf4055d88f81138cc2c63a0");
    expect(manaContract(1)).toBeNull();
  });

  it("asks both collection factories on Polygon and the one on Amoy", () => {
    expect(collectionFactories(POLYGON).map((a) => a.toLowerCase())).toEqual([
      "0xb549b2442b2bd0a53795bc5cdcbfe0caf7aca9f8",
      "0x3195e88ae10704b359764cb38e429d24f1c2f781",
    ]);
    expect(collectionFactories(AMOY).map((a) => a.toLowerCase())).toEqual(["0x802de0c509add2ee29de24de7225daaff4741c43"]);
    expect(collectionFactories(1)).toEqual([]);
  });
});

describe("decodeCanonicalCall", () => {
  it("reads a call the ABI declares, whatever the hex casing", () => {
    const data = transfer();
    expect(decodeCanonicalCall(MANA_ABI, data)).toEqual({
      functionName: "transfer",
      args: [getAddress(RECIPIENT), 10n ** 19n],
      argNames: ["recipient", "amount"],
      forwardsCall: false,
    });
    expect(decodeCanonicalCall(MANA_ABI, `0x${data.slice(2).toUpperCase()}`)?.functionName).toBe("transfer");
  });

  it("refuses calldata that would run as something other than what it reads as", () => {
    const data = transfer();
    expect(decodeCanonicalCall(MANA_ABI, `${data}00`), "a trailing byte").toBeNull();
    expect(decodeCanonicalCall(MANA_ABI, `${data}${"00".repeat(32)}`), "an extra word").toBeNull();
    const dirty = `${data.slice(0, 10)}ff${data.slice(12)}`;
    expect(decodeCanonicalCall(MANA_ABI, dirty), "dirty address padding").toBeNull();
    expect(decodeCanonicalCall(MANA_ABI, "0xdeadbeef"), "an undeclared selector").toBeNull();
    expect(decodeCanonicalCall(MANA_ABI, "0xa9059c"), "a short selector").toBeNull();
    expect(decodeCanonicalCall(MANA_ABI, "not hex"), "not hex").toBeNull();
  });

  it("marks a call that runs other calldata", () => {
    const data = encodeFunctionData({
      abi: COLLECTION_ABI,
      functionName: "executeMetaTransaction",
      args: [RECIPIENT, transfer(), `0x${"11".repeat(32)}`, `0x${"22".repeat(32)}`, 27],
    });
    expect(decodeCanonicalCall(COLLECTION_ABI, data)).toMatchObject({
      functionName: "executeMetaTransaction",
      forwardsCall: true,
    });
  });

  it("reads both safeTransferFrom overloads of a collection", () => {
    const plain = encodeFunctionData({
      abi: parseAbi(["function safeTransferFrom(address from, address to, uint256 tokenId)"]),
      args: [RECIPIENT, COLLECTION, 5n],
    });
    const withData = encodeFunctionData({
      abi: parseAbi(["function safeTransferFrom(address from, address to, uint256 tokenId, bytes _data)"]),
      args: [RECIPIENT, COLLECTION, 5n, "0x"],
    });
    const [from, to] = [getAddress(RECIPIENT), getAddress(COLLECTION)];
    expect(decodeCanonicalCall(COLLECTION_ABI, plain)?.args).toEqual([from, to, 5n]);
    expect(decodeCanonicalCall(COLLECTION_ABI, withData)?.args).toEqual([from, to, 5n, "0x"]);
  });
});

describe("isDecentralandCollection", () => {
  const answering = (answers: Record<string, unknown | Error>): RpcCall =>
    vi.fn(async (_chainId: number, _method: string, params: unknown[]) => {
      const to = ((params[0] as { to: string }).to ?? "").toLowerCase();
      const answer = answers[to];
      if (answer instanceof Error) throw answer;
      return answer;
    });
  const [V2, V3] = collectionFactories(POLYGON).map((a) => a.toLowerCase());

  it("is a collection when one factory says so, whatever the other answered", async () => {
    expect(await isDecentralandCollection(COLLECTION, POLYGON, answering({ [V2]: TRUE_WORD, [V3]: FALSE_WORD }))).toBe(true);
    expect(await isDecentralandCollection(COLLECTION, POLYGON, answering({ [V2]: new Error("down"), [V3]: TRUE_WORD }))).toBe(
      true,
    );
  });

  it("asks each factory for exactly that address", async () => {
    const rpc = answering({ [V2]: FALSE_WORD, [V3]: FALSE_WORD });
    expect(await isDecentralandCollection(COLLECTION, POLYGON, rpc)).toBe(false);
    const data = encodeFunctionData({
      abi: parseAbi(["function isCollectionFromFactory(address) view returns (bool)"]),
      args: [COLLECTION],
    });
    expect(rpc).toHaveBeenCalledWith(POLYGON, "eth_call", [{ to: expect.any(String), data }, "latest"]);
    expect(rpc).toHaveBeenCalledTimes(2);
  });

  it("can't tell when no factory said yes and one couldn't answer, or answered something else", async () => {
    await expect(
      isDecentralandCollection(COLLECTION, POLYGON, answering({ [V2]: FALSE_WORD, [V3]: new Error("down") })),
    ).rejects.toThrow("down");
    await expect(
      isDecentralandCollection(COLLECTION, POLYGON, answering({ [V2]: FALSE_WORD, [V3]: `0x${"0".repeat(62)}02` })),
    ).rejects.toThrow(/not a boolean/);
    await expect(isDecentralandCollection(COLLECTION, POLYGON, answering({ [V2]: FALSE_WORD, [V3]: "0x" }))).rejects.toThrow(
      /not a boolean/,
    );
  });
});

describe("resolveRelayContract", () => {
  it("finds MANA by address, in any casing, without asking the factories", async () => {
    const isCollection = vi.fn(async () => true);
    const resolution = await resolveRelayContract(POLYGON_MANA.toUpperCase().replace("0X", "0x"), POLYGON, isCollection);
    expect(resolution).toMatchObject({ status: "found", contract: { kind: "mana", address: POLYGON_MANA } });
    expect(isCollection).not.toHaveBeenCalled();
  });

  it("finds a collection a factory deployed, with the collection's domain at that address", async () => {
    const resolution = await resolveRelayContract(COLLECTION, POLYGON, async () => true);
    expect(resolution).toMatchObject({
      status: "found",
      contract: { kind: "collection", address: COLLECTION, name: "Decentraland Collection", version: "2", chainId: POLYGON },
    });
  });

  it("reads a failed lookup as unavailable, never as not found", async () => {
    expect(await resolveRelayContract(COLLECTION, POLYGON, async () => false)).toEqual({ status: "not_found" });
    expect(
      await resolveRelayContract(COLLECTION, POLYGON, async () => {
        throw new Error("down");
      }),
    ).toEqual({ status: "unavailable" });
  });

  it("knows nothing on a chain without collections", async () => {
    const isCollection = vi.fn(async () => true);
    expect(await resolveRelayContract(COLLECTION, 1, isCollection)).toEqual({ status: "not_found" });
    expect(isCollection).not.toHaveBeenCalled();
  });
});

describe("trustedRpc", () => {
  it("reads through the node's own RPC for the chain", async () => {
    const fetchImpl = vi.fn(
      async (_url: string, _init?: RequestInit) =>
        new Response(JSON.stringify({ jsonrpc: "2.0", id: 1, result: "0x" }), { status: 200 }),
    );
    const rpc = trustedRpc(fetchImpl as unknown as typeof fetch);
    expect(await rpc(POLYGON, "eth_getCode", [RECIPIENT, "latest"])).toBe("0x");
    expect(await rpc(AMOY, "eth_getCode", [RECIPIENT, "latest"])).toBe("0x");
    expect(fetchImpl.mock.calls.map(([url]) => url)).toEqual(["/rpc/polygon", "/rpc/amoy"]);
    const body = JSON.parse(String(fetchImpl.mock.calls[0][1]?.body));
    expect(body).toMatchObject({ jsonrpc: "2.0", method: "eth_getCode", params: [RECIPIENT, "latest"] });
  });

  it("fails on an error, a failed answer, no result, or a chain it has no RPC for", async () => {
    const answer = (body: unknown, status = 200) =>
      trustedRpc((async () => new Response(JSON.stringify(body), { status })) as unknown as typeof fetch);
    await expect(answer({ error: { message: "Method not allowed" } })(POLYGON, "eth_call", [])).rejects.toThrow(
      "Method not allowed",
    );
    await expect(answer({}, 503)(POLYGON, "eth_call", [])).rejects.toThrow("503");
    await expect(answer({ jsonrpc: "2.0", id: 1 })(POLYGON, "eth_call", [])).rejects.toThrow(/didn't answer/);
    await expect(answer({ result: "0x" })(1, "eth_call", [])).rejects.toThrow(/No RPC/);
  });

  it("lets go of a failed answer's unread body", async () => {
    const res = new Response("bad gateway", { status: 502 });
    const cancel = vi.spyOn(res.body!, "cancel");
    await expect(trustedRpc((async () => res) as unknown as typeof fetch)(POLYGON, "eth_call", [])).rejects.toThrow("502");
    expect(cancel).toHaveBeenCalledOnce();
  });
});

import { encodeFunctionData } from "viem";
import { describe, expect, it, vi } from "vitest";

import { COLLECTION_ABI, MANA_ABI } from "./auth-relay-abis";
import { AMOY, POLYGON } from "./auth-relay-contracts";
import { ContractLookupUnavailable, RefusedDecentralandCall, routeTransaction } from "./auth-request-route";

const SENDER = "0x1234567890abcdef1234567890abcdef12345678";
const RECIPIENT = "0x00000000000000000000000000000000000000aa";
const POLYGON_MANA = "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4";
const COLLECTION = "0x00000000000000000000000000000000000c011e";
const ELSEWHERE = "0xfef5c99885c3036e591b6e6db52482891834a5f4";

const mana = (functionName: string, args: unknown[]) => encodeFunctionData({ abi: MANA_ABI, functionName, args } as never);
const collection = (functionName: string, args: unknown[]) =>
  encodeFunctionData({ abi: COLLECTION_ABI, functionName, args } as never);
const tip = mana("transfer", [RECIPIENT, 10n ** 19n]);
const gift = collection("transferFrom", [SENDER, RECIPIENT, 7n]);

const context = (isCollection: (address: string) => Promise<boolean> = async (address) => address === COLLECTION) => ({
  relayChainId: POLYGON,
  isCollection: vi.fn(isCollection),
});

async function refusal(params: unknown[]) {
  const error = await routeTransaction(params, context()).catch((err: unknown) => err);
  expect(error).toBeInstanceOf(RefusedDecentralandCall);
  return (error as RefusedDecentralandCall).rejection;
}

describe("routeTransaction relays the Explorer's tips and gifts", () => {
  it("relays a tip: a MANA transfer on the relay chain, as sent", async () => {
    const route = await routeTransaction([{ from: SENDER, to: POLYGON_MANA.toUpperCase().replace("0X", "0x"), data: tip }], context());
    expect(route).toMatchObject({
      kind: "relayed",
      contract: { kind: "mana", address: POLYGON_MANA, chainId: POLYGON },
      call: { functionName: "transfer" },
      to: POLYGON_MANA,
      data: tip,
    });
  });

  it("relays a gift: transferFrom, and safeTransferFrom with no data, on a collection a factory deployed", async () => {
    const ctx = context();
    for (const data of [
      gift,
      encodeFunctionData({
        abi: COLLECTION_ABI,
        functionName: "safeTransferFrom",
        args: [SENDER, RECIPIENT, 7n],
      } as never),
      encodeFunctionData({
        abi: COLLECTION_ABI,
        functionName: "safeTransferFrom",
        args: [SENDER, RECIPIENT, 7n, "0x"],
      } as never),
    ]) {
      expect(await routeTransaction([{ to: COLLECTION, data, value: "0x0" }], ctx)).toMatchObject({
        kind: "relayed",
        contract: { kind: "collection", address: COLLECTION },
      });
    }
    expect(ctx.isCollection).toHaveBeenCalledWith(COLLECTION, POLYGON);
  });

  it("relays a request that names the relay chain, in any of the forms a chain id takes", async () => {
    for (const chainId of ["0x89", "0X89", "137", 137]) {
      expect(await routeTransaction([{ to: POLYGON_MANA, data: tip, chainId }], context()), String(chainId)).toMatchObject({
        kind: "relayed",
      });
    }
  });

  it("hands every transaction to any other contract to the wallet, as before", async () => {
    expect(await routeTransaction([{ to: ELSEWHERE, data: tip }], context())).toEqual({ kind: "wallet" });
    expect(await routeTransaction([{ to: ELSEWHERE, value: "0x1" }], context())).toEqual({ kind: "wallet" });
    expect(await routeTransaction([{ to: ELSEWHERE, data: tip, chainId: "0x1" }], context()), "its chain is the wallet's").toEqual({
      kind: "wallet",
    });
  });
});

describe("routeTransaction refuses anything else sent to those contracts", () => {
  it("refuses another function, never handing it to the wallet", async () => {
    const cases: Array<[string, string]> = [
      [POLYGON_MANA, mana("approve", [RECIPIENT, 10n ** 30n])],
      [POLYGON_MANA, mana("increaseAllowance", [RECIPIENT, 1n])],
      [POLYGON_MANA, mana("transferFrom", [SENDER, RECIPIENT, 1n])],
      [COLLECTION, collection("setApprovalForAll", [RECIPIENT, true])],
      [COLLECTION, collection("approve", [RECIPIENT, 7n])],
      [COLLECTION, collection("transferOwnership", [RECIPIENT])],
      [COLLECTION, collection("batchTransferFrom", [SENDER, RECIPIENT, [7n]])],
      [
        COLLECTION,
        collection("executeMetaTransaction", [SENDER, gift, `0x${"11".repeat(32)}`, `0x${"22".repeat(32)}`, 27]),
      ],
    ];
    for (const [to, data] of cases) {
      const rejection = await refusal([{ to, data }]);
      expect(rejection.kind, data.slice(0, 10)).toBe("unrelayed_call");
      expect(rejection.code).toBe(-32602);
    }
    expect((await refusal([{ to: POLYGON_MANA, data: mana("approve", [RECIPIENT, 1n]) }])).message).toBe(
      'The "eth_sendTransaction" request calls approve on the Decentraland MANA contract, which this page doesn\'t send: it only sends a MANA tip (transfer) or a gift (transferFrom, safeTransferFrom)',
    );
  });

  it("refuses a plain transfer of value, or a request that calls nothing, to MANA or a collection", async () => {
    for (const to of [POLYGON_MANA, COLLECTION]) {
      expect(await refusal([{ to, value: "0x1" }]), to).toMatchObject({
        kind: "malformed_transaction",
        message: expect.stringContaining("cannot carry a value"),
      });
      expect((await refusal([{ to }])).kind, to).toBe("unrelayed_call");
    }
  });

  it("refuses a safe transfer that hands its recipient data, and a request that calls nothing", async () => {
    const withData = encodeFunctionData({
      abi: COLLECTION_ABI,
      functionName: "safeTransferFrom",
      args: [SENDER, RECIPIENT, 7n, "0x1234"],
    } as never);
    expect((await refusal([{ to: COLLECTION, data: withData }])).kind).toBe("unrelayed_call");
    expect((await refusal([{ to: POLYGON_MANA }])).kind).toBe("unrelayed_call");
  });

  it("refuses a call the SDK wouldn't build: non-canonical, undeclared, or carrying a value", async () => {
    expect(await refusal([{ to: POLYGON_MANA, data: `${tip}00` }])).toMatchObject({
      kind: "malformed_transaction",
      message:
        'The "eth_sendTransaction" transaction parameters are malformed: the calldata is not a call the Decentraland MANA contract declares',
    });
    expect((await refusal([{ to: POLYGON_MANA, data: "0xdeadbeef" }])).kind).toBe("malformed_transaction");
    expect(await refusal([{ to: POLYGON_MANA, data: tip, value: "0x1" }])).toMatchObject({
      kind: "malformed_transaction",
      message: 'The "eth_sendTransaction" transaction parameters are malformed: a call to the Decentraland MANA contract cannot carry a value',
    });
  });

  it("refuses a request that names another chain than the one the site relays on", async () => {
    for (const chainId of ["0x1", "1", 80002]) {
      expect(await refusal([{ to: POLYGON_MANA, data: tip, chainId }]), String(chainId)).toMatchObject({
        kind: "wrong_chain",
      });
    }
    expect((await refusal([{ to: COLLECTION, data: gift, chainId: "0x1" }])).message).toBe(
      'The "eth_sendTransaction" request is for chain 1, but this site sends Decentraland calls on chain 137',
    );
    expect((await refusal([{ to: POLYGON_MANA, data: tip, chainId: "polygon" }])).kind).toBe("malformed_transaction");
    // No chain at all, one too large to hold exactly, and a zero are not chain ids either.
    for (const chainId of [null, "0x20000000000001", "0", "0x0", 0]) {
      expect((await refusal([{ to: POLYGON_MANA, data: tip, chainId }])).kind, String(chainId)).toBe("malformed_transaction");
    }
  });

  it("pins the chain on Amoy too: the Amoy contracts, the Amoy chain id", async () => {
    const AMOY_MANA = "0x7ad72b9f944ea9793cf4055d88f81138cc2c63a0";
    const amoy = { relayChainId: AMOY, isCollection: vi.fn(async () => false) };
    expect(await routeTransaction([{ to: AMOY_MANA, data: tip, chainId: "0x13882" }], amoy)).toMatchObject({
      kind: "relayed",
      contract: { kind: "mana", chainId: AMOY },
    });
    const refused = await routeTransaction([{ to: AMOY_MANA, data: tip, chainId: "0x89" }], amoy).catch((err: unknown) => err);
    expect((refused as RefusedDecentralandCall).rejection.message).toBe(
      'The "eth_sendTransaction" request is for chain 137, but this site sends Decentraland calls on chain 80002',
    );
    // Polygon's MANA is not a contract on Amoy: on an Amoy site it is an unknown address.
    expect(await routeTransaction([{ to: POLYGON_MANA, data: tip }], amoy)).toEqual({ kind: "wallet" });
  });

  it("decides nothing when the collection lookup couldn't answer", async () => {
    const down = context(async () => {
      throw new Error("down");
    });
    await expect(routeTransaction([{ to: COLLECTION, data: gift }], down)).rejects.toBeInstanceOf(ContractLookupUnavailable);
  });
});

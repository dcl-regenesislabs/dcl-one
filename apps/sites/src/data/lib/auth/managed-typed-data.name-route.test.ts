import { encodeFunctionData, erc20Abi } from "viem";
import { describe, expect, it, vi } from "vitest";

import { managedTypedDataCheck } from "./managed-typed-data";

// A NAME route's executor, as the book would list it once the registry pairs one with the Shop's CreditsManager.
const EXECUTOR = "0x00000000000000000000000000000000000e1e1e";
vi.mock("@shop/checkout/chain/contracts", async (original) => {
  const real = await original<typeof import("@shop/checkout/chain/contracts")>();
  const { evmAddress } = await import("@shop/model/address");
  return {
    ...real,
    createShopContracts: (configured: Parameters<typeof real.createShopContracts>[0]) => {
      const book = real.createShopContracts(configured);
      return real.createShopContracts(configured, (chainId) => {
        const manager = chainId === 137 ? book.chainContracts(chainId)?.creditsManager : null;
        return manager ? { executor: evmAddress("0x00000000000000000000000000000000000e1e1e"), creditsManager: manager.address } : null;
      });
    },
  };
});

const ACCOUNT = "0x0000000000000000000000000000000000000b0b";
const POLYGON_MANA = "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4";
const SALTED = [
  { name: "name", type: "string" },
  { name: "version", type: "string" },
  { name: "verifyingContract", type: "address" },
  { name: "salt", type: "bytes32" },
];
const SALT = `0x${(137).toString(16).padStart(64, "0")}`;

function metaTx(domain: Record<string, unknown>, functionSignature: string) {
  return {
    types: {
      EIP712Domain: SALTED,
      MetaTransaction: [
        { name: "nonce", type: "uint256" },
        { name: "from", type: "address" },
        { name: "functionSignature", type: "bytes" },
      ],
    },
    domain,
    primaryType: "MetaTransaction",
    message: { nonce: 1, from: ACCOUNT, functionSignature },
  };
}

const refused = (message: RegExp) => expect.objectContaining({ name: "WalletError", code: 4100, message: expect.stringMatching(message) });

describe("the NAME route's executor, in the book", () => {
  // It runs only as the custom external call the CreditsManager checks the node's signature for: no allowance, no
  // signature of the account's own.
  const check = managedTypedDataCheck(() => async () => {
    throw new Error("no collection lookup is expected");
  });

  it("takes no MANA allowance from an email account", async () => {
    const mana = { name: "(PoS) Decentraland MANA", version: "1", verifyingContract: POLYGON_MANA, salt: SALT };
    for (const amount of [1n, 100n * 10n ** 18n]) {
      const approve = encodeFunctionData({ abi: erc20Abi, functionName: "approve", args: [EXECUTOR, amount] });
      await expect(check(metaTx(mana, approve))).rejects.toEqual(refused(/approves only Decentraland's contracts/));
    }
  });

  it("is no domain an email account signs for", async () => {
    const executor = { name: "RegisterNameCrossChainExecutor", version: "1", verifyingContract: EXECUTOR, salt: SALT };
    await expect(check(metaTx(executor, "0xfd165a73"))).rejects.toEqual(refused(/signs only for Decentraland's contracts/));
  });
});

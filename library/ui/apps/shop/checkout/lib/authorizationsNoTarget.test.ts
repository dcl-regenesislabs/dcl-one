// @vitest-environment jsdom
// A relay-only grant (the in-world Shop's) for a MANA with no meta-transaction to relay: none of this deployment's
// settlement-chain MANA lacks one, so its contracts are swapped here for one that does. Nothing may be signed, posted
// or sent from the wallet; without relay-only, the wallet sends it, as before.

import { reviewAttempt } from "@shop/model/review";
import { maxUint256, decodeFunctionData } from "viem";
import { describe, expect, it, vi } from "vitest";

import { ERC20_ABI } from "@shop/checkout/chain/abi";
import { CHAIN } from "@shop/model/chain";
import { BOOK } from "@shop/payment/fixtures";
import type { ChainReader } from "../chain/rpc";
import type { Eip1193Provider } from "@web-core/auth/eip1193";
import { createFakeChain, createFakeRelay, createFakeWallet } from "../fakes";
import { GaslessUnavailableError } from "../chain/metatx";

vi.mock("../chain/contracts", async (importOriginal) => {
  const real = await importOriginal<typeof import("../chain/contracts")>();
  return {
    ...real,
    requireContracts: (chainId: Parameters<typeof real.requireContracts>[0]) => {
      const contracts = real.requireContracts(chainId);
      return { ...contracts, mana: { ...contracts.mana, metaTx: undefined } };
    },
  };
});

const { getManaSpendingAuthorization, metaTxTargetFor, setAuthorization } = await import("./authorizations");

describe("a grant for a MANA with no meta-transaction to relay", () => {
  const auth = getManaSpendingAuthorization(CHAIN.POLYGON, BOOK.marketplace.contract);
  function rail() {
    const chain = createFakeChain();
    const relay = createFakeRelay({ mode: "ok" });
    let n = 0;
    const wallet = createFakeWallet({
      onSend: () => {
        const hash = `0x${(++n).toString(16).padStart(64, "0")}` as const;
        chain.receipts.set(hash, "success");
        return hash;
      },
    });
    const ctx = { provider: wallet as Eip1193Provider, account: BOOK.buyer, walletKind: "web3" as const, reader: chain as ChainReader, relayerUrl: "https://node.test/transactions-api/v1", fetchImpl: relay.fetchImpl };
    return { relay, wallet, ctx };
  }

  it("has none here", () => {
    expect(metaTxTargetFor(auth)).toBeNull();
  });

  it("relay only: nothing is signed, posted or sent from the wallet", async () => {
    const { relay, wallet, ctx } = rail();
    const e = await setAuthorization({ review: reviewAttempt(), ...ctx, relayOnly: true, auth, active: true }).catch((x: unknown) => x);
    expect(e).toBeInstanceOf(GaslessUnavailableError);
    expect((e as GaslessUnavailableError).reason).toBe("disabled");
    expect(wallet.requests.filter((r) => r.method === "eth_signTypedData_v4" || r.method === "eth_sendTransaction")).toEqual([]);
    expect(relay.posts).toHaveLength(0);
  });

  it("control: without relay only, the wallet sends it, in full", async () => {
    const { relay, wallet, ctx } = rail();
    await setAuthorization({ review: reviewAttempt(), ...ctx, auth, active: true });
    expect(relay.posts).toHaveLength(0);
    expect(wallet.sent.map((tx) => decodeFunctionData({ abi: ERC20_ABI, data: tx.data }).args[1])).toEqual([maxUint256]);
  });
});

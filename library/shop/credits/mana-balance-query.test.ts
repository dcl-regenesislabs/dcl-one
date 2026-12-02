import { encodeFunctionResult, getAddress } from "viem";
import { describe, expect, it, vi } from "vitest";
import { ERC20_ABI } from "../checkout/chain/abi";
import { MANA_TOKEN } from "../market/lib/contracts";
import { CHAIN } from "../model/chain";
import { manaBalanceKey, readManaBalanceWei } from "./mana-balance-query";

const account = getAddress("0x000000000000000000000000000000000000aaaa");

describe("the MANA balance", () => {
  it.each([CHAIN.ETHEREUM, CHAIN.POLYGON, CHAIN.SEPOLIA, CHAIN.AMOY])("reads chain %i and shares the lowercase account key", async chain => {
    const call = vi.fn().mockResolvedValue(encodeFunctionResult({ abi: ERC20_ABI, functionName: "balanceOf", result: 15n }));
    expect(manaBalanceKey(account, chain)).toEqual(["shop-mana-balance", account.toLowerCase(), chain]);
    await expect(readManaBalanceWei(account, chain, { call })).resolves.toBe(15n);
    expect(call).toHaveBeenCalledWith(chain, MANA_TOKEN[chain]!.address, expect.stringMatching(/^0x70a08231/));
  });

  it("keys an unknown account as null and refuses an unknown chain before calling the reader", async () => {
    const call = vi.fn();
    expect(manaBalanceKey(null, CHAIN.POLYGON)).toEqual(["shop-mana-balance", null, CHAIN.POLYGON]);
    await expect(readManaBalanceWei(account, 999, { call })).rejects.toThrow("No Shop contracts are known on chain 999");
    expect(call).not.toHaveBeenCalled();
  });
});

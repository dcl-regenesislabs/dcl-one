import { encodeFunctionResult, getAddress } from "viem";
import { describe, expect, it, vi } from "vitest";
import { ERC20_ABI } from "../checkout/chain/abi";
import { MANA_TOKEN } from "../market/lib/contracts";
import { CHAIN } from "../model/chain";
import { manaBalanceQuery } from "./mana-balance-query";

const account = getAddress("0x000000000000000000000000000000000000aaaa");

describe("the MANA balance", () => {
  it.each([CHAIN.ETHEREUM, CHAIN.POLYGON, CHAIN.SEPOLIA, CHAIN.AMOY])("reads chain %i and shares the lowercase account key", async chain => {
    const call = vi.fn().mockResolvedValue(encodeFunctionResult({ abi: ERC20_ABI, functionName: "balanceOf", result: 15n }));
    const query = manaBalanceQuery(account, chain, { call });
    expect(query.queryKey).toEqual(["shop-mana-balance", account.toLowerCase(), chain]);
    await expect(query.queryFn()).resolves.toBe(15n);
    expect(call).toHaveBeenCalledWith(chain, MANA_TOKEN[chain]!.address, expect.stringMatching(/^0x70a08231/));
  });

  it("disables an unknown account and refuses an unknown chain before calling the reader", async () => {
    const call = vi.fn();
    expect(manaBalanceQuery(null, CHAIN.POLYGON, { call }).enabled).toBe(false);
    await expect(manaBalanceQuery(account, 999, { call }).queryFn()).rejects.toThrow("No Shop contracts are known on chain 999");
    expect(call).not.toHaveBeenCalled();
  });
});

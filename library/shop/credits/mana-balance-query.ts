import { decodeFunctionResult, encodeFunctionData, type Hex } from "viem";
import { ERC20_ABI } from "../checkout/chain/abi";
import { MANA_TOKEN } from "../market/lib/contracts";

export const MANA_BALANCE_QUERY_KEY = "shop-mana-balance";

type BalanceReader = { call(chainId: number, to: string, data: Hex): Promise<Hex> };

export async function readManaBalanceWei(address: string, chainId: number, reader: BalanceReader): Promise<bigint> {
  const token = MANA_TOKEN[chainId];
  if (!token) throw new Error(`No Shop contracts are known on chain ${chainId}`);
  const raw = await reader.call(chainId, token.address, encodeFunctionData({ abi: ERC20_ABI, functionName: "balanceOf", args: [address as Hex] }));
  return decodeFunctionResult({ abi: ERC20_ABI, functionName: "balanceOf", data: raw });
}

/** Header and Shop balances share their account and chain key so a settled purchase invalidates both. */
export function manaBalanceQuery(address: string | null | undefined, chainId: number, reader: BalanceReader) {
  return {
    queryKey: [MANA_BALANCE_QUERY_KEY, address?.toLowerCase() ?? null, chainId],
    enabled: !!address,
    staleTime: 30_000,
    queryFn: () => readManaBalanceWei(address!, chainId, reader),
  };
}

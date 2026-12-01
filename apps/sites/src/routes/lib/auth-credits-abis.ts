// The functions a credits purchase is read through, taken one by one from the purchase rails' own ABIs
// (@shop/checkout/chain/abi, whose selectors are checked against the contracts' fixtures there). Each ABI here holds
// only that function: a call to any other function of these contracts reads as no purchase, and the request is refused.
// The feed's own two reads are Chainlink's AggregatorV3Interface.
import { getAbiItem, type Abi } from "viem";

import { AGGREGATOR_ABI, COLLECTION_STORE_ABI, CREDITS_MANAGER_ABI as CREDITS_MANAGER, MARKETPLACE_ABI } from "@shop/checkout/chain/abi";

export const CREDITS_MANAGER_ABI: Abi = [getAbiItem({ abi: CREDITS_MANAGER, name: "useCredits" })];

export const MARKETPLACE_ACCEPT_ABI: Abi = [getAbiItem({ abi: MARKETPLACE_ABI, name: "accept" })];

export const STORE_BUY_ABI: Abi = [getAbiItem({ abi: COLLECTION_STORE_ABI, name: "buy" })];

export const MANA_USD_AGGREGATOR_GETTER_ABI = [getAbiItem({ abi: MARKETPLACE_ABI, name: "manaUsdAggregator" })] as const;

export const MANA_USD_AGGREGATOR_ABI = AGGREGATOR_ABI;

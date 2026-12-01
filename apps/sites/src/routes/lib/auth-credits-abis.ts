// The functions a credits purchase is read through, taken from the purchase rails' own ABIs
// (@shop/checkout/chain/abi, whose selectors are checked against the contracts' fixtures there). Each purchase ABI here
// holds only its one function (`useCredits`, `accept`, `buy`): a call to any other function of these contracts reads as
// no purchase, and the request is refused. The feed's ABIs are only read: the marketplace's `manaUsdAggregator`, and the
// aggregator's own two reads (Chainlink's AggregatorV3Interface `decimals` and `latestRoundData`).
import { getAbiItem, type Abi } from "viem";

import {
  AGGREGATOR_ABI,
  COLLECTION_STORE_ABI,
  CREDITS_MANAGER_ABI as SHOP_CREDITS_MANAGER_ABI,
  MARKETPLACE_ABI,
} from "@shop/checkout/chain/abi";

export const CREDITS_MANAGER_ABI: Abi = [getAbiItem({ abi: SHOP_CREDITS_MANAGER_ABI, name: "useCredits" })];

export const MARKETPLACE_ACCEPT_ABI: Abi = [getAbiItem({ abi: MARKETPLACE_ABI, name: "accept" })];

export const STORE_BUY_ABI: Abi = [getAbiItem({ abi: COLLECTION_STORE_ABI, name: "buy" })];

export const MANA_USD_AGGREGATOR_GETTER_ABI = [getAbiItem({ abi: MARKETPLACE_ABI, name: "manaUsdAggregator" })] as const;

export const MANA_USD_AGGREGATOR_ABI = AGGREGATOR_ABI;

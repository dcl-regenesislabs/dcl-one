// from: decentraland-transactions@3.3.0:src/abis/CreditsManager.ts (useCredits), OffChainMarketplacePolygon.ts and
//       OffChainMarketplacePolygonV3.ts (accept, the same signature in both; manaUsdAggregator), CollectionStore.ts (buy).
//       decentraland-transactions is Apache-2.0. The feed's own two reads are Chainlink's AggregatorV3Interface.
// Only the functions a credits purchase is read through: a call to any other function of these contracts reads as no
// purchase, and the request is refused.
import { parseAbi, type Abi } from "viem";

export const CREDITS_MANAGER_ABI: Abi = parseAbi([
  "function useCredits(((uint256 value, uint256 expiresAt, bytes32 salt)[] credits, bytes[] creditsSignatures, (address target, bytes4 selector, bytes data, uint256 expiresAt, bytes32 salt) externalCall, bytes customExternalCallSignature, uint256 maxUncreditedValue, uint256 maxCreditedValue) _args)",
]);

// Widened to `string[]`: the trade struct is deeper than viem's type-level parser takes, and only the runtime parse matters.
export const MARKETPLACE_ACCEPT_ABI: Abi = parseAbi([
  "function accept((address signer, bytes signature, (uint256 uses, uint256 expiration, uint256 effective, bytes32 salt, uint256 contractSignatureIndex, uint256 signerSignatureIndex, bytes32 allowedRoot, bytes32[] allowedProof, (address contractAddress, bytes4 selector, bytes value, bool required)[] externalChecks) checks, (uint256 assetType, address contractAddress, uint256 value, address beneficiary, bytes extra)[] sent, (uint256 assetType, address contractAddress, uint256 value, address beneficiary, bytes extra)[] received)[] _trades)",
] as readonly string[]);

export const STORE_BUY_ABI: Abi = parseAbi([
  "function buy((address collection, uint256[] ids, uint256[] prices, address[] beneficiaries)[] _itemsToBuy)",
]);

export const MANA_USD_AGGREGATOR_GETTER_ABI = parseAbi(["function manaUsdAggregator() view returns (address)"]);

export const MANA_USD_AGGREGATOR_ABI = parseAbi([
  "function decimals() view returns (uint8)",
  "function latestRoundData() view returns (uint80 roundId, int256 answer, uint256 startedAt, uint256 updatedAt, uint80 answeredInRound)",
]);

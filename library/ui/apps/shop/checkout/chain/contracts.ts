import { createShopContracts } from "@shop/checkout/chain/contracts";
import { configuredCreditsManager } from "./config";

export { COLLECTION_V2_DOMAIN, type ChainContracts, type ContractInfo, type MetaTxStyle, type OffChainMarketplace } from "@shop/checkout/chain/contracts";

export const { chainContracts, replacedCreditsManager, requireContracts, allContracts, contractAt } = createShopContracts(configuredCreditsManager);

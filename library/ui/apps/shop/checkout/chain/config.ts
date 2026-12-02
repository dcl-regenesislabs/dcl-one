import { selectEthereumChain, selectSettlementChain } from "@shop/checkout/chain/selection";
import { CHAIN } from "@shop/model/chain";
import { createShopChainConfig } from "../../../../../web-core/shop-chain-config";

export type { ShopChainOverrides } from "../../../../../web-core/shop-chain-config";

export const { settlementChainId, ethereumChainId, rpcUrl, configuredCreditsManager, relayerUrl, gaslessEnabled } = createShopChainConfig({
  chains: CHAIN,
  selectSettlementChain,
  selectEthereumChain,
});

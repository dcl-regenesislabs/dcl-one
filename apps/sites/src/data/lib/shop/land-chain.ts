import { selectLandChain } from "@shop/land/contracts";
import { shopChainEnvironment } from "@web-core/shop-chain-env";

export function landChainId() {
  return selectLandChain(shopChainEnvironment());
}

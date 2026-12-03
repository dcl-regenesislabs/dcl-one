import { createMetaTransactionRelay } from "@shop/checkout/chain/metatx";
import { relayerUrl } from "./config";

export const { relayMetaTransaction } = createMetaTransactionRelay(relayerUrl, (url, request) => fetch(url, request));

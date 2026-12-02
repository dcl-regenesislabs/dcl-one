import { createMetaTransactionRelay } from "@shop/checkout/chain/metatx";
import { relayerUrl } from "./config";

export {
  DOMAIN_TYPE,
  GaslessUnavailableError,
  NonceMovedError,
  SignatureDeclinedError,
  chainIdSalt,
  decodeExecuteMetaTransaction,
  encodeExecuteMetaTransaction,
  isGaslessUnavailable,
  isSignatureDeclined,
  metaTxType,
  metaTxTypedData,
  normalizeSignature,
  provedNotSent,
  readMetaTxNonce,
  refusedBeforeBroadcast,
  relayRefusal,
  type GaslessReason,
  type MetaTxTarget,
  type Relayed,
  type RelayOptions,
  type RelayRefusal,
  type SignedCall,
} from "@shop/checkout/chain/metatx";

export const { relayMetaTransaction, relaySignedMetaTransaction } = createMetaTransactionRelay(relayerUrl, (url, request) => fetch(url, request));

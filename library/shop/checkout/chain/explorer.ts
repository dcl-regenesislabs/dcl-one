import { CHAIN, type ChainId } from "../../model/chain";

const explorerByChain: Record<number, string> = {
  [CHAIN.POLYGON]: "https://polygonscan.com",
  [CHAIN.AMOY]: "https://amoy.polygonscan.com",
  [CHAIN.ETHEREUM]: "https://etherscan.io",
  [CHAIN.SEPOLIA]: "https://sepolia.etherscan.io",
};

export function explorerAddressUrl(chainId: ChainId, address: string): string | null {
  const base = explorerByChain[chainId];
  return base && /^0x[0-9a-fA-F]{40}$/.test(address) ? `${base}/address/${address.toLowerCase()}` : null;
}

export function explorerTxUrl(chainId: ChainId, txHash: string): string | null {
  const base = explorerByChain[chainId];
  return base && /^0x[0-9a-fA-F]{64}$/.test(txHash) ? `${base}/tx/${txHash}` : null;
}

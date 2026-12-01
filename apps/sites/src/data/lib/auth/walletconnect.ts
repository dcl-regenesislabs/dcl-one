import { startWalletConnectApproval, startWalletConnectSignIn } from "@web-core/auth/walletconnect";
import { setIdentity } from "./session";
import { recordSignIn } from "./signin-kind";
export { hasWalletConnect } from "@web-core/auth/walletconnect";
export type { WalletConnectSession } from "@web-core/auth/walletconnect";

export async function connectWalletConnect(opts: { signal?: AbortSignal; expirationMs?: number } = {}) {
  const session = await startWalletConnectSignIn(opts);
  return {
    ...session,
    connected: session.connected.then((identity) => {
      if (opts.signal?.aborted) return null;
      if (identity) {
        recordSignIn(identity.signer, "web3");
        setIdentity(identity);
      }
      return identity;
    }),
  };
}

/** A phone wallet paired for one approval: its account, a way to send it requests, and the end of the session. */
export type WalletConnectAccount = {
  address: string;
  send: (method: string, params: unknown[]) => Promise<unknown>;
  /** Disconnects the session. Call it once the approval is done, however it ended. */
  close: () => void;
};

export type WalletConnectPairing = {
  uri: string;
  qrDataUrl: string;
  /**
   * The paired account, or null when the pairing was cancelled; rejects when the wallet refused or failed, or didn't
   * pair within the session's five minutes (a `TimeoutError`).
   */
  account: Promise<WalletConnectAccount | null>;
  cancel: () => void;
};

/**
 * Pairs a phone wallet for one approval that sends `method` on `chainId`, the chain the request names. A sign-in's
 * session is closed once it signs, so an approval pairs its own, and keeps it until `close`, or until the pairing is
 * cancelled, aborted or times out: then the session ends at once, and a request sent over it fails rather than wait for
 * the wallet.
 */
export async function pairWalletConnectForApproval(
  method: string,
  opts: { signal?: AbortSignal; chainId?: number; account?: string } = {},
): Promise<WalletConnectPairing> {
  let deliver!: (account: WalletConnectAccount) => void;
  const delivered = new Promise<WalletConnectAccount>((resolve) => {
    deliver = resolve;
  });
  const session = await startWalletConnectApproval(
    [method],
    (address, send, signal) =>
      new Promise<true>((release) => {
        signal.addEventListener("abort", () => release(true), { once: true });
        deliver({ address, send, close: () => release(true) });
      }),
    opts,
  );
  // Whichever comes first: the paired account, or the session ending without one (cancelled, refused, failed). A session
  // that timed out says so, rather than read as a cancel.
  const account = Promise.race([
    delivered,
    session.connected.then(() => {
      if (session.ended.aborted && (session.ended.reason as Error | undefined)?.name === "TimeoutError") {
        throw session.ended.reason as Error;
      }
      return null;
    }),
  ]);
  return { uri: session.uri, qrDataUrl: session.qrDataUrl, account, cancel: session.cancel };
}

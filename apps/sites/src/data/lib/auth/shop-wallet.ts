// The Shop's buyer wallet from sites' sign-in, for the web Shop's host (routes/shop/host.tsx) and for the
// in-world Shop's purchases in the web Explorer's shell (routes/routes/play.tsx). How the account signs is
// a fact of the sign-in. Thirdweb and Magic accounts sign typed data through their managed wallets;
// browser-wallet accounts use the provider selected at sign-in.

import type { AuthIdentity } from "@web-core/auth/identity";
import type { ShellShopWallet } from "@play/shell/shop/purchase";
import type { WalletKind } from "@dcl/one-ui/apps/shop/session";
import { registerBoundSigner, typedDataSnapshot } from "@shop/market/lib/intentProvider";
import { boundKind, checkSigningIntent } from "@shop/market/lib/signingIntent";

import { magicSigningKeyFor } from "./magic-session";
import { signInKindFor, type SignInKind } from "./signin-kind";
import { getThirdwebSession, type ThirdwebSession } from "./thirdweb/session";
import type { ManagedTypedDataCheck } from "./managed-typed-data";
import { signTypedData } from "./typed-data";
import { hasWallet, walletProvider, WalletError, type Eip1193Provider } from "./wallet";

/**
 * How the signed identity was made, as the sign-in recorded it (`signin-kind.ts`): a browser wallet or
 * WalletConnect is web3, an in-app (thirdweb) or Magic account managed. An in-app session for the same
 * account is managed whatever the record says. An identity this site never recorded (signed before the
 * record existed, or shared from another site) is guessed as before: web3 while a browser wallet is
 * present. The guess serves signing only; the Marketplace needs `web3Usable`.
 *
 * With neither here, the web Shop still takes the identity for managed, as it always has: its pages
 * browse, quote and send the buyer to sign in again when the in-app signer has no session. The /play
 * shell (`playShopWallet`) answers none instead, because the in-world Shop offers a purchase only when
 * something on this page can sign it, and says why not otherwise.
 */
export function sitesWalletKind(
  identity: Pick<AuthIdentity, "signer"> | null,
  facts: { inApp: ThirdwebSession | null; injected: boolean; recorded?: SignInKind | null },
): WalletKind | null {
  if (!identity) return null;
  if (inAppSessionFor(identity.signer, facts.inApp)) return "managed";
  if (facts.recorded) return facts.recorded;
  return facts.injected ? "web3" : "managed";
}

/** `identity`'s kind from this browser's facts: its in-app session, its sign-in record, a browser wallet. */
export function currentWalletKind(identity: Pick<AuthIdentity, "signer"> | null): WalletKind | null {
  if (!identity) return null;
  return sitesWalletKind(identity, { inApp: getThirdwebSession(), injected: hasWallet(), recorded: signInKindFor(identity.signer) });
}

/**
 * Whether `identity` may use the Shop's Marketplace as web3: this site recorded a web3 sign-in for it (not a guess)
 * and a browser wallet is here to sign as it. A WalletConnect sign-in keeps no session to sign with afterwards, so
 * it waits for one.
 */
export function web3Usable(identity: Pick<AuthIdentity, "signer">): boolean {
  return !inAppSessionFor(identity.signer) && signInKindFor(identity.signer) === "web3" && hasWallet();
}

/** Whether this browser's in-app (thirdweb) session is `account`'s. */
export function inAppSessionFor(account: string, session: ThirdwebSession | null = getThirdwebSession()): boolean {
  return session != null && session.address.toLowerCase() === account.toLowerCase();
}

export function browserProvider(): Eip1193Provider | null {
  try {
    return walletProvider();
  } catch {
    return null;
  }
}

type TypedData = Parameters<typeof signTypedData>[0];

// One check for the page, so the collections it confirms are remembered across the providers it hands out. It loads on
// the first signature: the contract tables it reads stay out of the pages that never sign.
let pageCheck: Promise<ManagedTypedDataCheck> | null = null;
const managedCheck: ManagedTypedDataCheck = async (typedData) => {
  pageCheck ??= import("./managed-typed-data").then(
    (module) => module.managedTypedDataCheck(),
    (error: unknown) => {
      pageCheck = null;
      throw error;
    },
  );
  return (await pageCheck)(typedData);
};

/**
 * The managed (in-app) wallet as the Shop's signing seam: it names its account and signs EIP-712 data
 * through the in-app signer, which is all the relayed rails (credits, approvals) ask of it. It holds
 * no gas and sends nothing itself, so every other request is refused; reads go over the Shop's RPC.
 * Nothing asks the account before it signs, so `check` decides what it signs: Decentraland's contracts
 * on Polygon (`managed-typed-data.ts`). A trade or an NFT transfer moves the account's assets on terms
 * only its screen knows, so it is signed only through the screen's confirmed intent
 * (`@shop/market/lib/intentProvider`), never on a plain request.
 */
export function managedShopProvider(
  account: string,
  sign: (typedData: TypedData, from: string) => Promise<string> = signTypedData,
  check: ManagedTypedDataCheck = managedCheck,
): Eip1193Provider {
  const self = account.toLowerCase();
  const signChecked = async (from: unknown, typed: unknown): Promise<string> => {
    if (typeof from !== "string" || from.toLowerCase() !== self) throw new WalletError("The in-app wallet signs only for its own account.", 4100);
    await check(typed);
    return sign(typed as TypedData, self);
  };
  const provider: Eip1193Provider = {
    async request({ method, params }) {
      switch (method) {
        case "eth_accounts":
        case "eth_requestAccounts":
          return [self];
        case "eth_signTypedData_v4": {
          const [from, data] = (params ?? []) as [string, unknown];
          // One private copy, checked and then signed: a caller still holding the object can't change it in between.
          const typed = typedDataSnapshot(data);
          if (typed === null || typeof typed !== "object") throw new WalletError("The in-app wallet signs only EIP-712 typed data.", 4100);
          if (boundKind(typed) !== null) throw new WalletError("The in-app wallet signs this only for what you confirmed.", 4100);
          return signChecked(from, typed);
        }
        default:
          throw new WalletError(`The in-app wallet does not support ${method}.`, 4200);
      }
    },
  };
  registerBoundSigner(provider, async (from, typed, intent) => {
    // Checked again here, by the signer: the intent is the screen's, the typed data the builder's.
    checkSigningIntent(intent, typed);
    if (intent.account.toLowerCase() !== self) throw new WalletError("The in-app wallet signs only for its own account.", 4100);
    return signChecked(from, typed);
  });
  return provider;
}

/**
 * Whether a managed (in-app) signer can sign for `account` on this page: its thirdweb session, or a recorded Magic
 * sign-in whose signing key is here. The web Shop's host and the in-world Shop's wallet both read it.
 */
export function managedSignerFor(account: string): boolean {
  if (inAppSessionFor(account)) return true;
  return signInKindFor(account) === "managed" && !!magicSigningKeyFor(account);
}

/**
 * The in-world Shop offers a purchase only when the login can sign on this page. A managed login
 * needs its own session even when a browser wallet is installed.
 */
export function playShopWallet(): ShellShopWallet {
  const kind = (account: string): WalletKind | null => {
    if (managedSignerFor(account)) return "managed";
    if (signInKindFor(account) === "managed") return null;
    return hasWallet() ? "web3" : null;
  };
  return {
    kind,
    marketplace: (account) => kind(account) === "web3" && web3Usable({ signer: account }),
    provider(account) {
      const k = kind(account);
      if (k === "managed") return managedShopProvider(account);
      return k === "web3" ? browserProvider() : null;
    },
  };
}

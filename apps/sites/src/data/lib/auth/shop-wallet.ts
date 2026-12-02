// The Shop's buyer wallet from sites' sign-in, for the web Shop's host (routes/shop/host.tsx) and for the
// in-world Shop's purchases in the web Explorer's shell (routes/routes/play.tsx). How the account signs is
// a fact of the sign-in, never inferred from an address or a balance: an in-app (thirdweb) session for the
// same account is a managed wallet, which signs EIP-712 data through the in-app signer and holds no gas, and so is
// a social (Magic) sign-in whose Magic session this browser holds; otherwise a browser wallet signs, when one is
// present.

import type { AuthIdentity } from "@web-core/auth/identity";
import type { ShellShopWallet } from "@play/shell/shop/purchase";
import type { WalletKind } from "@dcl/one-ui/apps/shop/session";

import { magicApiKey } from "./magic-config";
import { hasMagicSession, magicClient, type MagicClient } from "./magic-session";
import { signInKindFor, type SignInKind } from "./signin-kind";
import { getThirdwebSession, type ThirdwebSession } from "./thirdweb/session";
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

/**
 * The managed (in-app) wallet as the Shop's signing seam: it names its account and signs EIP-712 data
 * through the in-app signer, which is all the relayed rails (credits, approvals) ask of it. It holds
 * no gas and sends nothing itself, so every other request is refused; reads go over the Shop's RPC.
 */
export function managedShopProvider(account: string, sign: (typedData: TypedData, from: string) => Promise<string> = signTypedData): Eip1193Provider {
  const self = account.toLowerCase();
  return {
    async request({ method, params }) {
      switch (method) {
        case "eth_accounts":
        case "eth_requestAccounts":
          return [self];
        case "eth_signTypedData_v4": {
          const [from, data] = (params ?? []) as [string, unknown];
          if (typeof from !== "string" || from.toLowerCase() !== self) throw new WalletError("The in-app wallet signs only for its own account.", 4100);
          return sign((typeof data === "string" ? JSON.parse(data) : data) as TypedData, self);
        }
        default:
          throw new WalletError(`The in-app wallet does not support ${method}.`, 4200);
      }
    },
  };
}

/** Whether `account` signed in through Magic (a social sign-in) and this browser still holds a Magic session. */
export function magicSessionFor(account: string): boolean {
  return signInKindFor(account) === "managed" && !inAppSessionFor(account) && hasMagicSession();
}

/**
 * The social (Magic) account as the Shop's signing seam, as the in-app one: it names its account and signs EIP-712
 * data through Magic, and refuses everything else. Magic signs only while its session is this account's: one it has
 * ended, or one for another account (its marker is not tied to one), says so rather than sign as someone else.
 */
export function magicShopProvider(account: string, client: () => Promise<MagicClient> = defaultMagicClient): Eip1193Provider {
  const self = account.toLowerCase();
  const ended = (): WalletError => new WalletError("Your sign-in has ended. Sign in again, then try once more.", 4100);
  return {
    async request({ method, params }) {
      switch (method) {
        case "eth_accounts":
        case "eth_requestAccounts":
          return [self];
        case "eth_signTypedData_v4": {
          const [from, data] = (params ?? []) as [string, unknown];
          if (typeof from !== "string" || from.toLowerCase() !== self) throw new WalletError("This account signs only for itself.", 4100);
          const magic = await client();
          if (!(await magic.user.isLoggedIn())) throw ended();
          const accounts = (await magic.rpcProvider.request({ method: "eth_accounts" })) as unknown;
          const current = Array.isArray(accounts) && typeof accounts[0] === "string" ? accounts[0].toLowerCase() : null;
          if (current !== self) throw ended();
          return magic.rpcProvider.request({ method, params: [self, typeof data === "string" ? data : JSON.stringify(data)] });
        }
        default:
          throw new WalletError(`This account does not support ${method}.`, 4200);
      }
    },
  };
}

let magic: Promise<MagicClient> | null = null;
function defaultMagicClient(): Promise<MagicClient> {
  const key = magicApiKey();
  if (!key) return Promise.reject(new WalletError("Social sign-in is not configured on this site.", 4100));
  magic ??= magicClient(key).catch((e: unknown) => {
    magic = null;
    throw e;
  });
  return magic;
}

/**
 * The in-world Shop's wallet in the web Explorer's shell (/play), for the login the shell holds: managed
 * when this browser's in-app session is that account's, or the account signed in through Magic and its session is
 * here; web3 while a browser wallet is present; and none otherwise (an identity whose signer isn't here can't
 * confirm a purchase, so the Shop says so).
 */
export function playShopWallet(): ShellShopWallet {
  const kind = (account: string): WalletKind | null => {
    if (inAppSessionFor(account) || magicSessionFor(account)) return "managed";
    return hasWallet() ? "web3" : null;
  };
  return {
    kind,
    marketplace: (account) => kind(account) === "web3" && web3Usable({ signer: account }),
    provider(account) {
      if (inAppSessionFor(account)) return managedShopProvider(account);
      if (magicSessionFor(account)) return magicShopProvider(account);
      return hasWallet() ? browserProvider() : null;
    },
  };
}

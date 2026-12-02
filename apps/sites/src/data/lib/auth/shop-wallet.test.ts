import { afterEach, describe, expect, it, vi } from "vitest";

const facts = vi.hoisted(() => ({
  inApp: null as { address: string; token: string } | null,
  injected: false,
  provider: null as unknown,
  recorded: null as "web3" | "managed" | null,
  magic: false,
}));
vi.mock("./magic-session", () => ({ hasMagicSession: () => facts.magic, magicClient: vi.fn() }));
vi.mock("./thirdweb/session", () => ({ getThirdwebSession: () => facts.inApp }));
vi.mock("./wallet", async (actual) => ({
  ...(await actual<typeof import("./wallet")>()),
  hasWallet: () => facts.injected,
  walletProvider: () => facts.provider,
}));

vi.mock("./signin-kind", () => ({ signInKindFor: () => facts.recorded }));

import type { MagicClient } from "./magic-session";
import { currentWalletKind, magicShopProvider, playShopWallet, sitesWalletKind, web3Usable } from "./shop-wallet";

const ACCOUNT = "0x" + "ab".repeat(20);

afterEach(() => {
  facts.inApp = null;
  facts.injected = false;
  facts.provider = null;
  facts.recorded = null;
  facts.magic = false;
});

describe("the in-world Shop's wallet in the web shell", () => {
  it("is the in-app wallet when this browser's in-app session is the login's account", async () => {
    facts.inApp = { address: ACCOUNT.toUpperCase().replace("0X", "0x"), token: "t" };
    facts.injected = true;
    const wallet = playShopWallet();
    expect(wallet.kind(ACCOUNT)).toBe("managed");
    const provider = wallet.provider(ACCOUNT);
    expect(await provider?.request({ method: "eth_accounts" })).toEqual([ACCOUNT]);
    await expect(provider?.request({ method: "eth_sendTransaction", params: [] })).rejects.toMatchObject({ code: 4200 });
  });

  it("is the browser wallet when the in-app session is another account's, or none", () => {
    const browser = { request: vi.fn() };
    facts.inApp = { address: "0x" + "cd".repeat(20), token: "t" };
    facts.injected = true;
    facts.provider = browser;
    expect(playShopWallet().kind(ACCOUNT)).toBe("web3");
    expect(playShopWallet().provider(ACCOUNT)).toBe(browser);
  });

  it("is the account's own wallet for a social (Magic) sign-in, even with a browser wallet installed", async () => {
    const browser = { request: vi.fn() };
    facts.recorded = "managed";
    facts.magic = true;
    facts.injected = true;
    facts.provider = browser;
    const wallet = playShopWallet();
    expect(wallet.kind(ACCOUNT)).toBe("managed");
    expect(wallet.marketplace?.(ACCOUNT)).toBe(false);
    const provider = wallet.provider(ACCOUNT);
    expect(provider).not.toBe(browser);
    expect(await provider?.request({ method: "eth_accounts" })).toEqual([ACCOUNT]);
    expect(browser.request).not.toHaveBeenCalled();
  });

  it("is still the browser wallet for a web3 sign-in that left a Magic session behind", () => {
    const browser = { request: vi.fn() };
    facts.recorded = "web3";
    facts.magic = true;
    facts.injected = true;
    facts.provider = browser;
    expect(playShopWallet().kind(ACCOUNT)).toBe("web3");
    expect(playShopWallet().provider(ACCOUNT)).toBe(browser);
  });

  it("is none when nothing here can sign for the account", () => {
    expect(playShopWallet().kind(ACCOUNT)).toBeNull();
    expect(playShopWallet().provider(ACCOUNT)).toBeNull();
  });
});

describe("the web Shop's wallet kind: how the account signed in, never whether a wallet extension is installed", () => {
  const me = { signer: ACCOUNT };
  const other = { address: "0x" + "cd".repeat(20), token: "t" };

  it("follows the sign-in's record: a Magic or email account with MetaMask installed is managed, WalletConnect without one is web3", () => {
    expect(sitesWalletKind(me, { inApp: null, injected: true, recorded: "managed" })).toBe("managed");
    expect(sitesWalletKind(me, { inApp: null, injected: false, recorded: "web3" })).toBe("web3");
  });

  it("is managed while this browser holds the account's in-app session, whatever else is recorded", () => {
    expect(sitesWalletKind(me, { inApp: { address: ACCOUNT, token: "t" }, injected: true, recorded: "web3" })).toBe("managed");
    expect(sitesWalletKind(me, { inApp: other, injected: true, recorded: "web3" })).toBe("web3");
  });

  it("without a record (signed before it existed, or shared from another site) it guesses, for signing: web3 only with a browser wallet", () => {
    expect(sitesWalletKind(me, { inApp: null, injected: true })).toBe("web3");
    expect(sitesWalletKind(me, { inApp: null, injected: false })).toBe("managed");
    expect(sitesWalletKind(null, { inApp: null, injected: true, recorded: "web3" })).toBeNull();
  });
});

describe("the identity's kind from this browser's facts", () => {
  const me = { signer: ACCOUNT };

  it("reads the sign-in's record over the wallet extension", () => {
    facts.injected = true;
    facts.recorded = "managed";
    expect(currentWalletKind(me)).toBe("managed");
    facts.recorded = null;
    expect(currentWalletKind(me)).toBe("web3");
    facts.injected = false;
    facts.recorded = "web3";
    expect(currentWalletKind(me)).toBe("web3");
    expect(currentWalletKind(null)).toBeNull();
  });

  it("opens the Marketplace only to a recorded web3 sign-in with a wallet here: never a guess, a Magic account or WalletConnect gone", () => {
    facts.injected = true;
    facts.recorded = "web3";
    expect(web3Usable(me)).toBe(true);
    expect(playShopWallet().marketplace?.(ACCOUNT)).toBe(true);
    // A Magic or shared sign-in with MetaMask installed: managed by record, or only guessed.
    facts.recorded = "managed";
    expect(web3Usable(me)).toBe(false);
    facts.recorded = null;
    expect(web3Usable(me)).toBe(false);
    expect(playShopWallet().marketplace?.(ACCOUNT)).toBe(false);
    // WalletConnect: web3 by record, but nothing here to sign with.
    facts.injected = false;
    facts.recorded = "web3";
    expect(web3Usable(me)).toBe(false);
    expect(playShopWallet().marketplace?.(ACCOUNT)).toBe(false);
  });
});

describe("the social (Magic) account's signer", () => {
  const TYPED = { types: {}, domain: {}, primaryType: "MetaTransaction", message: {} };
  const magic = (loggedIn: boolean, current: string | null) => {
    const request = vi.fn(async ({ method }: { method: string }) => (method === "eth_accounts" ? (current ? [current] : []) : "0xsig"));
    return { client: { user: { isLoggedIn: async () => loggedIn }, rpcProvider: { request } } as unknown as MagicClient, request };
  };

  it("signs typed data for its own account through Magic", async () => {
    const { client, request } = magic(true, ACCOUNT.toUpperCase().replace("0X", "0x"));
    const provider = magicShopProvider(ACCOUNT, async () => client);
    expect(await provider.request({ method: "eth_signTypedData_v4", params: [ACCOUNT, JSON.stringify(TYPED)] })).toBe("0xsig");
    expect(request).toHaveBeenLastCalledWith({ method: "eth_signTypedData_v4", params: [ACCOUNT, JSON.stringify(TYPED)] });
  });

  it("refuses to sign once Magic's session ended or is another account's", async () => {
    for (const [loggedIn, current] of [[false, ACCOUNT], [true, "0x" + "cd".repeat(20)]] as const) {
      const { client, request } = magic(loggedIn, current);
      await expect(magicShopProvider(ACCOUNT, async () => client).request({ method: "eth_signTypedData_v4", params: [ACCOUNT, TYPED] })).rejects.toMatchObject({ code: 4100 });
      expect(request).not.toHaveBeenCalledWith(expect.objectContaining({ method: "eth_signTypedData_v4" }));
    }
  });

  it("signs for no other account and sends nothing", async () => {
    const { client } = magic(true, ACCOUNT);
    const provider = magicShopProvider(ACCOUNT, async () => client);
    await expect(provider.request({ method: "eth_signTypedData_v4", params: ["0x" + "cd".repeat(20), TYPED] })).rejects.toMatchObject({ code: 4100 });
    await expect(provider.request({ method: "eth_sendTransaction", params: [] })).rejects.toMatchObject({ code: 4200 });
  });
});

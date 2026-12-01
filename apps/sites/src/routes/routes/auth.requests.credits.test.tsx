// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createRoutesStub, type LoaderFunction } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { setIdentity } from "@/data/lib/auth/session";
import { recordSignIn } from "@/data/lib/auth/signin-kind";
import { THIRDWEB_SESSION_KEY } from "@/data/lib/auth/thirdweb";

import {
  acceptCall,
  BUYER,
  COLLECTION,
  CREDIT_SALT,
  creditsTypedData,
  NOW_SECONDS,
  POLYGON_MANA,
  SELLER,
  creditsCall,
  trade,
} from "../lib/auth-credits-fixtures";
import { getDeepLinkTarget } from "../lib/auth-deeplink";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
});

vi.mock("@/data/lib/auth/context", () => ({ useAuth: () => ({ disconnect: vi.fn(async () => {}) }) }));

// When set, the clock moves to it right after the first check of the Credits call: the one made on loading the request.
const lapse = vi.hoisted(() => ({ at: null as number | null }));
vi.mock("../lib/auth-credits-purchase", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../lib/auth-credits-purchase")>();
  return {
    ...actual,
    checkCreditsMetaTransaction: (...args: Parameters<typeof actual.checkCreditsMetaTransaction>) => {
      const call = actual.checkCreditsMetaTransaction(...args);
      if (lapse.at !== null) {
        vi.setSystemTime(lapse.at);
        lapse.at = null;
      }
      return call;
    },
  };
});

import AuthRequestRoute from "./auth.requests.$id";

const REQUEST_ID = "123e4567-e89b-42d3-a456-426614174000";
const SIGNATURE = `0x${"ab".repeat(64)}1b`;
const TRUE_WORD = `0x${"0".repeat(63)}1`;
const FALSE_WORD = `0x${"0".repeat(64)}`;
const IS_COLLECTION_SELECTOR = "0xc0300011";

type Call = { url: string; method: string; body: unknown };

function serve(
  typedData: unknown,
  ledger: { usdCents: number; lines: number; status: string } | null | "down" = { usdCents: 50, lines: 1, status: "pending" },
  { collections = "up" }: { collections?: "up" | "down" } = {},
) {
  const calls: Call[] = [];
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      const body = typeof init?.body === "string" ? (JSON.parse(init.body) as unknown) : null;
      calls.push({ url, method, body });
      const json = (value: unknown, status = 200) =>
        new Response(JSON.stringify(value), { status, headers: { "content-type": "application/json" } });
      if (url.endsWith(`/v2/requests/${REQUEST_ID}`)) {
        return json({
          expiration: new Date(NOW_SECONDS * 1000 + 120_000).toISOString(),
          code: 7,
          sender: BUYER,
          method: "eth_signTypedData_v4",
          params: [BUYER, JSON.stringify(typedData)],
        });
      }
      if (url.endsWith("/validation")) return json({ requiresValidation: false });
      if (url.endsWith("/outcome")) return json({});
      if (url.endsWith("/internal/thirdweb-sign")) return json({ signature: SIGNATURE });
      if (url === `/shop-api/v1/credit-authorizations/${CREDIT_SALT}`) {
        return ledger === "down" ? json({ error: "unavailable" }, 503) : ledger ? json(ledger) : json({ error: "not found" }, 404);
      }
      if (url === "/content/entities/active") {
        return json([{ metadata: { name: "Golden Helmet", rarity: "legendary" }, content: [] }]);
      }
      if (url === "/rpc/polygon") {
        const rpc = body as { id: number; method: string; params: [{ to: string; data: string } | string] };
        if (rpc.method === "eth_getCode") {
          const address = String(rpc.params[0]).toLowerCase();
          return json({ jsonrpc: "2.0", id: rpc.id, result: address === BUYER || address === SELLER ? "0x" : "0x6080" });
        }
        const call = rpc.params[0] as { to: string; data: string };
        if (call.data.startsWith(IS_COLLECTION_SELECTOR)) {
          if (collections === "down") return json({ error: "unavailable" }, 503);
          return json({ jsonrpc: "2.0", id: rpc.id, result: call.data.endsWith(COLLECTION.slice(2)) ? TRUE_WORD : FALSE_WORD });
        }
      }
      return json({ error: "unexpected" }, 500);
    }),
  );
  return calls;
}

function open() {
  const path = `/auth/requests/${REQUEST_ID}`;
  vi.stubGlobal("location", {
    href: `http://localhost${path}`,
    origin: "http://localhost",
    pathname: path,
    search: "",
    hash: "",
    replace: vi.fn(),
    reload: vi.fn(),
  });
  const loaded = {
    id: REQUEST_ID,
    valid: true,
    host: "localhost",
    loginMethod: "",
    isDeepLink: false,
    deepLinkIdValid: true,
    bridgeOnly: false,
    authRequestId: null,
    authApiUrl: "/auth-api",
    target: getDeepLinkTarget(new URLSearchParams()),
  };
  const Stub = createRoutesStub([
    { id: "request", path: "/auth/requests/:id", Component: AuthRequestRoute, loader: (() => loaded) as LoaderFunction },
  ]);
  return render(<Stub initialEntries={[path]} hydrationData={{ loaderData: { request: loaded } }} />);
}

function signInWithEmail() {
  setIdentity({
    signer: BUYER,
    ephemeral: { address: "0x2222222222222222222222222222222222222222", privateKey: `0x${"11".repeat(32)}` },
    expiration: new Date(NOW_SECONDS * 1000 + 7 * 24 * 60 * 60 * 1000).toISOString(),
    authChain: [{ type: "SIGNER", payload: BUYER, signature: "" }],
  });
  recordSignIn(BUYER, "managed");
  localStorage.setItem(THIRDWEB_SESSION_KEY, JSON.stringify({ token: "tw-session-token", address: BUYER }));
}

beforeEach(() => {
  // Only the clock: the trade and the credit in the fixtures are valid around NOW_SECONDS.
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(NOW_SECONDS * 1000);
  localStorage.clear();
  setIdentity(null);
  delete (window as { ethereum?: unknown }).ethereum;
});

afterEach(() => {
  lapse.at = null;
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe("a credits purchase from the Explorer", () => {
  it("gets its own screen, and signs only once the seller's empty address is acknowledged", async () => {
    signInWithEmail();
    const calls = serve(creditsTypedData());
    open();
    expect(await screen.findByText("Confirm your purchase")).toBeTruthy();
    expect(screen.getByTestId("credits-purchase-price").textContent).toBe("5 credits");
    expect(screen.getByTestId("credits-purchase-item-name").textContent).toBe("Golden Helmet");
    expect(screen.getByTestId("credits-purchase-recipient").textContent).toContain(BUYER);
    expect(screen.getByTestId("callback-code-warning")).toBeTruthy();
    expect(screen.queryByRole("checkbox", { name: /I take full responsibility/ })).toBeNull();
    // What is signed, in view: the call, the contract it is signed for, where it settles, the chain.
    const signed = [...screen.getByTestId("signed-call").querySelectorAll("div")].map((row) => [
      row.querySelector("dt")?.textContent,
      row.querySelector("dd")?.textContent,
    ]);
    expect(signed).toEqual([
      ["Function", "useCredits \u{2192} accept"],
      ["Contract", "Decentraland Credits 0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5"],
      ["Settles through", "Marketplace 0xe38ef22abe871513555cba89adfe45ab4f548ada"],
      ["Network", "Polygon"],
    ]);

    const confirm = screen.getByRole("button", { name: "Confirm purchase" }) as HTMLButtonElement;
    expect(confirm.disabled).toBe(true);
    fireEvent.click(screen.getByRole("checkbox", { name: /code deployed after this review/ }));
    await waitFor(() => expect(confirm.disabled).toBe(false));
    fireEvent.click(confirm);

    expect(await screen.findByText("Signature sent")).toBeTruthy();
    expect(screen.getByText(/this page can't tell you/)).toBeTruthy();
    const sign = calls.find((c) => c.url.endsWith("/internal/thirdweb-sign"));
    expect(sign?.body).toMatchObject({
      kind: "typedData",
      from: BUYER,
      typedData: { primaryType: "MetaTransaction", message: { from: BUYER, functionData: creditsCall() } },
    });
    expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toEqual({ sender: BUYER, result: SIGNATURE });
  });

  it("is cancelled with nothing signed", async () => {
    signInWithEmail();
    const calls = serve(creditsTypedData());
    open();
    fireEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    expect(await screen.findByText("Purchase canceled")).toBeTruthy();
    expect(screen.getByText("Nothing was signed and no credits were spent.")).toBeTruthy();
    expect(calls.some((c) => c.url.endsWith("/internal/thirdweb-sign"))).toBe(false);
  });

  it("counts down to the credit's own deadline when it comes before the request's", async () => {
    signInWithEmail();
    const soon = creditsCall({ credits: [{ value: 10n ** 19n, expiresAt: BigInt(NOW_SECONDS + 30), salt: CREDIT_SALT }] });
    serve(creditsTypedData(soon));
    open();
    expect(await screen.findByText("Confirm your purchase")).toBeTruthy();
    // Set by the countdown's effect, after the screen's first render.
    expect(await screen.findByText("Expires in 0:30")).toBeTruthy();
  });

  it("is refused, never signed, when it is for another chain's Credits contract", async () => {
    signInWithEmail();
    const base = creditsTypedData();
    const calls = serve({
      ...base,
      domain: { ...base.domain, verifyingContract: "0x8052a560e6e6ac86eeb7e711a4497f639b322fb3", salt: `0x${(80002).toString(16).padStart(64, "0")}` },
    });
    open();
    expect(await screen.findByText("This request can't be approved")).toBeTruthy();
    expect(screen.getByText(/another network than the one this site uses for Decentraland/)).toBeTruthy();
    expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toMatchObject({ error: { code: -32602 } });
    expect(calls.some((c) => c.url.endsWith("/internal/thirdweb-sign"))).toBe(false);
  });

  it("is refused, never signed, when it calls another function on the Credits contract", async () => {
    signInWithEmail();
    const calls = serve(creditsTypedData(`0x12345678${"00".repeat(32)}`));
    open();
    expect(await screen.findByText("This request can't be approved")).toBeTruthy();
    expect(screen.getByText(/only approves tips, gifts and credits purchases/)).toBeTruthy();
    expect(calls.some((c) => c.url.endsWith("/internal/thirdweb-sign"))).toBe(false);
  });

  it("is refused, never signed, when it isn't a plain purchase: a custom external call", async () => {
    signInWithEmail();
    const calls = serve(creditsTypedData(creditsCall({ customExternalCallSignature: `0x${"ee".repeat(65)}` })));
    open();
    expect(await screen.findByText("This request can't be approved")).toBeTruthy();
    expect(screen.getByText(/not a purchase this page signs \(custom_external_call\)/)).toBeTruthy();
    expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toMatchObject({ error: { code: -32602 } });
    expect(calls.some((c) => c.url.endsWith("/internal/thirdweb-sign"))).toBe(false);
    expect(calls.some((c) => c.url.startsWith("/shop-api/v1/credit-authorizations/"))).toBe(false);
  });

  it("is refused, never signed, when the ledger confirms another charge than this item's price", async () => {
    for (const ledger of [
      { usdCents: 500, lines: 1, status: "pending" },
      { usdCents: 50, lines: 2, status: "pending" },
    ]) {
      cleanup();
      signInWithEmail();
      const calls = serve(creditsTypedData(), ledger);
      open();
      expect(await screen.findByText("This request can't be approved"), JSON.stringify(ledger)).toBeTruthy();
      expect(screen.getByText(/don't match what it says/)).toBeTruthy();
      expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toMatchObject({ sender: BUYER, error: { code: -32602 } });
      expect(calls.some((c) => c.url.endsWith("/internal/thirdweb-sign"))).toBe(false);
    }
  });

  it("is refused, never signed, on the ledger's word even when the MANA rate can't be read", async () => {
    // A MANA price: this test's node serves no MANA/USD feed, so the charge can't be priced.
    const mana = trade({ received: [{ assetType: 1n, contractAddress: POLYGON_MANA, value: 10n ** 19n, beneficiary: SELLER, extra: "0x" }] });
    const typedData = creditsTypedData(creditsCall({ externalCallData: acceptCall([mana]) }));
    for (const ledger of [null, { usdCents: 260, lines: 1, status: "settled" }]) {
      cleanup();
      signInWithEmail();
      const calls = serve(typedData, ledger);
      open();
      expect(await screen.findByText("This request can't be approved"), JSON.stringify(ledger)).toBeTruthy();
      expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toMatchObject({ sender: BUYER, error: { code: -32602 } });
      expect(calls.some((c) => c.url.endsWith("/internal/thirdweb-sign"))).toBe(false);
    }
  });

  it("is refused, never signed, on the ledger's word even when the collection can't be confirmed", async () => {
    signInWithEmail();
    const calls = serve(creditsTypedData(), { usdCents: 500, lines: 1, status: "pending" }, { collections: "down" });
    open();
    expect(await screen.findByText("This request can't be approved")).toBeTruthy();
    expect(screen.getByText(/don't match what it says/)).toBeTruthy();
    expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toMatchObject({ sender: BUYER, error: { code: -32602 } });
    expect(calls.some((c) => c.url.endsWith("/internal/thirdweb-sign"))).toBe(false);
  });

  it("is refused, never signed, when the credit lapses between loading the request and reviewing it", async () => {
    signInWithEmail();
    // The credit lasts until +600 s; the request is loaded at 0 and the clock reads +600 s by the time it is reviewed.
    lapse.at = (NOW_SECONDS + 600) * 1000;
    const calls = serve(creditsTypedData());
    open();
    expect(await screen.findByText("This request can't be approved")).toBeTruthy();
    expect(screen.queryByRole("checkbox", { name: /I take full responsibility/ })).toBeNull();
    expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toMatchObject({ sender: BUYER, error: { code: -32602 } });
    expect(calls.some((c) => c.url.startsWith("/shop-api/v1/credit-authorizations/"))).toBe(false);
    expect(calls.some((c) => c.url.endsWith("/internal/thirdweb-sign"))).toBe(false);
  });

  it("stays on the generic review when the ledger can't be reached, confirming nothing", async () => {
    signInWithEmail();
    serve(creditsTypedData(), "down");
    open();
    expect(await screen.findByRole("checkbox", { name: /I take full responsibility/ })).toBeTruthy();
    expect(screen.queryByText("Confirm your purchase")).toBeNull();
  });

  it("is refused, never signed, when it signs anything but a MetaTransaction for the Credits contract", async () => {
    signInWithEmail();
    const calls = serve({ ...creditsTypedData(), primaryType: "Permit" });
    open();
    expect(await screen.findByText("This request can't be approved")).toBeTruthy();
    expect(screen.getByText(/signs something other than a MetaTransaction for the Decentraland Credits contract/)).toBeTruthy();
    expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toMatchObject({ error: { code: -32602 } });
    expect(calls.some((c) => c.url.endsWith("/internal/thirdweb-sign"))).toBe(false);
  });

  it("leaves another contract's typed data to the generic review", async () => {
    signInWithEmail();
    const base = creditsTypedData();
    serve({ ...base, primaryType: "Permit", domain: { ...base.domain, verifyingContract: "0x00000000000000000000000000000000000000ff" } });
    open();
    expect(await screen.findByRole("checkbox", { name: /I take full responsibility/ })).toBeTruthy();
  });

  it("on the generic review too, signs nothing once the credit has lapsed, though the request is still alive", async () => {
    const wallet = vi.fn(async ({ method }: { method: string }) => (method === "eth_signTypedData_v4" ? SIGNATURE : [BUYER]));
    (window as { ethereum?: unknown }).ethereum = { request: wallet };
    // No session of the buyer's: the charge can't be read, so the generic review stands.
    const soon = creditsCall({ credits: [{ value: 10n ** 19n, expiresAt: BigInt(NOW_SECONDS + 30), salt: CREDIT_SALT }] });
    const calls = serve(creditsTypedData(soon));
    open();
    const effects = await screen.findByRole("checkbox", { name: /I take full responsibility/ });
    expect(await screen.findByText("Expires in 0:30")).toBeTruthy();
    // The credit lapses at +30 s; the request itself lasts two minutes.
    vi.setSystemTime(NOW_SECONDS * 1000 + 45_000);
    fireEvent.click(effects);
    const approve = screen.queryByRole("button", { name: "Approve in wallet" });
    if (approve) fireEvent.click(approve);
    expect(await screen.findByText("This request expired")).toBeTruthy();
    expect(wallet.mock.calls.map(([{ method }]) => method)).not.toContain("eth_signTypedData_v4");
    expect(calls.some((c) => c.url.endsWith("/outcome"))).toBe(false);
  });

  it("stays on the generic review with no session of the buyer's to read the charge with", async () => {
    (window as { ethereum?: unknown }).ethereum = { request: vi.fn(async () => [BUYER]) };
    const calls = serve(creditsTypedData());
    open();
    expect(await screen.findByRole("checkbox", { name: /I take full responsibility/ })).toBeTruthy();
    expect(screen.queryByText("Confirm your purchase")).toBeNull();
    expect(calls.some((c) => c.url.startsWith("/shop-api/v1/credit-authorizations/"))).toBe(false);
  });
});

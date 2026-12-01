// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createRoutesStub, type LoaderFunction } from "react-router";
import { encodeAbiParameters } from "viem";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { setIdentity } from "@/data/lib/auth/session";
import { recordSignIn } from "@/data/lib/auth/signin-kind";
import { THIRDWEB_SESSION_KEY } from "@/data/lib/auth/thirdweb";

import {
  acceptCall,
  BUYER,
  COLLECTION,
  CREDIT_SALT,
  creditsCall,
  creditsTypedData,
  NOW_SECONDS,
  SELLER,
  trade,
} from "../lib/auth-credits-fixtures";
import { getDeepLinkTarget } from "../lib/auth-deeplink";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
});

vi.mock("@/data/lib/auth/context", () => ({ useAuth: () => ({ disconnect: vi.fn(async () => {}) }) }));

import AuthRequestRoute from "./auth.requests.$id";

const REQUEST_ID = "123e4567-e89b-42d3-a456-426614174000";
const SIGNATURE = `0x${"ab".repeat(64)}1b`;
const TRUE_WORD = `0x${"0".repeat(63)}1`;
const FALSE_WORD = `0x${"0".repeat(64)}`;
const IS_COLLECTION_SELECTOR = "0xc0300011";
const TOKEN_URI_SELECTOR = "0xc87b56dd";
const METADATA_URL = "https://metadata.example/collection/42";

type Call = { url: string; method: string; body: unknown };
type Options = {
  /** The statuses the outcome posts get, in order; 200 once they run out. */
  outcomes?: number[];
  /** Holds every outcome post until it resolves. */
  holdOutcomes?: Promise<void>;
};

function serve(typedData: unknown, { outcomes = [], holdOutcomes }: Options = {}) {
  const calls: Call[] = [];
  const statuses = [...outcomes];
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
      if (url.endsWith("/outcome")) {
        if (holdOutcomes) await holdOutcomes;
        const status = statuses.shift() ?? 200;
        return status === 200 ? json({}) : json({ error: "unavailable" }, status);
      }
      if (url.endsWith("/internal/thirdweb-sign")) return json({ signature: SIGNATURE });
      if (url === `/shop-api/v1/credit-authorizations/${CREDIT_SALT}`) return json({ usdCents: 50, lines: 1, status: "pending" });
      if (url === "/content/entities/active") {
        return json([{ metadata: { name: "Golden Helmet", rarity: "legendary" }, content: [] }]);
      }
      if (url === METADATA_URL) {
        return json({ name: "Silver Visor", attributes: [{ trait_type: "Rarity", value: "Epic" }] });
      }
      if (url === "/rpc/polygon") {
        const rpc = body as { id: number; method: string; params: [{ to: string; data: string } | string] };
        if (rpc.method === "eth_getCode") {
          const address = String(rpc.params[0]).toLowerCase();
          return json({ jsonrpc: "2.0", id: rpc.id, result: address === BUYER || address === SELLER ? "0x" : "0x6080" });
        }
        const call = rpc.params[0] as { to: string; data: string };
        if (call.data.startsWith(IS_COLLECTION_SELECTOR)) {
          return json({ jsonrpc: "2.0", id: rpc.id, result: call.data.endsWith(COLLECTION.slice(2)) ? TRUE_WORD : FALSE_WORD });
        }
        if (call.data.startsWith(TOKEN_URI_SELECTOR) && call.to.toLowerCase() === COLLECTION) {
          return json({ jsonrpc: "2.0", id: rpc.id, result: encodeAbiParameters([{ type: "string" }], [METADATA_URL]) });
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

/** Acknowledges the seller's address without code, then confirms. */
async function confirmPurchase() {
  expect(await screen.findByText("Confirm your purchase")).toBeTruthy();
  const confirm = screen.getByRole("button", { name: "Confirm purchase" }) as HTMLButtonElement;
  fireEvent.click(screen.getByRole("checkbox", { name: /code deployed after this review/ }));
  await waitFor(() => expect(confirm.disabled).toBe(false));
  fireEvent.click(confirm);
}

const outcomes = (calls: Call[]) => calls.filter((c) => c.url.endsWith("/outcome")).map((c) => c.body);

beforeEach(() => {
  // Only the clock: the trade and the credit in the fixtures are valid around NOW_SECONDS.
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(NOW_SECONDS * 1000);
  localStorage.clear();
  setIdentity(null);
  delete (window as { ethereum?: unknown }).ethereum;
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe("the credits purchase screen", () => {
  it("names a resold token from its own metadata, and signs it like any purchase", async () => {
    signInWithEmail();
    const resale = trade({ sent: [{ assetType: 3n, contractAddress: COLLECTION, value: 42n, beneficiary: BUYER, extra: "0x" }] });
    const calls = serve(creditsTypedData(creditsCall({ externalCallData: acceptCall([resale]) })));
    open();
    expect(await screen.findByText("Confirm your purchase")).toBeTruthy();
    expect(screen.getByTestId("credits-purchase-item-name").textContent).toBe("Silver Visor");
    expect(screen.getByText("epic")).toBeTruthy();
    expect(screen.getByTestId("credits-purchase-price").textContent).toBe("5 credits");
    // The technical details name it as a token, not a collection item.
    const details = screen.getByTestId("credits-purchase-details").textContent ?? "";
    expect(details).toContain("Token contract");
    expect(details).toContain("Token id42");
    // A token is read from its collection's tokenURI, never from the catalyst's collection items.
    expect(calls.some((c) => c.url === METADATA_URL)).toBe(true);
    expect(calls.some((c) => c.url === "/content/entities/active")).toBe(false);

    await confirmPurchase();
    expect(await screen.findByText("Signature sent")).toBeTruthy();
    expect(outcomes(calls)).toEqual([{ sender: BUYER, result: SIGNATURE }]);
  });

  it("says the signature is on its way while the app is being told", async () => {
    signInWithEmail();
    let release = () => {};
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    serve(creditsTypedData(), { holdOutcomes: held });
    open();
    await confirmPurchase();
    expect(await screen.findByText("Signature created")).toBeTruthy();
    expect(screen.getByText("Sending it back to Decentraland\u{2026}")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Tell the app again" })).toBeNull();
    release();
    expect(await screen.findByText("Signature sent")).toBeTruthy();
  });

  it("says when the app couldn't be told, and tells it again without signing again", async () => {
    signInWithEmail();
    const calls = serve(creditsTypedData(), { outcomes: [503] });
    open();
    await confirmPurchase();
    expect(await screen.findByText("Signature not delivered")).toBeTruthy();
    expect(screen.getByText(/couldn't be reached to receive it/)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Tell the app again" }));
    expect(await screen.findByText("Signature sent")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Tell the app again" })).toBeNull();
    expect(outcomes(calls)).toEqual([
      { sender: BUYER, result: SIGNATURE },
      { sender: BUYER, result: SIGNATURE },
    ]);
    expect(calls.filter((c) => c.url.endsWith("/internal/thirdweb-sign"))).toHaveLength(1);
  });
});

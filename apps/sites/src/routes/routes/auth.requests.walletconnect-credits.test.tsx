// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createRoutesStub, type LoaderFunction } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { setIdentity } from "@/data/lib/auth/session";

import {
  acceptCall,
  AMOY_MANA,
  AMOY_MARKETPLACE_V3,
  BUYER,
  BUYER_WALLET,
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

// The WalletConnect SDK, faked at its edge: the page, its pairing wrapper and web-core's session run as they do in the
// browser, and the test sees the session proposal and every request that goes out to the phone wallet.
const sdk = vi.hoisted(() => ({
  init: vi.fn(),
  connect: vi.fn(),
  request: vi.fn(),
  disconnect: vi.fn(),
  session: { keys: [] as string[] },
  core: { relayer: { connected: true, once: vi.fn(), off: vi.fn() } },
}));
vi.mock("@walletconnect/sign-client", () => ({ default: { init: sdk.init } }));

import AuthRequestRoute from "./auth.requests.$id";

const REQUEST_ID = "123e4567-e89b-42d3-a456-426614174000";
/** The buyer's phone wallet signs the typed data it is asked for. */
async function buyerSigns({ request }: { request: { params: [string, string] } }): Promise<string> {
  const typedData = JSON.parse(request.params[1]) as Parameters<typeof BUYER_WALLET.signTypedData>[0];
  return BUYER_WALLET.signTypedData(typedData);
}
const URI = `wc:${"a".repeat(64)}@2?relay-protocol=irn&symKey=${"b".repeat(64)}`;
const TRUE_WORD = `0x${"0".repeat(63)}1`;
const FALSE_WORD = `0x${"0".repeat(64)}`;
const IS_COLLECTION_SELECTOR = "0xc0300011";

type Network = 137 | 80002;

// One purchase per network, on the site that buys there: Polygon's on a mainnet host, Amoy's on a testnet one. Neither
// names its chain in a domain chainId: the Credits contract's domain carries it in its salt.
const PURCHASES: Record<Network, { host: string; rpc: string; typedData: ReturnType<typeof creditsTypedData> }> = {
  137: { host: "localhost", rpc: "/rpc/polygon", typedData: creditsTypedData() },
  80002: {
    host: "decentraland.zone",
    rpc: "/rpc/amoy",
    typedData: creditsTypedData(
      creditsCall({
        target: AMOY_MARKETPLACE_V3,
        externalCallData: acceptCall([
          trade({
            received: [{ assetType: 2n, contractAddress: AMOY_MANA, value: 5n * 10n ** 17n, beneficiary: SELLER, extra: "0x" }],
          }),
        ]),
      }),
      BUYER,
      80002,
    ),
  },
};

type Call = { url: string; method: string; body: unknown };

function serve(network: Network) {
  const { rpc, typedData } = PURCHASES[network];
  const calls: Call[] = [];
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const body = typeof init?.body === "string" ? (JSON.parse(init.body) as unknown) : null;
      calls.push({ url, method: init?.method ?? "GET", body });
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
      if (url === `/shop-api/v1/credit-authorizations/${CREDIT_SALT}`) return json({ usdCents: 50, lines: 1, status: "pending" });
      if (url === "/content/entities/active") return json([{ metadata: { name: "Golden Helmet", rarity: "legendary" }, content: [] }]);
      if (url === rpc) {
        const call = body as { id: number; method: string; params: [{ to: string; data: string } | string] };
        if (call.method === "eth_getCode") {
          const address = String(call.params[0]).toLowerCase();
          return json({ jsonrpc: "2.0", id: call.id, result: address === BUYER || address === SELLER ? "0x" : "0x6080" });
        }
        const { data } = call.params[0] as { to: string; data: string };
        if (data.startsWith(IS_COLLECTION_SELECTOR)) {
          return json({ jsonrpc: "2.0", id: call.id, result: data.endsWith(COLLECTION.slice(2)) ? TRUE_WORD : FALSE_WORD });
        }
      }
      return json({ error: "unexpected" }, 500);
    }),
  );
  return calls;
}

function open(network: Network) {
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
    host: PURCHASES[network].host,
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

/** The buyer's own wallet sign-in on this site: the ledger answers the purchase's charge to it, and a wallet signs. */
function signInWithWallet() {
  setIdentity({
    signer: BUYER,
    ephemeral: { address: "0x2222222222222222222222222222222222222222", privateKey: `0x${"11".repeat(32)}` },
    expiration: new Date(NOW_SECONDS * 1000 + 7 * 24 * 60 * 60 * 1000).toISOString(),
    authChain: [{ type: "SIGNER", payload: BUYER, signature: "" }],
  });
}

/** The phone wallet approves the session it was proposed, for the buyer on the proposed chain. */
let approve: (chain: string) => void;

beforeEach(() => {
  // Only the clock: the trade and the credit in the fixtures are valid around NOW_SECONDS.
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(NOW_SECONDS * 1000);
  localStorage.clear();
  setIdentity(null);
  delete (window as { ethereum?: unknown }).ethereum;
  window.__DCL_PUBLIC__ = { walletConnectProjectId: "test-project" };
  sdk.init.mockResolvedValue(sdk);
  sdk.disconnect.mockResolvedValue(undefined);
  sdk.request.mockImplementation(buyerSigns);
  let settle!: (session: unknown) => void;
  const approval = new Promise((resolve) => (settle = resolve));
  approve = (chain) => settle({ topic: "session-topic", namespaces: { eip155: { accounts: [`${chain}:${BUYER}`] } } });
  sdk.connect.mockResolvedValue({ uri: URI, approval: () => approval });
});

afterEach(() => {
  cleanup();
  delete window.__DCL_PUBLIC__;
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

/** The proposal and the signature request the phone wallet got, and what the app was told. */
async function phoneSigns(network: Network, calls: Call[]) {
  const chain = `eip155:${network}`;
  await screen.findByRole("img", { name: "WalletConnect pairing code" });
  expect(sdk.connect).toHaveBeenCalledWith({
    requiredNamespaces: { eip155: { chains: [chain], methods: ["eth_signTypedData_v4"], events: [] } },
  });
  approve(chain);
  await waitFor(() => expect(calls.some((c) => c.url.endsWith("/outcome"))).toBe(true));
  expect(sdk.request).toHaveBeenCalledTimes(1);
  const [{ topic, chainId, request }] = sdk.request.mock.calls[0] as [
    { topic: string; chainId: string; request: { method: string; params: [string, string] } },
  ];
  expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toEqual({ sender: BUYER, result: await buyerSigns({ request }) });
  expect({ topic, chainId, method: request.method, from: request.params[0] }).toEqual({
    topic: "session-topic",
    chainId: chain,
    method: "eth_signTypedData_v4",
    from: BUYER,
  });
  expect(JSON.parse(request.params[1])).toEqual(PURCHASES[network].typedData);
}

describe("a credits purchase approved with a phone wallet is signed on the purchase's own network", () => {
  it.each([137, 80002] as const)("on its purchase screen, on chain %i", async (network) => {
    signInWithWallet();
    const calls = serve(network);
    open(network);
    expect(await screen.findByText("Confirm your purchase")).toBeTruthy();
    fireEvent.click(screen.getByRole("checkbox", { name: /code deployed after this review/ }));
    const confirm = screen.getByRole("button", { name: "Confirm purchase" }) as HTMLButtonElement;
    await waitFor(() => expect(confirm.disabled).toBe(false));
    fireEvent.click(confirm);
    await phoneSigns(network, calls);
  });

  it.each([137, 80002] as const)("on the generic review, when the page couldn't vouch for it, on chain %i", async (network) => {
    // No session of the buyer's: the ledger isn't asked, so the purchase keeps the generic review.
    const calls = serve(network);
    open(network);
    fireEvent.click(await screen.findByRole("checkbox", { name: /I take full responsibility/ }));
    expect(screen.queryByText("Confirm your purchase")).toBeNull();
    const button = screen.getByRole("button", { name: "Approve with WalletConnect" }) as HTMLButtonElement;
    await waitFor(() => expect(button.disabled).toBe(false));
    fireEvent.click(button);
    await phoneSigns(network, calls);
    expect(calls.some((c) => c.url.startsWith("/shop-api/"))).toBe(false);
  });
});

// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createRoutesStub, type LoaderFunction } from "react-router";
import { encodeAbiParameters, encodeFunctionData } from "viem";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { setIdentity } from "@/data/lib/auth/session";
import { recordSignIn } from "@/data/lib/auth/signin-kind";
import { THIRDWEB_SESSION_KEY } from "@/data/lib/auth/thirdweb";

import { getDeepLinkTarget } from "../lib/auth-deeplink";
import { COLLECTION_ABI, MANA_ABI } from "../lib/auth-relay-abis";
import { forgetSubmissionOwners } from "../lib/auth-relayed-owner";
import { installFakeLocks, type FakeLocks } from "../lib/auth-web-locks-fixture";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
});

vi.mock("@/data/lib/auth/context", () => ({ useAuth: () => ({ disconnect: vi.fn(async () => {}) }) }));

import AuthRequestRoute from "./auth.requests.$id";

const REQUEST_ID = "123e4567-e89b-42d3-a456-426614174000";
const ACCOUNT = "0x1234567890abcdef1234567890abcdef12345678";
const RECIPIENT = "0x00000000000000000000000000000000000000aa";
const POLYGON_MANA = "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4";
const COLLECTION = "0x00000000000000000000000000000000000c011e";
const SIGNATURE = `0x${"ab".repeat(64)}1b`;
const TX_HASH = `0x${"cd".repeat(32)}`;
const TRUE_WORD = `0x${"0".repeat(63)}1`;
const FALSE_WORD = `0x${"0".repeat(64)}`;
const METADATA_URL = "https://metadata.example/collection/7";
const TOKEN_URI_SELECTOR = "0xc87b56dd";
const CODE_LABEL = /matches the one shown on my device/;

const tip = encodeFunctionData({ abi: MANA_ABI, functionName: "transfer", args: [RECIPIENT, 10n ** 19n] });
const gift = encodeFunctionData({ abi: COLLECTION_ABI, functionName: "transferFrom", args: [ACCOUNT, RECIPIENT, 7n] });
const TIP = { method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: POLYGON_MANA, data: tip }] };
const GIFT = { method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: COLLECTION, data: gift }] };

type Call = { url: string; method: string; body: unknown };
type Options = {
  /** Whether the app asks for the code to be checked. */
  requiresValidation?: boolean;
  /** The statuses the outcome posts get, in order; 200 once they run out. */
  outcomes?: number[];
};

function serve(request: { method: string; params: unknown[] }, { requiresValidation = false, outcomes = [] }: Options = {}) {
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
        return json({ expiration: new Date(Date.now() + 120_000).toISOString(), code: 7, sender: ACCOUNT, ...request });
      }
      if (url.endsWith("/validation")) return json({ requiresValidation });
      if (url.endsWith("/outcome")) {
        const status = statuses.shift() ?? 200;
        return status === 200 ? json({}) : json({ error: "unavailable" }, status);
      }
      if (url.endsWith("/internal/thirdweb-sign")) return json({ signature: SIGNATURE });
      if (url === "/transactions-api/v1/transactions") return json({ ok: true, txHash: TX_HASH });
      if (url === "/events-notifier/forward-blockchain") return json({ ok: true });
      if (url === METADATA_URL) {
        return json({ name: "Golden Helmet", attributes: [{ trait_type: "Rarity", value: "Legendary" }] });
      }
      if (url === "/rpc/polygon") {
        const rpc = body as { id: number; method: string; params: [{ to: string; data: string }] };
        if (rpc.method === "eth_getCode") return json({ jsonrpc: "2.0", id: rpc.id, result: "0x" });
        // getNonce(address) on the reviewed contract; tokenURI(uint256) on the collection; isCollectionFromFactory on a
        // factory, which deployed the collection.
        if (rpc.params[0].data.startsWith("0x2d0335ab")) {
          return json({ jsonrpc: "2.0", id: rpc.id, result: `0x${"0".repeat(63)}5` });
        }
        if (rpc.params[0].data.startsWith(TOKEN_URI_SELECTOR)) {
          return json({ jsonrpc: "2.0", id: rpc.id, result: encodeAbiParameters([{ type: "string" }], [METADATA_URL]) });
        }
        const deployed = rpc.params[0].data.endsWith(COLLECTION.slice(2));
        return json({ jsonrpc: "2.0", id: rpc.id, result: deployed ? TRUE_WORD : FALSE_WORD });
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
    signer: ACCOUNT,
    ephemeral: { address: "0x2222222222222222222222222222222222222222", privateKey: `0x${"11".repeat(32)}` },
    expiration: new Date(Date.now() + 7 * 24 * 60 * 60 * 1000).toISOString(),
    authChain: [{ type: "SIGNER", payload: ACCOUNT, signature: "" }],
  });
  recordSignIn(ACCOUNT, "managed");
  localStorage.setItem(THIRDWEB_SESSION_KEY, JSON.stringify({ token: "tw-session-token", address: ACCOUNT }));
}

const outcomes = (calls: Call[]) => calls.filter((c) => c.url.endsWith("/outcome")).map((c) => c.body);
const signed = (calls: Call[]) => calls.filter((c) => c.url.endsWith("/internal/thirdweb-sign"));
const relayed = (calls: Call[]) => calls.filter((c) => c.url === "/transactions-api/v1/transactions");

/** Lets whatever a click started run: the wallet, the relay and the page's own updates all wait on a later tick. */
async function settle() {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 50));
  });
}

/** Confirms a tip or gift screen once it can be confirmed. */
async function confirmTransfer() {
  const send = (await screen.findByRole("button", { name: "Confirm & send" })) as HTMLButtonElement;
  await waitFor(() => expect(send.disabled).toBe(false));
  fireEvent.click(send);
}

// The relay claims each answer under a Web Lock, which jsdom lacks.
let locks: FakeLocks;

beforeEach(() => {
  locks = installFakeLocks();
  // Each case stands for a new document: no owner of a request is left from another one.
  forgetSubmissionOwners();
  localStorage.clear();
  setIdentity(null);
  delete (window as { ethereum?: unknown }).ethereum;
});

afterEach(() => {
  forgetSubmissionOwners();
  locks.uninstall();
  cleanup();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe("the tip and gift screens", () => {
  it("cancel a gift with nothing signed, and the app is told it was declined", async () => {
    signInWithEmail();
    const calls = serve(GIFT);
    open();
    expect(await screen.findByText("Confirm Gift for")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(await screen.findByText("Gift Canceled")).toBeTruthy();
    expect(screen.getByText("Your gift wasn't delivered to")).toBeTruthy();
    expect(screen.getByText("Golden Helmet")).toBeTruthy();
    await waitFor(() => expect(outcomes(calls)).toHaveLength(1));
    expect(outcomes(calls)[0]).toMatchObject({ sender: ACCOUNT, error: { code: -32003 } });
    expect(calls.some((c) => c.url.endsWith("/internal/thirdweb-sign"))).toBe(false);
    expect(calls.some((c) => c.url === "/transactions-api/v1/transactions")).toBe(false);
  });

  it("wait for the code to be confirmed when the app asks for it, and only then send", async () => {
    signInWithEmail();
    const calls = serve(TIP, { requiresValidation: true });
    open();
    expect(await screen.findByText("Confirm 10 MANA Tip for")).toBeTruthy();
    const code = screen.getByRole("checkbox", { name: CODE_LABEL });
    const send = screen.getByRole("button", { name: "Confirm & send" }) as HTMLButtonElement;
    expect(send.disabled).toBe(true);
    fireEvent.click(send);
    // Given time to run, the click before the code is confirmed still signs, relays and tells nothing.
    await settle();
    expect(signed(calls)).toHaveLength(0);
    expect(relayed(calls)).toHaveLength(0);
    expect(outcomes(calls)).toHaveLength(0);
    expect(screen.getByText("Confirm 10 MANA Tip for")).toBeTruthy();

    fireEvent.click(code);
    await waitFor(() => expect(send.disabled).toBe(false));
    fireEvent.click(send);
    expect(await screen.findByText("Success! 10 MANA tip sent to")).toBeTruthy();
    expect(outcomes(calls)).toEqual([{ sender: ACCOUNT, result: TX_HASH }]);
    // One signature and one relay, both after the code was confirmed.
    expect(signed(calls)).toHaveLength(1);
    expect(relayed(calls)).toHaveLength(1);
  });

  it("show no code to confirm when the app doesn't ask for it", async () => {
    signInWithEmail();
    serve(TIP);
    open();
    expect(await screen.findByText("Confirm 10 MANA Tip for")).toBeTruthy();
    expect(screen.queryByRole("checkbox", { name: CODE_LABEL })).toBeNull();
    await waitFor(() => expect((screen.getByRole("button", { name: "Confirm & send" }) as HTMLButtonElement).disabled).toBe(false));
  });

  it("tell the app again a sent tip it wasn't told about, without signing or sending it again", async () => {
    signInWithEmail();
    const calls = serve(TIP, { outcomes: [503] });
    open();
    await confirmTransfer();
    expect(await screen.findByText("Success! 10 MANA tip sent to")).toBeTruthy();
    expect(await screen.findByText("The app that asked for this hasn’t been told yet.")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Tell the app again" }));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Tell the app again" })).toBeNull());
    expect(outcomes(calls)).toEqual([
      { sender: ACCOUNT, result: TX_HASH },
      { sender: ACCOUNT, result: TX_HASH },
    ]);
    expect(signed(calls)).toHaveLength(1);
    expect(relayed(calls)).toHaveLength(1);
  });
});

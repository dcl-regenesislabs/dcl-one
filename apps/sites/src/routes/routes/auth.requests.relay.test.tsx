// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createRoutesStub, type LoaderFunction } from "react-router";
import { encodeAbiParameters, encodeFunctionData } from "viem";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { setIdentity } from "@/data/lib/auth/session";
import { recordSignIn } from "@/data/lib/auth/signin-kind";
import { THIRDWEB_SESSION_KEY } from "@/data/lib/auth/thirdweb";

import { getDeepLinkTarget } from "../lib/auth-deeplink";
import { COLLECTION_ABI, MANA_ABI } from "../lib/auth-relay-abis";
import { forgetSubmissionOwners } from "../lib/auth-relayed-owner";
import { readRelayedSubmission } from "../lib/auth-relayed-submissions";
import { relayFollowTiming } from "../lib/auth-request-relay";
import { installFakeLocks, type FakeLocks } from "../lib/auth-web-locks-fixture";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
});

vi.mock("@/data/lib/auth/context", () => ({ useAuth: () => ({ disconnect: vi.fn(async () => {}) }) }));

import AuthRequestRoute from "./auth.requests.$id";

const REQUEST_ID = "123e4567-e89b-42d3-a456-426614174000";
const ACCOUNT = "0x1234567890abcdef1234567890abcdef12345678";
const OTHER_ACCOUNT = "0x9999999999999999999999999999999999999999";
const RECIPIENT = "0x00000000000000000000000000000000000000aa";
const POLYGON_MANA = "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4";
const COLLECTION = "0x00000000000000000000000000000000000c011e";
const SIGNATURE = `0x${"ab".repeat(64)}1b`;
const TX_HASH = `0x${"cd".repeat(32)}`;
const TRUE_WORD = `0x${"0".repeat(63)}1`;
const FALSE_WORD = `0x${"0".repeat(64)}`;
const METADATA_URL = "https://metadata.example/collection/7";
const TOKEN_URI_SELECTOR = "0xc87b56dd";

const tip = encodeFunctionData({ abi: MANA_ABI, functionName: "transfer", args: [RECIPIENT, 10n ** 19n] });
const gift = encodeFunctionData({ abi: COLLECTION_ABI, functionName: "transferFrom", args: [ACCOUNT, RECIPIENT, 7n] });

type Call = { url: string; method: string; body: unknown; headers: Headers };
type Chain = { factories: () => string | null; onRead?: (method: string) => void; tokenUri?: string };
/**
 * The node's side of a relayed request: `relay` gives the request's `relay` on its n-th read (absent when undefined), and
 * `answer` the relayer's answer to a post (a hash when absent).
 */
type Node = {
  relay?: (read: number) => unknown;
  /** Whether the n-th read finds the request already read by the app (410, with `relay` when there is one). */
  gone?: (read: number) => boolean;
  answer?: () => { status: number; body: unknown } | Promise<{ status: number; body: unknown }>;
};

function serve(
  request: { method: string; params: unknown[] },
  chain: Chain = { factories: () => FALSE_WORD },
  node: Node = {},
) {
  const calls: Call[] = [];
  let reads = 0;
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      const body = typeof init?.body === "string" ? (JSON.parse(init.body) as unknown) : null;
      calls.push({ url, method, body, headers: new Headers(init?.headers) });
      const json = (value: unknown, status = 200) =>
        new Response(JSON.stringify(value), { status, headers: { "content-type": "application/json" } });
      if (url.endsWith(`/v2/requests/${REQUEST_ID}`)) {
        const read = reads++;
        const relay = node.relay?.(read);
        if (node.gone?.(read)) {
          return json(
            { error: `Request with id "${REQUEST_ID}" has already been fulfilled`, ...(relay === undefined ? {} : { relay }) },
            410,
          );
        }
        return json({
          expiration: new Date(Date.now() + 120_000).toISOString(),
          code: 7,
          sender: ACCOUNT,
          ...request,
          ...(relay === undefined ? {} : { relay }),
        });
      }
      if (url.endsWith("/validation")) return json({ requiresValidation: false });
      if (url.endsWith("/outcome")) return json({});
      if (url.endsWith("/internal/thirdweb-sign")) return json({ signature: SIGNATURE });
      if (url === "/transactions-api/v1/transactions") {
        const answer = await node.answer?.();
        return answer ? json(answer.body, answer.status) : json({ ok: true, txHash: TX_HASH });
      }
      if (url === "/events-notifier/forward-blockchain") return json({ ok: true });
      if (url === METADATA_URL) {
        return json({
          name: "Golden Helmet",
          image: "https://metadata.example/collection/7.png",
          attributes: [{ trait_type: "Rarity", value: "Legendary" }],
        });
      }
      if (url === "/rpc/polygon") {
        const rpc = body as { id: number; method: string; params: [{ to: string; data: string }] };
        chain.onRead?.(rpc.method);
        if (rpc.method === "eth_getCode") return json({ jsonrpc: "2.0", id: rpc.id, result: "0x" });
        // getNonce(address) on the reviewed contract; tokenURI(uint256) on a collection; isCollectionFromFactory on a factory.
        if (rpc.params[0].data.startsWith("0x2d0335ab")) {
          return json({ jsonrpc: "2.0", id: rpc.id, result: `0x${"0".repeat(63)}5` });
        }
        if (rpc.params[0].data.startsWith(TOKEN_URI_SELECTOR)) {
          return chain.tokenUri
            ? json({ jsonrpc: "2.0", id: rpc.id, result: encodeAbiParameters([{ type: "string" }], [chain.tokenUri]) })
            : json({ error: "unavailable" }, 503);
        }
        const answer = chain.factories();
        return answer === null ? json({ error: "unavailable" }, 503) : json({ jsonrpc: "2.0", id: rpc.id, result: answer });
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

/** The decoded call's rows on the card, label and value. */
function facts(): string[][] {
  return [...screen.getByTestId("relayed-facts").querySelectorAll("div")].map((row) => [
    row.querySelector("dt")?.textContent ?? "",
    row.querySelector("dd")?.textContent ?? "",
  ]);
}

/** A browser wallet holding `account()`, which signs whatever it is asked to. */
function browserWallet(account: () => string = () => ACCOUNT) {
  const request = vi.fn(async ({ method }: { method: string; params?: unknown[] }) => {
    if (method === "eth_accounts" || method === "eth_requestAccounts") return [account()];
    if (method === "eth_signTypedData_v4") return SIGNATURE;
    if (method === "eth_sendTransaction") return TX_HASH;
    throw new Error(`unexpected ${method}`);
  });
  (window as { ethereum?: unknown }).ethereum = { request };
  return request;
}

/** Approves the generic card: its acknowledgment first. */
async function approve(name: string | RegExp = "Approve") {
  const effects = await screen.findByRole("checkbox", { name: /I take full responsibility/ });
  fireEvent.click(effects);
  const button = screen.getByRole("button", { name });
  await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false));
  fireEvent.click(button);
}

/** Confirms a tip or gift screen, which asks for no acknowledgment. */
async function confirmTransfer() {
  const button = await screen.findByRole("button", { name: "Confirm & send" });
  await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false));
  fireEvent.click(button);
}

// The relay claims each submission under a Web Lock, which jsdom lacks.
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
  locks.uninstall();
  cleanup();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe("a tip from the Explorer: a MANA transfer on Polygon", () => {
  it("gets its own screen: the amount, the recipient's address, and no payload to acknowledge", async () => {
    signInWithEmail();
    serve({ method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: POLYGON_MANA, data: tip }] });
    open();
    expect(await screen.findByText("Confirm 10 MANA Tip for")).toBeTruthy();
    expect(screen.getByTestId("transfer-recipient").textContent).toBe(RECIPIENT);
    expect(screen.getByText("Unknown place")).toBeTruthy();
    // No place was found, so there is no place to warn about.
    expect(screen.queryByText(/check the location against where you are/)).toBeNull();
    expect(screen.getByText(/Decentraland sends it on Polygon and pays the network fee/)).toBeTruthy();
    expect(screen.getByText("07")).toBeTruthy();
    // Exactly what is signed, read from the decoded call: the function, the contract, who receives how much, the chain.
    expect(facts()).toEqual([
      ["Function", "transfer"],
      ["Contract", `MANA ${POLYGON_MANA}`],
      ["Recipient", RECIPIENT],
      ["Amount", "10 MANA"],
      ["Network", "Polygon"],
      ["Network fee", "Paid by Decentraland"],
    ]);
    expect(screen.queryByRole("checkbox", { name: /I take full responsibility/ })).toBeNull();
    expect(screen.queryByText(/"data"/)).toBeNull();
  });

  it("is relayed for an email account, the app gets the relayed hash, and the creator is told", async () => {
    signInWithEmail();
    const calls = serve({ method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: POLYGON_MANA, data: tip }] });
    open();
    await confirmTransfer();
    expect(await screen.findByText("Success! 10 MANA tip sent to")).toBeTruthy();
    const sign = calls.find((c) => c.url.endsWith("/internal/thirdweb-sign"));
    expect(sign?.body).toMatchObject({
      kind: "typedData",
      from: ACCOUNT,
      typedData: {
        primaryType: "MetaTransaction",
        domain: { verifyingContract: POLYGON_MANA },
        message: { from: ACCOUNT, functionSignature: tip },
      },
    });
    const relayed = calls.find((c) => c.url === "/transactions-api/v1/transactions");
    expect(relayed?.body).toMatchObject({ transactionData: { from: ACCOUNT, params: [POLYGON_MANA, expect.any(String)] } });
    // Named to the node's relay, which claims the request for this call before sending it.
    expect(relayed?.headers.get("X-Auth-Request-Id")).toBe(REQUEST_ID);
    const outcome = calls.find((c) => c.url.endsWith("/outcome"));
    expect(outcome?.body).toEqual({ sender: ACCOUNT, result: TX_HASH });
    await waitFor(() => expect(calls.some((c) => c.url === "/events-notifier/forward-blockchain")).toBe(true));
    const forward = calls.find((c) => c.url === "/events-notifier/forward-blockchain");
    expect(forward?.method).toBe("POST");
    expect(forward?.body).toEqual({ type: "tip-received", transactionHash: TX_HASH });
    expect(forward?.headers.get("x-identity-auth-chain-0")).toContain(ACCOUNT);
  });

  it("is relayed for a browser wallet too: it signs a message, and never sends the transaction itself", async () => {
    const wallet = browserWallet();
    const calls = serve({ method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: POLYGON_MANA, data: tip }] });
    open();
    await confirmTransfer();
    expect(await screen.findByText("Success! 10 MANA tip sent to")).toBeTruthy();
    const methods = wallet.mock.calls.map(([{ method }]) => method);
    expect(methods).toContain("eth_signTypedData_v4");
    expect(methods).not.toContain("eth_sendTransaction");
    expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toEqual({ sender: ACCOUNT, result: TX_HASH });
    // No session of the tipper's own on this site: nothing can sign the forward, so none is sent.
    expect(calls.some((c) => c.url === "/events-notifier/forward-blockchain")).toBe(false);
  });

  it("sends no forward signed by a session of another account", async () => {
    setIdentity({
      signer: OTHER_ACCOUNT,
      ephemeral: { address: "0x2222222222222222222222222222222222222222", privateKey: `0x${"11".repeat(32)}` },
      expiration: new Date(Date.now() + 7 * 24 * 60 * 60 * 1000).toISOString(),
      authChain: [{ type: "SIGNER", payload: OTHER_ACCOUNT, signature: "" }],
    });
    browserWallet();
    const calls = serve({ method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: POLYGON_MANA, data: tip }] });
    open();
    await confirmTransfer();
    expect(await screen.findByText("Success! 10 MANA tip sent to")).toBeTruthy();
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(calls.some((c) => c.url === "/events-notifier/forward-blockchain")).toBe(false);
  });

  it("signs nothing when the wallet switches accounts while the relay prepares", async () => {
    let current = ACCOUNT;
    const wallet = browserWallet(() => current);
    const calls = serve(
      { method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: POLYGON_MANA, data: tip }] },
      {
        factories: () => FALSE_WORD,
        onRead: (method) => {
          if (method === "eth_getCode") current = OTHER_ACCOUNT;
        },
      },
    );
    open();
    await confirmTransfer();
    expect(await screen.findByText(/switched accounts before signing/)).toBeTruthy();
    expect(wallet.mock.calls.map(([{ method }]) => method)).not.toContain("eth_signTypedData_v4");
    expect(calls.some((c) => c.url === "/transactions-api/v1/transactions")).toBe(false);
  });

  it("is cancelled with nothing signed, and the app is told it was rejected", async () => {
    signInWithEmail();
    const calls = serve({ method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: POLYGON_MANA, data: tip }] });
    open();
    fireEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    expect(await screen.findByText("10 MANA Tip Cancelled")).toBeTruthy();
    expect(screen.getByText("Your tip wasn't delivered to")).toBeTruthy();
    await waitFor(() => expect(calls.some((c) => c.url.endsWith("/outcome"))).toBe(true));
    expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toMatchObject({ sender: ACCOUNT, error: { code: -32003 } });
    expect(calls.some((c) => c.url.endsWith("/internal/thirdweb-sign"))).toBe(false);
  });

  it("is refused when it isn't a call the SDK would build, and the app is told", async () => {
    signInWithEmail();
    const calls = serve({ method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: POLYGON_MANA, data: `${tip}00` }] });
    open();
    expect(await screen.findByText("This request can't be approved")).toBeTruthy();
    expect(screen.getByText(/not a call the Decentraland MANA contract declares/)).toBeTruthy();
    const outcome = calls.find((c) => c.url.endsWith("/outcome"));
    expect(outcome?.body).toMatchObject({ sender: ACCOUNT, error: { code: -32602 } });
    expect(calls.some((c) => c.url.endsWith("/internal/thirdweb-sign"))).toBe(false);
  });
});

describe("anything else sent to MANA or a collection", () => {
  it("is refused, never handed to the wallet: another function", async () => {
    const wallet = browserWallet();
    const approve = encodeFunctionData({ abi: MANA_ABI, functionName: "approve", args: [RECIPIENT, 10n ** 30n] });
    const calls = serve({ method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: POLYGON_MANA, data: approve }] });
    open();
    expect(await screen.findByText("This request can't be approved")).toBeTruthy();
    expect(screen.getByText(/only approves tips, gifts and credits purchases with Decentraland's contracts/)).toBeTruthy();
    expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toMatchObject({ error: { code: -32602 } });
    // Nothing reached a signer or the relayer.
    expect(wallet.mock.calls.map(([{ method }]) => method)).not.toEqual(
      expect.arrayContaining([expect.stringMatching(/^eth_(sendTransaction|signTypedData_v4)$/)]),
    );
    expect(calls.some((c) => c.url === "/transactions-api/v1/transactions")).toBe(false);
  });

  it("is refused when the request names another chain", async () => {
    signInWithEmail();
    const calls = serve({ method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: POLYGON_MANA, data: tip, chainId: "0x1" }] });
    open();
    expect(await screen.findByText(/for another network than the one this site uses for Decentraland/)).toBeTruthy();
    expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toMatchObject({ error: { code: -32602 } });
    expect(calls.some((c) => c.url.endsWith("/internal/thirdweb-sign"))).toBe(false);
    expect(calls.some((c) => c.url === "/transactions-api/v1/transactions")).toBe(false);
  });

  it("is refused, never handed to the wallet: a plain transfer of value to MANA", async () => {
    const wallet = browserWallet();
    const calls = serve({ method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: POLYGON_MANA, value: "0xde0b6b3a7640000" }] });
    open();
    expect(await screen.findByText("This request can't be approved")).toBeTruthy();
    expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toMatchObject({ error: { code: -32602 } });
    expect(wallet.mock.calls.map(([{ method }]) => method)).not.toContain("eth_sendTransaction");
    expect(calls.some((c) => c.url === "/transactions-api/v1/transactions")).toBe(false);
  });
});

describe("a gift from the Explorer: a transfer on a collection", () => {
  it("gets its own screen once the item is known: the recipient, the item, and that it can't be undone", async () => {
    signInWithEmail();
    const calls = serve(
      { method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: COLLECTION, data: gift }] },
      { factories: () => TRUE_WORD, tokenUri: METADATA_URL },
    );
    open();
    expect(await screen.findByText("Confirm Gift for")).toBeTruthy();
    expect(screen.getByTestId("transfer-recipient").textContent).toBe(RECIPIENT);
    expect(screen.getByText("Golden Helmet")).toBeTruthy();
    expect(screen.getByText("legendary")).toBeTruthy();
    expect(screen.getByText("Gifting an item cannot be undone.")).toBeTruthy();
    expect(facts()).toEqual([
      ["Function", "transferFrom"],
      ["Contract", `Decentraland collection ${COLLECTION}`],
      ["From", ACCOUNT],
      ["Recipient", RECIPIENT],
      ["Token", "#7"],
      ["Network", "Polygon"],
      ["Network fee", "Paid by Decentraland"],
    ]);
    expect(screen.getByRole("link", { name: "View recipient on Polygonscan" }).getAttribute("href")).toBe(
      `https://polygonscan.com/address/${RECIPIENT}`,
    );

    await confirmTransfer();
    expect(await screen.findByText("Gift sent to")).toBeTruthy();
    expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toEqual({ sender: ACCOUNT, result: TX_HASH });
    expect(calls.some((c) => c.url === "/events-notifier/forward-blockchain")).toBe(false);
  });

  it("stays on the generic review when the item can't be read", async () => {
    signInWithEmail();
    serve(
      { method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: COLLECTION, data: gift }] },
      { factories: () => TRUE_WORD },
    );
    open();
    expect(await screen.findByText(/Decentraland sends it and pays the network fee/)).toBeTruthy();
    expect(screen.queryByText("Confirm Gift for")).toBeNull();
    expect(screen.getByText("transferFrom")).toBeTruthy();
  });

  it("stays on the generic review for a token that isn't the reviewing account's", async () => {
    signInWithEmail();
    const someoneElses = encodeFunctionData({
      abi: COLLECTION_ABI,
      functionName: "transferFrom",
      args: [OTHER_ACCOUNT, RECIPIENT, 7n],
    });
    serve(
      { method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: COLLECTION, data: someoneElses }] },
      { factories: () => TRUE_WORD, tokenUri: METADATA_URL },
    );
    open();
    expect(await screen.findByRole("checkbox", { name: /I take full responsibility/ })).toBeTruthy();
    expect(screen.queryByText("Confirm Gift for")).toBeNull();
  });

  it("waits for Decentraland's network to say what the contract is, and looks again on request", async () => {
    signInWithEmail();
    let factories: string | null = null;
    const calls = serve(
      { method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: COLLECTION, data: gift }] },
      { factories: () => factories, tokenUri: METADATA_URL },
    );
    open();
    expect(await screen.findByText("We couldn't verify this request yet")).toBeTruthy();
    expect(calls.some((c) => c.url.endsWith("/outcome"))).toBe(false);

    factories = TRUE_WORD;
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("Confirm Gift for")).toBeTruthy();
  });

  it("goes to the wallet, as before, when no factory deployed the contract", async () => {
    const wallet = browserWallet();
    const calls = serve(
      { method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: COLLECTION, data: gift }] },
      { factories: () => FALSE_WORD },
    );
    open();
    expect(await screen.findByRole("button", { name: "Approve in wallet" })).toBeTruthy();
    expect(screen.queryByText(/Decentraland sends it/)).toBeNull();
    await approve("Approve in wallet");
    expect(await screen.findByText("Approved")).toBeTruthy();
    const send = wallet.mock.calls.find(([{ method }]) => method === "eth_sendTransaction");
    expect(send?.[0].params).toEqual([{ to: COLLECTION, data: gift, value: "0x0", from: ACCOUNT }]);
    expect(calls.some((c) => c.url === "/transactions-api/v1/transactions")).toBe(false);
  });
});

describe("a tip whose call another device relays: the node's relay holds the request", () => {
  const tipRequest = { method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: POLYGON_MANA, data: tip }] };
  const posts = (calls: Call[], suffix: string) => calls.filter((c) => c.method === "POST" && c.url.endsWith(suffix));
  // The page asks the node every two seconds while a call is being sent.
  const settled = { timeout: 6_000 };

  it("shows a call the node already sent, and asks for no signature", async () => {
    const wallet = browserWallet();
    const calls = serve(tipRequest, undefined, { relay: () => ({ state: "sent", txHash: TX_HASH }) });
    open();
    expect(await screen.findByText("Approved")).toBeTruthy();
    expect(screen.getByText(/You're all set/)).toBeTruthy();
    expect(wallet.mock.calls.some(([{ method }]) => method === "eth_signTypedData_v4")).toBe(false);
    expect(posts(calls, "/transactions")).toEqual([]);
    // The node tells the app the hash: the page tells it nothing.
    expect(posts(calls, "/outcome")).toEqual([]);
  });

  it("shows a call of unknown fate as unconfirmed, without asking for anything", async () => {
    const wallet = browserWallet();
    const calls = serve(tipRequest, undefined, { relay: () => ({ state: "unknown" }) });
    open();
    expect(await screen.findByText(/couldn't confirm/)).toBeTruthy();
    expect(wallet.mock.calls.some(([{ method }]) => method === "eth_signTypedData_v4")).toBe(false);
    expect(posts(calls, "/transactions")).toEqual([]);
    expect(posts(calls, "/outcome")).toEqual([]);
  });

  it("follows a call still being sent until the node has its hash", async () => {
    const wallet = browserWallet();
    const calls = serve(tipRequest, undefined, {
      relay: (read) => (read <= 1 ? { state: "in_flight" } : { state: "sent", txHash: TX_HASH }),
    });
    open();
    expect(await screen.findByText("This request is being sent from another device")).toBeTruthy();
    expect(await screen.findByText("Approved", undefined, settled)).toBeTruthy();
    expect(wallet.mock.calls.some(([{ method }]) => method === "eth_signTypedData_v4")).toBe(false);
    expect(posts(calls, "/transactions")).toEqual([]);
    expect(posts(calls, "/outcome")).toEqual([]);
  }, 10_000);

  it("signs nothing when another device's call reached the relay while the tip was being reviewed", async () => {
    const wallet = browserWallet();
    const calls = serve(tipRequest, undefined, {
      // The first read is the review's; the one right before the signature already finds the other call.
      relay: (read) => (read === 0 ? undefined : read === 1 ? { state: "in_flight" } : { state: "sent", txHash: TX_HASH }),
    });
    open();
    await confirmTransfer();
    // The reviewed tip's own screen says what became of it.
    expect(await screen.findByText("Success! 10 MANA tip sent to", undefined, settled)).toBeTruthy();
    expect(wallet.mock.calls.some(([{ method }]) => method === "eth_signTypedData_v4")).toBe(false);
    expect(posts(calls, "/transactions")).toEqual([]);
    expect(posts(calls, "/outcome")).toEqual([]);
  }, 10_000);

  const inFlight = () => ({
    status: 409,
    body: { ok: false, code: "relay_in_flight", message: "The approval request is being sent by another post. This call was not sent." },
  });

  it("answered relay_in_flight, follows the other device's call at the node, and records or tells nothing itself", async () => {
    browserWallet();
    const calls = serve(tipRequest, undefined, {
      // Unclaimed while reviewed and checked; claimed by the other device by the time this page's call is posted.
      relay: (read) => (read <= 1 ? undefined : read === 2 ? { state: "in_flight" } : { state: "sent", txHash: TX_HASH }),
      answer: inFlight,
    });
    open();
    await confirmTransfer();
    expect(await screen.findByText("Success! 10 MANA tip sent to", undefined, settled)).toBeTruthy();
    expect(posts(calls, "/transactions")).toHaveLength(1);
    // This page's call wasn't sent: the node tells the app the other call's hash, and this browser keeps no record.
    expect(posts(calls, "/outcome")).toEqual([]);
    expect(readRelayedSubmission(REQUEST_ID)).toBeNull();
  }, 10_000);

  it("shows the hash of a call the app already read, rather than an already handled request", async () => {
    browserWallet();
    const calls = serve(tipRequest, undefined, {
      relay: (read) => (read <= 1 ? undefined : read === 2 ? { state: "in_flight" } : { state: "sent", txHash: TX_HASH }),
      // The app read the node's outcome while this page was polling: the 410 still carries the call's hash.
      gone: (read) => read >= 3,
      answer: inFlight,
    });
    open();
    await confirmTransfer();
    expect(await screen.findByText("Success! 10 MANA tip sent to", undefined, settled)).toBeTruthy();
    expect(screen.queryByText("This request was already handled")).toBeNull();
    expect(posts(calls, "/outcome")).toEqual([]);
  }, 10_000);

  it("on load, shows a call whose request the app already read, from the hash on the 410", async () => {
    const wallet = browserWallet();
    const calls = serve(tipRequest, undefined, { relay: () => ({ state: "sent", txHash: TX_HASH }), gone: () => true });
    open();
    expect(await screen.findByText("Approved")).toBeTruthy();
    expect(wallet.mock.calls.some(([{ method }]) => method === "eth_signTypedData_v4")).toBe(false);
    expect(posts(calls, "/outcome")).toEqual([]);
  });

  describe("when the other device's call is still being sent at the page's deadline", () => {
    const timing = { ...relayFollowTiming };
    beforeEach(() => Object.assign(relayFollowTiming, { intervalMs: 20, timeoutMs: 200 }));
    afterEach(() => Object.assign(relayFollowTiming, timing));

    for (const [later, relay, shown] of [
      ["lets go of the request", undefined, "Confirm & send"],
      ["is sent", { state: "sent", txHash: TX_HASH }, "Success! 10 MANA tip sent to"],
    ] as const) {
      it(`offers Check again, records and tells nothing, and follows the node when the call ${later}`, async () => {
        browserWallet();
        let settledAtNode = false;
        const calls = serve(tipRequest, undefined, {
          relay: (read) => (read <= 1 ? undefined : settledAtNode ? relay : { state: "in_flight" }),
          answer: inFlight,
        });
        open();
        await confirmTransfer();
        const check = await screen.findByRole("button", { name: /check again/i }, settled);
        expect(screen.getByText("This tip is still being sent")).toBeTruthy();
        expect(posts(calls, "/outcome")).toEqual([]);
        expect(readRelayedSubmission(REQUEST_ID)).toBeNull();
        settledAtNode = true;
        fireEvent.click(check);
        expect(await screen.findByText(shown, undefined, settled)).toBeTruthy();
        expect(posts(calls, "/transactions")).toHaveLength(1);
        expect(posts(calls, "/outcome")).toEqual([]);
      }, 10_000);
    }
  });

  it("answered request_answered, shows the request as handled and records no failure", async () => {
    browserWallet();
    const calls = serve(tipRequest, undefined, {
      answer: () => ({
        status: 409,
        body: {
          ok: false,
          code: "request_answered",
          message: "The approval request was already answered. Nothing was sent.",
          not_sent: true,
        },
      }),
    });
    open();
    await confirmTransfer();
    expect(await screen.findByText("This request was already handled")).toBeTruthy();
    expect(posts(calls, "/transactions")).toHaveLength(1);
    expect(posts(calls, "/outcome")).toEqual([]);
  });

  it("takes request_answered without not_sent as indeterminate, and keeps this browser's record", async () => {
    browserWallet();
    serve(tipRequest, undefined, {
      answer: () => ({
        status: 409,
        body: { ok: false, code: "request_answered", message: "The approval request was already answered." },
      }),
    });
    open();
    await confirmTransfer();
    expect(await screen.findByText(/couldn't confirm/)).toBeTruthy();
    expect(readRelayedSubmission(REQUEST_ID)).not.toBeNull();
  });

  it("tells a page opened again while the call was posted that the request was answered, rather than leave it waiting", async () => {
    browserWallet();
    let answer: (value: { status: number; body: unknown }) => void = () => {};
    const posted = new Promise<{ status: number; body: unknown }>((resolve) => {
      answer = resolve;
    });
    const calls = serve(tipRequest, undefined, { answer: () => posted });
    open();
    await confirmTransfer();
    await waitFor(() => expect(posts(calls, "/transactions")).toHaveLength(1));
    // The page is left and opened again in the same document while the relayer has the call: the new one follows the
    // first page's owner.
    cleanup();
    open();
    expect(await screen.findByText("This tip is being sent from another tab")).toBeTruthy();
    answer({
      status: 409,
      body: { ok: false, code: "request_answered", message: "The approval request was already answered. Nothing was sent.", not_sent: true },
    });
    expect(await screen.findByText("This request was already handled")).toBeTruthy();
    expect(posts(calls, "/outcome")).toEqual([]);
  });

  /** A relayer post held until the test answers it. */
  function heldPost() {
    let release: (value: { status: number; body: unknown }) => void = () => {};
    const posted = new Promise<{ status: number; body: unknown }>((resolve) => {
      release = resolve;
    });
    return { answer: () => posted, release: (value: { status: number; body: unknown }) => release(value) };
  }
  const reads = (calls: Call[]) => calls.filter((c) => c.method === "GET" && c.url.endsWith(`/v2/requests/${REQUEST_ID}`)).length;

  it("asks the node nothing once the page left, when its post is answered relay_in_flight", async () => {
    browserWallet();
    const post = heldPost();
    const calls = serve(tipRequest, undefined, { relay: (read) => (read <= 1 ? undefined : { state: "in_flight" }), answer: post.answer });
    open();
    await confirmTransfer();
    await waitFor(() => expect(posts(calls, "/transactions")).toHaveLength(1));
    cleanup();
    const before = reads(calls);
    post.release(inFlight());
    await new Promise((resolve) => setTimeout(resolve, 200));
    expect(reads(calls)).toBe(before);
    expect(posts(calls, "/outcome")).toEqual([]);
    expect(readRelayedSubmission(REQUEST_ID)).toBeNull();
  });

  it("has a page opened again follow the node itself, when the first page's post is answered relay_in_flight", async () => {
    browserWallet();
    const post = heldPost();
    let answered = false;
    const calls = serve(tipRequest, undefined, {
      relay: () => (answered ? { state: "sent", txHash: TX_HASH } : undefined),
      answer: post.answer,
    });
    open();
    await confirmTransfer();
    await waitFor(() => expect(posts(calls, "/transactions")).toHaveLength(1));
    cleanup();
    open();
    expect(await screen.findByText("This tip is being sent from another tab")).toBeTruthy();
    answered = true;
    post.release(inFlight());
    expect(await screen.findByText(/^Success!/, undefined, settled)).toBeTruthy();
    expect(posts(calls, "/transactions")).toHaveLength(1);
    expect(posts(calls, "/outcome")).toEqual([]);
  });
});

// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createRoutesStub, type LoaderFunction } from "react-router";
import { encodeFunctionData, parseAbi, stringToHex } from "viem";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";

import { setIdentity } from "@/data/lib/auth/session";
import type { WalletConnectAccount, WalletConnectPairing } from "@/data/lib/auth/walletconnect";

import { getDeepLinkTarget } from "../lib/auth-deeplink";
import { forgetSubmissionOwners } from "../lib/auth-relayed-owner";
import { installFakeLocks, type FakeLocks } from "../lib/auth-web-locks-fixture";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
});

vi.mock("@/data/lib/auth/context", () => ({ useAuth: () => ({ disconnect: vi.fn(async () => {}) }) }));

const walletConnect = vi.hoisted(() => ({
  hasWalletConnect: vi.fn(() => true),
  pairWalletConnectForApproval: vi.fn(),
}));
vi.mock("@/data/lib/auth/walletconnect", () => walletConnect);

import AuthRequestRoute from "./auth.requests.$id";

const REQUEST_ID = "123e4567-e89b-42d3-a456-426614174000";
const ACCOUNT = "0x1234567890abcdef1234567890abcdef12345678";
const OTHER = "0x9999999999999999999999999999999999999999";
const MESSAGE = "Tip 10 MANA to Moira";
const SIGNATURE = `0x${"ab".repeat(65)}`;
const QR = "data:image/svg+xml;utf8,qr";
const URI = "wc:pairing@2?relay-protocol=irn";

type Call = { url: string; method: string; body: unknown };

/**
 * The auth API, the node's RPC and places, and Decentraland's relayer, whose answer to a relayed call `relayer` gives;
 * `outcome` answers the outcome reports, taken by default.
 */
function serve(
  request: { method: string; params: unknown[] },
  relayer: () => Promise<Response> = async () => Response.error(),
  outcome: () => Promise<Response> = async () => new Response("{}", { status: 200 }),
) {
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
        return json({ expiration: new Date(Date.now() + 120_000).toISOString(), code: 7, sender: ACCOUNT, ...request });
      }
      if (url.endsWith("/validation")) return json({ requiresValidation: false });
      if (url.endsWith("/outcome")) return outcome();
      // The node's RPC: no contract here is one of Decentraland's collections, the account has no code, and its nonce is 0.
      if (url.startsWith("/rpc/")) {
        const call = body as { id?: number; method?: string } | null;
        return json({ jsonrpc: "2.0", id: call?.id ?? 1, result: call?.method === "eth_getCode" ? "0x" : `0x${"0".repeat(64)}` });
      }
      if (url.startsWith("/places/")) return json({ ok: true, data: [] });
      if (url === "/transactions-api/v1/transactions") return relayer();
      return json({ error: "unexpected" }, 500);
    }),
  );
  return calls;
}

function open(loginMethod = "") {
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
    loginMethod,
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

/** A pairing the test settles: the phone wallet approves `address`, or it is cancelled or refused. */
function pairing(send: WalletConnectAccount["send"] = vi.fn(async () => SIGNATURE), onCancel: () => void = () => {}) {
  let settle!: (account: WalletConnectAccount | null) => void;
  let fail!: (error: Error) => void;
  const account = new Promise<WalletConnectAccount | null>((resolve, reject) => {
    settle = resolve;
    fail = reject;
  });
  const close = vi.fn();
  const cancel = vi.fn(() => {
    settle(null);
    onCancel();
  });
  const value: WalletConnectPairing = { uri: URI, qrDataUrl: QR, account, cancel };
  walletConnect.pairWalletConnectForApproval.mockResolvedValue(value);
  return { approve: (address = ACCOUNT) => settle({ address, send, close }), fail, send, close, cancel };
}

async function approve(name = "Approve with WalletConnect") {
  fireEvent.click(await screen.findByRole("checkbox", { name: /I take full responsibility/ }));
  const button = screen.getByRole("button", { name });
  await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false));
  fireEvent.click(button);
}

const signMessage = { method: "personal_sign", params: [stringToHex(MESSAGE), ACCOUNT] };

let locks: FakeLocks;

beforeEach(() => {
  locks = installFakeLocks();
  // Each case stands for a new document: no owner of a request is left from another one.
  forgetSubmissionOwners();
  localStorage.clear();
  setIdentity(null);
  delete (window as { ethereum?: unknown }).ethereum;
  walletConnect.hasWalletConnect.mockReturnValue(true);
});

afterEach(() => {
  locks.uninstall();
  cleanup();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe("a wallet account with no wallet in this browser approves through WalletConnect", () => {
  it("pairs a phone wallet, signs the reviewed request there, and closes the session", async () => {
    const wc = pairing();
    const calls = serve(signMessage);
    open();
    expect(screen.queryByText(/No wallet detected/)).toBeNull();
    await approve();
    expect(await screen.findByRole("img", { name: "WalletConnect pairing code" })).toBeTruthy();
    expect(screen.getByRole("link", { name: "Open in your wallet app" }).getAttribute("href")).toBe(URI);
    // A message is signed on mainnet, as the sign-in is.
    expect(walletConnect.pairWalletConnectForApproval).toHaveBeenCalledWith(
      "personal_sign",
      expect.objectContaining({ chainId: 1, account: ACCOUNT }),
    );

    wc.approve();
    expect(await screen.findByText("Approved")).toBeTruthy();
    expect(wc.send).toHaveBeenCalledWith("personal_sign", [stringToHex(MESSAGE), ACCOUNT]);
    expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toEqual({ sender: ACCOUNT, result: SIGNATURE });
    expect(wc.close).toHaveBeenCalledTimes(1);
  });

  it("signs nothing for another account than the request's, and closes the session", async () => {
    const wc = pairing();
    serve(signMessage);
    open();
    await approve();
    await screen.findByRole("img", { name: "WalletConnect pairing code" });
    wc.approve(OTHER);
    expect(await screen.findByText("Wrong wallet connected")).toBeTruthy();
    expect(wc.send).not.toHaveBeenCalled();
    expect(wc.close).toHaveBeenCalledTimes(1);
  });

  it("goes back to the request when the pairing is cancelled, answering nothing", async () => {
    const wc = pairing();
    const calls = serve(signMessage);
    open();
    await approve();
    fireEvent.click(await screen.findByRole("button", { name: "Cancel WalletConnect" }));
    expect(wc.cancel).toHaveBeenCalled();
    expect(await screen.findByRole("button", { name: "Approve with WalletConnect" })).toBeTruthy();
    expect(screen.queryByRole("img", { name: "WalletConnect pairing code" })).toBeNull();
    expect(calls.some((c) => c.url.endsWith("/outcome"))).toBe(false);
  });

  it("says why when the wallet refuses the pairing", async () => {
    const wc = pairing();
    serve(signMessage);
    open();
    await approve();
    await screen.findByRole("img", { name: "WalletConnect pairing code" });
    wc.fail(new Error("User rejected the connection"));
    expect(await screen.findByText("User rejected the connection")).toBeTruthy();
    expect(screen.queryByRole("img", { name: "WalletConnect pairing code" })).toBeNull();
  });

  it("refuses a transaction without pairing, and tells the app", async () => {
    pairing();
    const calls = serve({
      method: "eth_sendTransaction",
      params: [{ from: ACCOUNT, to: "0xfef5c99885c3036e591b6e6db52482891834a5f4", value: "0x1", data: "0x" }],
    });
    open();
    await approve();
    expect(await screen.findByText(/can't send this transaction from here/)).toBeTruthy();
    expect(walletConnect.pairWalletConnectForApproval).not.toHaveBeenCalled();
    expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toMatchObject({ sender: ACCOUNT, error: { code: 4200 } });
  });
});

describe("a WalletConnect approval the page stops waiting for", () => {
  it("ends the session when the page is left while the wallet has the request, and delivers no late answer", async () => {
    let answer!: (signature: string) => void;
    const send = vi.fn(() => new Promise<unknown>((resolve) => (answer = resolve)));
    const wc = pairing(send);
    const calls = serve(signMessage);
    const view = open();
    await approve();
    await screen.findByRole("img", { name: "WalletConnect pairing code" });
    wc.approve();
    await waitFor(() => expect(send).toHaveBeenCalled());
    view.unmount();
    // Before the wallet answers, the session is ended.
    expect(wc.cancel).toHaveBeenCalledTimes(1);
    answer(SIGNATURE);
    await waitFor(() => expect(wc.close).toHaveBeenCalledTimes(1));
    expect(calls.some((c) => c.url.endsWith("/outcome"))).toBe(false);
  });

  it("reports a session that timed out before the wallet answered as a failure, not an approval", async () => {
    const timedOut = Object.assign(new Error("The wallet didn't answer within five minutes."), { name: "TimeoutError" });
    const wc = pairing(vi.fn(async () => Promise.reject(timedOut)));
    const calls = serve(signMessage);
    open();
    await approve();
    await screen.findByRole("img", { name: "WalletConnect pairing code" });
    wc.approve();
    expect(await screen.findByText("The wallet didn't answer within five minutes.")).toBeTruthy();
    expect(screen.queryByText("Approved")).toBeNull();
    expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toMatchObject({ sender: ACCOUNT, error: { code: 999 } });
    expect(wc.close).toHaveBeenCalledTimes(1);
  });
});

describe("the network a WalletConnect approval pairs on", () => {
  const typedOn = (chainId?: unknown) => ({
    method: "eth_signTypedData_v4",
    params: [
      ACCOUNT,
      JSON.stringify({
        domain: { name: "Token", ...(chainId === undefined ? {} : { chainId }) },
        types: { Permit: [{ name: "spender", type: "address" }] },
        primaryType: "Permit",
        message: { spender: OTHER },
      }),
    ],
  });

  it("pairs and signs on Polygon for typed data signed for Polygon", async () => {
    const wc = pairing();
    const request = typedOn(137);
    serve(request);
    open();
    await approve();
    await screen.findByRole("img", { name: "WalletConnect pairing code" });
    expect(walletConnect.pairWalletConnectForApproval).toHaveBeenCalledWith("eth_signTypedData_v4", expect.objectContaining({ chainId: 137 }));
    wc.approve();
    expect(await screen.findByText("Approved")).toBeTruthy();
    expect(wc.send).toHaveBeenCalledWith("eth_signTypedData_v4", request.params);
  });

  it("pairs on mainnet for typed data whose domain names mainnet or no chain", async () => {
    for (const chainId of [1, undefined]) {
      cleanup();
      vi.clearAllMocks();
      pairing();
      serve(typedOn(chainId));
      open();
      await approve();
      await screen.findByRole("img", { name: "WalletConnect pairing code" });
      expect(walletConnect.pairWalletConnectForApproval, String(chainId)).toHaveBeenCalledWith(
        "eth_signTypedData_v4",
        expect.objectContaining({ chainId: 1 }),
      );
    }
  });

  it("refuses typed data for a network it doesn't pair on, before any pairing code, and tells the app", async () => {
    pairing();
    const calls = serve(typedOn(56));
    open();
    await approve();
    expect(await screen.findByText(/can't sign for this request's network/)).toBeTruthy();
    expect(walletConnect.pairWalletConnectForApproval).not.toHaveBeenCalled();
    expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toMatchObject({ sender: ACCOUNT, error: { code: 4200 } });
  });
});

describe("which wallet approves", () => {
  it("uses WalletConnect when the app asked for it, even with a wallet in this browser", async () => {
    (window as { ethereum?: unknown }).ethereum = { request: vi.fn(async () => [ACCOUNT]) };
    const wc = pairing();
    serve(signMessage);
    open("walletconnect");
    await approve();
    wc.approve();
    expect(await screen.findByText("Approved")).toBeTruthy();
    expect((window as unknown as { ethereum: { request: ReturnType<typeof vi.fn> } }).ethereum.request).not.toHaveBeenCalledWith(
      expect.objectContaining({ method: "personal_sign" }),
    );
  });

  it("keeps the browser's wallet otherwise, and offers no WalletConnect on a site without it", async () => {
    (window as { ethereum?: unknown }).ethereum = { request: vi.fn(async () => [ACCOUNT]) };
    serve(signMessage);
    open();
    expect(await screen.findByRole("button", { name: "Approve in wallet" })).toBeTruthy();
    cleanup();
    delete (window as { ethereum?: unknown }).ethereum;
    walletConnect.hasWalletConnect.mockReturnValue(false);
    serve(signMessage);
    open();
    expect(await screen.findByRole("button", { name: "Approve in wallet" })).toBeTruthy();
    expect(screen.getByText(/No wallet detected/)).toBeTruthy();
  });
});

describe("giving up on a phone wallet that paired", () => {
  /** A request the wallet holds until the session is cancelled, and one refused at once on a cancelled session. */
  function heldRequest() {
    const cancelled = Object.assign(new Error("The WalletConnect session was cancelled."), { name: "AbortError" });
    let ended = false;
    let reject: ((error: Error) => void) | null = null;
    const send = vi.fn(() =>
      ended ? Promise.reject(cancelled) : new Promise<unknown>((_resolve, fail) => (reject = fail)),
    );
    const wc = pairing(send, () => {
      ended = true;
      reject?.(cancelled);
    });
    return { wc, send };
  }

  it("keeps a Cancel once the wallet paired, and goes back to the request on it, answering nothing", async () => {
    const { wc, send } = heldRequest();
    const calls = serve(signMessage);
    open();
    await approve();
    await screen.findByRole("img", { name: "WalletConnect pairing code" });
    wc.approve();
    await waitFor(() => expect(send).toHaveBeenCalled());
    expect(screen.queryByRole("img", { name: "WalletConnect pairing code" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Cancel WalletConnect" }));
    expect(await screen.findByRole("button", { name: "Approve with WalletConnect" })).toBeTruthy();
    expect(calls.some((c) => c.url.endsWith("/outcome"))).toBe(false);
    expect(wc.close).toHaveBeenCalledTimes(1);
  });

  it("goes back to the request on a Cancel clicked just as the wallet pairs", async () => {
    const { wc } = heldRequest();
    const calls = serve(signMessage);
    open();
    await approve();
    const cancelButton = await screen.findByRole("button", { name: "Cancel WalletConnect" });
    // The account arrives, and the reader clicks the Cancel still on screen before the page moves on.
    wc.approve();
    fireEvent.click(cancelButton);
    expect(await screen.findByRole("button", { name: "Approve with WalletConnect" })).toBeTruthy();
    expect(screen.queryByText("Waiting for your wallet\u{2026}")).toBeNull();
    expect(calls.some((c) => c.url.endsWith("/outcome"))).toBe(false);
  });
});

describe("what a phone wallet approves when the browser has its own wallet", () => {
  it("sends a transaction through this browser's wallet, even when the app asked for WalletConnect", async () => {
    const request = vi.fn(async ({ method }: { method: string }) =>
      method === "eth_sendTransaction" ? `0x${"cd".repeat(32)}` : method === "eth_chainId" ? "0x1" : [ACCOUNT],
    );
    (window as { ethereum?: unknown }).ethereum = { request };
    pairing();
    const calls = serve({
      method: "eth_sendTransaction",
      params: [{ from: ACCOUNT, to: "0xfef5c99885c3036e591b6e6db52482891834a5f4", value: "0x0", data: "0x" }],
    });
    open("walletconnect");
    await approve("Approve in wallet");
    await waitFor(() => expect(request).toHaveBeenCalledWith(expect.objectContaining({ method: "eth_sendTransaction" })));
    expect(walletConnect.pairWalletConnectForApproval).not.toHaveBeenCalled();
    await waitFor(() =>
      expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toEqual({ sender: ACCOUNT, result: `0x${"cd".repeat(32)}` }),
    );
  });
});

describe("a tip relayed through Decentraland", () => {
  it("pairs the phone wallet for the relay's signature on the relay's network, with the code under the tip", async () => {
    const wc = pairing();
    const tip = encodeFunctionData({
      abi: parseAbi(["function transfer(address to, uint256 value) returns (bool)"]),
      functionName: "transfer",
      args: [OTHER, 10n ** 19n],
    });
    serve({ method: "eth_sendTransaction", params: [{ from: ACCOUNT, to: "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4", data: tip }] });
    open();
    const confirm = await screen.findByRole("button", { name: /Confirm/ });
    await waitFor(() => expect((confirm as HTMLButtonElement).disabled).toBe(false));
    fireEvent.click(confirm);
    expect(await screen.findByRole("img", { name: "WalletConnect pairing code" })).toBeTruthy();
    // The relay asks for a MetaTransaction signature, on Polygon, where it relays.
    expect(walletConnect.pairWalletConnectForApproval).toHaveBeenCalledWith(
      "eth_signTypedData_v4",
      expect.objectContaining({ chainId: 137, account: ACCOUNT }),
    );
    fireEvent.click(screen.getByRole("button", { name: "Cancel WalletConnect" }));
    expect(wc.cancel).toHaveBeenCalled();
  });

  const TX_HASH = `0x${"cd".repeat(32)}`;
  // A signature the relay helper can split into r, s and v.
  const RELAY_SIGNATURE = `0x${"ab".repeat(64)}1b`;
  const tipRequest = {
    method: "eth_sendTransaction",
    params: [
      {
        from: ACCOUNT,
        to: "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4",
        data: encodeFunctionData({
          abi: parseAbi(["function transfer(address to, uint256 value) returns (bool)"]),
          functionName: "transfer",
          args: [OTHER, 10n ** 19n],
        }),
      },
    ],
  };
  const relayerPosts = (calls: Call[]) => calls.filter((c) => c.url === "/transactions-api/v1/transactions");

  async function confirmTip() {
    const confirm = await screen.findByRole("button", { name: /Confirm/ });
    await waitFor(() => expect((confirm as HTMLButtonElement).disabled).toBe(false));
    fireEvent.click(confirm);
    await screen.findByRole("img", { name: "WalletConnect pairing code" });
  }

  /** The relayer's answer to the signed tip, held until the test gives it or loses it. */
  function heldRelayer() {
    let answer!: (res: Response) => void;
    let lose!: (err: Error) => void;
    const response = new Promise<Response>((resolve, reject) => {
      answer = resolve;
      lose = reject;
    });
    return { relayer: () => response, answer, lose };
  }

  it("sends nothing when Cancel comes before the phone signs", async () => {
    // The phone holds the signature request until the session is cancelled, which refuses it.
    const cancelled = Object.assign(new Error("The WalletConnect session was cancelled."), { name: "AbortError" });
    let refuse: ((error: Error) => void) | null = null;
    const send = vi.fn(() => new Promise<unknown>((_resolve, fail) => (refuse = fail)));
    const wc = pairing(send, () => refuse?.(cancelled));
    const calls = serve(tipRequest);
    open();
    await confirmTip();
    wc.approve();
    await waitFor(() => expect(send).toHaveBeenCalledWith("eth_signTypedData_v4", expect.any(Array)));
    fireEvent.click(screen.getByRole("button", { name: "Cancel WalletConnect" }));
    const confirm = await screen.findByRole("button", { name: /Confirm/ });
    await waitFor(() => expect((confirm as HTMLButtonElement).disabled).toBe(false));
    expect(relayerPosts(calls)).toHaveLength(0);
    expect(calls.some((c) => c.url.endsWith("/outcome"))).toBe(false);
    expect(wc.close).toHaveBeenCalledTimes(1);
  });

  it("sends nothing when Cancel is clicked just as the phone's signature comes in", async () => {
    let sign!: (signature: string) => void;
    const send = vi.fn(() => new Promise<unknown>((resolve) => (sign = resolve)));
    const wc = pairing(send);
    const calls = serve(tipRequest, async () => new Response(JSON.stringify({ ok: true, txHash: TX_HASH })));
    open();
    await confirmTip();
    wc.approve();
    await waitFor(() => expect(send).toHaveBeenCalled());
    const cancel = screen.getByRole("button", { name: "Cancel WalletConnect" });
    // The answer is in, and the click lands before the page has moved on with it.
    sign(RELAY_SIGNATURE);
    fireEvent.click(cancel);
    const confirm = await screen.findByRole("button", { name: /Confirm/ });
    await waitFor(() => expect((confirm as HTMLButtonElement).disabled).toBe(false));
    expect(relayerPosts(calls)).toHaveLength(0);
    expect(calls.some((c) => c.url.endsWith("/outcome"))).toBe(false);
  });

  it("takes Cancel away once the phone signed, and delivers the tip the relayer sent", async () => {
    const wc = pairing(vi.fn(async () => RELAY_SIGNATURE));
    const held = heldRelayer();
    const calls = serve(tipRequest, held.relayer);
    open();
    await confirmTip();
    wc.approve();
    await waitFor(() => expect(relayerPosts(calls)).toHaveLength(1));
    // The signed tip is with the relayer and may land: nothing is left to cancel.
    expect(screen.queryByRole("button", { name: "Cancel WalletConnect" })).toBeNull();
    held.answer(new Response(JSON.stringify({ ok: true, txHash: TX_HASH })));
    expect(await screen.findByText(/tip sent to/)).toBeTruthy();
    await waitFor(() => expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toEqual({ sender: ACCOUNT, result: TX_HASH }));
    expect(wc.cancel).not.toHaveBeenCalled();
    expect(wc.close).toHaveBeenCalledTimes(1);
    // The app has been told: the record stays as the request's marker, delivered, until the request expires.
    await waitFor(() => expect(submission()).toMatchObject({ outcome: { result: TX_HASH }, delivered: true }));
  });

  it("still delivers the relayed tip when the page is left while the relayer answers", async () => {
    const wc = pairing(vi.fn(async () => RELAY_SIGNATURE));
    const held = heldRelayer();
    const calls = serve(tipRequest, held.relayer);
    const view = open();
    await confirmTip();
    wc.approve();
    await waitFor(() => expect(relayerPosts(calls)).toHaveLength(1));
    view.unmount();
    held.answer(new Response(JSON.stringify({ ok: true, txHash: TX_HASH })));
    await waitFor(() => expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toEqual({ sender: ACCOUNT, result: TX_HASH }));
    expect(wc.cancel).not.toHaveBeenCalled();
    expect(wc.close).toHaveBeenCalledTimes(1);
  });

  it("says it can't tell whether the tip went through when the relayer's answer is lost, and offers no second approval", async () => {
    const wc = pairing(vi.fn(async () => RELAY_SIGNATURE));
    const held = heldRelayer();
    const calls = serve(tipRequest, held.relayer);
    open();
    await confirmTip();
    wc.approve();
    await waitFor(() => expect(relayerPosts(calls)).toHaveLength(1));
    held.lose(new TypeError("Failed to fetch"));
    expect(await screen.findByText("We couldn't confirm the tip was sent")).toBeTruthy();
    expect(screen.getByText(/may still go through/)).toBeTruthy();
    expect(screen.queryByRole("button", { name: /Confirm|Approve/ })).toBeNull();
    // The app is told the outcome is unknown, which also answers the request: the link offers nothing to approve again.
    await waitFor(() =>
      expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toMatchObject({
        sender: ACCOUNT,
        error: { message: expect.stringMatching(/may still go through/) },
      }),
    );
    expect(relayerPosts(calls)).toHaveLength(1);
    expect(wc.close).toHaveBeenCalledTimes(1);
  });

  /** The outcome endpoint: down until `up` is set. */
  function authServer() {
    const state = { up: false };
    const outcome = async () =>
      state.up ? new Response("{}", { status: 200 }) : new Response(JSON.stringify({ error: "unavailable" }), { status: 503 });
    return { state, outcome };
  }

  it("offers no second approval on a reload when neither the relayer's answer nor the outcome report got through", async () => {
    const wc = pairing(vi.fn(async () => RELAY_SIGNATURE));
    const server = authServer();
    const calls = serve(tipRequest, async () => Promise.reject(new TypeError("Failed to fetch")), server.outcome);
    const view = open();
    await confirmTip();
    wc.approve();
    expect(await screen.findByText("We couldn't confirm the tip was sent")).toBeTruthy();
    // The app couldn't be told either, so the request is still pending on the server.
    expect(await screen.findByRole("button", { name: "Tell the app again" })).toBeTruthy();
    view.unmount();
    reload();

    // The same request, reloaded while it is still pending: the page knows this browser submitted it.
    open();
    expect(await screen.findByText("We couldn't confirm the tip was sent")).toBeTruthy();
    expect(await screen.findByRole("button", { name: "Tell the app again" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: /Confirm|Approve/ })).toBeNull();
    expect(walletConnect.pairWalletConnectForApproval).toHaveBeenCalledTimes(1);
    expect(wc.send).toHaveBeenCalledTimes(1);
    expect(relayerPosts(calls)).toHaveLength(1);

    // Only the outcome is delivered again, once the server takes it.
    server.state.up = true;
    fireEvent.click(screen.getByRole("button", { name: "Tell the app again" }));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Tell the app again" })).toBeNull());
    const reports = calls.filter((c) => c.url.endsWith("/outcome"));
    expect(reports).toHaveLength(3);
    expect(reports.at(-1)?.body).toMatchObject({ sender: ACCOUNT, error: { message: expect.stringMatching(/may still go through/) } });
    expect(relayerPosts(calls)).toHaveLength(1);
    expect(wc.send).toHaveBeenCalledTimes(1);
    expect(submission()).toMatchObject({ outcome: { error: { code: 999 } }, delivered: true });
  });

  it("delivers a relayed tip's hash after a reload when its outcome report failed, without relaying it again", async () => {
    const wc = pairing(vi.fn(async () => RELAY_SIGNATURE));
    const server = authServer();
    const calls = serve(tipRequest, async () => new Response(JSON.stringify({ ok: true, txHash: TX_HASH })), server.outcome);
    const view = open();
    await confirmTip();
    wc.approve();
    expect(await screen.findByText(/tip sent to/)).toBeTruthy();
    expect(await screen.findByRole("button", { name: "Tell the app again" })).toBeTruthy();
    view.unmount();
    reload();

    server.state.up = true;
    open();
    expect(await screen.findByText(/tip sent to/)).toBeTruthy();
    await waitFor(() =>
      expect(calls.filter((c) => c.url.endsWith("/outcome")).at(-1)?.body).toEqual({ sender: ACCOUNT, result: TX_HASH }),
    );
    expect(screen.queryByRole("button", { name: /Confirm|Approve/ })).toBeNull();
    expect(walletConnect.pairWalletConnectForApproval).toHaveBeenCalledTimes(1);
    expect(wc.send).toHaveBeenCalledTimes(1);
    expect(relayerPosts(calls)).toHaveLength(1);
    await waitFor(() => expect(submission()).toMatchObject({ outcome: { result: TX_HASH }, delivered: true }));
  });

  it("relays nothing when the phone signs after the request expired, and shows it expired", async () => {
    let sign!: (signature: string) => void;
    const send = vi.fn(() => new Promise<unknown>((resolve) => (sign = resolve)));
    const wc = pairing(send);
    const calls = serve(tipRequest, async () => new Response(JSON.stringify({ ok: true, txHash: TX_HASH })));
    open();
    await confirmTip();
    wc.approve();
    await waitFor(() => expect(send).toHaveBeenCalledWith("eth_signTypedData_v4", expect.any(Array)));
    // The phone's prompt stays open past the request's two minutes.
    const now = Date.now.bind(Date);
    const clock = vi.spyOn(Date, "now").mockImplementation(() => now() + 121_000);
    onTestFinished(() => clock.mockRestore());
    sign(RELAY_SIGNATURE);
    expect(await screen.findByText("This request expired")).toBeTruthy();
    expect(relayerPosts(calls)).toHaveLength(0);
    expect(calls.some((c) => c.url.endsWith("/outcome"))).toBe(false);
    expect(submissionRecords()).toEqual([]);
    expect(wc.close).toHaveBeenCalledTimes(1);
  });

  it("relays nothing when this browser can't keep a record of the submission first", async () => {
    const setItem = Storage.prototype.setItem;
    const spy = vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, key: string, value: string) {
      if (key.startsWith(SUBMISSION_PREFIX)) throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
      setItem.call(this, key, value);
    });
    onTestFinished(() => spy.mockRestore());
    const wc = pairing(vi.fn(async () => RELAY_SIGNATURE));
    const calls = serve(tipRequest, async () => new Response(JSON.stringify({ ok: true, txHash: TX_HASH })));
    open();
    await confirmTip();
    wc.approve();
    expect(await screen.findByText("The request couldn't be completed")).toBeTruthy();
    expect(screen.getByText(/the app wasn't told and nothing was sent/)).toBeTruthy();
    expect(relayerPosts(calls)).toHaveLength(0);
    // Nothing could hold back another page's claim on the request either, so the app isn't told: the request stays open.
    await new Promise((done) => setTimeout(done, 50));
    expect(calls.some((c) => c.url.endsWith("/outcome"))).toBe(false);
    expect(submissionRecords()).toEqual([]);
  });

  it("reports a relayer's not_sent refusal as the request's answer, and a reload shows it rather than offer it again", async () => {
    const wc = pairing(vi.fn(async () => RELAY_SIGNATURE));
    const notSent = { ok: false, not_sent: true, error: "invalid_transaction", message: "Transaction failed: dropped", code: "expectation_failed" };
    const calls = serve(tipRequest, async () => new Response(JSON.stringify(notSent), { status: 400 }));
    const view = open();
    await confirmTip();
    wc.approve();
    expect(await screen.findByText("The request couldn't be completed")).toBeTruthy();
    await waitFor(() =>
      expect(calls.find((c) => c.url.endsWith("/outcome"))?.body).toMatchObject({
        sender: ACCOUNT,
        error: { message: "Transaction failed: dropped" },
      }),
    );
    await waitFor(() => expect(submission()).toMatchObject({ ending: "failed", delivered: true }));
    view.unmount();
    reload();
    // The app has its answer, though the server still shows the request until the app reads it: a reload shows the
    // refusal, and offers nothing to approve that the server would then refuse to record.
    open();
    expect(await screen.findByText("Transaction failed: dropped")).toBeTruthy();
    expect(screen.queryByRole("button", { name: /Confirm|Approve/ })).toBeNull();
    expect(calls.filter((c) => c.url.endsWith("/outcome"))).toHaveLength(1);
    expect(relayerPosts(calls)).toHaveLength(1);
  });
});

const SUBMISSION_PREFIX = "dcl:auth:relayed-call:";

/** The page is reloaded: a new document, which holds no owner of the request and none of its locks. */
function reload() {
  forgetSubmissionOwners();
}

/** What this browser keeps of the request's relayed submission, if anything. */
function submission(): unknown {
  const raw = localStorage.getItem(`${SUBMISSION_PREFIX}v1:${REQUEST_ID}`);
  return raw === null ? null : (JSON.parse(raw) as unknown);
}

/** The relayed submissions this browser still keeps. */
function submissionRecords(): string[] {
  const keys: string[] = [];
  for (let i = 0; i < localStorage.length; i++) {
    const key = localStorage.key(i);
    if (key?.startsWith(SUBMISSION_PREFIX)) keys.push(key);
  }
  return keys;
}

// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createRoutesStub, type LoaderFunction } from "react-router";
import { stringToHex } from "viem";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { setIdentity } from "@/data/lib/auth/session";
import { recordSignIn } from "@/data/lib/auth/signin-kind";
import { THIRDWEB_SESSION_KEY } from "@/data/lib/auth/thirdweb";

import { getDeepLinkTarget } from "../lib/auth-deeplink";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
});

vi.mock("@/data/lib/auth/context", () => ({ useAuth: () => ({ disconnect: vi.fn(async () => {}) }) }));

import AuthRequestRoute from "./auth.requests.$id";

const REQUEST_ID = "123e4567-e89b-42d3-a456-426614174000";
const ACCOUNT = "0x1234567890abcdef1234567890abcdef12345678";
const MESSAGE = "Tip 10 MANA to Moira";
const SIGNATURE = `0x${"ab".repeat(65)}`;

type Call = { url: string; method: string; body: unknown };

function serve(request: { method: string; params: unknown[] }) {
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
        return json({ expiration: new Date(Date.now() + 120_000).toISOString(), code: 7, sender: ACCOUNT, ...request });
      }
      if (url.endsWith("/validation")) return json({ requiresValidation: false });
      if (url.endsWith("/outcome")) return json({});
      if (url.endsWith("/internal/thirdweb-sign")) return json({ signature: SIGNATURE });
      // Decentraland's RPC: no address here is a collection a factory deployed.
      if (url === "/rpc/polygon") {
        const rpc = body as { id: number };
        return json({ jsonrpc: "2.0", id: rpc.id, result: `0x${"0".repeat(64)}` });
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

async function approve() {
  const effects = await screen.findByRole("checkbox", { name: /I take full responsibility/ });
  fireEvent.click(effects);
  const button = screen.getByRole("button", { name: "Approve" });
  await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false));
  fireEvent.click(button);
}

beforeEach(() => {
  localStorage.clear();
  setIdentity(null);
  delete (window as { ethereum?: unknown }).ethereum;
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe("an email account approves in the page, with no browser wallet", () => {
  it("signs a readable message through the in-app signer and records the outcome", async () => {
    signInWithEmail();
    const calls = serve({ method: "personal_sign", params: [stringToHex(MESSAGE), ACCOUNT] });
    open();
    expect(await screen.findByRole("button", { name: "Approve" })).toBeTruthy();
    expect(screen.queryByText(/No wallet detected/)).toBeNull();

    await approve();
    expect(await screen.findByText("Approved")).toBeTruthy();
    const sign = calls.find((c) => c.url.endsWith("/internal/thirdweb-sign"));
    expect(sign?.body).toMatchObject({ kind: "message", token: "tw-session-token", from: ACCOUNT, message: MESSAGE });
    const outcome = calls.find((c) => c.url.endsWith("/outcome"));
    expect(outcome?.body).toEqual({ sender: ACCOUNT, result: SIGNATURE });
  });

  it("refuses a transaction it can't send, and tells the app instead of leaving it waiting", async () => {
    signInWithEmail();
    const calls = serve({
      method: "eth_sendTransaction",
      params: [{ from: ACCOUNT, to: "0xfef5c99885c3036e591b6e6db52482891834a5f4", value: "0x1", data: "0x" }],
    });
    open();
    await approve();
    expect(await screen.findByText(/can.t send this transaction from here/)).toBeTruthy();
    expect(calls.some((c) => c.url.endsWith("/internal/thirdweb-sign"))).toBe(false);
    const outcome = calls.find((c) => c.url.endsWith("/outcome"));
    expect(outcome?.body).toMatchObject({ sender: ACCOUNT, error: { code: 4200 } });
  });
});

describe("the session that authorized a page-signed approval", () => {
  const changes: [string, () => void][] = [
    ["the site signs out (another tab)", () => setIdentity(null)],
    ["the in-app session ends", () => localStorage.removeItem(THIRDWEB_SESSION_KEY)],
  ];

  for (const [what, change] of changes) {
    it(`must still hold when the signature is made: ${what} during the validation wait signs nothing`, async () => {
      signInWithEmail();
      let releaseValidation: () => void = () => {};
      let validations = 0;
      const calls: Call[] = [];
      vi.stubGlobal(
        "fetch",
        vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
          const url = String(input);
          const body = typeof init?.body === "string" ? (JSON.parse(init.body) as unknown) : null;
          calls.push({ url, method: init?.method ?? "GET", body });
          const json = (value: unknown) =>
            new Response(JSON.stringify(value), { status: 200, headers: { "content-type": "application/json" } });
          if (url.endsWith(`/v2/requests/${REQUEST_ID}`)) {
            return json({
              expiration: new Date(Date.now() + 120_000).toISOString(),
              code: 7,
              sender: ACCOUNT,
              method: "personal_sign",
              params: [stringToHex(MESSAGE), ACCOUNT],
            });
          }
          if (url.endsWith("/validation")) {
            validations += 1;
            // The second check, made at approval time, waits until the test lets it answer.
            if (validations > 1) await new Promise<void>((resolve) => (releaseValidation = resolve));
            return json({ requiresValidation: true });
          }
          if (url.endsWith("/outcome")) return json({});
          if (url.endsWith("/internal/thirdweb-sign")) return json({ signature: SIGNATURE });
          return json({ error: "unexpected" });
        }),
      );
      open();
      fireEvent.click(await screen.findByRole("checkbox", { name: /matches the one shown on my device/ }));
      await approve();
      await waitFor(() => expect(validations).toBe(2));

      change();
      releaseValidation();

      expect(await screen.findByText(/changed before signing/)).toBeTruthy();
      expect(calls.some((c) => c.url.endsWith("/internal/thirdweb-sign"))).toBe(false);
      const outcome = calls.find((c) => c.url.endsWith("/outcome"));
      expect(outcome?.body).toMatchObject({ sender: ACCOUNT, error: { code: 4100 } });
      expect((outcome?.body as { result?: unknown }).result).toBeUndefined();
    });
  }
});

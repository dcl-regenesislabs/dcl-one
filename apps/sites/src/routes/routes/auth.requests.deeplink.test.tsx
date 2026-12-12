// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createRoutesStub, type LoaderFunction } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { getIdentity, setIdentity } from "@/data/lib/auth/session";
import { recordSignIn, type SignInKind } from "@/data/lib/auth/signin-kind";
import type { AuthIdentity } from "@/data/lib/auth/types";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
});

const auth = vi.hoisted(() => ({ disconnect: vi.fn(async () => {}) }));
vi.mock("@/data/lib/auth/context", () => ({ useAuth: () => auth }));
const handoff = vi.hoisted(() => ({ post: vi.fn() }));
vi.mock("@/data/lib/auth/deeplink-identity", async (original) => ({
  ...(await original<typeof import("@/data/lib/auth/deeplink-identity")>()),
  postIdentityHandoff: handoff.post,
}));
const frame = vi.hoisted(() => ({ framed: false }));
vi.mock("../lib/auth-framing", async (original) => ({
  ...(await original<typeof import("../lib/auth-framing")>()),
  isFramed: () => frame.framed,
}));
const attribute = vi.hoisted(() => vi.fn(async () => true));
vi.mock("@/data/lib/catalyst/social/referrals", async (original) => ({
  ...(await original<typeof import("@/data/lib/catalyst/social/referrals")>()),
  attributeInvitedSignIn: attribute,
}));

import { storeReferrer } from "@/core/lib/referrer";

import {
  getAuthRequestId,
  getDeepLinkTarget,
  isBridgeOnlyEnabled,
  isDeepLinkFlowEnabled,
  isValidUuidV4,
} from "../lib/auth-deeplink";

import AuthRequestRoute from "./auth.requests.$id";

const REQUEST_ID = "123e4567-e89b-42d3-a456-426614174000";
const SIGNER = "0x1234567890abcdef1234567890abcdef12345678";
const DAY = 24 * 60 * 60 * 1000;
const replace = vi.fn();

function session(lifetimeMs: number, ephemeral = "0x2222222222222222222222222222222222222222"): AuthIdentity {
  return {
    signer: SIGNER,
    ephemeral: { address: ephemeral, privateKey: `0x${"11".repeat(32)}` },
    expiration: new Date(Date.now() + lifetimeMs).toISOString(),
    authChain: [{ type: "SIGNER", payload: SIGNER, signature: "" }],
  };
}

function signIn(identity: AuthIdentity, kind: SignInKind) {
  setIdentity(identity);
  recordSignIn(identity.signer, kind);
}

async function open(query: string) {
  const path = `/auth/requests/${REQUEST_ID}?${query}`;
  vi.stubGlobal("location", {
    href: `http://localhost${path}`,
    origin: "http://localhost",
    host: "localhost",
    pathname: `/auth/requests/${REQUEST_ID}`,
    search: `?${query}`,
    hash: "",
    replace,
    reload: vi.fn(),
  });
  // What the route's loader returns for this URL (the browser build of the route module, which jsdom loads, has no
  // loader), handed over as the router's first data.
  const params = new URLSearchParams(query);
  const loaded = {
    id: REQUEST_ID,
    valid: true,
    host: "localhost",
    loginMethod: params.get("loginMethod") ?? "",
    isDeepLink: isDeepLinkFlowEnabled(params),
    deepLinkIdValid: isValidUuidV4(REQUEST_ID),
    bridgeOnly: isBridgeOnlyEnabled(params),
    authRequestId: getAuthRequestId(params),
    authApiUrl: "/auth-api",
    target: getDeepLinkTarget(params),
  };
  const Stub = createRoutesStub([
    { id: "request", path: "/auth/requests/:id", Component: AuthRequestRoute, loader: (() => loaded) as LoaderFunction },
  ]);
  return render(<Stub initialEntries={[path]} hydrationData={{ loaderData: { request: loaded } }} />);
}

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  setIdentity(null);
  frame.framed = false;
  handoff.post.mockResolvedValue({ identityId: "9b2c1a1e-4c3d-4f5e-8a6b-7c8d9e0f1a2b", expiration: "" });
  auth.disconnect.mockImplementation(async () => setIdentity(null));
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
  vi.useRealTimers();
});

describe("a deep-link sign-in never signs anyone out on its own", () => {
  it("sends a visitor without a session to sign in, with the app's method and nothing signed out", async () => {
    await open("loginMethod=METAMASK&flow=deeplink");
    await waitFor(() => expect(replace).toHaveBeenCalledTimes(1));
    const target = new URL(replace.mock.calls[0]![0] as string, "http://localhost");
    expect(target.pathname).toBe("/auth/login");
    expect(target.searchParams.get("loginMethod")).toBe("metamask");
    expect(target.searchParams.get("redirectTo")).toBe(`/auth/requests/${REQUEST_ID}?loginMethod=METAMASK&flow=deeplink`);
    expect(auth.disconnect).not.toHaveBeenCalled();
  });

  it("keeps a mismatched session on load, and signs it out only when the visitor switches to the app's method", async () => {
    signIn(session(7 * DAY), "managed");
    await open("loginMethod=METAMASK&flow=deeplink");
    const switchButton = await screen.findByRole("button", { name: "Sign in with MetaMask" });
    expect(screen.getByText("Decentraland asked you to sign in with MetaMask.")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Continue" })).toBeTruthy();
    expect(auth.disconnect).not.toHaveBeenCalled();
    expect(replace).not.toHaveBeenCalled();

    fireEvent.click(switchButton);
    await waitFor(() => expect(replace).toHaveBeenCalledTimes(1));
    expect(auth.disconnect).toHaveBeenCalledTimes(1);
    expect(new URL(replace.mock.calls[0]![0] as string, "http://localhost").searchParams.get("loginMethod")).toBe("metamask");
  });

  it("asks to renew a session with a day or less left instead of signing it out on load", async () => {
    signIn(session(60 * 60 * 1000), "web3");
    await open("flow=deeplink");
    const again = await screen.findByRole("button", { name: "Sign in again" });
    expect(screen.queryByRole("button", { name: "Continue" })).toBeNull();
    expect(auth.disconnect).not.toHaveBeenCalled();

    fireEvent.click(again);
    await waitFor(() => expect(replace).toHaveBeenCalledTimes(1));
    expect(auth.disconnect).toHaveBeenCalledTimes(1);
  });

  it("stays put, saying so, when the session survives the sign-out", async () => {
    signIn(session(7 * DAY), "web3");
    auth.disconnect.mockImplementation(async () => {});
    await open("flow=deeplink");
    fireEvent.click(await screen.findByRole("button", { name: "Use another account" }));
    expect(await screen.findByText(/couldn.t sign out of its current account/)).toBeTruthy();
    expect(replace).not.toHaveBeenCalled();
  });
});

describe("Continue hands over the session the visitor confirmed, as it is now", () => {
  it("posts the confirmed session once", async () => {
    const confirmed = session(7 * DAY);
    signIn(confirmed, "managed");
    await open("targetConfigId=alternative&flow=deeplink&bridgeOnly");
    fireEvent.click(await screen.findByRole("button", { name: "Continue" }));
    await screen.findByText("Sign-in successful");
    expect(handoff.post).toHaveBeenCalledTimes(1);
    expect(handoff.post.mock.calls[0]![0]).toEqual(getIdentity());
    expect(handoff.post.mock.calls[0]![0].ephemeral.address).toBe(confirmed.ephemeral.address);
  });

  it("asks again, and posts nothing, when the delegated key was replaced while the card was open", async () => {
    signIn(session(7 * DAY), "managed");
    await open("flow=deeplink");
    const continueButton = await screen.findByRole("button", { name: "Continue" });
    const replaced = session(7 * DAY, "0x3333333333333333333333333333333333333333");
    replaced.expiration = getIdentity()!.expiration;
    signIn(replaced, "managed");

    fireEvent.click(continueButton);
    const again = await screen.findByRole("button", { name: "Continue" });
    expect(handoff.post).not.toHaveBeenCalled();

    fireEvent.click(again);
    await screen.findByText("Sign-in successful");
    expect(handoff.post).toHaveBeenCalledTimes(1);
    expect(handoff.post.mock.calls[0]![0].ephemeral.address).toBe(replaced.ephemeral.address);
  });

  it("offers a renewal, and posts nothing, once the open card's session crosses the one-day line", async () => {
    signIn(session(DAY + 60_000), "managed");
    await open("flow=deeplink");
    const continueButton = await screen.findByRole("button", { name: "Continue" });
    const later = Date.now() + 2 * 60_000;
    vi.spyOn(Date, "now").mockReturnValue(later);

    fireEvent.click(continueButton);
    expect(await screen.findByRole("button", { name: "Sign in again" })).toBeTruthy();
    expect(handoff.post).not.toHaveBeenCalled();
  });

  it("attributes a stored invite referrer after handing off the desktop session", async () => {
    const inviter = "0xabcdef0123456789abcdef0123456789abcdef01";
    const active = session(7 * DAY);
    storeReferrer(inviter);
    signIn(active, "managed");
    await open("flow=deeplink");
    const continueButton = await screen.findByRole("button", { name: "Continue" });
    fireEvent.click(continueButton);
    await screen.findByText("Sign-in successful");
    expect(attribute).toHaveBeenCalledWith(active, inviter);
  });
});

describe("in another page's frame", () => {
  it("reads and posts nothing, and asks for a tab of its own", async () => {
    signIn(session(7 * DAY), "managed");
    frame.framed = true;
    await open("flow=deeplink");
    expect(await screen.findByText("Open this page in its own tab")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Continue" })).toBeNull();
    expect(replace).not.toHaveBeenCalled();
    expect(handoff.post).not.toHaveBeenCalled();
  });
});

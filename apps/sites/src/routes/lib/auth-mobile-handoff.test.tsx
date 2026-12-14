// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AuthIdentity } from "@/data/lib/auth/types";
import type { MobileSignIn } from "@/features/auth/mobile/mobile-flow";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
});

const post = vi.hoisted(() => vi.fn());
vi.mock("@/data/lib/auth/deeplink-identity", async (original) => ({
  ...(await original<typeof import("@/data/lib/auth/deeplink-identity")>()),
  postIdentityHandoff: post,
}));
const launch = vi.hoisted(() => vi.fn());
vi.mock("./auth-deeplink", async (original) => ({
  ...(await original<typeof import("./auth-deeplink")>()),
  launchDeepLink: launch,
}));
const attribute = vi.hoisted(() => vi.fn(async () => true));
vi.mock("@/data/lib/catalyst/social/referrals", async (original) => ({
  ...(await original<typeof import("@/data/lib/catalyst/social/referrals")>()),
  attributeInvitedSignIn: attribute,
}));

import { storeReferrer } from "@/core/lib/referrer";
import { MobileHandoff } from "./auth-mobile-handoff";

const REQUEST = "123e4567-e89b-42d3-a456-426614174000";
const IDENTITY_ID = "9b2c1a1e-4c3d-4f5e-8a6b-7c8d9e0f1a2b";
const SIGNER = "0x1234567890abcdef1234567890abcdef12345678";
const IDENTITY: AuthIdentity = {
  signer: SIGNER,
  ephemeral: { address: `0x${"c".repeat(40)}`, privateKey: `0x${"12".repeat(32)}` },
  expiration: new Date(Date.now() + 90 * 86_400_000).toISOString(),
  authChain: [{ type: "SIGNER", payload: SIGNER, signature: "" }],
};
const SIGN_IN = { authRequestId: REQUEST, userId: "user-1", sessionId: "session-1" };

function show({ signIn = SIGN_IN as MobileSignIn, strict = false, onStartOver = vi.fn(), onHandedOff = vi.fn() } = {}) {
  const view = (
    <MobileHandoff identity={IDENTITY} signIn={signIn} authApiUrl="/auth-api" onStartOver={onStartOver} onHandedOff={onHandedOff} />
  );
  render(strict ? <StrictMode>{view}</StrictMode> : view);
  return onStartOver;
}

function deferred() {
  let resolve!: (value: { identityId: string; expiration: string }) => void;
  const promise = new Promise<{ identityId: string; expiration: string }>((yes) => {
    resolve = yes;
  });
  return { promise, resolve };
}

async function confirm() {
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
  });
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "setTimeout", "clearTimeout"] });
  post.mockResolvedValue({ identityId: IDENTITY_ID, expiration: "" });
  launch.mockResolvedValue(true);
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.clearAllMocks();
  window.sessionStorage.clear();
  window.localStorage.clear();
});

describe("handing the mobile sign-in to the app", () => {
  it("opens the app on the environment of the site it's served from, with the app's request", async () => {
    const opened: Record<string, string> = {};
    for (const host of ["decentraland.org", "decentraland.zone"]) {
      vi.stubGlobal("location", { host, origin: `https://${host}`, href: `https://${host}/auth/mobile` });
      try {
        await act(async () => {
          show();
        });
        await confirm();
        await act(async () => {
          await vi.advanceTimersByTimeAsync(3_000);
        });
        opened[host] = launch.mock.lastCall?.[0] as string;
        expect(post).toHaveBeenLastCalledWith(IDENTITY, "/auth-api", expect.objectContaining({ authRequestId: REQUEST }));
      } finally {
        cleanup();
        vi.unstubAllGlobals();
      }
    }
    // Production carries no environment; zone names its own, so the app picks the session up there.
    expect(opened).toEqual({
      "decentraland.org": `decentraland://open?signin=${IDENTITY_ID}&authRequestId=${REQUEST}`,
      "decentraland.zone": `decentraland://open?signin=${IDENTITY_ID}&dclenv=zone&authRequestId=${REQUEST}`,
    });
  });

  it("titles each step as the page's heading, announces its progress and moves focus to the new step", async () => {
    const pending = deferred();
    post.mockReturnValueOnce(pending.promise);
    await act(async () => {
      show();
    });
    const first = screen.getByRole("heading", { level: 1 });
    expect(first.textContent).toBe("Sign in to the Decentraland Mobile App");
    // The page doesn't move focus on load.
    expect(document.activeElement).not.toBe(first);
    await confirm();
    expect(screen.getByRole("status").textContent).toBe("Getting your session ready for the Decentraland Mobile App.");
    await act(async () => {
      pending.resolve({ identityId: IDENTITY_ID, expiration: "" });
    });
    const next = screen.getByRole("heading", { level: 1 });
    expect(next.textContent).toBe("Sign In Successful");
    expect(document.activeElement).toBe(next);
    expect(screen.getByRole("status").textContent).toMatch(/in 3\.\.\./);
  });

  it("posts nothing until the player confirms the account, and can start over instead", async () => {
    let onStartOver = vi.fn();
    await act(async () => {
      onStartOver = show();
    });
    expect(screen.getByText(SIGNER)).toBeTruthy();
    expect(screen.getByText(/Continue only if you started this sign-in/)).toBeTruthy();
    expect(post).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Use another account" }));
    expect(onStartOver).toHaveBeenCalledTimes(1);
    expect(post).not.toHaveBeenCalled();
  });

  it("posts the session once, for the app's request, then opens the app on it once after the countdown", async () => {
    await act(async () => {
      show({ strict: true });
    });
    await confirm();
    expect(post).toHaveBeenCalledTimes(1);
    expect(post).toHaveBeenCalledWith(IDENTITY, "/auth-api", expect.objectContaining({ isMobile: true, authRequestId: REQUEST }));
    expect(screen.getByText("Sign In Successful")).toBeTruthy();
    expect(screen.getByText(/in 3\.\.\./)).toBeTruthy();
    expect(launch).not.toHaveBeenCalled();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(3000);
    });
    expect(launch).toHaveBeenCalledTimes(1);
    expect(launch).toHaveBeenCalledWith(`decentraland://open?signin=${IDENTITY_ID}&authRequestId=${REQUEST}`);
    // The countdown sits at zero and the page keeps rendering: the app is not opened again on its own.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5000);
    });
    expect(launch).toHaveBeenCalledTimes(1);
  });

  it("still signs in an app that sent no request id, with a bare link, as older app versions expect", async () => {
    await act(async () => {
      show({ signIn: { authRequestId: null, userId: null, sessionId: null } });
    });
    await confirm();
    expect(post.mock.calls[0]![2]).toMatchObject({ isMobile: true, authRequestId: undefined });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(3000);
    });
    expect(launch).toHaveBeenCalledWith(`decentraland://open?signin=${IDENTITY_ID}`);
  });

  it("says the app couldn't be opened, and tries again or starts the sign-in over", async () => {
    launch.mockResolvedValueOnce(false);
    let onStartOver = vi.fn();
    await act(async () => {
      onStartOver = show();
    });
    await confirm();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(3000);
    });
    expect(screen.getByText("Could not open Decentraland Mobile App")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(3000);
    });
    expect(launch).toHaveBeenCalledTimes(2);
    expect(post).toHaveBeenCalledTimes(1);

    launch.mockResolvedValueOnce(false);
    fireEvent.click(screen.getByRole("button", { name: /Return to/ }));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    fireEvent.click(screen.getByRole("button", { name: "Sign in again" }));
    expect(onStartOver).toHaveBeenCalledTimes(1);
  });

  it("shows a failed post with Try again, which posts again", async () => {
    post.mockRejectedValueOnce(new Error("Failed to create identity"));
    await act(async () => {
      show();
    });
    await confirm();
    expect(screen.getByRole("alert").textContent).toBe("Failed to create identity");
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    });
    expect(post).toHaveBeenCalledTimes(2);
    expect(screen.getByText("Sign In Successful")).toBeTruthy();
  });

  it("counts the sign-in's success once the app has the session: not on a failed post, once after a retry", async () => {
    const onHandedOff = vi.fn();
    post.mockRejectedValueOnce(new Error("Failed to create identity"));
    await act(async () => {
      show({ onHandedOff });
    });
    expect(onHandedOff).not.toHaveBeenCalled();
    await confirm();
    expect(onHandedOff).not.toHaveBeenCalled();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    });
    expect(onHandedOff).toHaveBeenCalledTimes(1);
    // Opening the app again, or its countdown, counts nothing more.
    await act(async () => {
      vi.advanceTimersByTime(10_000);
    });
    expect(onHandedOff).toHaveBeenCalledTimes(1);
  });

  it("attributes a stored invite referrer after handing off the mobile session", async () => {
    const inviter = "0xabcdef0123456789abcdef0123456789abcdef01";
    storeReferrer(inviter);
    await act(async () => {
      show();
    });
    await confirm();
    expect(attribute).toHaveBeenCalledWith(IDENTITY, inviter);
  });
});

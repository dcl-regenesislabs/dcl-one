// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { setIdentity } from "@/data/lib/auth/session";

vi.hoisted(() => {
  // The resend test calls the clock's `use*` helpers, which React Refresh's transform signs like hooks.
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshReg$: () => {},
    $RefreshSig$: () => (type: unknown) => type,
  });
});

const auth = vi.hoisted(() => ({
  inAppAvailable: true,
  startEmailSignIn: vi.fn(async (_email: string) => {}),
  verifyEmailSignIn: vi.fn(async (_email: string, _code: string) => ({ signer: "0xabc" }) as unknown),
  connectWalletConnect: vi.fn(),
}));
vi.mock("@/data/lib/auth/context", () => ({ useAuth: () => auth }));
const magic = vi.hoisted(() => ({ start: vi.fn(async () => {}) }));
vi.mock("./magic", async (original) => ({ ...(await original<typeof import("./magic")>()), startMagicSignIn: magic.start }));
const tracker = vi.hoisted(() => ({
  loginClick: vi.fn(),
  loginSuccess: vi.fn(),
  loginError: vi.fn(),
  otpVerified: vi.fn(),
  otpFailed: vi.fn(),
  otpResent: vi.fn(),
}));
vi.mock("../telemetry", () => ({ useAuthTracker: () => tracker }));

import LoginPage from "./LoginPage";

const SIGNER = "0x4e9c4a2502fdf71e93ed8ed6ca9ddbd891d6f295";

function installWallet(answer: (req: { method: string }) => unknown) {
  (window as { ethereum?: unknown }).ethereum = { isMetaMask: true, request: vi.fn(async (req: { method: string }) => answer(req)) };
}

beforeEach(() => {
  vi.stubGlobal("location", {
    href: "http://localhost:3000/auth/login",
    origin: "http://localhost:3000",
    pathname: "/auth/login",
    search: "",
    hash: "",
    assign: vi.fn(),
    replace: vi.fn(),
  });
  localStorage.clear();
  setIdentity(null);
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
  delete (window as { ethereum?: unknown }).ethereum;
});

async function sendCode() {
  fireEvent.change(screen.getByPlaceholderText("Enter Your Email"), { target: { value: "jane.doe@example.com" } });
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "NEXT" }));
  });
}

async function typeCode(code = "123456") {
  await act(async () => {
    fireEvent.paste(screen.getByTestId("otp-input-0"), { clipboardData: { getData: () => code } });
  });
}

describe("the sign-in page's events", () => {
  it("an email sign-in: the click, the verified code and the success, with no e-mail", async () => {
    render(<LoginPage redirectTo="/" layoutVariant="two-options" magicApiKey="pk_example123" />);
    await sendCode();
    expect(tracker.loginClick).toHaveBeenCalledWith("email", "web2");
    await typeCode();
    expect(tracker.otpVerified).toHaveBeenCalledTimes(1);
    // On the website the click carries the method, as upstream's success does without it.
    expect(tracker.loginSuccess).toHaveBeenCalledWith("0xabc", "web2");
    expect(tracker.loginClick.mock.invocationCallOrder[0]).toBeLessThan(tracker.otpVerified.mock.invocationCallOrder[0]);
    expect(tracker.otpVerified.mock.invocationCallOrder[0]).toBeLessThan(tracker.loginSuccess.mock.invocationCallOrder[0]);
    for (const call of Object.values(tracker).flatMap((spy) => spy.mock.calls)) {
      expect(JSON.stringify(call)).not.toContain("jane.doe@example.com");
    }
  });

  it("a refused code is an OTP failure, and no success", async () => {
    const refused = new Error("The code is wrong");
    auth.verifyEmailSignIn.mockRejectedValueOnce(refused);
    render(<LoginPage redirectTo="/" layoutVariant="two-options" magicApiKey="pk_example123" />);
    await sendCode();
    await typeCode();
    // The tracker gets the failure itself and sends only its category (telemetry.test.ts).
    expect(tracker.otpFailed).toHaveBeenCalledWith(refused);
    expect(tracker.loginSuccess).not.toHaveBeenCalled();
  });

  it("counts a resend once the new code is on its way, and not a refused one", async () => {
    // The modal's 90-second resend cooldown ticks on timeouts this test drives.
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      render(<LoginPage redirectTo="/" layoutVariant="two-options" magicApiKey="pk_example123" />);
      await sendCode();
      const waitOutCooldown = async () => {
        for (let second = 0; second < 91; second += 1) {
          await act(async () => {
            vi.advanceTimersByTime(1_000);
          });
        }
      };
      const resend = () => screen.getByRole("button", { name: /resend/i });
      await waitOutCooldown();
      let finishResend!: () => void;
      auth.startEmailSignIn.mockImplementationOnce(() => new Promise<void>((resolve) => (finishResend = resolve)));
      await act(async () => {
        fireEvent.click(resend());
      });
      expect(auth.startEmailSignIn).toHaveBeenCalledTimes(2);
      expect(tracker.otpResent).not.toHaveBeenCalled();
      await act(async () => finishResend());
      expect(tracker.otpResent).toHaveBeenCalledTimes(1);

      await waitOutCooldown();
      auth.startEmailSignIn.mockRejectedValueOnce(new Error("Too many requests for jane.doe@example.com"));
      await act(async () => {
        fireEvent.click(resend());
      });
      expect(auth.startEmailSignIn).toHaveBeenCalledTimes(3);
      expect(tracker.otpResent).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("a browser wallet sign-in: the click, then the success", async () => {
    let accounts: string[] = [];
    installWallet((req) => {
      if (req.method === "eth_accounts") return accounts;
      if (req.method === "eth_requestAccounts") return (accounts = [SIGNER]);
      if (req.method === "personal_sign") return `0x${"11".repeat(65)}`;
      return null;
    });
    render(<LoginPage redirectTo="/" layoutVariant="two-options" magicApiKey="pk_example123" />);
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Continue with MetaMask" }));
    });
    expect(tracker.loginClick).toHaveBeenCalledWith("metamask", "web3");
    expect(tracker.loginSuccess).toHaveBeenCalledWith(SIGNER, "web3");
    expect(tracker.loginClick.mock.invocationCallOrder[0]).toBeLessThan(tracker.loginSuccess.mock.invocationCallOrder[0]);
  });

  it("a wallet that fails is a Login Error, handed the failure to categorize", async () => {
    installWallet((req) => {
      if (req.method === "eth_accounts") return [];
      throw new Error("window.ethereum.enable is not a function");
    });
    render(<LoginPage redirectTo="/" layoutVariant="two-options" magicApiKey="pk_example123" />);
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Continue with MetaMask" }));
    });
    expect(tracker.loginError).toHaveBeenCalledWith(expect.objectContaining({ message: "window.ethereum.enable is not a function" }), "Browser wallet sign-in");
    expect(tracker.loginSuccess).not.toHaveBeenCalled();
  });

  it("in the mobile app's sign-in, leaves the success to the handoff and hands over how the session was made", async () => {
    const onSignedIn = vi.fn();
    render(
      <LoginPage
        redirectTo="/auth/mobile"
        layoutVariant="two-options"
        magicApiKey="pk_example123"
        handoff={{ mobile: { authRequestId: null, userId: null, sessionId: null }, sessionMs: 1_000, testAuth: null, onSignedIn }}
      />,
    );
    await sendCode();
    await typeCode();
    expect(tracker.loginSuccess).not.toHaveBeenCalled();
    expect(onSignedIn).toHaveBeenCalledWith(expect.objectContaining({ signer: "0xabc" }), { type: "web2", method: "email" });
  });

  it("a social sign-in's click is web2", async () => {
    render(<LoginPage redirectTo="/" layoutVariant="two-options" magicApiKey="pk_example123" />);
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: /Google/ }));
    });
    expect(tracker.loginClick).toHaveBeenCalledWith("google", "web2");
    expect(magic.start).toHaveBeenCalled();
  });
});

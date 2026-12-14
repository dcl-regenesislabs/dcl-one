// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { hydrateRoot } from "react-dom/client";
import { renderToString } from "react-dom/server";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { beginShellBrowserSignIn } from "@/data/lib/auth/native-shell";
import { getIdentity, setBrowserWalletIdentity, setIdentity, suspendWalletIdentity } from "@/data/lib/auth/session";
import type { AuthIdentity } from "@/data/lib/auth/types";

import { EmailLoginModal } from "./LoginModals";
import LoginPage from "./LoginPage";
import type { ConnectionOption } from "./options";
import { signInKindFor } from "@/data/lib/auth/signin-kind";
import { dclLogoUrl as sitesLogo } from "@dcl/one-ui";

vi.hoisted(() => {
  // The refresh stubs too: a test that fakes timers names `vi.useFakeTimers`, which the React plugin reads as a hook.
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
vi.mock("@/data/lib/auth/native-shell", async (original) => ({
  ...(await original<typeof import("@/data/lib/auth/native-shell")>()),
  beginShellBrowserSignIn: vi.fn(),
}));
const magic = vi.hoisted(() => ({ start: vi.fn(async (_key: string, _option: string, _returnTo: string) => {}) }));
vi.mock("./magic", async (original) => ({
  ...(await original<typeof import("./magic")>()),
  startMagicSignIn: magic.start,
}));
const attribute = vi.hoisted(() => vi.fn(async () => true));
vi.mock("@/data/lib/catalyst/social/referrals", async (original) => ({
  ...(await original<typeof import("@/data/lib/catalyst/social/referrals")>()),
  attributeInvitedSignIn: attribute,
}));

const SIGNER = "0x4e9c4a2502fdf71e93ed8ed6ca9ddbd891d6f295";
const assign = vi.fn();
const replace = vi.fn();

type Request = { method: string; params?: unknown[] };
function installWallet(answer: (req: Request) => unknown) {
  const calls: string[] = [];
  (window as { ethereum?: unknown }).ethereum = {
    isMetaMask: true,
    request: vi.fn(async (req: Request) => {
      calls.push(req.method);
      return answer(req);
    }),
  };
  return calls;
}

const MAGIC_KEY = "pk_example123";

function page(
  redirectTo: string | null = "/shop/items?sortBy=newest",
  layoutVariant: string | null = "two-options",
  magicApiKey: string | null = MAGIC_KEY,
) {
  return render(<LoginPage redirectTo={redirectTo} layoutVariant={layoutVariant} magicApiKey={magicApiKey} />);
}

beforeEach(() => {
  vi.stubGlobal("location", {
    href: "http://localhost:3000/auth/login",
    origin: "http://localhost:3000",
    pathname: "/auth/login",
    search: "",
    hash: "",
    assign,
    replace,
  });
  localStorage.clear();
  sessionStorage.clear();
  setIdentity(null);
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
  delete (window as { ethereum?: unknown }).ethereum;
  delete (window as { __DCL_SHELL__?: unknown }).__DCL_SHELL__;
});

async function openCodeModal() {
  fireEvent.change(screen.getByPlaceholderText("Enter Your Email"), { target: { value: "jane.doe@example.com" } });
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "NEXT" }));
  });
}

async function waitForResend() {
  // Each tick schedules the next one. Allow one extra tick after the 90-second cooldown.
  for (let second = 0; second < 91; second++) {
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
  }
}

describe("the sign-in page", () => {
  it("shows the Decentraland logo, named, at 48px", () => {
    page();
    const logo = screen.getByRole("img", { name: "Decentraland" });
    expect([logo.getAttribute("width"), logo.getAttribute("height")]).toEqual(["48", "48"]);
    expect(logo.getAttribute("src")).toBe(sitesLogo);
  });

  it("sends a reader who is already signed in straight on", async () => {
    setIdentity({
      signer: SIGNER,
      ephemeral: { address: `0x${"c".repeat(40)}`, privateKey: `0x${"12".repeat(32)}` },
      expiration: new Date(Date.now() + 86_400_000).toISOString(),
      authChain: [],
    });
    await act(async () => {
      page("https://evil.example/x");
    });
    expect(replace).toHaveBeenCalledWith("/");
  });

  it("stays put for a reader whose session expired", async () => {
    setIdentity({
      signer: SIGNER,
      ephemeral: { address: `0x${"c".repeat(40)}`, privateKey: `0x${"12".repeat(32)}` },
      expiration: new Date(Date.now() - 1000).toISOString(),
      authChain: [],
    });
    await act(async () => {
      page();
    });
    expect(replace).not.toHaveBeenCalled();
  });

  it("takes a phone's autofilled code in one box, and words a network failure as one", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      let refuse: (err: unknown) => void = () => {};
      auth.verifyEmailSignIn.mockImplementationOnce(() => new Promise((_resolve, reject) => (refuse = reject)));
      page();
      await openCodeModal();
      expect(document.activeElement).toBe(screen.getByTestId("otp-input-0"));
      await act(async () => {
        fireEvent.change(screen.getByTestId("otp-input-0"), { target: { value: "654321" } });
      });
      const dialog = screen.getByRole("dialog");
      expect(document.activeElement).toBe(dialog);
      expect(fireEvent.keyDown(dialog, { key: "Tab" })).toBe(false);
      expect(fireEvent.keyDown(dialog, { key: "Tab", shiftKey: true })).toBe(false);
      await act(async () => refuse(new TypeError("Failed to fetch")));
      expect(auth.verifyEmailSignIn).toHaveBeenCalledWith("jane.doe@example.com", "654321", { expirationMs: 30 * 86_400_000, rethrow: true });
      expect(screen.getByRole("alert").textContent).toBe("Unable to connect. Please check your internet connection and try again.");
      expect(document.activeElement).toBe(screen.getByTestId("otp-input-5"));
      expect(screen.getByTestId("otp-input-5").hasAttribute("aria-invalid")).toBe(false);
      // Focus stays on the last box once pending timers run.
      await act(async () => {
        await vi.advanceTimersByTimeAsync(100);
      });
      expect(document.activeElement).toBe(screen.getByTestId("otp-input-5"));
    } finally {
      vi.useRealTimers();
    }
  });

  it("focuses the last box when verification throws before the busy state commits", async () => {
    const verify = () => {
      throw new Error("Incorrect code");
    };
    render(<EmailLoginModal email="jane.doe@example.com" verify={verify} resend={vi.fn()} onBack={vi.fn()} onClose={vi.fn()} />);
    const first = screen.getByLabelText("Digit 1 of 6");
    await act(async () => {
      fireEvent.paste(first, { clipboardData: { getData: () => "123456" } });
      // Move off the last box so the paste handler alone cannot satisfy the assertion.
      first.focus();
    });
    const alert = screen.getByRole("alert");
    expect(alert.textContent).toBe("Incorrect code");
    expect(document.activeElement).toBe(screen.getByLabelText("Digit 6 of 6"));
    for (const digit of within(screen.getByRole("dialog")).getAllByRole("textbox")) {
      expect(digit.getAttribute("aria-invalid")).toBe("true");
      expect(digit.getAttribute("aria-describedby")).toBe(alert.id);
    }
    fireEvent.change(first, { target: { value: "" } });
    expect(first.hasAttribute("aria-invalid")).toBe(false);
    expect(first.hasAttribute("aria-describedby")).toBe(false);
  });

  it("returns focus to the first box and describes a failed resend", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      page();
      await openCodeModal();
      await waitForResend();
      auth.startEmailSignIn.mockRejectedValueOnce(new Error("Cannot resend"));
      const resend = screen.getByRole("button", { name: /Resend Code/ });
      resend.focus();
      await act(async () => {
        fireEvent.click(resend);
      });
      const first = screen.getByLabelText("Digit 1 of 6");
      expect(document.activeElement).toBe(first);
      const alert = screen.getByRole("alert");
      expect(alert.textContent).toBe("Cannot resend");
      expect(first.getAttribute("aria-describedby")).toBe(alert.id);
      expect(first.hasAttribute("aria-invalid")).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  it("replaces a digit typed over a filled box rather than spilling it into the next", async () => {
    auth.verifyEmailSignIn.mockRejectedValueOnce(new Error("The code is wrong"));
    page();
    await openCodeModal();
    await act(async () => {
      fireEvent.paste(screen.getByTestId("otp-input-0"), { clipboardData: { getData: () => "111111" } });
    });
    await act(async () => {
      fireEvent.change(screen.getByTestId("otp-input-2"), { target: { value: "17" } });
    });
    expect(auth.verifyEmailSignIn).toHaveBeenLastCalledWith("jane.doe@example.com", "117111", { expirationMs: 30 * 86_400_000, rethrow: true });
  });

  it("shows the decorative 48px Decentraland logo in the wallet connection modal", async () => {
    installWallet((req) => {
      if (req.method === "eth_accounts") return [];
      throw new Error("window.ethereum.enable is not a function");
    });
    page();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Continue with MetaMask" }));
    });
    const logo = screen.getByTestId("connection-modal").querySelector("img");
    expect(logo!.getAttribute("alt")).toBe("");
    expect([logo!.getAttribute("width"), logo!.getAttribute("height")]).toEqual(["48", "48"]);
    expect(logo!.getAttribute("src")).toBe(sitesLogo);
  });

  it("moves focus into the wallet modal and keeps Tab inside it", async () => {
    installWallet((req) => {
      if (req.method === "eth_accounts") return [];
      throw new Error("window.ethereum.enable is not a function");
    });
    page();
    const opener = screen.getByRole("button", { name: "Continue with MetaMask" });
    opener.focus();
    await act(async () => {
      fireEvent.click(opener);
    });
    const close = screen.getByRole("button", { name: "close" });
    const tryAgain = screen.getByRole("button", { name: "Try Again" });
    expect(document.activeElement).toBe(close);
    tryAgain.focus();
    fireEvent.keyDown(tryAgain, { key: "Tab" });
    expect(document.activeElement).toBe(close);
    fireEvent.keyDown(close, { key: "Tab", shiftKey: true });
    expect(document.activeElement).toBe(tryAgain);
    fireEvent.click(close);
    expect(document.activeElement).toBe(opener);
  });

  it("lays out decentraland.org's live options: the email box, Google, and the rest behind More Options", () => {
    page();
    expect(screen.getByRole("heading", { name: "Log in or Sign up to Jump In" })).toBeTruthy();
    expect(screen.getByPlaceholderText("Enter Your Email")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Continue with Google" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Continue with MetaMask" })).toBeNull();
    expect(screen.queryByTestId("more-options")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "More Options" }));
    const grid = screen.getByTestId("more-options");
    expect(within(grid).getAllByRole("button").map((b) => b.getAttribute("aria-label"))).toEqual([
      "MetaMask",
      "Discord",
      "Apple",
      "X",
      "Coinbase",
      "WalletConnect",
    ]);
    // Without the extension MetaMask cannot be used.
    expect(within(grid).getByRole("button", { name: "MetaMask" }).getAttribute("aria-disabled")).toBe("true");
  });

  describe("when the browser has no MetaMask and a keyboard reaches its option", () => {
    it("should describe the option with the install tip while it has focus and close the tip on Escape", async () => {
      const user = userEvent.setup();
      page();
      await user.click(screen.getByRole("button", { name: "More Options" }));
      const metamask = screen.getByRole("button", { name: "MetaMask" });
      // The closed tip is not in the page, so a screen reader does not read it with the option.
      expect(screen.queryByText(/install the MetaMask Browser Extension/)).toBeNull();

      while (document.activeElement !== metamask && document.activeElement !== document.body) await user.tab();
      expect(document.activeElement).toBe(metamask);
      const description = () =>
        (metamask.getAttribute("aria-describedby") ?? "")
          .split(" ")
          .map((id) => document.getElementById(id)?.textContent ?? "")
          .join(" ");
      expect(description()).toMatch(/install the MetaMask Browser Extension/);

      await user.keyboard("{Escape}");
      expect(screen.queryByRole("tooltip")).toBeNull();
      expect(description()).not.toMatch(/install the MetaMask Browser Extension/);
    });

    it("should not describe an available option with its own name", async () => {
      const user = userEvent.setup();
      page();
      await user.click(screen.getByRole("button", { name: "More Options" }));
      const discord = screen.getByRole("button", { name: "Discord" });
      while (document.activeElement !== discord && document.activeElement !== document.body) await user.tab();
      expect(document.activeElement).toBe(discord);
      expect(screen.getByRole("tooltip").textContent).toBe("Discord");
      expect(discord.hasAttribute("aria-describedby")).toBe(false);
    });

    it("should open the install tip when the pointer rests on the option", async () => {
      const user = userEvent.setup();
      page();
      await user.click(screen.getByRole("button", { name: "More Options" }));
      await user.hover(screen.getByRole("button", { name: "MetaMask" }));
      expect(screen.getByRole("tooltip").textContent).toMatch(/install the MetaMask Browser Extension/);
    });

    it("should not start a connection when the option is pressed", async () => {
      const user = userEvent.setup();
      page();
      await user.click(screen.getByRole("button", { name: "More Options" }));
      act(() => screen.getByRole("button", { name: "MetaMask" }).focus());
      await user.keyboard("{Enter}");
      expect(screen.queryByRole("dialog")).toBeNull();
    });
  });

  it("offers MetaMask beside Google once the browser carries it", () => {
    installWallet(() => null);
    page();
    expect(screen.getByRole("button", { name: "Continue with MetaMask" })).toBeTruthy();
  });

  it("signs in with the browser wallet in two steps and returns the reader to where they were", async () => {
    let approve: (sig: string) => void = () => {};
    let approvedAccounts: string[] = [];
    installWallet((req) => {
      if (req.method === "eth_accounts") return approvedAccounts;
      if (req.method === "eth_requestAccounts") {
        approvedAccounts = [SIGNER];
        return approvedAccounts;
      }
      if (req.method === "personal_sign") return new Promise<string>((resolve) => (approve = resolve));
      return null;
    });
    page();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Continue with MetaMask" }));
    });
    expect(screen.getByTestId("connection-status").textContent).toBe("Confirm in your digital wallet extension to continue.");
    expect(assign).not.toHaveBeenCalled();

    await act(async () => approve(`0x${"11".repeat(65)}`));
    expect(getIdentity()?.signer).toBe(SIGNER);
    // Recorded as a web3 sign-in: the Shop's Marketplace follows how the account signed in.
    expect(signInKindFor(SIGNER)).toBe("web3");
    expect(assign).toHaveBeenCalledWith("/shop/items?sortBy=newest");
  });

  describe("when a wallet switch needs a new signature", () => {
    let selected: string;
    let decline: boolean;
    let changeDuringSignature: boolean;
    const previous = `0x${"ab".repeat(20)}`;
    const returnTo = "/shop/items?sortBy=newest#results";

    beforeEach(() => {
      setBrowserWalletIdentity({
        signer: previous,
        ephemeral: { address: `0x${"c".repeat(40)}`, privateKey: `0x${"12".repeat(32)}` },
        expiration: new Date(Date.now() + 60_000).toISOString(),
        authChain: [],
      }, "injected");
      suspendWalletIdentity();
      selected = SIGNER;
      decline = false;
      changeDuringSignature = false;
      installWallet(({ method }) => {
        if (method === "eth_accounts") return [selected];
        if (decline) throw Object.assign(new Error("User rejected the request."), { code: 4001 });
        if (changeDuringSignature) selected = previous;
        return `0x${"11".repeat(65)}`;
      });
    });

    describe("and the signature is approved", () => {
      it("should sign in as the selected wallet and restore the full destination", async () => {
        await act(async () => {
          render(<LoginPage redirectTo={returnTo} layoutVariant="two-options" magicApiKey={MAGIC_KEY} walletSwitch />);
        });
        expect(getIdentity()?.signer).toBe(SIGNER);
        await waitFor(() => expect(assign).toHaveBeenCalledWith(returnTo));
        expect(replace).not.toHaveBeenCalled();
      });
    });

    describe("and the signature is declined", () => {
      beforeEach(() => { decline = true; });

      it("should keep the old account suspended and allow a retry", async () => {
        await act(async () => {
          render(<LoginPage redirectTo={returnTo} layoutVariant="two-options" magicApiKey={MAGIC_KEY} walletSwitch />);
        });
        expect(getIdentity()).toBeNull();
        expect(assign).not.toHaveBeenCalled();
        decline = false;
        await userEvent.click(screen.getByRole("button", { name: "Try Again" }));
        await waitFor(() => expect(assign).toHaveBeenCalledWith(returnTo));
      });
    });

    describe("and the wallet changes again during signing", () => {
      beforeEach(() => { changeDuringSignature = true; });

      it("should reject the stale signature and allow a retry", async () => {
        await act(async () => {
          render(<LoginPage redirectTo={returnTo} layoutVariant="two-options" magicApiKey={MAGIC_KEY} walletSwitch />);
        });
        expect(getIdentity()).toBeNull();
        expect(assign).not.toHaveBeenCalled();
        expect(screen.getByText("Your wallet changed accounts. Try again with the account you want to use.")).toBeTruthy();
      });
    });

    describe("and the recorded wallet is unavailable", () => {
      beforeEach(() => { delete window.ethereum; });

      it("should show a connection error", async () => {
        render(<LoginPage redirectTo={returnTo} layoutVariant="two-options" magicApiKey={MAGIC_KEY} walletSwitch />);
        expect(await screen.findByText("The browser wallet is unavailable.")).toBeTruthy();
      });
    });

    describe("and another tab signs in while the browser lock is held", () => {
      let releaseOtherTab: () => void;
      let previousLocks: PropertyDescriptor | undefined;
      let calls: string[];

      beforeEach(() => {
        previousLocks = Object.getOwnPropertyDescriptor(navigator, "locks");
        const otherTab = new Promise<void>((resolve) => { releaseOtherTab = resolve; });
        Object.defineProperty(navigator, "locks", {
          configurable: true,
          value: { request: async (_name: string, run: () => Promise<void>) => { await otherTab; return run(); } },
        });
        calls = installWallet(({ method }) => method === "eth_accounts" ? [SIGNER] : null);
      });

      afterEach(() => {
        if (previousLocks) Object.defineProperty(navigator, "locks", previousLocks);
        else Reflect.deleteProperty(navigator, "locks");
      });

      it("should use the completed sign-in without requesting a second signature", async () => {
        render(<LoginPage redirectTo={returnTo} layoutVariant="two-options" magicApiKey={MAGIC_KEY} walletSwitch />);
        await screen.findByRole("progressbar");
        await act(async () => {
          setBrowserWalletIdentity({
            signer: SIGNER,
            ephemeral: { address: `0x${"c".repeat(40)}`, privateKey: `0x${"12".repeat(32)}` },
            expiration: new Date(Date.now() + 60_000).toISOString(),
            authChain: [],
          }, "injected");
          releaseOtherTab();
        });
        expect(assign).toHaveBeenCalledWith(returnTo);
        expect(calls).not.toContain("personal_sign");
      });
    });
  });

  it("says the signature was not confirmed only once it was asked for, and tries again on request", async () => {
    let refuse = true;
    installWallet((req) => {
      if (req.method === "eth_accounts") return [SIGNER];
      if (req.method === "personal_sign" && refuse) throw Object.assign(new Error("User rejected the request."), { code: 4001 });
      if (req.method === "personal_sign") return `0x${"22".repeat(65)}`;
      return null;
    });
    page();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Continue with MetaMask" }));
    });
    expect(screen.getByTestId("connection-status").textContent).toBe(
      "You did not confirm this action in your digital wallet extension. To continue, please try again.",
    );
    expect(screen.queryByTestId("connection-error-detail")).toBeNull();

    refuse = false;
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Try Again" }));
    });
    expect(assign).toHaveBeenCalledWith("/shop/items?sortBy=newest");
  });

  it("quotes the wallet's own error when the connection itself fails", async () => {
    installWallet((req) => {
      if (req.method === "eth_accounts") return [];
      throw new Error("window.ethereum.enable is not a function");
    });
    page();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Continue with MetaMask" }));
    });
    expect(screen.getByTestId("connection-status").textContent).toBe(
      "We couldn't complete the connection to your wallet. To continue, please try again.",
    );
    expect(screen.getByTestId("connection-error-detail").textContent).toBe("window.ethereum.enable is not a function");
    fireEvent.click(screen.getByRole("button", { name: "close" }));
    expect(screen.queryByTestId("connection-modal")).toBeNull();
  });

  it("signs in by email: the code is sent, six digits verify it, and the reader goes back", async () => {
    page();
    const input = screen.getByPlaceholderText("Enter Your Email");
    const next = screen.getByRole("button", { name: "NEXT" }) as HTMLButtonElement;
    fireEvent.change(input, { target: { value: "jane.doe@" } });
    expect(next.disabled).toBe(true);
    expect(screen.getByText("Enter A Valid Email Address")).toBeTruthy();

    fireEvent.change(input, { target: { value: "jane.doe@example.com" } });
    await act(async () => {
      fireEvent.click(next);
    });
    expect(auth.startEmailSignIn).toHaveBeenCalledWith("jane.doe@example.com");
    const modal = screen.getByTestId("email-login-modal");
    expect(within(modal).getByText("jane.doe@example.com")).toBeTruthy();
    expect(within(modal).getByText(/Resend Code \(1:30\)/)).toBeTruthy();

    await act(async () => {
      fireEvent.paste(screen.getByTestId("otp-input-0"), { clipboardData: { getData: () => "12 34 56" } });
    });
    expect(auth.verifyEmailSignIn).toHaveBeenCalledWith("jane.doe@example.com", "123456", { expirationMs: 30 * 86_400_000, rethrow: true });
    expect(localStorage.getItem("dcl_thirdweb_user_email")).toBe("jane.doe@example.com");
    expect(assign).toHaveBeenCalledWith("/shop/items?sortBy=newest");
  });

  it("keeps NEXT busy and disabled while the code is being sent, on a form submit too", async () => {
    let sent!: () => void;
    auth.startEmailSignIn.mockImplementationOnce(() => new Promise<void>((resolve) => { sent = resolve; }));
    page();
    const input = screen.getByPlaceholderText("Enter Your Email");
    fireEvent.change(input, { target: { value: "jane.doe@example.com" } });
    await act(async () => {
      fireEvent.submit(input.closest("form")!);
    });
    const next = screen.getByRole("button", { name: "NEXT" }) as HTMLButtonElement;
    expect(next.type).toBe("submit");
    expect(next.disabled).toBe(true);
    expect(next.getAttribute("aria-busy")).toBe("true");
    await act(async () => {
      sent();
    });
  });

  it("sends the code once when NEXT is clicked, and a second click while it sends does nothing", async () => {
    let sent!: () => void;
    auth.startEmailSignIn.mockImplementationOnce(() => new Promise<void>((resolve) => { sent = resolve; }));
    const user = userEvent.setup();
    page();
    await user.type(screen.getByPlaceholderText("Enter Your Email"), "jane.doe@example.com");

    await user.click(screen.getByRole("button", { name: "NEXT" }));
    await user.click(screen.getByRole("button", { name: "NEXT" }));

    expect(auth.startEmailSignIn).toHaveBeenCalledTimes(1);
    expect(auth.startEmailSignIn).toHaveBeenCalledWith("jane.doe@example.com");
    await act(async () => {
      sent();
    });
  });

  it("sends the code when Enter is pressed in the email input", async () => {
    const user = userEvent.setup();
    page();

    await user.type(screen.getByPlaceholderText("Enter Your Email"), "jane.doe@example.com{Enter}");

    expect(auth.startEmailSignIn).toHaveBeenCalledTimes(1);
    expect(auth.startEmailSignIn).toHaveBeenCalledWith("jane.doe@example.com");
  });

  it("keeps the code modal open with upstream's message when the code does not verify", async () => {
    auth.verifyEmailSignIn.mockResolvedValueOnce(null);
    page();
    fireEvent.change(screen.getByPlaceholderText("Enter Your Email"), { target: { value: "jane.doe@example.com" } });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "NEXT" }));
    });
    for (let i = 0; i < 6; i++) {
      await act(async () => {
        fireEvent.change(screen.getByTestId(`otp-input-${i}`), { target: { value: String(i) } });
      });
    }
    expect(screen.getByRole("alert").textContent).toBe("The code is invalid or expired. Please resend code");
    expect(assign).not.toHaveBeenCalled();
  });

  it("shows the service's reason under the box when the code cannot be sent", async () => {
    auth.startEmailSignIn.mockRejectedValueOnce(new Error("Failed to fetch"));
    page();
    fireEvent.change(screen.getByPlaceholderText("Enter Your Email"), { target: { value: "jane.doe@example.com" } });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "NEXT" }));
    });
    expect(screen.getByRole("alert").textContent).toBe("Unable to connect. Please check your internet connection and try again.");
    expect(screen.queryByTestId("email-login-modal")).toBeNull();
  });

  it("starts social sign-in through Magic, returning to the checked path, never an outside one", async () => {
    page("https://evil.example/steal");
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Continue with Google" }));
    });
    expect(magic.start).toHaveBeenCalledWith(MAGIC_KEY, "google", "/", null);
    expect(screen.getByTestId("connection-status").textContent).toBe("Redirecting...");
  });

  it("starts the method the player picked in the Explorer, once, as its button would", async () => {
    await act(async () => {
      render(<LoginPage redirectTo="/play" layoutVariant="two-options" magicApiKey={MAGIC_KEY} loginMethod="discord" />);
    });
    expect(magic.start).toHaveBeenCalledTimes(1);
    expect(magic.start).toHaveBeenCalledWith(MAGIC_KEY, "discord", "/play", null);
  });

  it("leaves a requested method the page does not offer to the page's own options", async () => {
    await act(async () => {
      render(<LoginPage redirectTo="/play" layoutVariant="two-options" magicApiKey={MAGIC_KEY} loginMethod="email" />);
    });
    expect(magic.start).not.toHaveBeenCalled();
    expect(screen.queryByTestId("connection-status")).toBeNull();
  });

  it("offers every social option through Magic from the grid", async () => {
    page();
    fireEvent.click(screen.getByRole("button", { name: "More Options" }));
    for (const name of ["Discord", "Apple", "X"]) {
      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name }));
      });
      fireEvent.click(screen.getByRole("button", { name: "close" }));
    }
    expect(magic.start.mock.calls.map((c) => c[1])).toEqual(["discord", "apple", "x"]);
  });

  it("says so when social sign-in cannot start, instead of spinning", async () => {
    magic.start.mockRejectedValueOnce(new Error("Magic is unavailable."));
    page();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Continue with Google" }));
    });
    expect(screen.getByTestId("connection-status").textContent).toBe("Something went wrong. Please try again.");
    expect(screen.getByTestId("connection-error-detail").textContent).toBe("Magic is unavailable.");
  });

  it("does not start social sign-in on a site without Magic", async () => {
    page("/shop", "two-options", null);
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Continue with Google" }));
    });
    expect(magic.start).not.toHaveBeenCalled();
    expect(screen.getByTestId("connection-error-detail").textContent).toBe("Social sign-in is not configured on this site.");
  });

  it("signs month-long sessions, as decentraland.org does", async () => {
    installWallet((req) => {
      if (req.method === "eth_accounts") return [SIGNER];
      if (req.method === "personal_sign") return `0x${"44".repeat(65)}`;
      return null;
    });
    localStorage.setItem("dcl_thirdweb_user_email", "old@example.com");
    const before = Date.now();
    page();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Continue with MetaMask" }));
    });
    const days = (new Date(getIdentity()!.expiration).getTime() - before) / 86_400_000;
    expect(days).toBeGreaterThan(29.99);
    expect(days).toBeLessThan(30.01);
    expect(localStorage.getItem("dcl_thirdweb_user_email")).toBeNull();
  });

  it("ignores a wallet that answers after the reader closed its modal", async () => {
    let approve: (sig: string) => void = () => {};
    installWallet((req) => {
      if (req.method === "eth_accounts") return [SIGNER];
      if (req.method === "personal_sign") return new Promise<string>((resolve) => (approve = resolve));
      return null;
    });
    page();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Continue with MetaMask" }));
    });
    fireEvent.click(screen.getByRole("button", { name: "close" }));
    expect(screen.queryByTestId("connection-modal")).toBeNull();

    await act(async () => approve(`0x${"33".repeat(65)}`));
    expect(getIdentity()).toBeNull();
    expect(assign).not.toHaveBeenCalled();
    expect(screen.queryByTestId("connection-modal")).toBeNull();
  });

  it("hydrates the server's markup without a mismatch when the browser carries MetaMask", async () => {
    installWallet(() => null);
    const errors: unknown[] = [];
    const container = document.createElement("div");
    // Rendered as the server would: no wallet, the full layout with MetaMask first.
    const ethereum = (window as { ethereum?: unknown }).ethereum;
    delete (window as { ethereum?: unknown }).ethereum;
    container.innerHTML = renderToString(<LoginPage redirectTo="/shop" layoutVariant={null} magicApiKey={null} />);
    (window as { ethereum?: unknown }).ethereum = ethereum;
    document.body.appendChild(container);
    await act(async () => {
      hydrateRoot(container, <LoginPage redirectTo="/shop" layoutVariant={null} magicApiKey={null} />, {
        onRecoverableError: (err) => errors.push(err),
      });
    });
    expect(errors).toEqual([]);
    // After hydration the page knows the wallet is there.
    expect((within(container).getByRole("button", { name: "Continue with MetaMask" }) as HTMLButtonElement).disabled).toBe(false);
    container.remove();
  });

  it("verifies a code once a corrected digit completes it, from any box", async () => {
    auth.verifyEmailSignIn.mockResolvedValueOnce(null);
    page();
    fireEvent.change(screen.getByPlaceholderText("Enter Your Email"), { target: { value: "jane.doe@example.com" } });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "NEXT" }));
    });
    await act(async () => {
      fireEvent.paste(screen.getByTestId("otp-input-0"), { clipboardData: { getData: () => "123456" } });
    });
    expect(screen.getByRole("alert").textContent).toBe("The code is invalid or expired. Please resend code");

    await act(async () => {
      fireEvent.change(screen.getByTestId("otp-input-1"), { target: { value: "9" } });
    });
    expect(auth.verifyEmailSignIn).toHaveBeenLastCalledWith("jane.doe@example.com", "193456", { expirationMs: 30 * 86_400_000, rethrow: true });
    expect(assign).toHaveBeenCalledWith("/shop/items?sortBy=newest");
  });
});

describe("when the desktop shell opens the sign-in page", () => {
  beforeEach(() => {
    (window as { __DCL_SHELL__?: unknown }).__DCL_SHELL__ = { shell: "tauri" };
  });

  it("should offer browser approval and return to the original page", async () => {
    const identity = { signer: SIGNER } as NonNullable<ReturnType<typeof getIdentity>>;
    vi.mocked(beginShellBrowserSignIn).mockReturnValueOnce({ identity: Promise.resolve(identity), cancel: vi.fn() });
    const target = "/create/storage?step=edit#panel";
    page(target);

    expect(screen.queryByPlaceholderText("Enter Your Email")).toBeNull();
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Continue in your browser" })));
    expect(assign).toHaveBeenCalledExactlyOnceWith(target);
  });

  it("should ignore a cancelled approval and accept a retry", async () => {
    let approve: (identity: ReturnType<typeof getIdentity>) => void = () => {};
    const cancel = vi.fn();
    vi.mocked(beginShellBrowserSignIn).mockReturnValueOnce({
      identity: new Promise((resolve) => { approve = resolve; }),
      cancel,
    }).mockReturnValueOnce({ identity: Promise.resolve(null), cancel: vi.fn() });
    page();
    fireEvent.click(screen.getByRole("button", { name: "Continue in your browser" }));
    expect(screen.getByRole("status").textContent).toContain("Approve the sign-in request");
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(cancel).toHaveBeenCalledOnce();

    await act(async () => approve({ signer: SIGNER } as NonNullable<ReturnType<typeof getIdentity>>));
    expect(assign).not.toHaveBeenCalled();
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Continue in your browser" })));
    expect(screen.getByRole("alert").textContent).toContain("Try again");
  });
});

describe("a sign-in link for someone without an account yet", () => {
  it("asks them to create one, and goes back to the plain title when they say they have one", async () => {
    render(<LoginPage redirectTo="/play" layoutVariant={null} magicApiKey={MAGIC_KEY} newUser />);
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Create an Account to Jump In");
    expect(screen.getByText("Already have an account?")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Sign In" }));
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Log in or Sign up to Jump In");
    expect(screen.queryByText("Already have an account?")).toBeNull();
  });

  it("is the plain sign-in otherwise", () => {
    page();
    expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Log in or Sign up to Jump In");
    expect(screen.queryByText("Already have an account?")).toBeNull();
  });
});

describe("the mobile app's sign-in (handoff)", () => {
  const REQUEST = "123e4567-e89b-42d3-a456-426614174000";
  const MOBILE = { authRequestId: REQUEST, userId: "user-1", sessionId: "session-1" };
  const NINETY_DAYS = 90 * 86_400_000;
  const TEST_AUTH = { emailDomain: "test.example", bffUrl: "https://bff.example" };
  const identity: AuthIdentity = {
    signer: SIGNER,
    ephemeral: { address: `0x${"c".repeat(40)}`, privateKey: `0x${"12".repeat(32)}` },
    expiration: new Date(Date.now() + NINETY_DAYS).toISOString(),
    authChain: [{ type: "SIGNER", payload: SIGNER, signature: "" }],
  };

  function mobilePage(onSignedIn = vi.fn(), loginMethod: ConnectionOption | null = null) {
    render(
      <LoginPage
        redirectTo={`/auth/mobile?authRequestId=${REQUEST}`}
        layoutVariant={null}
        magicApiKey={MAGIC_KEY}
        loginMethod={loginMethod}
        handoff={{ mobile: MOBILE, sessionMs: NINETY_DAYS, testAuth: TEST_AUTH, onSignedIn }}
      />,
    );
    return onSignedIn;
  }

  it("stays on the page for a browser that is already signed in: the app wants a session of its own", async () => {
    setIdentity({ ...identity, expiration: new Date(Date.now() + 86_400_000).toISOString() });
    await act(async () => {
      mobilePage();
    });
    expect(replace).not.toHaveBeenCalled();
    expect(screen.getByPlaceholderText("Enter Your Email")).toBeTruthy();
  });

  it("hands the email sign-in's three-month session to the app instead of going on to the site", async () => {
    auth.verifyEmailSignIn.mockResolvedValueOnce(identity);
    const onSignedIn = mobilePage();
    await openCodeModal();
    await act(async () => {
      fireEvent.paste(screen.getByTestId("otp-input-0"), { clipboardData: { getData: () => "123456" } });
    });
    expect(auth.verifyEmailSignIn).toHaveBeenCalledWith("jane.doe@example.com", "123456", { expirationMs: NINETY_DAYS, rethrow: true });
    expect(onSignedIn).toHaveBeenCalledWith(identity, { type: "web2", method: "email" });
    expect(assign).not.toHaveBeenCalled();
  });

  it("signs a test account in through the mobile BFF, never thirdweb", async () => {
    const bffIdentity = {
      address: SIGNER,
      identity: {
        ephemeralIdentity: { address: `0x${"c".repeat(40)}`, privateKey: `0x${"12".repeat(32)}` },
        expiration: new Date(Date.now() + NINETY_DAYS).toISOString(),
        authChain: [
          { type: "SIGNER", payload: SIGNER, signature: "" },
          { type: "ECDSA_EPHEMERAL", payload: `Decentraland Login\nEphemeral address: 0x${"c".repeat(40)}`, signature: "0xsig" },
        ],
      },
    };
    const fetchMock = vi.fn(async (url: string) =>
      url.endsWith("/send-code") ? new Response("{}", { status: 200 }) : new Response(JSON.stringify({ data: bffIdentity }), { status: 200 }),
    );
    vi.stubGlobal("fetch", fetchMock);
    const onSignedIn = mobilePage();
    fireEvent.change(screen.getByPlaceholderText("Enter Your Email"), { target: { value: "qa@test.example" } });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "NEXT" }));
    });
    expect(auth.startEmailSignIn).not.toHaveBeenCalled();
    await act(async () => {
      fireEvent.paste(screen.getByTestId("otp-input-0"), { clipboardData: { getData: () => "123456" } });
    });
    expect(auth.verifyEmailSignIn).not.toHaveBeenCalled();
    // Besides the analytics session lookup (features/auth/telemetry.ts), only the BFF is asked.
    expect(fetchMock.mock.calls.map(([url]) => url).filter((url) => url !== "/internal/session")).toEqual([
      "https://bff.example/test-auth/send-code",
      "https://bff.example/test-auth/verify-code",
    ]);
    expect(onSignedIn).toHaveBeenCalledWith(expect.objectContaining({ signer: SIGNER }), { type: "web2", method: "email" });
  });

  const TEST_EMAIL = "qa@test.example";
  // The BFF's calls only: the sign-in tracker reads the site's public config through fetch too.
  const bffUrls = (mock: { mock: { calls: unknown[][] } }) =>
    mock.mock.calls.map(([url]) => String(url)).filter((url) => url.startsWith("https://bff.example/"));
  async function askTestCode() {
    fireEvent.change(screen.getByPlaceholderText("Enter Your Email"), { target: { value: TEST_EMAIL } });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "NEXT" }));
    });
  }
  async function typeCode(code = "123456") {
    await act(async () => {
      fireEvent.paste(screen.getByTestId("otp-input-0"), { clipboardData: { getData: () => code } });
    });
  }

  it("falls back to the usual email sign-in when the BFF refuses a test address", async () => {
    const fetchMock = vi.fn(async () => new Response("{}", { status: 403 }));
    vi.stubGlobal("fetch", fetchMock);
    auth.verifyEmailSignIn.mockResolvedValueOnce(identity);
    const onSignedIn = mobilePage();
    await askTestCode();
    expect(auth.startEmailSignIn).toHaveBeenCalledWith(TEST_EMAIL);
    await typeCode();
    expect(auth.verifyEmailSignIn).toHaveBeenCalledWith(TEST_EMAIL, "123456", { expirationMs: NINETY_DAYS, rethrow: true });
    expect(bffUrls(fetchMock)).toEqual(["https://bff.example/test-auth/send-code"]);
    expect(onSignedIn).toHaveBeenCalledWith(identity, expect.anything());
  });

  it("keeps the code modal open, and hands nothing to the app, when the BFF refuses a test account's code", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) =>
        url.endsWith("/send-code")
          ? new Response("{}", { status: 200 })
          : new Response(JSON.stringify({ error: "invalid code" }), { status: 401 }),
      ),
    );
    const onSignedIn = mobilePage();
    await askTestCode();
    await typeCode("000000");
    expect(onSignedIn).not.toHaveBeenCalled();
    expect(screen.getByRole("alert")).toBeTruthy();
    expect(screen.getByTestId("otp-input-0")).toBeTruthy();
    expect(auth.verifyEmailSignIn).not.toHaveBeenCalled();
  });

  it("resends a test account's code through the BFF, which is what checks it", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval"] });
    try {
      const fetchMock = vi.fn(async () => new Response("{}", { status: 200 }));
      vi.stubGlobal("fetch", fetchMock);
      mobilePage();
      await askTestCode();
      await waitForResend();
      const resend = screen.getByRole("button", { name: /Resend Code/ });
      resend.focus();
      await act(async () => {
        fireEvent.click(resend);
      });
      expect(document.activeElement).toBe(screen.getByTestId("otp-input-0"));
      expect(bffUrls(fetchMock)).toEqual([
        "https://bff.example/test-auth/send-code",
        "https://bff.example/test-auth/send-code",
      ]);
      expect(auth.startEmailSignIn).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it("hands a browser wallet's three-month session to the app instead of going on to the site", async () => {
    let approve: (sig: string) => void = () => {};
    let approved: string[] = [];
    installWallet((req) => {
      if (req.method === "eth_accounts") return approved;
      if (req.method === "eth_requestAccounts") {
        approved = [SIGNER];
        return approved;
      }
      if (req.method === "personal_sign") return new Promise<string>((resolve) => (approve = resolve));
      return null;
    });
    const onSignedIn = vi.fn();
    await act(async () => {
      mobilePage(onSignedIn, "metamask");
    });
    await act(async () => approve(`0x${"11".repeat(65)}`));
    expect(onSignedIn).toHaveBeenCalledTimes(1);
    const handed = onSignedIn.mock.calls[0]![0] as AuthIdentity;
    expect(handed.signer).toBe(SIGNER);
    // The app's three months, not the site's month.
    expect(Date.parse(handed.expiration) - Date.now()).toBeGreaterThan(NINETY_DAYS - 60_000);
    expect(assign).not.toHaveBeenCalled();
  });

  it("hands a WalletConnect sign-in, paired for the app's three months, to the app", async () => {
    auth.connectWalletConnect.mockResolvedValueOnce({
      uri: "wc:example",
      qrDataUrl: "data:image/svg+xml,",
      connected: Promise.resolve(identity),
      cancel: vi.fn(),
    });
    const onSignedIn = vi.fn();
    await act(async () => {
      mobilePage(onSignedIn, "wallet-connect");
    });
    expect(auth.connectWalletConnect).toHaveBeenCalledWith(expect.objectContaining({ expirationMs: NINETY_DAYS }));
    expect(onSignedIn).toHaveBeenCalledWith(identity, { type: "web3", method: "wallet-connect" });
    expect(assign).not.toHaveBeenCalled();
  });

  it("carries the mobile sign-in through Magic when the app named a social provider", async () => {
    await act(async () => {
      mobilePage(vi.fn(), "google");
    });
    expect(magic.start).toHaveBeenCalledWith(MAGIC_KEY, "google", `/auth/mobile?authRequestId=${REQUEST}`, MOBILE);
  });
});

describe("a device clock the sign-in relay disagrees with", () => {
  // jsdom has no modal dialogs: opening and closing only toggle `open`, so the dialog's role shows.
  const nativeShowModal = HTMLDialogElement.prototype.showModal;
  const nativeClose = HTMLDialogElement.prototype.close;
  beforeEach(() => {
    HTMLDialogElement.prototype.showModal = function (this: HTMLDialogElement) {
      this.open = true;
    };
    HTMLDialogElement.prototype.close = function (this: HTMLDialogElement) {
      this.open = false;
    };
  });
  afterEach(() => {
    HTMLDialogElement.prototype.showModal = nativeShowModal;
    HTMLDialogElement.prototype.close = nativeClose;
  });

  const behind = (minutes: number) =>
    vi.fn(async (url: string) =>
      url.endsWith("/health/live")
        ? new Response(JSON.stringify({ timestamp: Date.now() + minutes * 60_000 }), { status: 200 })
        : new Response("{}", { status: 404 }),
    );

  async function signInWithEmail(props: Partial<Parameters<typeof LoginPage>[0]> = {}) {
    render(<LoginPage redirectTo="/shop" layoutVariant={null} magicApiKey={MAGIC_KEY} authApiUrl="/auth-api" {...props} />);
    await openCodeModal();
    await act(async () => {
      fireEvent.paste(screen.getByTestId("otp-input-0"), { clipboardData: { getData: () => "123456" } });
    });
  }

  it("warns once the session is made, and goes on only when the reader continues", async () => {
    vi.stubGlobal("fetch", behind(5));
    await signInWithEmail();
    const modal = await screen.findByRole("dialog", { name: "Device Clock Out of Sync" });
    // The shared dialog, not one of the page's own.
    expect(modal.tagName).toBe("DIALOG");
    expect(assign).not.toHaveBeenCalled();
    await act(async () => {
      fireEvent.click(within(modal).getByRole("button", { name: "Continue to site" }));
    });
    expect(assign).toHaveBeenCalledWith("/shop");
  });

  it("goes straight on when the clocks agree, or when the page has no relay to ask", async () => {
    vi.stubGlobal("fetch", behind(0));
    await signInWithEmail();
    await waitFor(() => expect(assign).toHaveBeenCalledWith("/shop"));
    expect(screen.queryByRole("dialog", { name: "Device Clock Out of Sync" })).toBeNull();
    cleanup();
    assign.mockClear();

    const fetchMock = behind(5);
    vi.stubGlobal("fetch", fetchMock);
    await signInWithEmail({ authApiUrl: undefined });
    await waitFor(() => expect(assign).toHaveBeenCalledWith("/shop"));
    expect(fetchMock.mock.calls.map(([url]) => String(url)).filter((url) => url.endsWith("/health/live"))).toEqual([]);
  });

  it("goes on when the relay can't be asked: the check only warns, it never blocks", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => {
        throw new TypeError("Failed to fetch");
      }),
    );
    await signInWithEmail();
    await waitFor(() => expect(assign).toHaveBeenCalledWith("/shop"));
    expect(screen.queryByRole("dialog", { name: "Device Clock Out of Sync" })).toBeNull();
  });

  it("does nothing with an email code verified after the page was left", async () => {
    const health = vi.fn(async (_url: string) => new Response(JSON.stringify({ timestamp: Date.now() }), { status: 200 }));
    vi.stubGlobal("fetch", health);
    let verified: (identity: AuthIdentity) => void = () => {};
    auth.verifyEmailSignIn.mockImplementationOnce(() => new Promise((resolve) => (verified = resolve)));
    const { unmount } = render(
      <LoginPage redirectTo="/shop" layoutVariant={null} magicApiKey={MAGIC_KEY} authApiUrl="/auth-api" />,
    );
    await openCodeModal();
    await act(async () => {
      fireEvent.paste(screen.getByTestId("otp-input-0"), { clipboardData: { getData: () => "123456" } });
    });
    unmount();
    await act(async () => {
      verified({ signer: SIGNER } as unknown as AuthIdentity);
    });
    expect(assign).not.toHaveBeenCalled();
    expect(health.mock.calls.map(([url]) => String(url)).filter((url) => url.endsWith("/health/live"))).toEqual([]);
  });

  it("hands the app nothing for a test account's code verified after the page was left", async () => {
    let answer: (res: Response) => void = () => {};
    const fetchMock = vi.fn((url: string) =>
      url.endsWith("/send-code")
        ? Promise.resolve(new Response("{}", { status: 200 }))
        : url.endsWith("/verify-code")
          ? new Promise<Response>((resolve) => (answer = resolve))
          : Promise.resolve(new Response(JSON.stringify({ timestamp: Date.now() }), { status: 200 })),
    );
    vi.stubGlobal("fetch", fetchMock);
    const onSignedIn = vi.fn();
    const ephemeral = `0x${"c".repeat(40)}`;
    const { unmount } = render(
      <LoginPage
        redirectTo="/auth/mobile"
        layoutVariant={null}
        magicApiKey={MAGIC_KEY}
        authApiUrl="/auth-api"
        handoff={{
          mobile: { authRequestId: null, userId: null, sessionId: null },
          sessionMs: 90 * 86_400_000,
          testAuth: { emailDomain: "test.example", bffUrl: "https://bff.example" },
          onSignedIn,
        }}
      />,
    );
    fireEvent.change(screen.getByPlaceholderText("Enter Your Email"), { target: { value: "qa@test.example" } });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "NEXT" }));
    });
    await act(async () => {
      fireEvent.paste(screen.getByTestId("otp-input-0"), { clipboardData: { getData: () => "123456" } });
    });
    unmount();
    await act(async () => {
      answer(
        new Response(
          JSON.stringify({
            data: {
              address: SIGNER,
              identity: {
                ephemeralIdentity: { address: ephemeral, privateKey: `0x${"12".repeat(32)}` },
                expiration: new Date(Date.now() + 86_400_000).toISOString(),
                authChain: [
                  { type: "SIGNER", payload: SIGNER, signature: "" },
                  { type: "ECDSA_EPHEMERAL", payload: `Ephemeral address: ${ephemeral}`, signature: "0xsig" },
                ],
              },
            },
          }),
          { status: 200 },
        ),
      );
    });
    expect(onSignedIn).not.toHaveBeenCalled();
    expect(fetchMock.mock.calls.map(([url]) => String(url)).filter((url) => url.endsWith("/health/live"))).toEqual([]);
  });

  it("drops the check's answer once the reader has closed the wait, or picked another way in", async () => {
    for (const inSync of [true, false]) {
      let answer: (res: Response) => void = () => {};
      vi.stubGlobal("fetch", vi.fn(() => new Promise<Response>((resolve) => (answer = resolve))));
      await signInWithEmail();
      expect(screen.getByTestId("connection-status").textContent).toBe(
        "Just a moment, we're verifying your login credentials...",
      );
      await act(async () => {
        fireEvent.click(within(screen.getByTestId("connection-modal")).getByRole("button", { name: "close" }));
      });
      await act(async () => {
        answer(new Response(JSON.stringify({ timestamp: Date.now() + (inSync ? 0 : 5 * 60_000) }), { status: 200 }));
      });
      expect(assign, `in sync: ${inSync}`).not.toHaveBeenCalled();
      expect(screen.queryByRole("dialog", { name: "Device Clock Out of Sync" })).toBeNull();
      cleanup();
    }
  });

  it("warns before handing the mobile app its session too, and hands it over on Continue", async () => {
    vi.stubGlobal("fetch", behind(5));
    const onSignedIn = vi.fn();
    auth.verifyEmailSignIn.mockResolvedValueOnce({ signer: SIGNER } as unknown as AuthIdentity);
    await signInWithEmail({
      handoff: { mobile: { authRequestId: null, userId: null, sessionId: null }, sessionMs: 90 * 86_400_000, testAuth: null, onSignedIn },
    });
    const modal = await screen.findByRole("dialog", { name: "Device Clock Out of Sync" });
    expect(onSignedIn).not.toHaveBeenCalled();
    await act(async () => {
      fireEvent.click(within(modal).getByRole("button", { name: "Continue" }));
    });
    expect(onSignedIn).toHaveBeenCalledTimes(1);
  });

  it("does not attribute an already-signed-in visitor who opens /auth/login with a referrer", async () => {
    const inviter = "0xabcdef0123456789abcdef0123456789abcdef01";
    setIdentity({
      signer: SIGNER,
      ephemeral: { address: `0x${"c".repeat(40)}`, privateKey: `0x${"12".repeat(32)}` },
      expiration: new Date(Date.now() + 86_400_000).toISOString(),
      authChain: [],
    });
    await act(async () => {
      render(<LoginPage redirectTo="/download" layoutVariant="two-options" magicApiKey={MAGIC_KEY} referrer={inviter} />);
    });
    expect(replace).toHaveBeenCalledWith("/download");
    expect(attribute).not.toHaveBeenCalled();
  });

  it("attributes a fresh sign-in completed on LoginPage with the invite referrer before navigating", async () => {
    const inviter = "0xabcdef0123456789abcdef0123456789abcdef01";
    const freshIdentity: AuthIdentity = {
      signer: SIGNER,
      ephemeral: { address: `0x${"c".repeat(40)}`, privateKey: `0x${"12".repeat(32)}` },
      expiration: new Date(Date.now() + 86_400_000).toISOString(),
      authChain: [],
    };
    auth.verifyEmailSignIn.mockResolvedValueOnce(freshIdentity);
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ timestamp: Date.now() }), { status: 200 })));
    render(<LoginPage redirectTo="/download" layoutVariant="two-options" magicApiKey={MAGIC_KEY} referrer={inviter} />);
    await openCodeModal();
    await act(async () => {
      fireEvent.paste(screen.getByTestId("otp-input-0"), { clipboardData: { getData: () => "123456" } });
    });
    await waitFor(() => expect(assign).toHaveBeenCalledWith("/download"));
    expect(attribute).toHaveBeenCalledWith(freshIdentity, inviter);
  });
});

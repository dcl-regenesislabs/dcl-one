// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { hydrateRoot } from "react-dom/client";
import { renderToString } from "react-dom/server";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { beginShellBrowserSignIn } from "@/data/lib/auth/native-shell";
import { getIdentity, setBrowserWalletIdentity, setIdentity, suspendWalletIdentity } from "@/data/lib/auth/session";

import LoginPage from "./LoginPage";
import { signInKindFor } from "@/data/lib/auth/signin-kind";
import { dclLogoUrl as sitesLogo } from "@dcl/one-ui";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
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
    let refuse: (err: unknown) => void = () => {};
    auth.verifyEmailSignIn.mockImplementationOnce(() => new Promise((_resolve, reject) => (refuse = reject)));
    page();
    await openCodeModal();
    await act(async () => {
      fireEvent.change(screen.getByTestId("otp-input-0"), { target: { value: "654321" } });
    });
    // A browser drops the focus of a box that is disabled while the code is checked (jsdom keeps it, so move it away).
    screen.getByPlaceholderText("Enter Your Email").focus();
    expect(document.activeElement).not.toBe(screen.getByTestId("otp-input-5"));
    await act(async () => refuse(new TypeError("Failed to fetch")));
    expect(auth.verifyEmailSignIn).toHaveBeenCalledWith("jane.doe@example.com", "654321", { expirationMs: 30 * 86_400_000, rethrow: true });
    expect(screen.getByRole("alert").textContent).toBe("Unable to connect. Please check your internet connection and try again.");
    // The boxes come back to the reader, focused, to correct the code.
    expect(document.activeElement).toBe(screen.getByTestId("otp-input-5"));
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
    // Without the extension MetaMask cannot be used, and the tooltip says why.
    expect((within(grid).getByRole("button", { name: "MetaMask" }) as HTMLButtonElement).disabled).toBe(true);
    expect(within(grid).getByText(/install the MetaMask Browser Extension/)).toBeTruthy();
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
    expect(magic.start).toHaveBeenCalledWith(MAGIC_KEY, "google", "/");
    expect(screen.getByTestId("connection-status").textContent).toBe("Redirecting...");
  });

  it("starts the method the player picked in the Explorer, once, as its button would", async () => {
    await act(async () => {
      render(<LoginPage redirectTo="/play" layoutVariant="two-options" magicApiKey={MAGIC_KEY} loginMethod="discord" />);
    });
    expect(magic.start).toHaveBeenCalledTimes(1);
    expect(magic.start).toHaveBeenCalledWith(MAGIC_KEY, "discord", "/play");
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

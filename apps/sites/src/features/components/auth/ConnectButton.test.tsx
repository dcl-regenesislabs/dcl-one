// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.hoisted(() => {
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshSig$: () => (type: unknown) => type,
    $RefreshReg$: () => {},
  });
});

const auth = vi.hoisted(() => ({
  isConnected: false,
  address: null as string | null,
  status: "idle" as string,
  disconnect: vi.fn(),
}));
vi.mock("@/data/lib/auth/context", () => ({ useAuth: () => auth }));
const signIn = vi.hoisted(() => ({ open: vi.fn() }));
vi.mock("./signin-store", () => ({ openSignIn: signIn.open }));

import ConnectButton from "./ConnectButton";

const ADDRESS = "0x4e9c4a2502fdf71e93ed8ed6ca9ddbd891d6f295";

beforeEach(() => {
  Object.assign(auth, { isConnected: false, address: null, status: "idle" });
  auth.disconnect.mockClear();
  signIn.open.mockClear();
});
afterEach(cleanup);

describe("ConnectButton", () => {
  it("opens the sign-in from the shared Button while signed out", () => {
    render(<ConnectButton className="extra" />);
    const button = screen.getByRole("button", { name: "Sign in" });
    expect(button.getAttribute("type")).toBe("button");
    expect(button.getAttribute("data-variant")).toBe("primary");
    expect(button.getAttribute("data-viewport")).toBe("responsive");
    expect(button.className).toContain("extra");
    fireEvent.click(button);
    expect(signIn.open).toHaveBeenCalledTimes(1);
  });

  it("asks to sign in again when the session expired", () => {
    auth.status = "expired";
    render(<ConnectButton />);
    fireEvent.click(screen.getByRole("button", { name: "Sign in again" }));
    expect(signIn.open).toHaveBeenCalledTimes(1);
  });

  it("is disabled and opens nothing while connecting", () => {
    auth.status = "connecting";
    render(<ConnectButton />);
    const button = screen.getByRole("button", { name: "Connecting\u{2026}" }) as HTMLButtonElement;
    expect(button.disabled).toBe(true);
    fireEvent.click(button);
    expect(signIn.open).not.toHaveBeenCalled();
  });

  it("shows the short address, keeps the full one in the title and disconnects", () => {
    Object.assign(auth, { isConnected: true, address: ADDRESS, status: "connected" });
    render(<ConnectButton />);
    const button = screen.getByRole("button", { name: "0x4e9c\u{2026}f295" });
    expect(button.getAttribute("data-variant")).toBe("secondary");
    expect(button.getAttribute("data-viewport")).toBe("responsive");
    expect(button.getAttribute("title")).toBe(`${ADDRESS} \u{2014} click to disconnect`);
    fireEvent.click(button);
    expect(auth.disconnect).toHaveBeenCalledTimes(1);
    expect(signIn.open).not.toHaveBeenCalled();
  });

  it("shows the caller's label in place of the address", () => {
    Object.assign(auth, { isConnected: true, address: ADDRESS, status: "connected" });
    render(<ConnectButton label="My wallet" />);
    expect(screen.getByRole("button", { name: "My wallet" })).toBeTruthy();
  });

  it("treats a connection without an address as signed out", () => {
    Object.assign(auth, { isConnected: true, address: null, status: "connected" });
    render(<ConnectButton />);
    expect(screen.getByRole("button", { name: "Sign in" })).toBeTruthy();
  });
});

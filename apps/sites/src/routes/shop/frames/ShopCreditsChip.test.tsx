// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { resetIapModeCache } from "@dcl/one-ui/apps/shop/iap";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

afterEach(cleanup);

vi.hoisted(() => {
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshSig$: () => (type: unknown) => type,
    $RefreshReg$: () => {},
  });
});

import ShopCreditsChip from "./ShopCreditsChip";

const { balance } = vi.hoisted(() => ({ balance: vi.fn() }));
vi.mock("@/features/shop/credits/hooks", () => ({ useBalance: balance }));
vi.mock("@dcl/one-ui/apps/shop/wallet-account", () => ({ useShopWallet: () => ({ account: "account" }) }));

describe("ShopCreditsChip", () => {
  beforeEach(resetIapModeCache);
  beforeEach(() => { balance.mockReset(); });
  afterEach(() => window.history.replaceState({}, "", "/"));

  describe("when the balance is unavailable", () => {
    it.each([{ isLoading: true }, { isError: true }])("should hide the balance for %o", (result) => {
      balance.mockReturnValue(result);
      render(<MemoryRouter><ShopCreditsChip /></MemoryRouter>);
      expect(screen.queryByLabelText(/shop credits/i)).toBeNull();
    });
  });

  describe("when a web balance is loaded", () => {
    it("should link the balance to the Shop credits page", () => {
      balance.mockReturnValue({ data: { credits: 12 } });
      render(<MemoryRouter><ShopCreditsChip /></MemoryRouter>);
      expect(screen.getByRole("link", { name: "12 shop credits" })).toHaveAttribute("href", "/shop/credits");
    });
  });

  it("keeps credit purchases unavailable after navigating away from the mobile entry URL", () => {
    balance.mockReturnValue({ data: { credits: 12 } });
    window.history.replaceState({}, "", "/shop?view=mobile-iap");
    const entry = render(<MemoryRouter><ShopCreditsChip /></MemoryRouter>);
    expect(screen.getByLabelText("12 shop credits")).toBeVisible();
    entry.unmount();

    window.history.pushState({}, "", "/shop/items");
    render(<MemoryRouter><ShopCreditsChip /></MemoryRouter>);
    expect(screen.getByLabelText("12 shop credits")).toBeVisible();
    expect(screen.queryByRole("link")).toBeNull();
  });

  describe("when a zero balance is loaded in the in-app purchase view", () => {
    beforeEach(() => {
      window.history.replaceState({}, "", "/?view=mobile-iap");
      balance.mockReturnValue({ data: { credits: 0 } });
      render(<MemoryRouter><ShopCreditsChip /></MemoryRouter>);
    });
    it("should show the amount without a purchase link", () => {
      expect(screen.getByLabelText("0 shop credits")).toHaveTextContent("0");
      expect(screen.queryByRole("link")).toBeNull();
    });
  });
});

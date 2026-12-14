// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, within } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import CreatorsShell, { type CreatorsPage } from "./CreatorsShell";

vi.hoisted(() =>
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshReg$: () => {},
    $RefreshSig$: () => (type: unknown) => type,
  }),
);

vi.mock("./hooks/useFeatureFlag", () => ({ useFeatureFlag: () => ({ enabled: false, isLoading: false }) }));
vi.mock("./hooks/useFailureReports", () => ({ useFailureReports: () => {} }));
const helpChat = vi.hoisted(() => vi.fn());
vi.mock("./hooks/useHelpChat", () => ({ useHelpChat: helpChat }));
vi.mock("./components/SubNav", () => ({ SubNav: () => <nav aria-label="Creators sections" /> }));
vi.mock("./components/Toasts", () => ({ Toasts: () => null }));
vi.mock("./components/CollectionsPage", () => ({ CollectionsPage: () => <h1>Collections</h1> }));
vi.mock("./components/ItemEditorPage", () => ({ ItemEditorPage: () => <h1>Item editor</h1> }));
vi.mock("@/data/lib/shop/marketplace-access", () => ({ useMarketplaceHere: () => false }));

const env = vi.hoisted(() => ({ nodeEnvUnknown: false }));
vi.mock("@/data/lib/creators/config", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/data/lib/creators/config")>()),
  get nodeEnvUnknown() {
    return env.nodeEnvUnknown;
  },
}));

function renderShell(page: CreatorsPage) {
  render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter initialEntries={["/create/collections"]}>
        <CreatorsShell page={page} sid="s1" />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  env.nodeEnvUnknown = false;
});

afterEach(() => {
  cleanup();
  helpChat.mockClear();
});

describe("when a creators page with the site chrome opens", () => {
  beforeEach(async () => {
    renderShell("collections");
    await screen.findByRole("heading", { name: "Collections" });
  });

  it("should show the Sites top bar", () => {
    const banner = within(screen.getByRole("banner", { name: "Decentraland" }));
    expect(banner.getByRole("button", { name: "Open menu" })).toBeTruthy();
    expect(banner.queryByRole("button", { name: "Toggle navigation menu" })).toBeNull();
  });

  it("should select the page's Create destination in the top bar", () => {
    const current = screen.getByRole("banner").querySelectorAll('a[aria-current="page"]');
    expect([...current].map((link) => link.getAttribute("href"))).toEqual(["/create/collections"]);
  });

  it("should keep the section's field behind the chrome", () => {
    expect(document.querySelector("[data-site-layout] [data-creators]")).toBeTruthy();
  });

  it("should show the site footer", () => {
    expect(screen.getByRole("contentinfo")).toBeTruthy();
  });

  it("should offer the help chat at its usual height", () => {
    expect(helpChat).toHaveBeenLastCalledWith(false);
  });
});

describe("when the node has not told which network it works on", () => {
  beforeEach(async () => {
    env.nodeEnvUnknown = true;
    renderShell("collections");
    await screen.findByTestId("maintenance-page");
  });

  it("should not open the page that would sign for a chain nobody knows", () => {
    expect(screen.queryByRole("heading", { name: "Collections" })).toBeNull();
  });
});

describe("when the full-screen item editor opens", () => {
  beforeEach(async () => {
    renderShell("editor");
    await screen.findByRole("heading", { name: "Item editor" });
  });

  it("should render without the site chrome", () => {
    expect(screen.queryByRole("banner")).toBeNull();
    expect(screen.queryByRole("contentinfo")).toBeNull();
    expect(document.querySelector("[data-site-layout]")).toBeNull();
  });

  it("should lift the help chat above the editor's footer", () => {
    expect(helpChat).toHaveBeenLastCalledWith(true);
  });
});

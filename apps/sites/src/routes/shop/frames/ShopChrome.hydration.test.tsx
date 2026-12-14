// @vitest-environment jsdom
import { act, createElement, type ComponentType } from "react";
import { hydrateRoot } from "react-dom/client";
import { renderToString } from "react-dom/server";
import { createMemoryRouter, RouterProvider } from "react-router";
import { waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CAMPAIGN_KEYS } from "@shop/discovery/campaign";
import { resetShopQueries } from "@shop/discovery/queryCache";

import { defaultShopSeo, type ShopPageData } from "@/data/lib/shop/pages";
import { campaignFixture } from "@/features/shop/discovery/fixtures";
import Event from "@/features/shop/discovery/pages/Event";
import Overview from "@/features/shop/discovery/pages/Overview";

import ShopLayout from "../../routes/shop";
import { ShopPage } from "../page";

vi.hoisted(() => {
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshReg$: () => {},
    $RefreshSig$: () => (type: unknown) => type,
  });
});

vi.mock("@/data/lib/auth/index", () => ({ useAuth: () => ({ identity: null, disconnect: async () => {} }) }));
vi.mock("@/features/components/chrome/SitesTopBar", () => ({ default: () => null }));

const TAB = '[data-accent="campaign"]';
const LIGHTS = "[data-holiday-lights]";

function Page() {
  return (
    <ShopPage>
      <p>Item</p>
    </ShopPage>
  );
}

function OverviewPage() {
  return (
    <ShopPage>
      <Overview />
    </ShopPage>
  );
}

function EventPage() {
  return (
    <ShopPage>
      <Event />
    </ShopPage>
  );
}

function shopDocument(data: ShopPageData, Component: ComponentType = Page) {
  const router = createMemoryRouter(
    [{ path: "/shop", Component: ShopLayout, children: [{ id: "shopPage", path: "item", Component, loader: () => data }] }],
    { initialEntries: ["/shop/item"], hydrationData: { loaderData: { shopPage: data } } },
  );
  return createElement(RouterProvider, { router });
}

beforeEach(() => {
  resetShopQueries();
  vi.stubGlobal("fetch", () => new Promise(() => {}));
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
});
afterEach(() => {
  vi.unstubAllGlobals();
  document.body.innerHTML = "";
});

/** Renders the document as the server does, then hydrates it as a browser that starts from an empty cache and its own copy of the loader's answer. */
async function serverThenBrowser(
  data: ShopPageData,
  check: (server: HTMLElement, browser: HTMLElement) => void | Promise<void>,
  Component: ComponentType = Page,
) {
  const server = document.createElement("div");
  server.innerHTML = renderToString(shopDocument(data, Component));
  const container = server.cloneNode(true) as HTMLDivElement;
  resetShopQueries();
  document.body.appendChild(container);
  const errors: unknown[] = [];
  const root = await act(async () => hydrateRoot(container, shopDocument(structuredClone(data), Component), { onRecoverableError: (error) => errors.push(error) }));
  try {
    expect(errors).toEqual([]);
    await check(server, container);
  } finally {
    await act(async () => root.unmount());
  }
}

const withCampaign = (theme: string | null): ShopPageData => ({
  page: "overview",
  seo: defaultShopSeo("overview"),
  queries: [[CAMPAIGN_KEYS.active, campaignFixture({ theme }), Date.now()]],
});

describe("when a Shop document with a campaign hydrates", () => {
  it("should keep the campaign tab the server drew, without a recoverable error", async () => {
    await serverThenBrowser(withCampaign(null), (server, browser) => {
      expect(server.querySelector(TAB)?.textContent).toContain("JollyDays");
      expect(browser.querySelector(TAB)?.textContent).toContain("JollyDays");
    });
  });

  it("should keep the holiday lights the server hung for a holiday campaign", async () => {
    await serverThenBrowser(withCampaign("holidays"), (server, browser) => {
      expect(server.querySelector(LIGHTS)).not.toBeNull();
      expect(browser.querySelector(LIGHTS)).not.toBeNull();
    });
  });

  it("should hang no lights, on either side, for a campaign without the holiday theme", async () => {
    await serverThenBrowser(withCampaign("halloween"), (server, browser) => {
      expect(server.querySelector(TAB)).not.toBeNull();
      expect(server.querySelector(LIGHTS)).toBeNull();
      expect(browser.querySelector(LIGHTS)).toBeNull();
    });
  });
});

/** A browser whose campaign read answers `campaign`, and whose every other read stays out. */
function browserReads(campaign: unknown) {
  vi.stubGlobal("fetch", (input: RequestInfo | URL) =>
    String(input instanceof Request ? input.url : input).includes("/v1/campaigns/active")
      ? Promise.resolve(Response.json({ ok: true, data: campaign }))
      : new Promise(() => {}),
  );
}

describe("when a Shop document hydrates without a campaign the server could read", () => {
  it("should draw the Shop's own hero on both sides from the stale absence, then the campaign's once the browser reads it", async () => {
    browserReads(campaignFixture());
    const failed: ShopPageData = { page: "overview", seo: defaultShopSeo("overview"), queries: [[CAMPAIGN_KEYS.active, null, 0]] };
    await serverThenBrowser(
      failed,
      async (server, browser) => {
        expect(server.querySelector('[data-testid="hero-title"]')).not.toBeNull();
        await waitFor(() => expect(browser.querySelector('[data-testid="hero-campaign"]')).not.toBeNull());
        expect(browser.querySelector('[data-testid="hero-title"]')).toBeNull();
      },
      OverviewPage,
    );
  });

  it("should hydrate the campaign page the server primed nothing for, then draw the campaign the browser reads", async () => {
    browserReads(campaignFixture());
    const unread: ShopPageData = { page: "event", seo: defaultShopSeo("event"), queries: [] };
    await serverThenBrowser(
      unread,
      async (server, browser) => {
        expect(server.querySelector('[data-testid="event-loading"]')).not.toBeNull();
        await waitFor(() => expect(browser.querySelector('[data-testid="campaign-banner"]')).not.toBeNull());
      },
      EventPage,
    );
  });
});

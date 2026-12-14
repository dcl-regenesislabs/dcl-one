// @vitest-environment jsdom
import "../../test-setup";
// A campaign shop-api answers as active: the overview's banner and rail, the event page's banner and grid, each text in
// the visitor's language with English behind; and none of it without a campaign.

import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useLocation } from "react-router";
import type { ReactElement } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SitesLocaleContext } from "@dcl/one-ui";
import { resetIapModeCache } from "@dcl/one-ui/apps/shop/iap";
import { CAMPAIGN_KEYS } from "@shop/discovery/campaign";
import { invalidateShopQueries } from "@shop/discovery/queryCache";
import { campaignFixture, catalogClient, ShopHarness, type CatalogAnswers } from "../fixtures";
import Event from "./Event";
import Overview from "./Overview";

beforeEach(resetIapModeCache);
beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn(async () => new Response("{}", { status: 200 })));
  invalidateShopQueries();
});
afterEach(() => {
  vi.unstubAllGlobals();
  window.history.pushState({}, "", "/");
});

function Where() {
  const { pathname } = useLocation();
  return <output data-testid="where">{pathname}</output>;
}

function mount(page: ReactElement, entry: string, overrides: CatalogAnswers, locale?: "en" | "es", primed?: [readonly unknown[], unknown, number][]) {
  const client = catalogClient("ok", overrides);
  const tree = (
    <ShopHarness path="/shop/*" entry={entry} client={client} primed={primed}>
      <>
        {page}
        <Where />
      </>
    </ShopHarness>
  );
  render(locale ? <SitesLocaleContext.Provider value={{ locale, onSelect: () => {} }}>{tree}</SitesLocaleContext.Provider> : tree);
  return client;
}

/** The campaign's banner, once its art carries this text alternative. */
async function bannerNamed(alt: string) {
  await screen.findByRole("img", { name: alt });
  return screen.getByTestId("campaign-banner");
}

const active = (overrides = {}) => ({ "/v1/campaigns/active": { ok: true, data: campaignFixture(overrides) } });

/** The listings feed's reads the page made, oldest first. */
const gridReads = (client: { calls: { url: string }[] }) =>
  client.calls.map((c) => new URL(c.url, "http://shop.test")).filter((u) => u.pathname.endsWith("/v3/catalog/unified"));

describe("the overview while a campaign runs", () => {
  it("draws the campaign's banner, named by its alt, with its call to action to the campaign page, and no Shop hero", async () => {
    mount(<Overview />, "/shop/overview", active());
    const banner = await bannerNamed("JollyDays: get your backpack ready");
    expect(banner).toHaveAttribute("data-side", "right");
    expect(banner.querySelector("img")!.getAttribute("src")).toContain(`/shop-api/v1/campaign-images/${"a".repeat(64)}`);
    expect(banner).not.toHaveAttribute("aria-label");
    expect(within(banner).getByRole("link", { name: "Explore collection" })).toHaveAttribute("href", "/shop/event");
    expect(screen.queryByTestId("hero-title")).toBeNull();
    expect(screen.queryByTestId("hero-credits-cta")).toBeNull();
    expect(screen.getByRole("heading", { level: 1, name: "JollyDays" })).toBeInTheDocument();
  });

  it("routes a plain press of the call to action in the page, and leaves a modified one to the browser", async () => {
    mount(<Overview />, "/shop/overview", active());
    const cta = within(await bannerNamed("JollyDays: get your backpack ready")).getByRole("link", { name: "Explore collection" });
    expect(fireEvent.click(cta, { metaKey: true })).toBe(true);
    expect(screen.getByTestId("where")).toHaveTextContent("/shop/overview");
    expect(fireEvent.click(cta)).toBe(false);
    await waitFor(() => expect(screen.getByTestId("where")).toHaveTextContent("/shop/event"));
  });

  it("lists the campaign's rail after the banner, its single item first, with View All to the campaign page", async () => {
    mount(<Overview />, "/shop/overview", active());
    const rail = await screen.findByTestId("campaign-rail");
    expect(within(rail).getByRole("heading", { name: "JollyDays" })).toBeInTheDocument();
    const cards = await within(rail).findAllByTestId("card");
    expect(within(cards[0]!).getByText("Nacho Hat")).toBeInTheDocument();
    expect(new Set(cards.map((c) => c.textContent)).size).toBe(cards.length);
    expect(within(rail).getByRole("link", { name: /view all/i })).toHaveAttribute("href", "/shop/event");
  });

  it("speaks the visitor's language, and English where the campaign has none", async () => {
    mount(<Overview />, "/shop/overview", active(), "es");
    const banner = await bannerNamed("JollyDays: ¡prepara tu mochila!");
    expect(within(banner).getByRole("link", { name: "Explora la colección" })).toBeInTheDocument();
    expect(banner.querySelector("img")!.getAttribute("src")).toContain("b".repeat(64));
    expect(await screen.findByTestId("campaign-rail")).toHaveTextContent("Días Felices");
  });

  it("opens an https call to action in a new tab without its opener or referrer, on the side the campaign names", async () => {
    const banner = campaignFixture().banner!;
    mount(<Overview />, "/shop/overview", active({ banner: { ...banner, ctaSide: "left", cta: { ...banner.cta!, target: "https://decentraland.org/blog" } } }));
    const region = await bannerNamed("JollyDays: get your backpack ready");
    expect(region).toHaveAttribute("data-side", "left");
    const cta = within(region).getByRole("link", { name: "Explore collection" });
    expect(cta).toHaveAttribute("href", "https://decentraland.org/blog");
    expect(cta).toHaveAttribute("rel", "noopener noreferrer");
    expect(cta).toHaveAttribute("target", "_blank");
  });

  it.each(["http://decentraland.org/blog", "javascript:alert(1)", "/shop/items"])("draws no call to action for the target %s", async (target) => {
    const banner = campaignFixture().banner!;
    mount(<Overview />, "/shop/overview", active({ banner: { ...banner, cta: { ...banner.cta!, target } } }));
    const region = await bannerNamed("JollyDays: get your backpack ready");
    expect(within(region).queryByRole("link")).toBeNull();
  });

  it("shows no call to action in the IAP shell", async () => {
    window.history.pushState({}, "", "/?view=mobile-iap");
    resetIapModeCache();
    mount(<Overview />, "/shop/overview", active());
    const banner = await bannerNamed("JollyDays: get your backpack ready");
    expect(within(banner).queryByRole("link")).toBeNull();
  });

  it("keeps the Shop's own hero when the campaign has no art, and hides an empty rail", async () => {
    mount(<Overview />, "/shop/overview", { ...active({ banner: null, items: [], collections: [] }) });
    // The campaign answers first, then the Shop's hero draws: under a loaded runner that takes past the default second.
    expect(await screen.findByTestId("hero-title", {}, { timeout: 5_000 })).toHaveTextContent("A New Way to Shop");
    // The rail loads independently of the hero and shows a placeholder until its items resolve.
    await waitFor(() => {
      expect(screen.queryByTestId("hero-pending")).toBeNull();
      expect(screen.queryByTestId("campaign-rail")).toBeNull();
    }, { timeout: 5_000 });
  });
});

describe("the overview without a campaign", () => {
  it("draws the Shop's hero and no campaign rail", async () => {
    mount(<Overview />, "/shop/overview", {});
    expect(await screen.findByTestId("hero-title")).toHaveTextContent("A New Way to Shop");
    expect(screen.queryByTestId("campaign-banner")).toBeNull();
    expect(screen.queryByTestId("campaign-rail")).toBeNull();
  });

  it("draws the Shop's hero when the campaign read fails", async () => {
    mount(<Overview />, "/shop/overview", { "/v1/campaigns/active": () => { throw new Error("down"); } });
    expect(await screen.findByTestId("hero-title")).toHaveTextContent("A New Way to Shop");
  });
});

describe("the campaign page", () => {
  it("draws the banner without a call to action, then one grid of the collections' items and the single items", async () => {
    const campaign = campaignFixture();
    const client = mount(<Event />, "/shop/event", active());
    const banner = await bannerNamed("JollyDays: get your backpack ready");
    expect(within(banner).queryByRole("link")).toBeNull();
    const grid = await waitFor(() => {
      const read = gridReads(client).at(-1);
      if (!read) throw new Error("no grid read yet");
      return read;
    });
    expect(grid.searchParams.get("contractAddress")).toBe(campaign.collections[0]!.contractAddress);
    expect(grid.searchParams.get("items")).toBe(`${campaign.items[0]!.contractAddress}-${campaign.items[0]!.itemId}`);
    expect(screen.queryByTestId("campaign-items-rail")).toBeNull();
  });

  it("lists a campaign of single items only in the grid, asking for those items alone", async () => {
    const campaign = campaignFixture({ collections: [] });
    const client = mount(<Event />, "/shop/event", active({ collections: [] }));
    await bannerNamed("JollyDays: get your backpack ready");
    const grid = await waitFor(() => {
      const read = gridReads(client).at(-1);
      if (!read) throw new Error("no grid read yet");
      return read;
    });
    expect(grid.searchParams.get("items")).toBe(`${campaign.items[0]!.contractAddress}-${campaign.items[0]!.itemId}`);
    expect(grid.searchParams.has("contractAddress")).toBe(false);
  });

  it("sends the visitor to the collectibles when shop-api answers that no campaign runs", async () => {
    mount(<Event />, "/shop/event", { "/v1/campaigns/active": { ok: true, data: null } });
    await waitFor(() => expect(screen.getByTestId("where")).toHaveTextContent("/shop/items"));
  });

  it("reads a stale \"none\" again before sending the visitor away, and stays for the campaign it finds", async () => {
    // What a server that could not read the campaign primes the other pages with, kept from an earlier visit.
    mount(<Event />, "/shop/event", active(), undefined, [[CAMPAIGN_KEYS.active, null, 0]]);
    await bannerNamed("JollyDays: get your backpack ready");
    expect(screen.getByTestId("where")).toHaveTextContent("/shop/event");
  });

  it("sends the visitor away once a stale \"none\" is read again as none", async () => {
    mount(<Event />, "/shop/event", { "/v1/campaigns/active": { ok: true, data: null } }, undefined, [[CAMPAIGN_KEYS.active, null, 0]]);
    expect(screen.getByTestId("event-loading")).toBeInTheDocument();
    await waitFor(() => expect(screen.getByTestId("where")).toHaveTextContent("/shop/items"));
  });

  it("stays on the page and offers to try again when the campaign read fails", async () => {
    let reads = 0;
    mount(<Event />, "/shop/event", {
      "/v1/campaigns/active": () => {
        reads++;
        if (reads === 1) throw new Error("down");
        return { ok: true, data: campaignFixture() };
      },
    });
    const error = await screen.findByTestId("event-error");
    expect(error).toHaveTextContent("The event could not be loaded.");
    expect(screen.getByTestId("where")).toHaveTextContent("/shop/event");
    fireEvent.click(within(error).getByRole("button", { name: "Try again" }));
    await bannerNamed("JollyDays: get your backpack ready");
    expect(screen.getByTestId("where")).toHaveTextContent("/shop/event");
  });
});

describe("the overview's heading while a campaign runs", () => {
  it("is the campaign's name when its label is blank", async () => {
    mount(<Overview />, "/shop/overview", active({ label: { en: "  " } }));
    await bannerNamed("JollyDays: get your backpack ready");
    expect(screen.getByRole("heading", { level: 1, name: "JollyDays 2026" })).toBeInTheDocument();
  });
});

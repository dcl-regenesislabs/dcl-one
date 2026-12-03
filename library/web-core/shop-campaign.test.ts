// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";

import { campaignHero, shopCampaignQuery, type Campaign } from "./shop-campaign";

const [, fetchCampaign] = shopCampaignQuery;
const config = { url: "https://cms.example", spaceId: "shop", environment: "live", adminEntryId: "home" };

afterEach(() => {
  Reflect.deleteProperty(window, "__SHOP_CMS__");
  vi.unstubAllGlobals();
});

describe("the campaign shown in Shop navigation", () => {
  it("stays absent when the host has no complete campaign configuration", async () => {
    Object.assign(window, { __SHOP_CMS__: { ...config, adminEntryId: "" } });
    const fetch = vi.fn();
    vi.stubGlobal("fetch", fetch);

    await expect(fetchCampaign()).resolves.toBeNull();
    expect(fetch).not.toHaveBeenCalled();
  });

  it("passes the cancellation signal to both localized requests and reports a service failure", async () => {
    Object.assign(window, { __SHOP_CMS__: config });
    const cancel = vi.fn();
    const fetch = vi.fn().mockImplementation(() => Promise.resolve(new Response(new ReadableStream({ cancel }), { status: 503 })));
    vi.stubGlobal("fetch", fetch);
    const { signal } = new AbortController();

    await expect(fetchCampaign(signal)).rejects.toThrow("contentful 503");
    expect(cancel).toHaveBeenCalledTimes(2);
    for (const locale of ["en-US", "es"]) {
      expect(fetch).toHaveBeenCalledWith(`https://cms.example/spaces/shop/environments/live/entries/home/?locale=${locale}`, { signal });
    }
  });
});

describe("a seasonal campaign banner", () => {
  const asset = { sys: { type: "Link", linkType: "Asset", id: "art" } } as const;
  const campaign: Campaign = {
    name: "Winter", mainTag: "winter", tags: ["winter"], collections: [], items: [], tabName: null,
    assets: { art: { sys: { id: "art" }, fields: { title: {}, description: {}, file: { "en-US": { url: "//images.example/art" } } } } },
    banners: { hero: { id: "hero", desktopTitle: { "en-US": "Winter" }, mobileTitle: {}, desktopText: {}, mobileText: {},
      showButton: { "en-US": true }, buttonLink: { "en-US": "/shop/items" }, buttonsText: { "en-US": "Browse" },
      fullSizeBackground: { "en-US": asset }, mobileBackground: {} } }
  };

  it("falls back to the desktop art and default locale when mobile content is absent", () => {
    expect(campaignHero(campaign, "hero", "es")).toMatchObject({
      title: "Winter", desktopImage: "https://images.example/art", mobileImage: "https://images.example/art",
      cta: { href: "/shop/items", label: "Browse" }
    });
  });

  it("omits a campaign CTA with an unsupported link scheme", () => {
    const hero = { ...campaign.banners.hero!, buttonLink: { "en-US": "mailto:hello@example.com" } };
    expect(campaignHero({ ...campaign, banners: { hero } }, "hero")?.cta).toBeNull();
  });

  it("omits slots that have neither a title nor usable art", () => {
    expect(campaignHero(null, "hero")).toBeNull();
    expect(campaignHero(campaign, "missing")).toBeNull();
    expect(campaignHero({ ...campaign, assets: {}, banners: { hero: { ...campaign.banners.hero!, desktopTitle: {} } } }, "hero")).toBeNull();
  });
});

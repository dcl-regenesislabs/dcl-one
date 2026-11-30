// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";

import { shopCampaignQuery } from "./shop-campaign";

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
    const fetch = vi.fn().mockResolvedValue(new Response(null, { status: 503 }));
    vi.stubGlobal("fetch", fetch);
    const { signal } = new AbortController();

    await expect(fetchCampaign(signal)).rejects.toThrow("contentful 503");
    for (const locale of ["en-US", "es"]) {
      expect(fetch).toHaveBeenCalledWith(`https://cms.example/spaces/shop/environments/live/entries/home/?locale=${locale}`, { signal });
    }
  });
});

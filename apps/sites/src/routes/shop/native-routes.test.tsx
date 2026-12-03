// @vitest-environment jsdom
import { render, waitFor } from "@testing-library/react";
import { createMemoryRouter, RouterProvider } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";

import { LAND_NETWORKS } from "@shop/land/contracts";
import { CHAIN } from "@shop/model/chain";
import { SHOP_ALIASES } from "@shop/route-aliases";
import { SHOP_ROUTES } from "@shop/route-pages";

import type { ShopHost } from "./native-contract";

import { nativeShopPages, shopRoutePattern } from "./native-pages";
import { nativeShopRoutes } from "./native-routes";

vi.hoisted(() => { Object.assign(window, { __vite_plugin_react_preamble_installed__: true }); });

const host: ShopHost = { identity: null, path: "/shop", onNavigate() {}, onSignIn() {}, onExternalLink() {} };
const C = "0xabc0000000000000000000000000000000000001";

async function landsOn(path: string): Promise<string> {
  const router = createMemoryRouter(nativeShopRoutes(host), { initialEntries: [path] });
  router.initialize();
  await new Promise<void>((resolve) => {
    const check = () => router.state.initialized && router.state.navigation.state === "idle";
    if (check()) return resolve();
    const off = router.subscribe(() => {
      if (check()) {
        off();
        resolve();
      }
    });
  });
  const { pathname, search } = router.state.location;
  router.dispose();
  return pathname + search;
}

afterEach(() => vi.unstubAllEnvs());

describe("the Explorer's native Shop routes", () => {
  it("registers each canonical Shop page exactly once", () => {
    const pages = nativeShopRoutes(host)[0].children![0].children!;
    const aliases = new Set(SHOP_ALIASES.map((alias) => alias.from));
    const canonical = pages.map(({ path }) => path).filter((path): path is string => path != null && !aliases.has(path));
    expect(canonical.sort()).toEqual(SHOP_ROUTES.map(({ path }) => path).sort());
  });

  it("offers a link back to Collectibles for an invalid estate alias", async () => {
    const pages = nativeShopRoutes(host)[0].children![0].children!;
    const alias = pages.find((page) => page.path === "estates/:estateId")!;
    const router = createMemoryRouter([{ path: "/shop", children: [alias] }], { initialEntries: ["/shop/estates/abc"] });
    const view = render(<RouterProvider router={router} />);
    try {
      const link = await view.findByRole("link", { name: "Browse Collectibles" });
      expect(link.getAttribute("href")).toBe("/shop/items");
    } finally {
      view.unmount();
      router.dispose();
    }
  });
  describe("when the deployment settles LAND on Sepolia", () => {
    it("should build the parcel and estate aliases on that network's registries", async () => {
      vi.stubEnv("VITE_SHOP_ETHEREUM_CHAIN_ID", String(CHAIN.SEPOLIA));
      const { land, estate } = LAND_NETWORKS[CHAIN.SEPOLIA]!;

      const pages = nativeShopRoutes(host)[0].children![0].children!;
      for (const [from, target] of [["estates/7", estate], ["parcels/0/0", land]]) {
        const alias = pages.find((p) => p.path === (from.startsWith("estates") ? "estates/:estateId" : "parcels/:x/:y"))!;
        const router = createMemoryRouter([{ path: "/shop", children: [alias, { path: "token/:address/:id", element: <p>Token</p> }] }], { initialEntries: [`/shop/${from}?view=map#details`] });
        const view = render(<RouterProvider router={router} />);
        try {
          await waitFor(() => expect(router.state.location.pathname).toContain(`/shop/token/${target.toLowerCase()}/`));
          expect(router.state.location.search + router.state.location.hash).toBe("?view=map#details");
        } finally {
          view.unmount();
          router.dispose();
        }
      }
    });
  });

  it("serve the Shop pages at their /shop paths", async () => {
    expect(await landsOn(`/shop/item/${C}/3`)).toBe(`/shop/item/${C}/3`);
    expect(await landsOn("/shop/cart")).toBe("/shop/cart");
  });

  it("resolve /shop, v2's tabs and every old /marketplace path to its Shop page", async () => {
    expect(await landsOn("/shop")).toBe("/shop/overview");
    expect(await landsOn("/shop?tab=my-assets")).toBe("/shop/my-items");
    expect(await landsOn("/marketplace")).toBe("/shop/overview");
    expect(await landsOn(`/marketplace/${C}-3`)).toBe(`/shop/item/${C}/3`);
    expect(await landsOn(`/marketplace/contracts/${C}/tokens/9/sell`)).toBe(`/shop/token/${C}/9/sell`);
    expect(await landsOn("/marketplace/credits")).toBe("/shop/credits");
    expect(await landsOn("/elsewhere")).toBe("/shop/overview");
  });
});

describe("when the native Shop builds its pages from the route files", () => {
  it("should serve exactly the registered Shop routes besides its aliases", () => {
    const aliases = new Set(SHOP_ALIASES.filter((alias) => alias.from).map((alias) => alias.from));
    const pages = nativeShopPages.map((page) => page.path).filter((path) => !aliases.has(path!));
    expect([...pages].sort()).toEqual(SHOP_ROUTES.map((route) => route.path).sort());
  });
});

describe("when a route file name becomes a path", () => {
  it("should turn a dollar segment into a param", () => {
    expect(shopRoutePattern("../routes/shop.accounts.$address.tsx")).toBe("accounts/:address");
  });

  it("should drop the trailing underscore that escapes layout nesting", () => {
    expect(shopRoutePattern("../routes/shop.token.$contractAddress.$tokenId_.sell.tsx")).toBe("token/:contractAddress/:tokenId/sell");
  });

  it("should turn a bare dollar segment into a splat", () => {
    expect(shopRoutePattern("../routes/shop.$.tsx")).toBe("*");
  });
});

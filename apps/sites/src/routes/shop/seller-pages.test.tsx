// @vitest-environment jsdom
import "@/features/shop/test-setup";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MemoryRouter, RouterProvider } from "react-router";
import { afterEach, beforeEach, describe, expect, it, onTestFinished } from "vitest";

import { CHAIN } from "@shop/model/chain";
import { BOOK } from "@shop/payment/fixtures";
import { MANA, sale } from "@/features/shop/market/fixtures";
import { COLLECTION_V2_ABI, ERC721_ABI, latestOffChainMarketplace, MARKETPLACE_ABI, COUPON_MANAGER_ABI, COUPON_MANAGERS } from "@shop/market/lib/contracts";
import { fakeChain, fakeWallet, type FakeRoute } from "@/features/shop/market/testing";
import { mountShop, StoryShell, testIdentity } from "./market-test-harness";
import { ShopWalletProvider } from "@dcl/one-ui/apps/shop/wallet-account";
import { CreatorSaleForm, salePrice } from "@/features/shop/seller/components/CreatorSales";
import { IssueForm } from "@/features/shop/seller/components/IssueModal";
import { ImportListingsView } from "@/features/shop/seller/components/ImportListings";
import { MyStoreView } from "@/features/shop/seller/pages/MyStore";
import { ShopManaHeldContext } from "@dcl/one-ui/apps/shop/capabilities";
import type { PublishableItem } from "@shop/market/collections";
import type { ImportItem } from "@/features/shop/seller/lib/import";
import type { SalesSummary } from "@shop/market/sales";
import { setShopCapabilities } from "@dcl/one-ui/apps/shop/capabilities";
import { marketplaceOn } from "@/features/shop/market/testing-flags";
import { primeRemoteFlags } from "@dcl/one-ui/apps/shop/remote-flags";

const MY_STORE_FLAG = "dapps-shop-my-store";

const MARKET = latestOffChainMarketplace(CHAIN.POLYGON).address;
const originalFetch = globalThis.fetch;
let restoreChain: (() => void) | null = null;
let deployed: FormData[] = [];
let builderCalls: string[] = [];

const COLLECTION = { id: "col-1", name: "Neon Nights", eth_address: "", contract_address: BOOK.collection, is_published: true, is_approved: true };
const ITEMS = [
  { id: "i7", collection_id: "col-1", blockchain_item_id: "7", name: "Neon Jacket", rarity: "legendary", total_supply: 40, is_published: true, is_approved: true },
  { id: "i8", collection_id: "col-1", blockchain_item_id: "8", name: "Cyber Boots", rarity: "epic", total_supply: 10, is_published: true, is_approved: true },
];

beforeEach(() => {
  deployed = [];
  builderCalls = [];
  localStorage.clear();
  globalThis.fetch = (async (url: string, init?: RequestInit) => {
    const u = new URL(String(url), "http://x");
    if (u.pathname.endsWith("/content/entities/active"))
      return Response.json([{ content: [], metadata: { description: "Neon things", images: [], links: [{ name: "twitter", url: "https://www.twitter.com/neon" }] } }]);
    if (u.pathname.endsWith("/content/entities")) {
      deployed.push(init!.body as FormData);
      return new Response("{}");
    }
    if (u.pathname.includes("/builder-api/v1/")) {
      builderCalls.push(u.pathname);
      if (u.pathname.endsWith("/collections")) return Response.json({ data: [COLLECTION] });
      return Response.json({ data: ITEMS });
    }
    if (u.pathname.endsWith("/transactions")) return Response.json({ ok: true, txHash: `0x${"e".repeat(64)}` });
    throw new Error(`unexpected fetch ${u.pathname}`);
  }) as typeof fetch;
  restoreChain = fakeChain({
    contracts: {
      [MARKET]: { abi: MARKETPLACE_ABI, answer: () => 0n },
      [BOOK.collection]: { abi: [...ERC721_ABI, ...COLLECTION_V2_ABI], answer: (fn) => (fn === "globalMinters" || fn === "isApprovedForAll" ? true : 0n) },
      [COUPON_MANAGERS.v3[CHAIN.POLYGON]!.address]: { abi: COUPON_MANAGER_ABI, answer: () => 0n },
      [COUPON_MANAGERS.v3[CHAIN.AMOY]!.address]: { abi: COUPON_MANAGER_ABI, answer: () => 0n },
    },
  });
});

afterEach(() => {
  restoreChain?.();
  globalThis.fetch = originalFetch;
  act(() => setShopCapabilities(null));
});

describe("Store settings: the owner's own store", () => {
  it("signed out: the sign-in gate", async () => {
    mountShop({ path: "/shop/store-settings", who: "signedOut" });
    expect(await screen.findByTestId("shop-signin-gate")).toHaveTextContent("Sign in to set up your store");
  });

  it("loads the saved store, validates links, and deploys the edited entity signed by the owner", async () => {
    const wallet = fakeWallet();
    mountShop({ path: "/shop/store-settings", who: "web2", wallet });
    const description = await screen.findByLabelText("Description");
    expect(description).toHaveValue("Neon things");
    expect(screen.getByLabelText("Twitter handle")).toHaveValue("neon");
    fireEvent.change(screen.getByLabelText("Website"), { target: { value: "http://insecure.example" } });
    expect(screen.getByText("Link should start with https://")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    fireEvent.change(screen.getByLabelText("Website"), { target: { value: "https://neon.example" } });
    fireEvent.change(description, { target: { value: "Neon things, since 2021" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(deployed).toHaveLength(1));
    const form = deployed[0]!;
    expect(form.get("entityId")).toMatch(/^bafkrei/);
    const entityFile = [...form.entries()].find(([key]) => key === form.get("entityId"))?.[1] as Blob;
    const entity = JSON.parse(await entityFile.text()) as { type: string; pointers: string[]; metadata: { owner: string; description: string; links: { name: string; url: string }[] } };
    expect(entity.type).toBe("store");
    expect(entity.pointers).toEqual([`urn:decentraland:off-chain:marketplace-stores:${wallet.address}`]);
    expect(entity.metadata).toMatchObject({ owner: wallet.address, description: "Neon things, since 2021" });
    expect(entity.metadata.links.map((l) => l.name)).toEqual(["website", "twitter"]);
  });
});

const summary = { total: 3, mints: 2, resales: 1, earnedWei: MANA(10), earnedUsd: "0", unpricedSales: 3, byCollection: [{ contractAddress: BOOK.collection, sold: 2, earnedWei: MANA(6), earnedUsd: "0", unpricedSales: 2 }], byItem: [], royalties: { resales: 4, volumeWei: MANA(40), royaltiesWei: MANA(3) } } satisfies SalesSummary;
const storeRoutes = (over: FakeRoute[] = []): FakeRoute[] => [
  ...over,
  { method: "GET", path: /^\/v1\/sales\/summary$/, reply: () => ({ body: { data: summary } }) },
  { method: "GET", path: /^\/v1\/sales$/, reply: () => ({ body: { data: [sale({ id: "s1" }), sale({ id: "s2", itemId: "8" })], total: 2 } }) },
  { method: "GET", path: /^\/v3\/catalog\/shop$/, reply: () => ({ body: { data: [{ listingType: "primary", itemId: "7", contractAddress: BOOK.collection, priceCredits: 25, tradeId: "t7", compareAtCredits: null, saleEndsAt: null }], total: 1 } }) },
  { method: "GET", path: /^\/v3\/catalog\/items$/, reply: () => ({ body: { data: [{ itemId: "7", contractAddress: BOOK.collection, isOnSale: true, price: "1" }], total: 1 } }) },
  { method: "GET", path: /^\/v1\/picks\/stats$/, reply: () => ({ body: { ok: true, data: [] } }) },
  { method: "GET", path: /^\/v3\/catalog\/importable$/, reply: () => ({ body: { data: [] } }) },
];

describe("My store", () => {
  // As upstream, the dashboard opens only while decentraland.org's `dapps-shop-my-store` rollout is on.
  beforeEach(() => primeRemoteFlags({ [MY_STORE_FLAG]: true }));

  it("starts another wallet's store on its first page of Recent sales, not on the page the previous one was left on", async () => {
    const first = fakeWallet();
    const second = fakeWallet({ key: `0x${"33".repeat(32)}` as `0x${string}` });
    const reads: number[] = [];
    const mounted = mountShop({
      path: "/shop/my-store",
      who: "web2",
      wallet: first,
      routes: storeRoutes([
        {
          method: "GET",
          path: /^\/v1\/sales$/,
          // Six sales for the first seller, one for the second; each read pages on first/skip as the server does.
          reply: ({ url }) => {
            const isSecond = url.searchParams.get("seller") === second.address.toLowerCase();
            const count = isSecond ? 1 : 6;
            const take = Number(url.searchParams.get("first") ?? 1000);
            const skip = Number(url.searchParams.get("skip") ?? 0);
            if (isSecond && take === 5) reads.push(skip);
            return { body: { data: Array.from({ length: count }, (_, i) => sale({ id: `s${i}`, itemId: "7" })).slice(skip, skip + take), total: count } };
          },
        },
      ]),
    });
    await waitFor(() => expect(screen.getAllByTestId("store-sale")).toHaveLength(5));
    fireEvent.click(within(document.querySelector<HTMLElement>(".store-pager-sales")!).getByRole("button", { name: "Next" }));
    await waitFor(() => expect(screen.getAllByTestId("store-sale")).toHaveLength(1));
    mounted.rerender(
      <QueryClientProvider client={mounted.client}>
        <ShopWalletProvider host={{ ...mounted.host, identity: testIdentity(second.address) }}>
          <RouterProvider router={mounted.router} />
        </ShopWalletProvider>
      </QueryClientProvider>,
    );
    await waitFor(() => expect(reads.length).toBeGreaterThan(0));
    await waitFor(() => expect(mounted.client.isFetching()).toBe(0));
    expect(reads.at(-1)).toBe(0);
    expect(screen.getAllByTestId("store-sale")).toHaveLength(1);
    expect(screen.queryByText("No sales in this period yet.")).toBeNull();
  });

  it("says Recent sales failed to load, and reads it again on Try again, rather than claiming nothing sold", async () => {
    let failing = true;
    mountShop({
      path: "/shop/my-store",
      who: "web3",
      routes: storeRoutes([
        {
          method: "GET",
          path: /^\/v1\/sales$/,
          // Only the five-row page of Recent sales fails; the period's own read, which the figures come from, answers.
          reply: ({ url }) =>
            url.searchParams.get("first") === "5" && failing
              ? { status: 503, body: { error: "Service Unavailable", message: "sales" } }
              : { body: { data: [sale({ id: "s1" }), sale({ id: "s2", itemId: "8" })], total: 2 } },
        },
      ]),
    });
    expect(await screen.findByTestId("store-sales-error", {}, { timeout: 5000 })).toHaveTextContent("Sales could not be loaded right now.");
    expect(screen.queryByText("No sales in this period yet.")).toBeNull();
    failing = false;
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findAllByTestId("store-sale")).toHaveLength(2);
  });

  it("shows sales and MANA earnings, the collections with each item's Shop state, and lists an unlisted item for credits", async () => {
    const wallet = fakeWallet();
    const posted: unknown[] = [];
    mountShop({
      path: "/shop/my-store",
      who: "web3",
      wallet,
      routes: storeRoutes([
        { method: "GET", path: /^\/v1\/coupons$/, reply: () => ({ status: 503, body: { error: "Service Unavailable", message: "coupons index", source: "coupons" } }) },
        { method: "POST", path: /^\/v1\/trades$/, reply: ({ body }) => (posted.push(body), { status: 201, body: { ok: true, data: { ...(body as object), id: "p-1", contract: MARKET } } }) },
      ]),
    });
    // The overview: the tiles and the period's latest sales.
    expect(await screen.findByTestId("store-tile-sold")).toHaveTextContent("3");
    expect(screen.getByTestId("store-tile-earnings")).toHaveTextContent("10");
    // The previous period's summary is the same, so the tile reads the movement rather than its standing line.
    expect(screen.getByTestId("store-tile-earnings")).toHaveTextContent("no change");
    expect(builderCalls[0]).toBe(`/builder-api/v1/${wallet.address}/collections`);
    expect(await screen.findAllByTestId("store-sale")).toHaveLength(2);

    // The audience: what resales of the creator's items paid them.
    fireEvent.click(screen.getByTestId("store-tab-audience"));
    expect(await screen.findByTestId("store-tile-royalties")).toHaveTextContent(/3(?:[.]00)?\s*MANA/);

    // The collections: each item's Shop state, and an unlisted one put on sale for credits.
    fireEvent.click(screen.getByTestId("store-tab-collections"));
    fireEvent.click(await screen.findByRole("button", { name: "Show the items in Neon Nights" }));
    const items = await screen.findAllByTestId("store-item");
    expect(items.find((i) => i.textContent?.includes("Neon Jacket"))).toHaveTextContent(/On sale for\s*25/);
    const boots = items.find((i) => i.textContent?.includes("Cyber Boots"))!;
    expect(boots).toHaveTextContent("Not listed");
    fireEvent.click(within(boots).getByTestId("store-item-list"));
    fireEvent.change(await screen.findByPlaceholderText("10"), { target: { value: "15" } });
    expect(screen.getByText(/\$1\.50/)).toBeInTheDocument();
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Put on sale" }));
    expect(await screen.findByTestId("shop-primary-listed")).toHaveTextContent("15 credits");
    expect(posted[0]).toMatchObject({ type: "public_item_order", sent: [{ assetType: 4, itemId: "8" }], received: [{ assetType: 2, amount: "1500000000000000000", beneficiary: wallet.address }] });
    expect((posted[0] as { checks: { uses: number } }).checks.uses).toBe(990);
  });

  it("the discounts tab says when the creator's discounts cannot be read, and the tab follows the URL", async () => {
    mountShop({
      path: "/shop/my-store?tab=discounts",
      who: "web3",
      routes: storeRoutes([{ method: "GET", path: /^\/v1\/coupons$/, reply: () => ({ status: 503, body: { error: "Service Unavailable", message: "coupons index", source: "coupons" } }) }]),
    });
    expect(await screen.findByTestId("store-discounts-error")).toBeInTheDocument();
    expect(screen.getByTestId("store-tab-discounts")).toHaveAttribute("aria-selected", "true");
    expect(screen.queryByTestId("store-period-trigger")?.closest("[data-hidden]")).not.toBeNull();
  });

  it("draws its skeleton while the catalogue and the sales are in flight, and the store settings say they are loading", async () => {
    const before = globalThis.fetch;
    globalThis.fetch = ((url: string, init?: RequestInit) =>
      String(url).includes("/builder-api/") || String(url).includes("/content/entities/active") ? new Promise<Response>(() => {}) : before(url, init)) as typeof fetch;
    const { PENDING } = await import("@/features/shop/market/testing");
    const view = mountShop({ path: "/shop/my-store", who: "web3", routes: [{ method: "GET", path: /^\/v1\/sales/, reply: PENDING }, { method: "GET", path: /./, reply: PENDING }] });
    expect(await screen.findByTestId("store-skeleton")).toBeInTheDocument();
    view.unmount();
    mountShop({ path: "/shop/store-settings", who: "web3" });
    expect(await screen.findByText("Loading your store…")).toBeInTheDocument();
  });

  it("fills in a published collection the Builder left out, from the public feeds, and keeps the Builder's own", async () => {
    const missing = "0x" + "b".repeat(40);
    mountShop({
      path: "/shop/my-store?tab=collections",
      who: "web3",
      routes: storeRoutes([
        { method: "GET", path: /^\/v1\/collections$/, reply: () => ({ body: { data: [{ contractAddress: missing, name: "Public capsule", creator: BOOK.creator, size: 1 }], total: 1 } }) },
        {
          method: "GET",
          path: /^\/v3\/catalog\/items$/,
          reply: ({ url }) => ({
            body: {
              data: url.searchParams.has("creator") ? [{ id: `${missing}-1`, name: "Public jacket", contractAddress: missing, itemId: "1", category: "upper_body", rarity: "rare", available: "2", thumbnail: "" }] : [{ itemId: "7", contractAddress: BOOK.collection, isOnSale: true, price: "1" }],
              total: 1,
            },
          }),
        },
      ]),
    });
    await waitFor(() => expect(screen.getAllByTestId("store-collection-name").map((el) => el.textContent)).toEqual(expect.arrayContaining(["Neon Nights", "Public capsule"])));
  });

  it("shows a collection known only from the public feeds without offering a write on it, Ethereum or Polygon, and keeps the Builder's writable", async () => {
    const ethereum = "0x" + "b".repeat(40);
    const polygon = "0x" + "d".repeat(40);
    mountShop({
      path: "/shop/my-store?tab=collections",
      who: "web3",
      routes: storeRoutes([
        {
          method: "GET",
          path: /^\/v1\/collections$/,
          reply: () => ({ body: { data: [{ contractAddress: ethereum, name: "Ethereum capsule", network: "ETHEREUM", chainId: 1 }, { contractAddress: polygon, name: "Polygon capsule", network: "MATIC", chainId: 137 }], total: 2 } }),
        },
        {
          method: "GET",
          path: /^\/v3\/catalog\/items$/,
          reply: ({ url }) => ({
            body: {
              data: url.searchParams.has("creator")
                ? [
                    { id: `${ethereum}-1`, name: "Ethereum wearable", contractAddress: ethereum, itemId: "1", network: "ETHEREUM", chainId: 1, category: "upper_body", rarity: "rare", available: 2 },
                    { id: `${polygon}-1`, name: "Polygon wearable", contractAddress: polygon, itemId: "1", network: "MATIC", chainId: 137, category: "upper_body", rarity: "rare", available: 2 },
                  ]
                : [{ itemId: "7", contractAddress: BOOK.collection, isOnSale: true, price: "1" }],
              total: 2,
            },
          }),
        },
      ]),
    });
    for (const name of ["Ethereum capsule", "Polygon capsule"]) {
      fireEvent.click(await screen.findByRole("button", { name: `Show the items in ${name}` }));
    }
    const rows = await screen.findAllByTestId("store-item");
    for (const label of ["Ethereum wearable", "Polygon wearable"]) {
      const row = rows.find((r) => r.textContent?.includes(label))!;
      expect(within(row).queryByTestId("store-item-issue")).toBeNull();
      expect(within(row).queryByTestId("store-item-list")).toBeNull();
    }
    fireEvent.click(screen.getByRole("button", { name: "Show the items in Neon Nights" }));
    const builderRows = (await screen.findAllByTestId("store-item")).filter((r) => r.textContent?.includes("Cyber Boots"));
    expect(within(builderRows[0]!).getByTestId("store-item-issue")).toBeInTheDocument();
  });

  it("My Items' Creations, with My Store off, shows a public-only collection read-only and keeps the Builder's writable", async () => {
    primeRemoteFlags({ [MY_STORE_FLAG]: false });
    const ethereum = "0x" + "b".repeat(40);
    mountShop({
      path: "/shop/my-items?section=creations",
      who: "web3",
      routes: storeRoutes([
        { method: "GET", path: /^\/v1\/collections$/, reply: () => ({ body: { data: [{ contractAddress: ethereum, name: "Ethereum capsule", network: "ETHEREUM", chainId: 1 }], total: 1 } }) },
        {
          method: "GET",
          path: /^\/v3\/catalog\/items$/,
          reply: ({ url }) => ({
            body: {
              data: url.searchParams.has("creator")
                ? [{ id: `${ethereum}-1`, name: "Ethereum wearable", contractAddress: ethereum, itemId: "1", network: "ETHEREUM", chainId: 1, category: "upper_body", rarity: "rare", available: 2 }]
                : [{ itemId: "7", contractAddress: BOOK.collection, isOnSale: true, price: "1" }],
              total: 1,
            },
          }),
        },
      ]),
    });
    fireEvent.click(await screen.findByRole("button", { name: "Ethereum capsule" }));
    const publicRow = (await screen.findAllByTestId("store-item")).find((row) => row.textContent?.includes("Ethereum wearable"))!;
    expect(within(publicRow).queryByRole("button", { name: "Issue copies" })).toBeNull();
    expect(within(publicRow).queryByRole("button", { name: "Put on sale" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Neon Nights" }));
    const builderRow = (await screen.findAllByTestId("store-item")).find((row) => row.textContent?.includes("Cyber Boots"))!;
    expect(within(builderRow).getByRole("button", { name: "Issue copies" })).toBeInTheDocument();
  });

  it.each([
    ["Ethereum first", [1, 137]],
    ["Polygon first", [137, 1]],
  ] as const)("shows one network for a public-only contract the feeds return on two (%s)", async (_order, chains) => {
    const twin = "0x" + "b".repeat(40);
    const label = (chain: number) => (chain === 1 ? "Ethereum" : "Polygon");
    mountShop({
      path: "/shop/my-store?tab=collections",
      who: "web3",
      routes: storeRoutes([
        { method: "GET", path: /^\/v1\/collections$/, reply: () => ({ body: { data: chains.map((chainId) => ({ contractAddress: twin, name: `${label(chainId)} capsule`, chainId })), total: 2 } }) },
        {
          method: "GET",
          path: /^\/v3\/catalog\/items$/,
          reply: ({ url }) => ({
            body: {
              data: url.searchParams.has("creator")
                ? chains.map((chainId) => ({ id: `${twin}-1-${chainId}`, name: `${label(chainId)} wearable`, contractAddress: twin, itemId: "1", chainId, category: "upper_body", rarity: "rare", available: 2 }))
                : [{ itemId: "7", contractAddress: BOOK.collection, isOnSale: true, price: "1" }],
              total: 2,
            },
          }),
        },
      ]),
    });
    fireEvent.click(await screen.findByRole("button", { name: "Show the items in Ethereum capsule" }));
    expect(screen.queryByRole("button", { name: "Show the items in Polygon capsule" })).toBeNull();
    const rows = (await screen.findAllByTestId("store-item")).map((row) => row.textContent ?? "");
    expect(rows.some((text) => text.includes("Ethereum wearable"))).toBe(true);
    expect(rows.some((text) => text.includes("Polygon wearable"))).toBe(false);
  });

  describe("when the two public feeds disagree on a contract's network", () => {
    const twin = "0x" + "b".repeat(40);
    const item = (chainId: number) => ({ id: `${twin}-1-${chainId}`, name: chainId === 1 ? "Ethereum wearable" : "Polygon wearable", contractAddress: twin, itemId: "1", chainId, network: chainId === 1 ? "ETHEREUM" : "MATIC", category: "upper_body", rarity: "rare", available: 2 });
    const named = (chainId: number) => ({ contractAddress: twin, name: chainId === 1 ? "Ethereum capsule" : "Polygon capsule", chainId, network: chainId === 1 ? "ETHEREUM" : "MATIC" });
    const store = (names: object[], items: object[]) =>
      mountShop({
        path: "/shop/my-store?tab=collections",
        who: "web3",
        routes: storeRoutes([
          { method: "GET", path: /^\/v1\/collections$/, reply: () => ({ body: { data: names, total: names.length } }) },
          { method: "GET", path: /^\/v3\/catalog\/items$/, reply: ({ url }) => ({ body: { data: url.searchParams.has("creator") ? items : [{ itemId: "7", contractAddress: BOOK.collection, isOnSale: true, price: "1" }], total: items.length } }) },
        ]),
      });

    it("does not name the Ethereum items after the Polygon collection when only Polygon's name came back", async () => {
      store([named(137)], [item(1), item(137)]);
      await screen.findByRole("button", { name: "Show the items in Neon Nights" });
      expect(screen.queryByRole("button", { name: "Show the items in Polygon capsule" })).toBeNull();
      fireEvent.click(await screen.findByRole("button", { name: "Show the items in Ethereum wearable" }));
      const rows = (await screen.findAllByTestId("store-item")).map((row) => row.textContent ?? "");
      expect(rows.some((text) => text.includes("Ethereum wearable"))).toBe(true);
    });

    it("does not name the Polygon item after the Ethereum collection when Ethereum has no item", async () => {
      store([named(1), named(137)], [item(137)]);
      fireEvent.click(await screen.findByRole("button", { name: "Show the items in Polygon capsule" }));
      expect(screen.queryByRole("button", { name: "Show the items in Ethereum capsule" })).toBeNull();
      const rows = (await screen.findAllByTestId("store-item")).map((row) => row.textContent ?? "");
      expect(rows.some((text) => text.includes("Polygon wearable"))).toBe(true);
    });
  });

  it("keeps the Builder's catalogue when the public feeds fail", async () => {
    mountShop({
      path: "/shop/my-store?tab=collections",
      who: "web3",
      routes: storeRoutes([
        { method: "GET", path: /^\/v1\/collections$/, reply: () => ({ status: 500, body: { error: "boom" } }) },
        { method: "GET", path: /^\/v3\/catalog\/items$/, reply: ({ url }) => (url.searchParams.has("creator") ? { status: 500, body: { error: "boom" } } : { body: { data: [{ itemId: "7", contractAddress: BOOK.collection, isOnSale: true, price: "1" }], total: 1 } }) },
      ]),
    });
    await waitFor(() => expect(screen.getAllByTestId("store-collection-name").map((el) => el.textContent)).toEqual(["Neon Nights"]));
  });

  it("a discount link opens the form on that collection once, and not for a collection that cannot take one or with discounts off", async () => {
    const view = mountShop({ path: `/shop/my-store?tab=collections&discount=${BOOK.collection.toUpperCase().replace("0X", "0x")}`, who: "web3", routes: storeRoutes() });
    expect(await screen.findByRole("dialog")).toBeInTheDocument();
    view.unmount();
    mountShop({ path: `/shop/my-store?tab=collections&discount=0x${"c".repeat(40)}`, who: "web3", routes: storeRoutes() });
    await screen.findByTestId("store-new-discount");
    expect(screen.queryByRole("dialog")).toBeNull();
    document.body.innerHTML = "";
    setShopCapabilities({ creatorSales: false });
    mountShop({ path: `/shop/my-store?tab=collections&discount=${BOOK.collection}`, who: "web3", routes: storeRoutes() });
    await screen.findAllByTestId("store-collection");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  describe("ending a discount while the wallet is slow to answer", () => {
    function runningSale(signer: string) {
      return {
        id: "audit",
        signer,
        chainId: CHAIN.POLYGON,
        network: "MATIC",
        checks: { uses: 10, expiration: Date.now() + 86_400_000, effective: Date.now() - 4000, salt: "0x01", contractSignatureIndex: 0, signerSignatureIndex: 0, allowedRoot: "0x", externalChecks: [] },
        couponManager: COUPON_MANAGERS.v2[CHAIN.POLYGON]!.address,
        couponAddress: "0xc914507fe297b2dddd1232ac3a8903f1c125e794",
        discountType: 1,
        discount: 200_000,
        root: "0x" + "11".repeat(32),
        collections: [BOOK.collection],
        signature: "0x" + "22".repeat(65),
        createdAt: Date.now(),
        state: null,
        status: "active",
      };
    }

    async function confirmWithAPausedWallet() {
      const wallet = fakeWallet();
      mountShop({ path: "/shop/my-store?tab=discounts", who: "web3", wallet, routes: storeRoutes([{ method: "GET", path: /^\/v1\/coupons$/, reply: () => ({ body: { data: [runningSale(wallet.address)] } }) }]) });
      fireEvent.click(await screen.findByTestId("creator-sale-end"));
      const request = wallet.request.bind(wallet);
      let release!: () => void;
      let paused = false;
      const held = new Promise<void>((resolve) => (release = resolve));
      wallet.request = (async (args: { method: string }) => {
        if (args.method === "eth_chainId" && !paused) {
          paused = true;
          await held;
        }
        return request(args as never);
      }) as typeof wallet.request;
      fireEvent.click(screen.getByTestId("creator-sale-end-confirm"));
      await waitFor(() => expect(paused).toBe(true));
      return { wallet, release };
    }

    it("sends the cancellation while the creator stays on the confirmation", async () => {
      const { wallet, release } = await confirmWithAPausedWallet();
      await act(async () => {
        release();
        await new Promise((r) => setTimeout(r, 20));
      });
      await waitFor(() => expect(wallet.sent).toHaveLength(1));
    });

    it.each(["another row's confirmation", "another page", "the discount ending elsewhere"])("sends nothing once its confirmation gives way to %s", async (why) => {
      const wallet = fakeWallet();
      const template = runningSale(wallet.address);
      const rows = Array.from({ length: 6 }, (_, i) => ({ ...template, id: `audit-${i}`, createdAt: template.createdAt - i }));
      const view = mountShop({ path: "/shop/my-store?tab=discounts", who: "web3", wallet, routes: storeRoutes([{ method: "GET", path: /^\/v1\/coupons$/, reply: () => ({ body: { data: rows } }) }]) });
      fireEvent.click((await screen.findAllByTestId("creator-sale-end"))[0]!);
      const first = screen.getByTestId("creator-sale-end-confirm");
      const request = wallet.request.bind(wallet);
      let release!: () => void;
      let paused = false;
      const held = new Promise<void>((resolve) => (release = resolve));
      wallet.request = (async (args: { method: string }) => {
        if (args.method === "eth_chainId" && !paused) {
          paused = true;
          await held;
        }
        return request(args as never);
      }) as typeof wallet.request;
      fireEvent.click(first);
      await waitFor(() => expect(paused).toBe(true));
      if (why === "another row's confirmation") fireEvent.click(screen.getAllByTestId("creator-sale-end")[0]!);
      if (why === "another page") fireEvent.click(within(document.querySelector(".store-pager-discounts")!).getByRole("button", { name: "2" }));
      if (why === "the discount ending elsewhere")
        act(() => view.client.setQueryData(["creator-sales", wallet.address.toLowerCase()], rows.map((r, i) => (i === 0 ? { ...r, status: "cancelled" } : r))));
      await waitFor(() => expect(first.isConnected).toBe(false));
      await act(async () => {
        release();
        await new Promise((r) => setTimeout(r, 25));
      });
      expect(wallet.sent).toHaveLength(0);
    });

    it("sends nothing once the creator has left for another tab", async () => {
      const { wallet, release } = await confirmWithAPausedWallet();
      fireEvent.click(screen.getByTestId("store-tab-overview"));
      await waitFor(() => expect(screen.queryByTestId("creator-sale-end-confirm")).toBeNull());
      await act(async () => {
        release();
        await new Promise((r) => setTimeout(r, 20));
      });
      expect(wallet.sent).toHaveLength(0);
    });
  });

  it("starts the royalties of a shorter period on its first page", async () => {
    const calls: [number, number][] = [];
    mountShop({
      path: "/shop/my-store?tab=audience",
      who: "web3",
      routes: storeRoutes([
        {
          method: "GET",
          path: /^\/v1\/sales\/royalties$/,
          reply: ({ url }) => {
            const skip = Number(url.searchParams.get("skip"));
            const days = Math.round((Number(url.searchParams.get("to")) - Number(url.searchParams.get("from"))) / 86_400_000);
            calls.push([days, skip]);
            const total = days === 7 ? 1 : 6;
            const data = Array.from({ length: Math.max(0, Math.min(5, total - skip)) }, (_, i) => ({ id: String(skip + i), timestamp: Date.now(), contractAddress: BOOK.collection, itemId: "7", tokenId: "1", priceWei: MANA(1), royaltyWei: "0", collector: null, buyer: BOOK.reseller, seller: BOOK.creator }));
            return { body: { data, total, royaltiesWei: "0" } };
          },
        },
      ]),
    });
    fireEvent.click(await screen.findByTestId("store-royalties-open"));
    await waitFor(() => expect(screen.getAllByTestId("store-royalty")).toHaveLength(5));
    fireEvent.click(within(document.querySelector(".store-pager-royalties")!).getByRole("button", { name: "2" }));
    await waitFor(() => expect(screen.getAllByTestId("store-royalty")).toHaveLength(1));
    fireEvent.click(screen.getByTestId("store-period-trigger"));
    fireEvent.click(await screen.findByTestId("store-period-7d"));
    await waitFor(() => expect(calls.some(([days]) => days === 7)).toBe(true));
    expect(calls.at(-1)).toEqual([7, 0]);
    expect(await screen.findAllByTestId("store-royalty")).toHaveLength(1);
  });

  it("an old cancel link naming only the order opens that listing's cancellation, or says it is no longer open", async () => {
    const wallet = fakeWallet();
    const order = { id: "o-12", marketplaceAddress: MARKET, contractAddress: BOOK.collection, tokenId: "105312", owner: wallet.address, buyer: null, price: MANA(3), status: "open", expiresAt: 0, createdAt: 0, updatedAt: 0, network: "MATIC", chainId: 137, issuedId: null, tradeId: "t-1" };
    const { PENDING } = await import("@/features/shop/market/testing");
    const view = mountShop({
      path: "/shop/my-store?order=o-12",
      who: "web3",
      wallet,
      routes: [{ method: "GET", path: /^\/v1\/orders$/, reply: ({ url }) => ({ body: { data: url.searchParams.get("owner") === wallet.address ? [order] : [], total: 1 } }) }, { method: "GET", path: /./, reply: PENDING }],
    });
    expect(await screen.findByText("Loading the item…")).toBeInTheDocument();
    expect(screen.queryByTestId("shop-order-from-link")).toBeNull();
    view.unmount();
    mountShop({ path: "/shop/my-store?order=o-99", who: "web3", wallet, routes: [{ method: "GET", path: /^\/v1\/orders$/, reply: () => ({ body: { data: [order], total: 1 } }) }, { method: "GET", path: /./, reply: PENDING }] });
    expect(await screen.findByTestId("shop-order-from-link")).toHaveTextContent("The listing from your link is no longer open");
  });

  it("without the Marketplace an old cancel link opens nothing and says why, and the public store is not linked", async () => {
    const { PENDING } = await import("@/features/shop/market/testing");
    const view = mountShop({ path: "/shop/my-store?order=o-12", who: "web3", marketplace: false, routes: [{ method: "GET", path: /./, reply: PENDING }] });
    expect(await screen.findByTestId("shop-order-from-link")).toHaveTextContent("Resale listings can't be managed in the Shop right now.");
    expect(view.shop.requests.some((r) => r.url.pathname.endsWith("/v1/orders"))).toBe(false);
    expect(screen.queryByText("View your public store")).toBeNull();
  });

  it("a web2 account holding no MANA still links its public store: account pages are anyone's", async () => {
    onTestFinished(marketplaceOn());
    await renderAlone(
      <ShopManaHeldContext.Provider value={false}>
        <MyStoreView address={BOOK.creator} />
      </ShopManaHeldContext.Provider>,
      "web2",
    );
    expect(await screen.findByRole("link", { name: "View your public store" })).toBeInTheDocument();
  });

  it("signed out: the gate; a store dashboard narrowed to other addresses sends the visitor to the overview", async () => {
    const view = mountShop({ path: "/shop/my-store", who: "signedOut" });
    expect(await screen.findByTestId("shop-signin-gate")).toHaveTextContent("Sign in to view your store");
    view.unmount();
    setShopCapabilities({ myStoreOnly: [BOOK.creator] });
    const { PENDING } = await import("@/features/shop/market/testing");
    mountShop({ path: "/shop/my-store", who: "web3", routes: [{ method: "GET", path: /./, reply: PENDING }] });
    expect(await screen.findByTestId("overview")).toBeInTheDocument();
    expect(screen.queryByTestId("shop-signin-gate")).toBeNull();
  });

  it("with decentraland.org's rollout off, as in production, sends even its creator to the overview, as upstream", async () => {
    primeRemoteFlags({});
    const { PENDING } = await import("@/features/shop/market/testing");
    mountShop({ path: "/shop/my-store", who: "web3", routes: [{ method: "GET", path: /./, reply: PENDING }] });
    expect(await screen.findByTestId("overview")).toBeInTheDocument();
    expect(screen.queryByTestId("store-tile-sold")).toBeNull();
  });

  it("a rollout naming accounts opens the dashboard to them alone, whatever their address's case", async () => {
    const { PENDING } = await import("@/features/shop/market/testing");
    const wallet = fakeWallet();
    primeRemoteFlags({ [MY_STORE_FLAG]: true }, { [MY_STORE_FLAG]: `0x${"1".repeat(40)},\n${wallet.address.toUpperCase().replace("0X", "0x")}` });
    const allowed = mountShop({ path: "/shop/my-store", who: "web3", wallet, routes: storeRoutes([]) });
    expect(await screen.findByTestId("store-tile-sold")).toBeInTheDocument();
    allowed.unmount();
    primeRemoteFlags({ [MY_STORE_FLAG]: true }, { [MY_STORE_FLAG]: `0x${"1".repeat(40)}` });
    mountShop({ path: "/shop/my-store", who: "web3", wallet, routes: [{ method: "GET", path: /./, reply: PENDING }] });
    expect(await screen.findByTestId("overview")).toBeInTheDocument();
  });

  it("a host's declared switch stands for the rollout, without the file's list", async () => {
    primeRemoteFlags({}, { [MY_STORE_FLAG]: `0x${"1".repeat(40)}` });
    window.__SHOP_FLAGS__ = { myStore: true };
    onTestFinished(() => {
      delete window.__SHOP_FLAGS__;
    });
    mountShop({ path: "/shop/my-store", who: "web3", routes: storeRoutes([]) });
    expect(await screen.findByTestId("store-tile-sold")).toBeInTheDocument();
  });
});

async function renderAlone(node: React.ReactNode, who: "web2" | "web3" = "web3") {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const view = render(
    <QueryClientProvider client={client}>
      <MemoryRouter>
        <StoryShell who={who}>{node}</StoryShell>
      </MemoryRouter>
    </QueryClientProvider>,
  );
  await act(async () => {});
  return view;
}

const publishable: PublishableItem = {
  id: "i8",
  collectionId: "col-1",
  collectionName: "Neon Nights",
  contractAddress: BOOK.collection,
  blockchainItemId: "8",
  name: "Cyber Boots",
  category: "feet",
  rarity: "epic",
  thumbnail: "",
  type: "wearable",
  isPublished: true,
  isApproved: true,
  totalSupply: 10,
  maxSupply: 1000,
  remainingSupply: 3,
  minters: [],
};

describe("Discounts, issuance and the listing import", () => {
  it("previews a discount in whole credits and refuses to publish on a node without its coupons index", async () => {
    const { setShopClient } = await import("@shop/api/document-client");
    const { fakeShop } = await import("@/features/shop/market/testing");
    setShopClient(fakeShop([{ method: "POST", path: /^\/v1\/coupons$/, reply: () => ({ status: 503, body: { error: "Service Unavailable", message: "x", source: "coupons" } }) }]).client);
    try {
      expect(salePrice(10, 20)).toBe(8);
      expect(salePrice(1, 20)).toBe(1);
      await renderAlone(
        <CreatorSaleForm
          collection={{ contractAddress: BOOK.collection, name: "Neon Nights", listedCount: 1, examplePriceCredits: 1, items: [{ key: "k", name: "x", thumbnail: "", priceCredits: 1, state: "discounted", remainingSupply: 1 }] }}
          onClose={() => {}}
        />,
      );
      expect(screen.getByTestId("shop-sale-preview")).toHaveTextContent("would still sell for the same price");
      fireEvent.click(screen.getByRole("button", { name: "50%" }));
      fireEvent.click(screen.getByRole("button", { name: "Review discount" }));
      fireEvent.click(screen.getByRole("button", { name: "Start discount" }));
      expect(await screen.findByRole("alert")).toHaveTextContent("Discounts are not available on this node yet");
    } finally {
      setShopClient(null);
    }
  });

  it("signs and publishes a discount on the Shop's settlement chain, not always Polygon", async () => {
    const { setShopClient } = await import("@shop/api/document-client");
    const { fakeShop } = await import("@/features/shop/market/testing");
    const shop = fakeShop([{ method: "POST", path: /^\/v1\/coupons$/, reply: () => ({ status: 503, body: { error: "Service Unavailable", message: "x", source: "coupons" } }) }]);
    setShopClient(shop.client);
    const win = window as Window & { __SHOP_CHAIN__?: { settlementChainId?: number } };
    win.__SHOP_CHAIN__ = { settlementChainId: 80002 };
    try {
      await renderAlone(
        <CreatorSaleForm
          collection={{ contractAddress: BOOK.collection, name: "Neon Nights", listedCount: 1, examplePriceCredits: 10, items: [{ key: "k", name: "x", thumbnail: "", priceCredits: 10, state: "discounted", remainingSupply: 1 }] }}
          onClose={() => {}}
        />,
      );
      fireEvent.click(screen.getByRole("button", { name: "Review discount" }));
      fireEvent.click(screen.getByRole("button", { name: "Start discount" }));
      expect(await screen.findByRole("alert")).toHaveTextContent("Discounts are not available on this node yet");
      const posted = shop.requests.find((r) => r.method === "POST" && r.url.pathname.endsWith("/v1/coupons"));
      expect(posted?.body).toMatchObject({ chainId: 80002, network: "MATIC" });
    } finally {
      delete win.__SHOP_CHAIN__;
      setShopClient(null);
    }
  });

  it("issuing copies checks addresses and the remaining supply before any prompt", async () => {
    await renderAlone(<IssueForm item={publishable} onClose={() => {}} />);
    const address = screen.getByPlaceholderText("0x…");
    fireEvent.change(address, { target: { value: "nope" } });
    expect(screen.getByText("Enter a valid address (0x…).")).toBeInTheDocument();
    fireEvent.change(address, { target: { value: BOOK.reseller } });
    fireEvent.change(screen.getByLabelText("Amount"), { target: { value: "4" } });
    expect(screen.getByText("You can issue at most 3 more copies of this item.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Issue 4 copies" })).toBeDisabled();
  });

  it("the import tool lists creations for credits and shows owned resales staying in MANA, never importable", async () => {
    const creation: ImportItem = { oldTradeId: "o1", listingType: "primary", contractAddress: BOOK.collection, itemId: "7", tokenId: null, name: "Neon Jacket", thumbnail: "", rarity: "rare", category: "wearable", wearableCategory: null, manaWei: MANA(3), available: 25, network: "MATIC", chainId: 137, suggestedCredits: 15 };
    const owned: ImportItem = { ...creation, oldTradeId: "o2", listingType: "secondary", itemId: null, tokenId: "42", name: "Resold Visor", suggestedCredits: null };
    // Without the Marketplace the resales are not shown at all; the creations are.
    const without = await renderAlone(<ImportListingsView creations={[creation]} owned={[owned]} />);
    expect(screen.getAllByTestId("shop-import-row")).toHaveLength(1);
    expect(screen.queryByTestId("shop-import-owned")).toBeNull();
    without.unmount();
    onTestFinished(marketplaceOn());
    await renderAlone(<ImportListingsView creations={[creation]} owned={[owned]} />);
    expect(screen.getAllByTestId("shop-import-row")).toHaveLength(1);
    expect(screen.getByLabelText("Include Neon Jacket")).toBeChecked();
    const ownedPanel = screen.getByTestId("shop-import-owned");
    expect(ownedPanel).toHaveTextContent("Resales stay in MANA");
    expect(within(ownedPanel).queryByRole("checkbox")).toBeNull();
    expect(within(ownedPanel).getByRole("link", { name: "Change price" })).toHaveAttribute("href", `/shop/token/${BOOK.collection}/42/sell`);
    fireEvent.change(screen.getByPlaceholderText("Credits"), { target: { value: "0" } });
    expect(screen.getByRole("button", { name: "List 1 item" })).toBeDisabled();
  });

  it("a web2 account holding MANA is shown no owned resales to reprice: selling is a web3 wallet's", async () => {
    const creation: ImportItem = { oldTradeId: "o1", listingType: "primary", contractAddress: BOOK.collection, itemId: "7", tokenId: null, name: "Neon Jacket", thumbnail: "", rarity: "rare", category: "wearable", wearableCategory: null, manaWei: MANA(3), available: 25, network: "MATIC", chainId: 137, suggestedCredits: 15 };
    const owned: ImportItem = { ...creation, oldTradeId: "o2", listingType: "secondary", itemId: null, tokenId: "42", name: "Resold Visor", suggestedCredits: null };
    onTestFinished(marketplaceOn());
    await renderAlone(
      <ShopManaHeldContext.Provider value={true}>
        <ImportListingsView creations={[creation]} owned={[owned]} />
      </ShopManaHeldContext.Provider>,
      "web2",
    );
    expect(screen.getAllByTestId("shop-import-row")).toHaveLength(1);
    expect(screen.queryByTestId("shop-import-owned")).toBeNull();
    expect(screen.queryByRole("link", { name: "Change price" })).toBeNull();
  });
});

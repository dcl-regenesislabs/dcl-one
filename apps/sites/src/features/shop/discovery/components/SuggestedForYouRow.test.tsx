// @vitest-environment jsdom
import "../../test-setup";
// The item page reads "Suggested for you" once at the size the cart page also reads, shows fewer, and reads the
// answer with its item in the cart ahead, so Add to cart does not reload the rail behind the cart drawer.

import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { shopCart } from "@dcl/one-ui/apps/shop/wallet-account";
import { catalogClient, catalogRow, PRIMARY_WEARABLE, ShopHarness } from "../fixtures";
import { cartInputFor } from "./AssetCard";
import SuggestedForYouRow, { RAIL_SIZE, useSuggestedForYou } from "./SuggestedForYouRow";
import { toCatalogItem } from "@shop/discovery/lib/catalogItem";
import { suggestedHiddenReason } from "@shop/discovery/lib/suggestionEvents";

const ON = { "dapps-shop-suggested-for-you": true };
const rows = [1, 2, 3].map((n) => ({ ...catalogRow({ ...PRIMARY_WEARABLE, itemId: String(100 + n), name: `Hat ${n}` }), reason: { kind: "seed_similar" } }));
const page = toCatalogItem(catalogRow(PRIMARY_WEARABLE));
const input = cartInputFor(page)!;
const next = { contractAddress: input.asset.contract, itemId: page.itemId! };
const pageKey = `${page.contractAddress.toLowerCase()}-${page.itemId}`;

function Probe({ nextCartItem }: { nextCartItem: typeof next | null }) {
  const s = useSuggestedForYou(RAIL_SIZE, { exclude: [pageKey], show: 2, nextCartItem });
  return <span data-testid="rows">{s.isLoading ? "loading" : String(s.result?.data.length ?? "none")}</span>;
}

function mount(nextCartItem: typeof next | null) {
  const client = catalogClient("ok", { "/v3/catalog/suggested": () => ({ data: rows, personalized: true, algorithm: "fixture" }) });
  render(
    <ShopHarness session="web3" client={client} remoteFlags={ON}>
      <Probe nextCartItem={nextCartItem} />
    </ShopHarness>,
  );
  const reads = () => client.calls.map((c) => new URL(c.url, "http://shop.test")).filter((u) => u.pathname.endsWith("/suggested"));
  return { reads };
}

const settle = () => act(async () => new Promise((r) => setTimeout(r, 50)));

// The read ahead waits for an idle moment; here every moment is idle.
beforeEach(() => {
  vi.stubGlobal("requestIdleCallback", (run: () => void) => setTimeout(run, 0));
  vi.stubGlobal("cancelIdleCallback", (handle: ReturnType<typeof setTimeout>) => clearTimeout(handle));
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  shopCart.clear();
});

describe("useSuggestedForYou on the item page", () => {
  it("reads the cart page's size and keeps the first rows it shows", async () => {
    const { reads } = mount(null);
    await settle();
    expect(reads().map((u) => u.searchParams.get("first"))).toEqual([String(RAIL_SIZE)]);
    expect(screen.getByTestId("rows").textContent).toBe("2");
  });

  it("reads the answer with the item in the cart ahead, so adding it makes no new read", async () => {
    const { reads } = mount(next);
    await waitFor(() => expect(reads().map((u) => u.searchParams.get("seeds"))).toEqual([null, pageKey]));
    await settle();
    act(() => void shopCart.add(input));
    expect(screen.getByTestId("rows").textContent).toBe("2");
    await settle();
    expect(reads()).toHaveLength(2);
  });

  it("reads nothing ahead when the item is in the cart already", async () => {
    shopCart.add(input);
    const { reads } = mount(next);
    await settle();
    expect(reads().map((u) => u.searchParams.get("seeds"))).toEqual([pageKey]);
  });
});

describe("Suggested for you behind its flag", () => {
  function row(remoteFlags?: Record<string, boolean>) {
    const client = catalogClient();
    render(
      <ShopHarness session="web3" client={client} remoteFlags={remoteFlags}>
        <SuggestedForYouRow />
      </ShopHarness>,
    );
    return client;
  }
  const askedForSuggestions = (client: ReturnType<typeof catalogClient>) => client.calls.some((c) => c.url.includes("suggested"));

  it("asks for nothing while the flag is absent, as in production today", async () => {
    const client = row();
    await settle();
    expect(askedForSuggestions(client)).toBe(false);
  });

  it("asks for suggestions when the flag is on", async () => {
    const client = row(ON);
    await waitFor(() => expect(askedForSuggestions(client)).toBe(true));
  });
});

describe("the reason each suggested card carries", () => {
  // Four rows the rail can explain, one per category, and a trending one it cannot.
  const KINDS = ["seed_similar", "co_owned", "favorite_similar", "creator_affinity", "trending"] as const;
  const explained = KINDS.map((kind, n) => ({ ...catalogRow({ ...PRIMARY_WEARABLE, itemId: String(200 + n), name: `Cap ${kind}` }), reason: { kind } }));

  function rail() {
    const client = catalogClient("ok", { "/v3/catalog/suggested": () => ({ data: explained, personalized: true, algorithm: "fixture" }) });
    render(
      <ShopHarness session="web3" client={client} remoteFlags={ON}>
        <SuggestedForYouRow />
      </ShopHarness>,
    );
  }

  it("is the card's own note, its category's copy, rather than a line under the card", async () => {
    rail();
    const notes = await screen.findAllByTestId("card-note");
    expect(notes.map((n) => n.textContent)).toEqual(["Based on your activity", "Based on items you own", "Based on your favorites", "Because you like this creator"]);
    for (const note of notes) expect(note.closest('[data-testid="card"]')).toHaveAttribute("data-note", "true");
  });

  it("keeps each note's room while the rail loads, so the row doesn't grow when the cards land", async () => {
    let answer: (body: unknown) => void = () => undefined;
    const client = catalogClient("ok", { "/v3/catalog/suggested": () => new Promise((r) => (answer = r)) });
    render(
      <ShopHarness session="web3" client={client} remoteFlags={ON}>
        <SuggestedForYouRow />
      </ShopHarness>,
    );
    const skeletons = await screen.findAllByTestId("skeleton-card");
    expect(skeletons.length).toBeGreaterThan(0);
    // The suggested cell keeps the hover note's room; the skeleton, the room of a note shown at rest.
    for (const skeleton of skeletons) {
      expect(skeleton.parentElement).toHaveClass("shop-suggested");
      expect(skeleton).toHaveAttribute("data-note", "true");
    }
    await act(async () => answer({ data: explained, personalized: true, algorithm: "fixture" }));
    expect(await screen.findAllByTestId("card-note")).toHaveLength(4);
  });

  it("leaves out a trending row, which has no reason to give", async () => {
    rail();
    await screen.findAllByTestId("card-note");
    expect(screen.queryByText("Cap trending")).toBeNull();
    expect(screen.getAllByTestId("card")).toHaveLength(4);
  });
});

describe("an answer of trending rows only", () => {
  // As the cart's upsell decides (CartPage's CartUpsell): with nothing the rail can explain, its own row hides and
  // the page shows its generic listings ("You might also like") in its place.
  function CartDecision() {
    const s = useSuggestedForYou(RAIL_SIZE, {});
    const hidden = suggestedHiddenReason({ enabled: s.enabled, hasSignal: s.hasSignal, isLoading: s.isLoading, isError: s.isError, personalized: s.result?.personalized, rowCount: s.result?.data.length ?? 0 });
    return <span data-testid="decision">{s.isLoading ? "loading" : (hidden ?? "personal")}</span>;
  }

  it("leaves the rail nothing to show, so the cart falls back to its generic listings", async () => {
    const trending = [1, 2, 3, 4, 5].map((n) => ({ ...catalogRow({ ...PRIMARY_WEARABLE, itemId: String(300 + n), name: `Hot ${n}` }), reason: { kind: "trending" } }));
    const client = catalogClient("ok", { "/v3/catalog/suggested": () => ({ data: trending, personalized: true, algorithm: "fixture" }) });
    render(
      <ShopHarness session="web3" client={client} remoteFlags={ON}>
        <CartDecision />
      </ShopHarness>,
    );
    await waitFor(() => expect(screen.getByTestId("decision").textContent).toBe("too_few"));
  });
});

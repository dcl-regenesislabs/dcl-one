// @vitest-environment jsdom
import "../../test-setup";
// The item page's creator and collection lines: where each links, the creator's name and initial
// fallback, and the collection line's picture: the page item's own, on its rarity's glow.

import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CREATOR, ShopHarness } from "../../discovery/fixtures";
import { invalidateShopQueries } from "@shop/discovery/queryCache";
import { DetailCollection, DetailCreator } from "./DetailBadges";

const FACE = "https://profile-images.example/face.png";
const COLLECTION = "0x1111111111111111111111111111111111111111";

beforeEach(() => {
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input instanceof Request ? input.url : input);
      const body = url.includes("/shop-api/v1/profiles/faces")
        ? [{ avatars: [{ ethAddress: CREATOR, userId: CREATOR, name: "nacho", hasClaimedName: true, avatar: { snapshots: { face256: FACE, body: FACE } } }] }]
        : [];
      return new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } });
    }),
  );
  invalidateShopQueries();
});
afterEach(() => vi.unstubAllGlobals());

const settle = () => act(async () => new Promise((r) => setTimeout(r, 120)));

describe("DetailCreator", () => {
  it("links to the creator's storefront and reads By {name}", async () => {
    render(
      <ShopHarness>
        <DetailCreator address={CREATOR} />
      </ShopHarness>,
    );
    await settle();
    const link = screen.getByRole("link");
    expect(link.getAttribute("href")).toBe(`/shop/items/creator/${CREATOR}`);
    expect(screen.getByTestId("creator-name")).toHaveTextContent("By Nacho");
    expect(screen.getByTestId("creator-ava").getAttribute("src")).toBe(FACE);
  });

  it("falls back to the coloured initial when the picture fails", async () => {
    render(
      <ShopHarness>
        <DetailCreator address={CREATOR} />
      </ShopHarness>,
    );
    await settle();
    fireEvent.error(screen.getByTestId("creator-ava"));
    expect(screen.getByTestId("creator-ava-letter")).toHaveTextContent("N");
  });

  it("renders nothing without an address", () => {
    const { container } = render(
      <ShopHarness>
        <DetailCreator />
      </ShopHarness>,
    );
    expect(container.querySelector("a")).toBeNull();
  });
});

describe("DetailCollection", () => {
  const badge = (image?: string) =>
    render(
      <ShopHarness>
        <DetailCollection contractAddress={COLLECTION} name="goofy hoodies" image={image} rarity="epic" label={(name) => <>Collection {name}</>} />
      </ShopHarness>,
    );

  it("links to the collection and capitalises its name inside the label", () => {
    badge("https://example.com/item.png");
    expect(screen.getByRole("link").getAttribute("href")).toBe(`/shop/collection/${COLLECTION}`);
    expect(screen.getByTestId("creator-name")).toHaveTextContent("Collection Goofy hoodies");
  });

  it("draws the page item's picture on its rarity's glow, as a decoration beside the name", () => {
    const { container } = badge("https://example.com/item.png");
    const thumb = container.querySelector('[data-rarity="epic"]')!;
    expect(thumb.querySelector("img")).toHaveAttribute("src", "https://example.com/item.png");
    expect(thumb.querySelector("img")).toHaveAttribute("alt", "");
    expect((thumb as HTMLElement).style.getPropertyValue("--item-thumb-size")).toBe("32px");
    expect(screen.getByRole("link")).toHaveAccessibleName("Collection Goofy hoodies");
  });
});

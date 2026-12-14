// @vitest-environment jsdom
import "../../test-setup";

import userEvent from "@testing-library/user-event";
import { render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { createShopClient } from "@shop/api/shop";
import { resetShopQueries } from "@shop/discovery/queryCache";
import { catalogRow, catalogTransport, COLLECTION, PRIMARY_WEARABLE, ShopHarness, type CatalogAnswers, type SessionKind } from "../fixtures";
import type { CatalogItem } from "@shop/discovery/lib/catalogItem";
import OutfitStudio from "./OutfitStudio";
import { outfitRefKey, parseOutfitImport, toggleOutfitItem } from "./outfits";

const OUTFIT = {
  id: "0f1e2d3c-4b5a-4968-8778-695a4b3c2d1e",
  name: "Nacho Night",
  thumbnailHash: "",
  items: [{ contractAddress: "0x0000000000000000000000000000000000000abc", itemId: "7" }],
  bodyShape: "unisex",
  gradientFrom: "#3a0653",
  gradientTo: "#175e52",
  published: true,
};

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn(async () => new Response("{}", { status: 200 })));
  resetShopQueries();
});
afterEach(() => vi.unstubAllGlobals());

function studio(session: SessionKind, overrides: CatalogAnswers) {
  const transport = catalogTransport("ok", overrides);
  const signer = { address: "0x0000000000000000000000000000000000000001", sign: async () => ({}) };
  const client = createShopClient({ base: "http://shop.test", mode: "canonical", transport, signer: session === "signedOut" ? null : async () => signer });
  render(
    <ShopHarness path="/shop/outfits/manage" entry="/shop/outfits/manage" client={client} session={session}>
      <OutfitStudio />
    </ShopHarness>,
  );
}

describe("the outfit studio", () => {
  it("signed out asks to sign in", () => {
    studio("signedOut", {});
    expect(screen.getByTestId("outfit-studio-signin")).toHaveTextContent("Sign in to manage your outfits");
    expect(screen.getByRole("button", { name: "Sign in" })).toBeTruthy();
  });

  it("an account the server refuses sees the styling-team notice", async () => {
    studio("web3", {});
    expect(await screen.findByTestId("outfit-studio-unavailable")).toHaveTextContent("This area is only for the shop's styling team.");
  });

  it("returns focus to the delete control after cancelling and only offers unpublish for published outfits", async () => {
    const user = userEvent.setup();
    studio("web3", { "/v1/outfits/all": { outfits: [OUTFIT, { ...OUTFIT, id: "draft", published: false }] } });
    const rows = await screen.findAllByRole("listitem");
    const published = within(rows[0]!).getByRole("button", {name:"Delete"});
    const draft = within(rows[1]!).getByRole("button", {name:"Delete"});
    await user.click(published);
    const dialog = await screen.findByRole("dialog", {name:"Delete this outfit?"});
    expect(within(dialog).getByRole("button", {name:"Unpublish"})).toBeEnabled();
    await user.keyboard("{Escape}");
    expect(dialog).not.toBeInTheDocument();
    expect(published).toHaveFocus();
    await user.click(draft);
    const draftDialog = await screen.findByRole("dialog", {name:"Delete this outfit?"});
    expect(within(draftDialog).queryByRole("button", {name:"Unpublish"})).toBeNull();
    await user.click(within(draftDialog).getByRole("button", {name:"Cancel"}));
    expect(draft).toHaveFocus();
  });

  it("a creator sees their outfits", async () => {
    studio("web3", { "/v1/outfits/all": { outfits: [OUTFIT, { ...OUTFIT, id: "x", name: "", published: false }] } });
    const rows = await screen.findAllByTestId("outfit-studio-row");
    expect(rows).toHaveLength(2);
    expect(rows[0]).toHaveTextContent("Nacho Night");
    expect(rows[0]).toHaveTextContent("Published");
    expect(rows[1]).toHaveTextContent("Untitled outfit");
    expect(rows[1]).toHaveTextContent("Draft");
  });
});

describe("outfit helpers", () => {
  const item = (id: string, wearableCategory: string): CatalogItem =>
    ({ id: `0xabc-${id}`, contractAddress: "0xABC", itemId: id, category: "wearable", wearableCategory }) as CatalogItem;

  it("a picked wearable replaces the one in its slot, and picking it again removes it", () => {
    const hat = item("1", "hat");
    const resolved = new Map([[outfitRefKey({ contractAddress: "0xabc", itemId: "1" }), hat]]);
    const withHat = toggleOutfitItem([], hat, resolved);
    expect(withHat).toEqual([{ contractAddress: "0xabc", itemId: "1" }]);
    expect(toggleOutfitItem(withHat, item("2", "hat"), resolved)).toEqual([{ contractAddress: "0xabc", itemId: "2" }]);
    expect(toggleOutfitItem(withHat, hat, resolved)).toEqual([]);
  });

  it("a preview link imports its collection items, body shape and colors", () => {
    const parsed = parseOutfitImport(
      "https://wearable-preview.decentraland.org/?urn=urn:decentraland:matic:collections-v2:0x0000000000000000000000000000000000000abc:3&urn=urn:decentraland:off-chain:base-avatars:eyes_00&bodyShape=urn:decentraland:off-chain:base-avatars:BaseFemale&skinColor=%23aabbcc",
    );
    expect(parsed).toEqual({ items: [{ contractAddress: "0x0000000000000000000000000000000000000abc", itemId: "3", network: "MATIC" }], bodyShape: "female", colors: { skin: "aabbcc", hair: undefined, eyes: undefined } });
    expect(parseOutfitImport("nothing here")).toBeNull();
  });
});

describe("the outfit editor", () => {
  it("lists both networks' items at one address as two, and removes only the one asked", async () => {
    const at = { contractAddress: COLLECTION.toLowerCase(), itemId: PRIMARY_WEARABLE.itemId! };
    const twins = { ...OUTFIT, items: [{ ...at, network: "MATIC" }, { ...at, network: "ETHEREUM" }] };
    const polygon = catalogRow(PRIMARY_WEARABLE);
    const ethereum = catalogRow({ ...PRIMARY_WEARABLE, chainId: 1, network: "ETHEREUM", name: "Ethereum Twin" });
    const transport = catalogTransport("ok", {
      "/v1/outfits/all": { outfits: [twins] },
      [`/v1/outfits/${OUTFIT.id}`]: { outfit: twins },
      "/v3/catalog/items": { data: [ethereum, polygon], total: 2 },
    });
    const signer = { address: "0x0000000000000000000000000000000000000001", sign: async () => ({}) };
    const client = createShopClient({ base: "http://shop.test", mode: "canonical", transport, signer: async () => signer });
    render(
      <ShopHarness path="/shop/outfits/:id/edit" entry={`/shop/outfits/${OUTFIT.id}/edit`} client={client} session="web3">
        <OutfitStudio />
      </ShopHarness>,
    );
    await waitFor(() => {
      const rows = screen.getAllByTestId("outfit-studio-selected");
      expect(rows.map((r) => r.textContent)).toEqual([expect.stringContaining(polygon.name), expect.stringContaining("Ethereum Twin")]);
    });
    const user = userEvent.setup();
    await user.click(within(screen.getAllByTestId("outfit-studio-selected")[1]!).getByRole("button", { name: "Remove" }));
    const left = screen.getAllByTestId("outfit-studio-selected");
    expect(left).toHaveLength(1);
    expect(left[0]).toHaveTextContent(polygon.name);
  });
});

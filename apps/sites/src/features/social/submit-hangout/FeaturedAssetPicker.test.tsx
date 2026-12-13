// @vitest-environment jsdom
import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { searchFeaturedAssets, type FeaturedAsset } from "@/data/lib/catalyst/landings/hangout-options";
import FeaturedAssetPicker from "./FeaturedAssetPicker";

vi.hoisted(() => { Object.assign(window, { __vite_plugin_react_preamble_installed__: true, $RefreshSig$: () => (type: unknown) => type }); });
vi.mock("@/data/lib/catalyst/landings/hangout-options", () => ({ searchFeaturedAssets: vi.fn() }));

describe("when searching featured assets", () => {
  let user: ReturnType<typeof userEvent.setup>;
  let view: ReturnType<typeof render>;
  let asset: FeaturedAsset;
  let onChange: ReturnType<typeof vi.fn<(urn: string) => void>>;
  beforeEach(() => {
    user = userEvent.setup();
    asset = { urn: "urn:decentraland:matic:collections-v2:0x1111111111111111111111111111111111111111:2", name: "Music wearable", thumbnail: null, kind: "item" };
    onChange = vi.fn();
    vi.mocked(searchFeaturedAssets).mockResolvedValue([asset]);
    view = render(<FeaturedAssetPicker value="" onChange={onChange} />);
  });
  afterEach(() => { cleanup(); vi.resetAllMocks(); });

  it("should debounce the query and select the returned catalogue asset", async () => {
    await user.type(screen.getByRole("textbox", { name: "Search featured items or collections" }), "music");
    expect(searchFeaturedAssets).not.toHaveBeenCalled();
    await user.click(await screen.findByRole("button", { name: "Music wearable" }));
    expect(searchFeaturedAssets).toHaveBeenCalledWith("music", expect.any(AbortSignal));
    expect(onChange).toHaveBeenCalledWith(asset.urn);
  });

  it("should scroll the results with the shared web scrollbar, not the browser's", async () => {
    await user.type(screen.getByRole("textbox", { name: "Search featured items or collections" }), "music");
    const results = await screen.findByRole("group", { name: "Featured asset results" });
    expect(results.parentElement?.querySelector('[aria-hidden="true"][class*="web"]')).not.toBeNull();
  });

  it("should not restart a running search when the saved value changes", async () => {
    vi.mocked(searchFeaturedAssets).mockClear();
    await user.type(screen.getByRole("textbox", { name: "Search featured items or collections" }), "music");
    await screen.findByRole("group", { name: "Featured asset results" });
    const calls = vi.mocked(searchFeaturedAssets).mock.calls.length;
    view.rerender(<FeaturedAssetPicker value={asset.urn} onChange={onChange} />);
    await new Promise((resolve) => setTimeout(resolve, 400));
    expect(vi.mocked(searchFeaturedAssets).mock.calls.length).toBe(calls);
  });

  describe("and a selected result has a catalogue thumbnail", () => {
    beforeEach(async () => {
      asset = { ...asset, thumbnail: "/assets/featured-wearable.png", rarity: "mythic" };
      vi.mocked(searchFeaturedAssets).mockResolvedValueOnce([asset]);
      await user.type(screen.getByRole("textbox", { name: "Search featured items or collections" }), "music");
      await user.click(await screen.findByRole("button", { name: asset.name }));
      view.rerender(<FeaturedAssetPicker value={asset.urn} onChange={onChange} />);
    });

    it("should retain the item card's thumbnail and rarity after the result list clears", () => {
      const card = screen.getByRole("article", { name: asset.name });
      expect(card.querySelector("img")?.getAttribute("src")).toBe(asset.thumbnail);
      expect(card.dataset.rarity).toBe("mythic");
      expect(screen.queryByRole("group", { name: "Featured asset results" })).toBeNull();
    });

    it("should name the rarity as the Shop shows it, not with the raw API value", () => {
      const card = screen.getByRole("article", { name: asset.name });
      expect(card.textContent).toContain("Mythic");
      expect(card.textContent).not.toContain("mythic");
    });
  });

  describe("and both an item and a collection match", () => {
    let collection: FeaturedAsset;
    beforeEach(async () => {
      collection = { ...asset, urn: asset.urn.replace(/:\d+$/, ""), kind: "collection" };
      vi.mocked(searchFeaturedAssets).mockResolvedValueOnce([asset, collection]);
      await user.type(screen.getByRole("textbox", { name: "Search featured items or collections" }), "music");
    });

    it("should pick the collection with the same name from its own group", async () => {
      const items = await screen.findByRole("list", { name: "Items" });
      const collections = screen.getByRole("list", { name: "Collections" });
      expect(within(items).getByRole("button", { name: asset.name })).toBeTruthy();
      await user.click(within(collections).getByRole("button", { name: collection.name }));
      expect(onChange).toHaveBeenCalledExactlyOnceWith(collection.urn);
    });
  });

  describe("and an earlier search is still pending", () => {
    let resolveFirst: (assets: FeaturedAsset[]) => void;
    let firstSignal: AbortSignal;
    beforeEach(async () => {
      vi.mocked(searchFeaturedAssets).mockImplementationOnce((_query, signal) => {
        firstSignal = signal!;
        return new Promise((resolve) => { resolveFirst = resolve; });
      });
      await user.type(screen.getByRole("textbox", { name: "Search featured items or collections" }), "first");
      await waitFor(() => expect(searchFeaturedAssets).toHaveBeenCalled());
    });
    it("should abort the previous query and ignore its stale results", async () => {
      await user.clear(screen.getByRole("textbox", { name: "Search featured items or collections" }));
      await user.type(screen.getByRole("textbox", { name: "Search featured items or collections" }), "second");
      await screen.findByRole("button", { name: "Music wearable" });
      await act(async () => { resolveFirst([{ ...asset, name: "Stale wearable" }]); });
      expect(firstSignal.aborted).toBe(true);
      expect(screen.queryByRole("button", { name: "Stale wearable" })).toBeNull();
      expect(screen.getByRole("button", { name: "Music wearable" })).toBeTruthy();
    });
    it("should abort the pending lookup when the picker unmounts", () => {
      view.unmount();
      expect(firstSignal.aborted).toBe(true);
    });
  });

  describe("and a catalogue request fails", () => {
    beforeEach(async () => {
      vi.mocked(searchFeaturedAssets).mockRejectedValueOnce(new Error("Catalogue unavailable"));
      await user.type(screen.getByRole("textbox", { name: "Search featured items or collections" }), "music");
      await screen.findByRole("alert");
    });
    it("should retry the same query and show the recovered result", async () => {
      expect(screen.getByRole("alert").textContent).toContain("Catalogue unavailable");
      expect(screen.getByRole("alert").dataset.tone).toBe("error");
      await user.click(screen.getByRole("button", { name: "Retry asset search" }));
      await screen.findByRole("button", { name: "Music wearable" });
      expect(searchFeaturedAssets).toHaveBeenCalledTimes(2);
      expect(searchFeaturedAssets).toHaveBeenLastCalledWith("music", expect.any(AbortSignal));
      expect(screen.getByRole("button", { name: "Music wearable" })).toBeTruthy();
      expect(screen.queryByRole("alert")).toBeNull();
    });
  });
});

describe("when a featured asset is already selected", () => {
  let user: ReturnType<typeof userEvent.setup>;
  let onChange: ReturnType<typeof vi.fn<(urn: string) => void>>;
  const urn = "urn:decentraland:matic:collections-v2:0x1111111111111111111111111111111111111111:2";
  beforeEach(() => {
    user = userEvent.setup();
    onChange = vi.fn();
    vi.mocked(searchFeaturedAssets).mockResolvedValue([]);
    render(<FeaturedAssetPicker value={urn} onChange={onChange} />);
  });
  afterEach(() => { cleanup(); vi.resetAllMocks(); });

  it("should keep a preselected URN readable and provide a named remove action", () => {
    expect(screen.getByRole("article", { name: urn })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Remove featured asset" })).toBeTruthy();
  });

  describe("and the catalogue resolves the saved asset", () => {
    let saved: FeaturedAsset;
    beforeEach(() => {
      saved = { urn, name: "Saved wearable", thumbnail: "/assets/saved.png", kind: "item" };
      vi.mocked(searchFeaturedAssets).mockResolvedValueOnce([saved]);
    });

    it("should keep the saved thumbnail while searching for a replacement", async () => {
      await screen.findByRole("article", { name: saved.name });
      const search = screen.getByRole("textbox", { name: "Search featured items or collections" });
      await user.clear(search);
      await user.type(search, "unrelated");
      await screen.findByText("No matching assets.");
      expect(screen.getByRole("article", { name: saved.name }).querySelector("img")?.getAttribute("src")).toBe(saved.thumbnail);
    });
  });

  it("should clear the selection and return focus to the cleared search on removal", async () => {
    const search = screen.getByRole<HTMLInputElement>("textbox", { name: "Search featured items or collections" });
    expect(search.value).toBe(urn);
    screen.getByRole("button", { name: "Remove featured asset" }).focus();
    await user.keyboard("{Enter}");
    expect(onChange).toHaveBeenCalledWith("");
    expect(search.value).toBe("");
    expect(document.activeElement).toBe(search);
  });
});

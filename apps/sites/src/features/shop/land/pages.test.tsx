// @vitest-environment jsdom
import "../test-setup";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useLocation, useNavigate } from "react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { Hex } from "viem";
import { afterEach, describe, expect, it, vi } from "vitest";

// Whether the node sells MANA by card: off unless a test says so, so Buy MANA leads to the wallets by default.
const byCard = vi.hoisted(() => ({ value: "off" as "pending" | "on" | "off" }));
vi.mock("../mana/useBuyManaByCard", () => ({ useBuyManaByCard: () => byCard.value }));
// The card dialog itself is tested in its own file; here only what the notice opens it with matters.
vi.mock("../mana/BuyManaModal", () => ({
  default: ({ network, onViewBalance }: { network?: string; onViewBalance?: () => void }) => (
    <div role="dialog" aria-label="Buy MANA" data-network={network}>
      {onViewBalance ? <button onClick={onViewBalance}>View balance</button> : null}
    </div>
  ),
}));

import { erc20Abi } from "@dcl/one-ui/apps/shop/land/evm";
import { estateRegistryAbi } from "@shop/land/estate";
import { estateResult, nameResult, NET, OWNER, parcelResult, rentalListing, sampleTiles, saleOrder, TENANT } from "./fixtures";
import LandsPage from "./LandsPage";
import ManageAsset from "./ManageAsset";
import RentalTxModal from "./RentalTxModal";
import RentPage from "./RentPage";
import { rentalsAbi } from "./rentals";
import { fakeWallet, stubClient, type Answer } from "./testkit";
import { ShopHarness, type SessionKind } from "./testkit-react";
import { MapNotReadyError } from "./tiles";
import { erc721Abi } from "@dcl/one-ui/apps/shop/land/evm";

const MANA = 10n ** 18n;
const timing = { poll: { retries: 2, delayMs: 0 }, wait: { pollMs: 0, timeoutMs: 50 } };
const tiles = async () => ({ tiles: sampleTiles(), lastModified: null });
const nfts = (results: unknown[], status = 200): Answer => ({ status, body: status === 200 ? { data: results, total: results.length } : { error: "Service Unavailable", message: "nft-indexer is catching up", source: "nft-indexer" } });

function readerOf(wallet: ReturnType<typeof fakeWallet>) {
  return { chainId: 1, call: (to: string, data: Hex) => wallet.request({ method: "eth_call", params: [{ to, data }] }) as Promise<Hex> };
}

/** No Credits anywhere: LAND is paid in MANA only. The MANA notice's "credit or debit card" is a payment card, not the currency. */
function noCredits() {
  expect((document.body.textContent ?? "").replaceAll(/credit or debit card/gi, "")).not.toMatch(/credit/i);
}

/** The notice that tells a session without a web3 wallet what LAND needs (the MANA notice is a note too). */
const walletNote = () => screen.queryAllByRole("note").find((n) => /web3 wallet/.test(n.textContent ?? "")) ?? null;

/** jsdom has no canvas: gives the LAND map a 2D context and returns the count of parcels its last paint marked as on sale or for rent. */
function recordMapMarks() {
  let marks = 0;
  const ctx = {
    fillStyle: "",
    setTransform() {},
    clearRect() {
      marks = 0;
    },
    fillRect() {
      if (this.fillStyle === "--_sale") marks++;
    },
  };
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation((() => ctx) as never);
  // The map's colours are custom properties of the canvas; each resolves to its own name here.
  const real = window.getComputedStyle.bind(window);
  vi.spyOn(window, "getComputedStyle").mockImplementation((el, pseudo) => (el instanceof HTMLCanvasElement ? ({ getPropertyValue: (name: string) => name } as CSSStyleDeclaration) : real(el, pseudo)));
  return () => marks;
}

async function enabledButton(name: string) {
  await waitFor(() => expect(screen.getByRole("button", { name })).toBeEnabled());
  return screen.getByRole("button", { name });
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe("/shop/lands", () => {
  const nftReads = (client: { requests: { url: string }[] }) => client.requests.map((r) => new URL(r.url)).filter((u) => u.pathname === "/shop-api/v1/nfts").map((u) => u.searchParams);
  const renderLands = (session: SessionKind, path: string, routes: Record<string, Answer>, loadTiles = tiles) => {
    const client = stubClient(routes);
    render(
      <ShopHarness session={session} path={path} route="/shop/lands">
        <LandsPage client={client} loadTiles={loadTiles} />
      </ShopHarness>,
    );
    return client;
  };

  it("lists LAND on sale with MANA prices and rent per day, never a credit price", async () => {
    const onSale = parcelResult({ order: saleOrder((4000n * MANA).toString()) });
    const forRent = estateResult({ rental: rentalListing({ contractAddress: NET.estate }) });
    const client = renderLands("web3", "/shop/lands?onlyOnSale=true", { "GET /shop-api/v1/nfts": nfts([onSale, forRent]) });
    expect(await screen.findByRole("link", { name: /Parcel 12,-4/ })).toHaveAttribute("href", `/shop/token/${NET.land}/${onSale.nft.tokenId}`);
    expect(screen.getByText("4K")).toBeInTheDocument();
    expect(screen.getByText("/day")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: /Corner Estate, 3 parcels/ })).toBeInTheDocument();
    expect(nftReads(client)).toHaveLength(1);
    const browse = nftReads(client)[0]!;
    expect([browse.get("isLand"), browse.get("isOnSale"), browse.get("sortBy"), browse.get("owner")]).toEqual(["true", "true", "recently_listed", null]);
    noCredits();
  });

  it("opens on all LAND, newest first, as the card grid (upstream's /lands default)", async () => {
    const client = renderLands("web3", "/shop/lands", { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    const browse = nftReads(client)[0]!;
    expect([browse.get("isLand"), browse.get("isOnSale"), browse.get("isOnRent"), browse.get("sortBy")]).toEqual(["true", null, null, "newest"]);
    expect(screen.getByRole("radio", { name: "All" })).toBeChecked();
  });

  it("clears the LAND search field and restores the committed search on history navigation", async () => {
    function HistoryControls() {
      const navigate = useNavigate();
      const { search } = useLocation();
      return (
        <>
          <output aria-label="Current query">{search}</output>
          <button onClick={() => navigate(-1)}>Back</button>
          <button onClick={() => navigate(1)}>Forward</button>
        </>
      );
    }
    const user = userEvent.setup();
    const client = stubClient({ "GET /shop-api/v1/nfts": nfts([]) });
    render(
      <ShopHarness session="web3" path="/shop/lands?search=missing" route="/shop/lands">
        <LandsPage client={client} loadTiles={tiles} />
        <HistoryControls />
      </ShopHarness>,
    );
    const input = screen.getByRole("searchbox", { name: "Search LAND" });
    expect(input).toHaveValue("missing");
    const clear = await screen.findByRole("button", { name: "Clear filters" });
    clear.focus();
    await user.keyboard("{Enter}");
    expect(screen.getByLabelText("Current query")).toBeEmptyDOMElement();
    expect(input).toHaveValue("");

    await user.click(screen.getByRole("button", { name: "Back" }));
    expect(input).toHaveValue("missing");
    await user.click(screen.getByRole("button", { name: "Forward" }));
    expect(input).toHaveValue("");
    await user.type(input, "{Enter}");
    expect(screen.getByLabelText("Current query")).not.toHaveTextContent("missing");
  });

  it("keeps an unsubmitted search while editing other filters and discards it on Clear filters", async () => {
    const user = userEvent.setup();
    renderLands("web3", "/shop/lands?section=estates", { "GET /shop-api/v1/nfts": nfts([]) });
    const input = screen.getByRole("searchbox", { name: "Search LAND" });
    await user.type(input, "unfinished");
    await user.click(screen.getByRole("checkbox", { name: "Parcels" }));
    expect(input).toHaveValue("unfinished");
    await user.click(await screen.findByRole("button", { name: "Clear filters" }));
    expect(input).toHaveValue("");
  });

  it("filters for rent through the URL and asks the index for rentals", async () => {
    const client = renderLands("web3", "/shop/lands?isMap=false", { "GET /shop-api/v1/nfts": nfts([]) });
    const browse = () => nftReads(client).filter((q) => !q.has("owner"));
    await screen.findByText("No LAND matches these filters");
    fireEvent.click(screen.getByRole("radio", { name: "For Rent" }));
    await waitFor(() => expect(browse().length).toBe(2));
    const q = browse()[1]!;
    expect([q.get("isOnRent"), q.get("sortBy"), q.get("isOnSale")]).toEqual(["true", "rental_listing_date", null]);
    fireEvent.click(await screen.findByRole("checkbox", { name: "30 days" }));
    await waitFor(() => expect(browse().at(-1)!.getAll("rentalDays")).toEqual(["30"]));
  });

  it("leaves dissolved (0 LAND) estates out like upstream, unless a size filter is set", async () => {
    const client = renderLands("web3", "/shop/lands", { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    expect(nftReads(client)[0]!.get("minEstateSize")).toBe("1");
    fireEvent.click(screen.getByRole("checkbox", { name: "Parcels" }));
    await waitFor(() => expect(nftReads(client).length).toBe(2));
    expect(nftReads(client)[1]!.get("minEstateSize")).toBeNull();
  });

  it("filters by price in MANA: a typed bound on Enter, over a 0 to 4,000,000 MANA slider", async () => {
    const client = renderLands("web3", "/shop/lands", { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    expect(screen.getByRole("slider", { name: "Minimum price" })).toHaveAttribute("aria-valuetext", "0 MANA");
    expect(screen.getByRole("slider", { name: "Maximum price" })).toHaveAttribute("aria-valuetext", "4,000,000 MANA");
    const min = screen.getByRole("textbox", { name: "Min price in MANA" });
    fireEvent.change(min, { target: { value: "2500" } });
    fireEvent.keyDown(min, { key: "Enter" });
    await waitFor(() => expect(nftReads(client).at(-1)!.get("minPrice")).toBe("2500"));
    noCredits();
  });

  it.each([
    ["from 0", "/shop/lands", "1"],
    ["from 100 MANA", "/shop/lands?minPrice=100", "120"],
  ])("moves the minimum price one step %s with the keyboard and asks the index for it", async (_from, path, expected) => {
    const client = renderLands("web3", path, { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    const slider = screen.getByRole("slider", { name: "Minimum price" }) as HTMLInputElement;
    fireEvent.change(slider, { target: { value: String(Number(slider.value) + 1) } });
    fireEvent.keyUp(slider, { key: "ArrowRight" });
    await waitFor(() => expect(nftReads(client).at(-1)!.get("minPrice")).toBe(expected));
  });

  it("keeps a typed maximum price when the minimum handle moves, and a link's lone plaza maximum when its handle moves", async () => {
    const client = renderLands("web3", "/shop/lands?maxPrice=5000000&maxDistanceToPlaza=5", { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    const low = screen.getByRole("slider", { name: "Minimum price" }) as HTMLInputElement;
    fireEvent.change(low, { target: { value: String(Number(low.value) + 3) } });
    fireEvent.pointerUp(low);
    await waitFor(() => expect(nftReads(client).at(-1)!.get("minPrice")).toBe("3"));
    expect(nftReads(client).at(-1)!.get("maxPrice")).toBe("5000000");
    const far = screen.getByRole("slider", { name: "Maximum distance from a plaza" });
    fireEvent.change(far, { target: { value: "7" } });
    fireEvent.pointerUp(far);
    await waitFor(() => expect(nftReads(client).at(-1)!.get("maxDistanceToPlaza")).toBe("7"));
    expect(nftReads(client).at(-1)!.get("minDistanceToPlaza")).toBeNull();
  });

  it.each([
    ["the minimum onto a typed 2,400 maximum", "/shop/lands?maxPrice=2400", "Minimum price", "Maximum price", ["2400", "2400"]],
    ["the maximum onto a typed 2,600 minimum", "/shop/lands?minPrice=2600", "Maximum price", "Minimum price", ["2600", "2600"]],
    ["the minimum onto an 18-decimal maximum", "/shop/lands?maxPrice=2400.999999999999999999", "Minimum price", "Maximum price", ["2400.999999999999999999", "2400.999999999999999999"]],
    ["the maximum onto a long decimal minimum", "/shop/lands?minPrice=2600.0000000000001", "Maximum price", "Minimum price", ["2600.0000000000001", "2600.0000000000001"]],
  ])("sends the other bound's exact amount when dragging %s, never an empty range", async (_case, path, moved, still, expected) => {
    const client = renderLands("web3", path, { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    const handle = screen.getByRole("slider", { name: moved }) as HTMLInputElement;
    const other = screen.getByRole("slider", { name: still }) as HTMLInputElement;
    const reads = nftReads(client).length;
    fireEvent.change(handle, { target: { value: other.value } });
    fireEvent.pointerUp(handle);
    await waitFor(() => expect(nftReads(client).length).toBeGreaterThan(reads));
    const q = nftReads(client).at(-1)!;
    expect([q.get("minPrice"), q.get("maxPrice")]).toEqual(expected);
  });

  it.each([
    ["a negative amount on Enter", "/shop/lands", "-1", (el: HTMLElement) => fireEvent.keyDown(el, { key: "Enter" }), ""],
    ["a negative amount on leaving the field", "/shop/lands", "-1", (el: HTMLElement) => fireEvent.blur(el), ""],
    ["a malformed amount on leaving the field", "/shop/lands", "1.2.3", (el: HTMLElement) => fireEvent.blur(el), ""],
    ["a malformed amount on Enter", "/shop/lands", "1e", (el: HTMLElement) => fireEvent.keyDown(el, { key: "Enter" }), ""],
  ])("refuses %s and shows the committed minimum again", async (_case, path, typed, leave, committed) => {
    const client = renderLands("web3", path, { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    const reads = nftReads(client).length;
    const min = screen.getByRole("textbox", { name: "Min price in MANA" });
    fireEvent.change(min, { target: { value: typed } });
    leave(min);
    await waitFor(() => expect(min).toHaveValue(committed));
    expect(nftReads(client)).toHaveLength(reads);
  });

  it("drops the price bounds on Not for Sale, so picking On Sale again does not bring them back unseen", async () => {
    const client = renderLands("web3", "/shop/lands?minPrice=100&maxPrice=900", { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    fireEvent.click(screen.getByRole("radio", { name: "Not for Sale" }));
    await waitFor(() => expect(nftReads(client).at(-1)!.get("isOnSale")).toBe("false"));
    fireEvent.click(screen.getByRole("radio", { name: "On Sale" }));
    await waitFor(() => expect(nftReads(client).at(-1)!.get("isOnSale")).toBe("true"));
    const q = nftReads(client).at(-1)!;
    expect([q.get("minPrice"), q.get("maxPrice")]).toEqual([null, null]);
    expect(screen.queryByRole("button", { name: /Remove .*MANA filter/ })).toBeNull();
  });

  it("removes one rental period chip and keeps the others", async () => {
    const client = renderLands("web3", "/shop/lands?onlyOnRent=true&rentalDays=7&rentalDays=30", { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    fireEvent.click(screen.getByRole("button", { name: "Remove 30 days filter" }));
    await waitFor(() => expect(nftReads(client).at(-1)!.getAll("rentalDays")).toEqual(["7"]));
    expect(nftReads(client).at(-1)!.get("isOnRent")).toBe("true");
  });

  it("keeps a slider release and a filter changed right after it", async () => {
    const client = renderLands("web3", "/shop/lands", { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    const slider = screen.getByRole("slider", { name: "Minimum price" });
    fireEvent.change(slider, { target: { value: "1" } });
    fireEvent.pointerUp(slider);
    fireEvent.click(screen.getByRole("switch", { name: "Adjacent to road" }));
    await waitFor(() => expect(nftReads(client).at(-1)!.get("adjacentToRoad")).toBe("true"));
    await new Promise((resolve) => setTimeout(resolve, 500));
    const q = nftReads(client).at(-1)!;
    expect([q.get("minPrice"), q.get("adjacentToRoad")]).toEqual(["1", "true"]);
  });

  it("lets a minimum typed after a slider release win over it", async () => {
    const client = renderLands("web3", "/shop/lands", { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    const slider = screen.getByRole("slider", { name: "Minimum price" });
    fireEvent.change(slider, { target: { value: "1" } });
    fireEvent.pointerUp(slider);
    const min = screen.getByRole("textbox", { name: "Min price in MANA" });
    fireEvent.change(min, { target: { value: "50" } });
    fireEvent.keyDown(min, { key: "Enter" });
    await waitFor(() => expect(nftReads(client).at(-1)!.get("minPrice")).toBe("50"));
    await new Promise((resolve) => setTimeout(resolve, 500));
    expect(nftReads(client).at(-1)!.get("minPrice")).toBe("50");
  });

  it.each([
    ["price", "/shop/lands", "Minimum price", ["1", "3"], "minPrice", "3"],
    ["plaza", "/shop/lands?minDistanceToPlaza=1&maxDistanceToPlaza=10", "Maximum distance from a plaza", ["8", "6"], "maxDistanceToPlaza", "6"],
  ])("sends the latest release when a %s handle moves again", async (_kind, path, name, [first, second], param, expected) => {
    const client = renderLands("web3", path, { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    const slider = screen.getByRole("slider", { name });
    fireEvent.change(slider, { target: { value: first } });
    fireEvent.pointerUp(slider);
    fireEvent.change(slider, { target: { value: second } });
    await new Promise((resolve) => setTimeout(resolve, 520));
    fireEvent.pointerUp(slider);
    await waitFor(() => expect(nftReads(client).at(-1)!.get(param)).toBe(expected));
  });

  it.each([
    ["Clear all", () => fireEvent.click(screen.getByRole("button", { name: "Clear all" }))],
    ["its chip", () => fireEvent.click(screen.getByRole("button", { name: "Remove From 3 MANA filter" }))],
  ])("keeps a price removed with %s right after a slider release removed", async (_how, removeIt) => {
    const client = renderLands("web3", "/shop/lands?minPrice=1", { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    const slider = screen.getByRole("slider", { name: "Minimum price" });
    fireEvent.change(slider, { target: { value: "3" } });
    fireEvent.pointerUp(slider);
    removeIt();
    await waitFor(() => expect(nftReads(client).at(-1)!.get("minPrice")).toBeNull());
    await new Promise((resolve) => setTimeout(resolve, 500));
    expect(nftReads(client).at(-1)!.get("minPrice")).toBeNull();
  });

  it("keeps a run of slider releases in one history entry, and Back leaves it for good", async () => {
    function QueryAndBack() {
      const navigate = useNavigate();
      const { search } = useLocation();
      return (
        <>
          <output aria-label="Current query">{search}</output>
          <button onClick={() => navigate(-1)}>Back</button>
        </>
      );
    }
    const client = stubClient({ "GET /shop-api/v1/nfts": nfts([]) });
    render(
      <ShopHarness session="web3" path="/shop/lands?minPrice=1" route="/shop/lands">
        <LandsPage client={client} loadTiles={tiles} />
        <QueryAndBack />
      </ShopHarness>,
    );
    await screen.findByText("No LAND matches these filters");
    const slider = screen.getByRole("slider", { name: "Minimum price" });
    for (const step of ["2", "3", "4"]) {
      fireEvent.change(slider, { target: { value: step } });
      fireEvent.keyUp(slider, { key: "ArrowRight" });
    }
    expect(screen.getByLabelText("Current query")).toHaveTextContent("minPrice=4");
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    await waitFor(() => expect(screen.getByLabelText("Current query")).toHaveTextContent("minPrice=1"));
    await new Promise((resolve) => setTimeout(resolve, 500));
    expect(screen.getByLabelText("Current query")).toHaveTextContent("minPrice=1");
    expect(nftReads(client).at(-1)!.get("minPrice")).toBe("1");
  });

  it("starts a new slider run after Back, even on an entry with the same query", async () => {
    function QueryAndBack() {
      const navigate = useNavigate();
      const { search } = useLocation();
      return (
        <>
          <output aria-label="Current query">{search}</output>
          <button onClick={() => navigate(-1)}>Back</button>
        </>
      );
    }
    const client = stubClient({ "GET /shop-api/v1/nfts": nfts([]) });
    render(
      <ShopHarness session="web3" path="/shop/lands?minPrice=1" route="/shop/lands">
        <LandsPage client={client} loadTiles={tiles} />
        <QueryAndBack />
      </ShopHarness>,
    );
    await screen.findByText("No LAND matches these filters");
    const slider = screen.getByRole("slider", { name: "Minimum price" });
    const release = (value: string) => {
      fireEvent.change(slider, { target: { value } });
      fireEvent.pointerUp(slider);
    };
    release("2");
    release("1");
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    await waitFor(() => expect(screen.getByLabelText("Current query")).toHaveTextContent("minPrice=1"));
    release("3");
    expect(screen.getByLabelText("Current query")).toHaveTextContent("minPrice=3");
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    await waitFor(() => expect(screen.getByLabelText("Current query")).toHaveTextContent("minPrice=1"));
  });

  it("starts a new slider run after Forward onto the run's own entry", async () => {
    function QueryBackForward() {
      const navigate = useNavigate();
      const { search } = useLocation();
      return (
        <>
          <output aria-label="Current query">{search}</output>
          <button onClick={() => navigate(-1)}>Back</button>
          <button onClick={() => navigate(1)}>Forward</button>
        </>
      );
    }
    const client = stubClient({ "GET /shop-api/v1/nfts": nfts([]) });
    render(
      <ShopHarness session="web3" path="/shop/lands?minPrice=1" route="/shop/lands">
        <LandsPage client={client} loadTiles={tiles} />
        <QueryBackForward />
      </ShopHarness>,
    );
    await screen.findByText("No LAND matches these filters");
    const slider = screen.getByRole("slider", { name: "Minimum price" });
    const release = (value: string) => {
      fireEvent.change(slider, { target: { value } });
      fireEvent.pointerUp(slider);
    };
    release("2");
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    await waitFor(() => expect(screen.getByLabelText("Current query")).toHaveTextContent("minPrice=1"));
    fireEvent.click(screen.getByRole("button", { name: "Forward" }));
    await waitFor(() => expect(screen.getByLabelText("Current query")).toHaveTextContent("minPrice=2"));
    release("3");
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    await waitFor(() => expect(screen.getByLabelText("Current query")).toHaveTextContent("minPrice=2"));
  });

  it("checks a typed maximum against a minimum just set by the slider, and clears that minimum when below it", async () => {
    const client = renderLands("web3", "/shop/lands", { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    const slider = screen.getByRole("slider", { name: "Minimum price" });
    fireEvent.change(slider, { target: { value: "3" } });
    fireEvent.pointerUp(slider);
    const max = screen.getByRole("textbox", { name: "Max price in MANA" });
    fireEvent.change(max, { target: { value: "2" } });
    fireEvent.keyDown(max, { key: "Enter" });
    await waitFor(() => expect(nftReads(client).at(-1)!.get("maxPrice")).toBe("2"));
    expect(nftReads(client).at(-1)!.get("minPrice")).toBeNull();
  });

  it.each([
    ["a minimum over the maximum, typed first on the way to a higher range", "/shop/lands?minPrice=100&maxPrice=200", "Min price in MANA", "500", ["500", null]],
    ["a maximum under the minimum", "/shop/lands?minPrice=100&maxPrice=200", "Max price in MANA", "50", [null, "50"]],
    ["a minimum a hair over an 18-decimal maximum", "/shop/lands?maxPrice=2400.999999999999999999", "Min price in MANA", "2401", ["2401", null]],
  ])("sends %s and clears the other bound, so the range never inverts", async (_case, path, field, typed, [minPrice, maxPrice]) => {
    const client = renderLands("web3", path, { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    const input = screen.getByRole("textbox", { name: field });
    fireEvent.change(input, { target: { value: typed } });
    fireEvent.blur(input);
    await waitFor(() => expect(nftReads(client).at(-1)!.get(field.startsWith("Min") ? "minPrice" : "maxPrice")).toBe(typed));
    const q = nftReads(client).at(-1)!;
    expect([q.get("minPrice"), q.get("maxPrice")]).toEqual([minPrice, maxPrice]);
  });

  it("keeps the price and plaza sliders in separate history entries", async () => {
    function QueryAndBack() {
      const navigate = useNavigate();
      const { search } = useLocation();
      return (
        <>
          <output aria-label="Current query">{search}</output>
          <button onClick={() => navigate(-1)}>Back</button>
        </>
      );
    }
    const client = stubClient({ "GET /shop-api/v1/nfts": nfts([]) });
    render(
      <ShopHarness session="web3" path="/shop/lands?minDistanceToPlaza=1&maxDistanceToPlaza=10" route="/shop/lands">
        <LandsPage client={client} loadTiles={tiles} />
        <QueryAndBack />
      </ShopHarness>,
    );
    await screen.findByText("No LAND matches these filters");
    const price = screen.getByRole("slider", { name: "Minimum price" });
    fireEvent.change(price, { target: { value: "3" } });
    fireEvent.pointerUp(price);
    const plaza = screen.getByRole("slider", { name: "Maximum distance from a plaza" });
    fireEvent.change(plaza, { target: { value: "5" } });
    fireEvent.pointerUp(plaza);
    expect(screen.getByLabelText("Current query")).toHaveTextContent("maxDistanceToPlaza=5");
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    await waitFor(() => expect(screen.getByLabelText("Current query")).toHaveTextContent("maxDistanceToPlaza=10"));
    expect(screen.getByLabelText("Current query")).toHaveTextContent("minPrice=3");
  });

  it("keeps a maximum being typed when the slider commits the minimum", async () => {
    const client = renderLands("web3", "/shop/lands", { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    const max = screen.getByRole("textbox", { name: "Max price in MANA" });
    fireEvent.change(max, { target: { value: "20" } });
    const slider = screen.getByRole("slider", { name: "Minimum price" });
    fireEvent.change(slider, { target: { value: "3" } });
    fireEvent.pointerUp(slider);
    await waitFor(() => expect(nftReads(client).at(-1)!.get("minPrice")).toBe("3"));
    await new Promise((resolve) => setTimeout(resolve, 520));
    expect(max).toHaveValue("20");
    fireEvent.keyDown(max, { key: "Enter" });
    await waitFor(() => expect(nftReads(client).at(-1)!.get("maxPrice")).toBe("20"));
    expect(nftReads(client).at(-1)!.get("minPrice")).toBe("3");
  });

  it("clears only the chips' filters on Clear all, keeping the search, the sort and the owner scope", async () => {
    const client = renderLands("web3", "/shop/lands?search=plaza&owned=true&section=estates&sortBy=name", { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    const reads = nftReads(client).length;
    fireEvent.click(screen.getByRole("button", { name: "Clear all" }));
    await waitFor(() => expect(nftReads(client).length).toBeGreaterThan(reads));
    const q = nftReads(client).at(-1)!;
    expect([q.get("search"), q.get("sortBy"), q.get("isLand"), q.get("category")]).toEqual(["plaza", "name", "true", null]);
    expect(q.get("owner")).not.toBeNull();
  });

  it("offers Not for Sale, which asks the index for LAND with no open order and has no price filter", async () => {
    const client = renderLands("web3", "/shop/lands?minPrice=100", { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    fireEvent.click(screen.getByRole("radio", { name: "Not for Sale" }));
    await waitFor(() => expect(nftReads(client).at(-1)!.get("isOnSale")).toBe("false"));
    const q = nftReads(client).at(-1)!;
    expect([q.get("minPrice"), q.get("sortBy")]).toEqual([null, "newest"]);
    expect(screen.queryByRole("slider", { name: "Minimum price" })).toBeNull();
  });

  it("filters for LAND near a plaza with a 1 to 10 parcel distance slider", async () => {
    const client = renderLands("web3", "/shop/lands", { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    fireEvent.click(screen.getByRole("switch", { name: "Near a plaza" }));
    await waitFor(() => expect(nftReads(client).at(-1)!.get("maxDistanceToPlaza")).toBe("10"));
    expect(nftReads(client).at(-1)!.get("minDistanceToPlaza")).toBe("1");
    expect(screen.getByRole("slider", { name: "Maximum distance from a plaza" })).toHaveAttribute("aria-valuetext", "10 parcels");
  });

  it("loads the next page as the grid scrolls instead of paging, with skeletons below", async () => {
    let observed: ((entries: { isIntersecting: boolean }[]) => void) | null = null;
    vi.stubGlobal(
      "IntersectionObserver",
      class {
        constructor(cb: (entries: { isIntersecting: boolean }[]) => void) {
          observed = cb;
        }
        observe() {}
        disconnect() {}
        unobserve() {}
      },
    );
    const page = (n: number) => Array.from({ length: 24 }, (_, i) => parcelResult({ x: n * 100 + i, y: 0 }));
    const client = renderLands("web3", "/shop/lands", {
      "GET /shop-api/v1/nfts": (_req, url) => ({ body: { data: page(url.searchParams.get("skip") === "0" ? 0 : 1), total: 60 } }),
    });
    await waitFor(() => expect(screen.getAllByTestId("land-card").length).toBe(24));
    expect(screen.queryByRole("navigation", { name: "Pages" })).toBeNull();
    expect(screen.getAllByTestId("land-skeleton").length).toBe(4);
    await waitFor(() => expect(observed).toBeTypeOf("function"));
    act(() => observed!([{ isIntersecting: true }]));
    await waitFor(() => expect(screen.getAllByTestId("land-card").length).toBe(48));
    expect(nftReads(client).at(-1)!.get("skip")).toBe("24");
    vi.unstubAllGlobals();
  });

  it("says the index is catching up instead of showing an empty market", async () => {
    renderLands("web3", "/shop/lands?isMap=false", { "GET /shop-api/v1/nfts": nfts([], 503) });
    expect(await screen.findByText(/nft-indexer is catching up.*not an empty market/)).toBeInTheDocument();
    expect(screen.queryByText("No LAND matches these filters")).toBeNull();
  });

  it("shows a load failure with a retry", async () => {
    renderLands("web3", "/shop/lands?isMap=false", { "GET /shop-api/v1/nfts": { status: 500, body: { error: "boom" } } });
    expect(await screen.findByText("The LAND listings could not be loaded.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Try again" })).toBeInTheDocument();
  });

  it("draws the map from the atlas tiles, and an unmirrored grid is an outage with a way to the list", async () => {
    // The map paints only the marked parcels, each as one rectangle in the colour of the mark.
    const marks = recordMapMarks();
    renderLands("web3", "/shop/lands?isMap=true", {});
    const map = await screen.findByRole("region", { name: /LAND map: drag/ });
    await waitFor(() => expect(marks()).toBe(1));
    // The atlas image stays the base of the map after the tiles load.
    expect(map.querySelectorAll("img").length).toBe(1);
    fireEvent.click(screen.getByRole("checkbox", { name: "Available to rent" }));
    await waitFor(() => expect(marks()).toBe(2));
    fireEvent.click(screen.getByRole("checkbox", { name: "Available to buy" }));
    await waitFor(() => expect(marks()).toBe(1));
  });

  it("shows the map's age in its corner, and in the filter bar that covers that corner on phones, from one read", async () => {
    const reads: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) => {
        reads.push(url);
        return Response.json({ checkedAt: Date.now() - 12 * 60_000 });
      }),
    );
    try {
      render(
        <QueryClientProvider client={new QueryClient()}>
          <ShopHarness session="web3" path="/shop/lands?isMap=true" route="/shop/lands">
            <LandsPage client={stubClient({})} loadTiles={tiles} />
          </ShopHarness>
        </QueryClientProvider>,
      );
      const map = await screen.findByRole("region", { name: /LAND map: drag/ });
      await waitFor(() => expect(map.querySelector(".shop-landmap__status")).toHaveTextContent("Updated 12 min ago"));
      // lands.css shows the bar's copy, and hides the corner's, at 768px and below.
      expect(document.querySelector(".shop-lb-maptop .shop-lb-maptop__age")).toHaveTextContent("Updated 12 min ago");
      expect(reads.filter((url) => url.endsWith("/v2/tiles/info"))).toHaveLength(1);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("shows no age over the map's load error, in the bar or elsewhere", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => Response.json({ checkedAt: Date.now() - 12 * 60_000 })),
    );
    try {
      render(
        <QueryClientProvider client={new QueryClient()}>
          <ShopHarness session="web3" path="/shop/lands?isMap=true" route="/shop/lands">
            <LandsPage client={stubClient({})} loadTiles={async () => { throw new Error("boom"); }} />
          </ShopHarness>
        </QueryClientProvider>,
      );
      expect(await screen.findByText("The LAND map could not be loaded.")).toBeInTheDocument();
      expect(document.querySelector(".shop-lb-maptop__age")).toBeNull();
      expect(screen.queryByText(/Updated/)).toBeNull();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("shows the atlas image while the map waits for its tiles", async () => {
    renderLands("web3", "/shop/lands?isMap=true", {}, () => new Promise(() => {}));
    const map = await screen.findByRole("region", { name: /LAND map: drag/ });
    expect(screen.getByText("Loading the map…")).toBeInTheDocument();
    expect(map.querySelectorAll("img").length).toBe(1);
    expect(map.querySelector("canvas")).toBeNull();
  });

  it("reports a map that is not ready", async () => {
    renderLands("web3", "/shop/lands?isMap=true", {}, async () => {
      throw new MapNotReadyError();
    });
    expect(await screen.findByText("The LAND map is catching up and cannot be shown yet.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Show the list instead" }));
    await screen.findByRole("region", { name: "LAND results" });
  });

  it("tells a session without a web3 wallet what LAND needs, without mentioning credits", async () => {
    renderLands("web2", "/shop/lands?isMap=false", { "GET /shop-api/v1/nfts": nfts([]) });
    await waitFor(() => expect(walletNote()).not.toBeNull());
    expect(walletNote()).toHaveTextContent("LAND, estates and rentals are sold in MANA. Buying or renting LAND needs a web3 wallet holding MANA on Ethereum, and some ETH there to pay the network fee.");
    noCredits();
  });

  it.each([
    ["the list", "/shop/lands?isMap=false"],
    ["the map", "/shop/lands?isMap=true"],
  ])("tells every visitor on %s that LAND is bought with MANA and leads Buy MANA to the account's wallets", async (_view, path) => {
    renderLands("web3", path, { "GET /shop-api/v1/nfts": nfts([]) }, () => new Promise(() => {}));
    const lead = await screen.findByText("LAND purchases require MANA.");
    expect(lead.closest("p")).toHaveTextContent("LAND purchases require MANA. Don't have any? You can buy MANA with a credit or debit card.");
    fireEvent.click(screen.getByRole("button", { name: "Buy MANA" }));
    expect(await screen.findByTestId("elsewhere")).toBeInTheDocument();
  });

  it("opens the card dialog on Ethereum MANA from Buy MANA while the node sells MANA by card, leads its View balance to the wallets, and leads a signed-out visitor there", async () => {
    byCard.value = "on";
    try {
      renderLands("web3", "/shop/lands?isMap=false", { "GET /shop-api/v1/nfts": nfts([]) }, () => new Promise(() => {}));
      fireEvent.click(await screen.findByRole("button", { name: "Buy MANA" }));
      expect(await screen.findByRole("dialog", { name: "Buy MANA" })).toHaveAttribute("data-network", "ethereum");
      expect(screen.queryByTestId("elsewhere")).toBeNull();
      // View balance leaves the LAND page for the account's wallets, where the balance shows.
      fireEvent.click(screen.getByRole("button", { name: "View balance" }));
      expect(await screen.findByTestId("elsewhere")).toBeInTheDocument();
      cleanup();
      renderLands("signedOut", "/shop/lands?isMap=false", { "GET /shop-api/v1/nfts": nfts([]) }, () => new Promise(() => {}));
      fireEvent.click(await screen.findByRole("button", { name: "Buy MANA" }));
      expect(await screen.findByTestId("elsewhere")).toBeInTheDocument();
    } finally {
      byCard.value = "off";
    }
  });

  it("shows no wallet notice to a web3 session", async () => {
    renderLands("web3", "/shop/lands?isMap=false", { "GET /shop-api/v1/nfts": nfts([]) });
    await screen.findByText("No LAND matches these filters");
    expect(walletNote()).toBeNull();
  });
});

describe("/shop/token/:contract/:tokenId/manage", () => {
  const route = "/shop/token/:contractAddress/:tokenId/manage";
  const renderManage = (session: SessionKind, result: ReturnType<typeof parcelResult> | null, extra: Record<string, Answer> = {}, wallet?: ReturnType<typeof fakeWallet>, account = OWNER) => {
    const client = stubClient({ "GET /shop-api/v1/nfts": nfts(result ? [result] : []), ...extra });
    const contract = result?.nft.contractAddress ?? NET.land;
    const token = result?.nft.tokenId ?? "1";
    render(
      <ShopHarness session={session} account={account} provider={wallet ?? null} path={`/shop/token/${contract}/${token}/manage`} route={route}>
        <ManageAsset client={client} loadTiles={tiles} timing={timing} />
      </ShopHarness>,
    );
    return client;
  };

  it("lists every rental of the LAND, newest first, a page at a time by offset", async () => {
    const reads: URLSearchParams[] = [];
    const rentals = Array.from({ length: 14 }, (_, i) => rentalListing({ id: `rental-${i}`, status: "executed", tenant: TENANT }));
    renderManage(
      "web3",
      parcelResult(),
      {
        "GET /shop-api/v1/rentals-listings": (_req, url) => {
          reads.push(url.searchParams);
          const offset = Number(url.searchParams.get("offset") ?? 0);
          return { body: { ok: true, data: { results: rentals.slice(offset, offset + 12), total: rentals.length } } };
        },
      },
      fakeWallet({ account: OWNER, chainId: 1 }),
    );
    const history = await screen.findByRole("region", { name: "Latest rentals" });
    expect(within(history).getAllByRole("row")).toHaveLength(13);
    fireEvent.click(within(history).getByRole("button", { name: "Next" }));
    await waitFor(() => expect(within(screen.getByRole("region", { name: "Latest rentals" })).getAllByRole("row")).toHaveLength(3));
    const last = reads[reads.length - 1]!;
    expect(last.get("history")).toBe("true");
    expect(last.get("sortDirection")).toBe("desc");
    expect(last.get("offset")).toBe("12");
    expect(last.get("page")).toBeNull();
  });

  it("goes back to the last page of rentals when a later page comes back empty", async () => {
    let firstPageReads = 0;
    const rentals = Array.from({ length: 13 }, (_, i) => rentalListing({ id: `rental-${i}`, status: "executed", tenant: TENANT }));
    renderManage(
      "web3",
      parcelResult(),
      {
        "GET /shop-api/v1/rentals-listings": (_req, url) => {
          if (url.searchParams.get("offset") !== "0") return { body: { ok: true, data: { results: [], total: 12 } } };
          firstPageReads += 1;
          return { body: { ok: true, data: { results: rentals.slice(0, 12), total: firstPageReads === 1 ? 13 : 12 } } };
        },
      },
      fakeWallet({ account: OWNER, chainId: 1 }),
    );
    const history = await screen.findByRole("region", { name: "Latest rentals" });
    expect(within(history).getAllByRole("row")).toHaveLength(13);
    fireEvent.click(within(history).getByRole("button", { name: "Next" }));
    await waitFor(() => expect(firstPageReads).toBe(2));
    await waitFor(() => expect(within(screen.getByRole("region", { name: "Latest rentals" })).getAllByRole("row")).toHaveLength(13));
  });

  it("goes back a page, with its pager, when a page the total still covers comes back empty", async () => {
    const reads: string[] = [];
    const rentals = Array.from({ length: 25 }, (_, i) => rentalListing({ id: `rental-${i}`, status: "executed", tenant: TENANT }));
    renderManage(
      "web3",
      parcelResult(),
      {
        "GET /shop-api/v1/rentals-listings": (_req, url) => {
          const offset = url.searchParams.get("offset") ?? "0";
          reads.push(offset);
          // the count says 25 throughout, yet the second page answers with no rows for a moment
          return { body: { ok: true, data: { results: offset === "12" ? [] : rentals.slice(Number(offset), Number(offset) + 12), total: rentals.length } } };
        },
      },
      fakeWallet({ account: OWNER, chainId: 1 }),
    );
    const history = await screen.findByRole("region", { name: "Latest rentals" });
    expect(within(history).getAllByRole("row")).toHaveLength(13);
    fireEvent.click(within(history).getByRole("button", { name: "Next" }));
    await waitFor(() => expect(reads.filter((offset) => offset === "0")).toHaveLength(2));
    const back = await screen.findByRole("region", { name: "Latest rentals" });
    await waitFor(() => expect(within(back).getAllByRole("row")).toHaveLength(13));
    expect(within(back).getByRole("button", { name: "Next" })).toBeInTheDocument();
  });

  it("steps back one page from an empty last page, and stops on the page before it once its rows answer", async () => {
    const reads: string[] = [];
    const rentals = Array.from({ length: 25 }, (_, i) => rentalListing({ id: `rental-${i}`, status: "executed", tenant: TENANT }));
    renderManage(
      "web3",
      parcelResult(),
      {
        "GET /shop-api/v1/rentals-listings": (_req, url) => {
          const offset = url.searchParams.get("offset") ?? "0";
          reads.push(offset);
          // pages 1 and 2 hold 12 each; the third, which the total of 25 still covers, answers empty
          return { body: { ok: true, data: { results: offset === "24" ? [] : rentals.slice(Number(offset), Number(offset) + 12), total: rentals.length } } };
        },
      },
      fakeWallet({ account: OWNER, chainId: 1 }),
    );
    let history = await screen.findByRole("region", { name: "Latest rentals" });
    fireEvent.click(within(history).getByRole("button", { name: "Next" }));
    history = await screen.findByRole("region", { name: "Latest rentals" });
    await waitFor(() => expect(reads).toEqual(["0", "12"]));
    fireEvent.click(within(await screen.findByRole("region", { name: "Latest rentals" })).getByRole("button", { name: "Next" }));
    await waitFor(() => expect(reads).toEqual(["0", "12", "24", "12"]));
    history = await screen.findByRole("region", { name: "Latest rentals" });
    expect(within(history).getAllByRole("row")).toHaveLength(13);
    expect(within(history).getByRole("button", { name: "Previous" })).toBeEnabled();
    // and it stays there: no second step back to the first page
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
    expect(reads).toEqual(["0", "12", "24", "12"]);
  });

  it("shows the owner's sell and rent boxes, the Builder boundary and the highlights", async () => {
    const result = parcelResult({ order: saleOrder((4000n * MANA).toString()) });
    renderManage("web3", result, {}, fakeWallet({ account: OWNER, chainId: 1 }));
    expect(await screen.findByRole("heading", { name: "Selling" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Edit listing" })).toHaveAttribute("href", `/shop/token/${NET.land}/${result.nft.tokenId}/sell`);
    expect(screen.getByRole("link", { name: "Open in Creator Hub" })).toHaveAttribute("href", "/download/creator-hub");
    expect(screen.getByRole("link", { name: "Transfer" })).toHaveAttribute("href", `/shop/token/${NET.land}/${result.nft.tokenId}/transfer`);
    expect(screen.getByRole("button", { name: "List for rent" })).toBeEnabled();
    const highlights = await screen.findByRole("region", { name: "Highlights" });
    expect(within(highlights).getByText("Plaza")).toBeInTheDocument();
    noCredits();
  });

  it("keeps the Creator Hub action unavailable while LAND is rented", async () => {
    const rental = rentalListing({ status: "executed", tenant: TENANT });
    renderManage("web3", parcelResult({ rental }), {}, fakeWallet({ account: OWNER, chainId: 1 }));
    const link = await screen.findByRole("link", { name: "Open in Creator Hub" });
    expect(link).toHaveAttribute("aria-disabled", "true");
    expect(link).not.toHaveAttribute("href");
    expect(fireEvent.click(link)).toBe(false);
  });

  it("opens the removal confirmation from the outlined rental action without sending a transaction", async () => {
    const wallet = fakeWallet({ account: OWNER, chainId: 1, reads: [{ abi: erc721Abi, name: "isApprovedForAll", answer: () => true }] });
    renderManage("web3", parcelResult({ rental: rentalListing() }), {}, wallet);
    const opener = await enabledButton("Edit listing");
    fireEvent.click(opener);
    const editor = await screen.findByRole("dialog", { name: "Edit listing" });
    const remove = await within(editor).findByRole("button", { name: "Remove listing" });
    expect(remove).toHaveAttribute("data-tone", "danger");
    expect(remove).toHaveAttribute("data-variant", "outline");
    fireEvent.click(remove);
    const confirmation = await screen.findByRole("dialog", { name: "Remove listing" });
    expect(confirmation.matches("dialog[open]")).toBe(true);
    expect(wallet.sent).toHaveLength(0);
    fireEvent.keyDown(confirmation, { key: "Escape" });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(opener).toHaveFocus();
  });

  it("marks removal as destructive in the rental confirmation", () => {
    const rental = rentalListing();
    const asset = { chainId: 1, contractAddress: NET.land, tokenId: rental.tokenId, openRentalId: rental.id, category: "parcel" as const };
    render(<RentalTxModal kind="remove" account={OWNER} provider={fakeWallet({ account: OWNER, chainId: 1 })}
      asset={asset} rental={rental} onDone={vi.fn()} onClose={vi.fn()} />);
    expect(screen.getByRole("button", { name: "Remove listing" })).toHaveAttribute("data-tone", "danger");
    expect(screen.getByRole("button", { name: "Cancel" })).not.toHaveAttribute("data-tone");
  });

  it("holds the removal dialog open while the wallet request is pending", async () => {
    const wallet = fakeWallet({ account: OWNER, chainId: 1 });
    const request = wallet.request.bind(wallet);
    let rejectTransaction!: (error: Error) => void;
    const pending = new Promise<never>((_resolve, reject) => { rejectTransaction = reject; });
    vi.spyOn(wallet, "request").mockImplementation((args) => args.method === "eth_sendTransaction" ? pending : request(args));

    const rental = rentalListing();
    const asset = { chainId: 1, contractAddress: NET.land, tokenId: rental.tokenId, openRentalId: rental.id, category: "parcel" as const };
    const onClose = vi.fn();
    render(<RentalTxModal kind="remove" account={OWNER} provider={wallet}
      asset={asset} rental={rental} onDone={vi.fn()} onClose={onClose} />);

    const dialog = screen.getByRole("dialog", { name: "Remove listing" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove listing" }));
    expect(await within(dialog).findByRole("status")).toHaveTextContent("Confirm the transaction in your wallet");
    expect(within(dialog).getByRole("button", { name: "Cancel" })).toBeDisabled();
    fireEvent.keyDown(dialog, { key: "Escape" });
    fireEvent(dialog, new Event("cancel", { cancelable: true }));
    expect(onClose).not.toHaveBeenCalled();

    rejectTransaction(Object.assign(new Error("User rejected the request."), { code: 4001 }));
    expect(await within(dialog).findByRole("button", { name: "Try again" })).toBeEnabled();
    fireEvent.keyDown(dialog, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(wallet.sent).toHaveLength(0);
  });

  it("refuses a visitor who does not own the LAND", async () => {
    renderManage("web3", parcelResult(), {}, fakeWallet({ account: TENANT, chainId: 1 }), TENANT);
    expect(await screen.findByText(/You are not the owner of Parcel 12,-4/)).toBeInTheDocument();
  });

  it("asks a signed-out visitor to sign in", async () => {
    const onSignIn = vi.fn();
    const client = stubClient({ "GET /shop-api/v1/nfts": nfts([parcelResult()]) });
    render(
      <ShopHarness session="signedOut" path={`/shop/token/${NET.land}/1/manage`} route={route} host={{ onSignIn }}>
        <ManageAsset client={client} loadTiles={tiles} />
      </ShopHarness>,
    );
    fireEvent.click(await screen.findByRole("button", { name: "Connect" }));
    expect(onSignIn).toHaveBeenCalled();
  });

  it("explains the index outage", async () => {
    const client = stubClient({ "GET /shop-api/v1/nfts": nfts([], 503) });
    render(
      <ShopHarness session="web3" account={OWNER} path={`/shop/token/${NET.land}/1/manage`} route={route}>
        <ManageAsset client={client} loadTiles={tiles} />
      </ShopHarness>,
    );
    expect(await screen.findByText("This asset cannot be shown right now: nft-indexer is catching up")).toBeInTheDocument();
  });

  it("tells a web2 owner that LAND transactions need a web3 wallet and disables them", async () => {
    renderManage("web2", parcelResult());
    expect(await screen.findByRole("note")).toHaveTextContent("need a web3 wallet");
    expect(screen.getByRole("button", { name: "List for rent" })).toBeDisabled();
  });

  it("lists the LAND for rent: approval check, form, confirmation, signed post", async () => {
    const wallet = fakeWallet({
      account: OWNER,
      chainId: 1,
      reads: [
        { abi: erc721Abi, name: "isApprovedForAll", answer: () => true },
        { abi: rentalsAbi, name: "getContractIndex", answer: () => 0n },
        { abi: rentalsAbi, name: "getSignerIndex", answer: () => 0n },
        { abi: rentalsAbi, name: "getAssetIndex", answer: () => 0n },
      ],
    });
    const client = renderManage("web3", parcelResult(), { "POST /shop-api/v1/rentals-listings": { body: { ok: true, data: rentalListing() } } }, wallet);
    fireEvent.click(await enabledButton("List for rent"));
    const dialog = await screen.findByRole("dialog", { name: "List for Rent" });
    await within(dialog).findByLabelText(/Price per day/);
    expect(within(dialog).getByRole("button", { name: "List for rent" })).toBeDisabled();
    fireEvent.change(within(dialog).getByLabelText(/Price per day/), { target: { value: "25" } });
    fireEvent.click(within(dialog).getByRole("checkbox", { name: "30 days" }));
    fireEvent.click(within(dialog).getByRole("button", { name: "List for rent" }));
    const confirmation = await screen.findByRole("dialog", { name: "Confirm Listing" });
    fireEvent.click(within(confirmation).getByRole("button", { name: "Confirm" }));
    expect(await screen.findByText("Parcel 12,-4 is listed for rent.")).toBeInTheDocument();
    const post = client.requests.find((r) => r.method === "POST")!;
    expect(JSON.parse(post.body!).periods).toEqual([{ minDays: 30, maxDays: 30, pricePerDay: (25n * MANA).toString() }]);
    expect(wallet.signed).toHaveLength(1);
  });

  it("asks for the Rentals operator approval before the listing form", async () => {
    const wallet = fakeWallet({ account: OWNER, chainId: 1, reads: [{ abi: erc721Abi, name: "isApprovedForAll", answer: () => false }], writes: [erc721Abi] });
    renderManage("web3", parcelResult(), {}, wallet);
    fireEvent.click(await enabledButton("List for rent"));
    fireEvent.click(await screen.findByRole("button", { name: "Proceed" }));
    await waitFor(() => expect(wallet.sent[0]).toMatchObject({ fn: "setApprovalForAll", to: NET.land, args: [NET.rentals, true] }));
  });

  it("claims a LAND whose listing ended while the Rentals contract holds it", async () => {
    const rental = rentalListing({ status: "cancelled" });
    const result = parcelResult({ owner: NET.rentals, rental });
    const wallet = fakeWallet({ account: OWNER, chainId: 1, writes: [rentalsAbi] });
    renderManage("web3", result, { "PATCH /shop-api/v1/rentals-listings/rental-1": { body: { ok: true, data: { ...rental, status: "claimed" } } } }, wallet);
    expect(await screen.findByText(/still unclaimed/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Transfer" })).toBeDisabled();
    fireEvent.click(await enabledButton("Claim Parcel"));
    const dialog = await screen.findByRole("dialog", { name: "Claim Parcel" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Claim Parcel" }));
    expect(await screen.findByText("Parcel 12,-4 is back in your wallet.")).toBeInTheDocument();
    expect(wallet.sent[0]).toMatchObject({ fn: "claim" });
  });

  it("sends a NAME to the Creator Hub for its World", async () => {
    const client = stubClient({ "GET /shop-api/v1/nfts": nfts([nameResult()]) });
    render(
      <ShopHarness session="web3" account={OWNER} path={`/shop/token/${NET.nameRegistrar}/1/manage`} route={route}>
        <ManageAsset client={client} />
      </ShopHarness>,
    );
    expect(await screen.findByRole("link", { name: "Open in Creator Hub" })).toHaveAttribute("href", "/download/creator-hub");
  });
});

describe("/shop/token/:contract/:tokenId/rent", () => {
  const route = "/shop/token/:contractAddress/:tokenId/rent";
  const renting = () => parcelResult({ rental: rentalListing() });
  const renderRent = (session: SessionKind, result: ReturnType<typeof parcelResult>, opts: { wallet?: ReturnType<typeof fakeWallet>; extra?: Record<string, Answer>; account?: string; host?: Record<string, unknown> } = {}) => {
    const client = stubClient({ "GET /shop-api/v1/nfts": nfts([result]), ...opts.extra });
    const reader = opts.wallet ? readerOf(opts.wallet) : undefined;
    render(
      <ShopHarness session={session} account={opts.account ?? TENANT} provider={opts.wallet ?? null} path={`/shop/token/${result.nft.contractAddress}/${result.nft.tokenId}/rent`} route={route} host={opts.host}>
        <RentPage client={client} loadTiles={tiles} reader={reader} timing={timing} />
      </ShopHarness>,
    );
    return client;
  };

  it("rents for a chosen period in MANA: exact total, price re-entry, allowance, acceptListing, confirmation", async () => {
    const wallet = fakeWallet({
      account: TENANT,
      chainId: 1,
      reads: [
        { abi: erc20Abi, name: "balanceOf", answer: () => 100n * MANA },
        { abi: erc20Abi, name: "allowance", answer: () => 0n },
      ],
      writes: [rentalsAbi],
    });
    const result = renting();
    renderRent("web3", result, { wallet, extra: { "PATCH /shop-api/v1/rentals-listings/rental-1": { body: { ok: true, data: rentalListing({ status: "executed", startedAt: Date.now(), rentedDays: 30, tenant: TENANT }) } } } });
    fireEvent.click(await screen.findByRole("radio", { name: "30 days" }));
    expect(screen.getByRole("region", { name: "Pay with MANA" })).toHaveTextContent("Total30");
    fireEvent.click(await enabledButton("Rent"));
    fireEvent.change(screen.getByLabelText("Price (MANA)"), { target: { value: "30" } });
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(await screen.findByRole("heading", { name: "LAND rented" })).toBeInTheDocument();
    expect(wallet.sent.map((t) => t.fn)).toEqual(["approve", "acceptListing"]);
    expect(screen.getByRole("link", { name: /Manage LAND/ })).toHaveAttribute("href", "/download/creator-hub");
    noCredits();
  });

  it("keeps Confirm disabled until the re-entered price matches", async () => {
    const wallet = fakeWallet({ account: TENANT, chainId: 1, reads: [{ abi: erc20Abi, name: "balanceOf", answer: () => 100n * MANA }] });
    renderRent("web3", renting(), { wallet });
    fireEvent.click(await screen.findByRole("radio", { name: "7 days" }));
    fireEvent.click(await enabledButton("Rent"));
    fireEvent.change(screen.getByLabelText("Price (MANA)"), { target: { value: "13" } });
    expect(screen.getByRole("button", { name: "Confirm" })).toBeDisabled();
    fireEvent.change(screen.getByLabelText("Price (MANA)"), { target: { value: "14" } });
    expect(screen.getByRole("button", { name: "Confirm" })).toBeEnabled();
  });

  it("says a web3 wallet does not hold enough MANA", async () => {
    const wallet = fakeWallet({ account: TENANT, chainId: 1, reads: [{ abi: erc20Abi, name: "balanceOf", answer: () => 5n * MANA }] });
    renderRent("web3", renting(), { wallet });
    fireEvent.click(await screen.findByRole("radio", { name: "30 days" }));
    expect(await screen.findByText("You don't have enough MANA to rent this LAND for that period.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Rent" })).toBeDisabled();
    noCredits();
  });

  it("asks a wallet on the wrong network to switch, from a click", async () => {
    const wallet = fakeWallet({ account: TENANT, chainId: 137, reads: [{ abi: erc20Abi, name: "balanceOf", answer: () => 100n * MANA }] });
    renderRent("web3", renting(), { wallet });
    fireEvent.click(await screen.findByRole("button", { name: "Switch to Ethereum" }));
    await waitFor(() => expect(wallet.chainId).toBe(1));
  });

  it("gives a web2 buyer the MANA guidance: network, exact balance, gas, the account's wallet, the item kept, no credits", async () => {
    const onConnectWallet = vi.fn();
    renderRent("web2", renting(), { host: { onConnectWallet } });
    fireEvent.click(await screen.findByRole("radio", { name: "30 days" }));
    const guidance = await screen.findByRole("region", { name: "This purchase is paid in MANA" });
    expect(guidance).toHaveTextContent("LAND, estates and rentals are sold in MANA.");
    expect(guidance).toHaveTextContent("30 MANA on Ethereum");
    expect(guidance).toHaveTextContent("Some ETH on Ethereum to pay the network fee (gas).");
    fireEvent.click(within(guidance).getByRole("button", { name: /Connect the wallet for/ }));
    expect(onConnectWallet).toHaveBeenCalled();
    expect(JSON.parse(sessionStorage.getItem("dcl-shop-wallet-return:v1")!)).toMatchObject({ itemHref: `/shop/token/${NET.land}/${renting().nft.tokenId}` });
    expect(screen.queryByRole("button", { name: "Rent" })).toBeNull();
    noCredits();
  });

  it("asks a signed-out visitor to sign in with a wallet", async () => {
    renderRent("signedOut", renting());
    fireEvent.click(await screen.findByRole("radio", { name: "7 days" }));
    expect(await screen.findByRole("button", { name: "Sign in with a wallet" })).toBeInTheDocument();
  });

  it("does not offer a parcel of an estate, an unlisted LAND or the owner's own", async () => {
    renderRent("web3", parcelResult({ rental: rentalListing(), estate: { name: "Big", tokenId: "9" } }), { wallet: fakeWallet({ account: TENANT, chainId: 1 }) });
    expect(await screen.findByText(/not possible to rent a parcel that belongs to an Estate/)).toBeInTheDocument();
  });

  it("says when the LAND is not listed for rent", async () => {
    renderRent("web3", parcelResult(), { wallet: fakeWallet({ account: TENANT, chainId: 1 }) });
    expect(await screen.findByText(/not listed for rent right now/)).toBeInTheDocument();
  });

  it("recognizes the owner", async () => {
    renderRent("web3", renting(), { wallet: fakeWallet({ account: OWNER, chainId: 1 }), account: OWNER });
    expect(await screen.findByRole("link", { name: "Manage its rental listing" })).toBeInTheDocument();
  });

  it("refuses to sign when the wallet moved to another account, and says whose LAND it would be", async () => {
    const wallet = fakeWallet({ account: TENANT, chainId: 1, reads: [{ abi: erc20Abi, name: "balanceOf", answer: () => 100n * MANA }] });
    renderRent("web3", renting(), { wallet });
    fireEvent.click(await screen.findByRole("radio", { name: "30 days" }));
    await act(async () => wallet.emit("accountsChanged", ["0x00000000000000000000000000000000000000cc"]));
    expect(await screen.findByText(/Your wallet switched to 0x00000000000000000000000000000000000000cc/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Rent" })).toBeDisabled();
  });

  it("binds an estate rental to the registry fingerprint", async () => {
    const fp = `0x${"cd".repeat(32)}`;
    const wallet = fakeWallet({
      account: TENANT,
      chainId: 1,
      reads: [
        { abi: erc20Abi, name: "balanceOf", answer: () => 100n * MANA },
        { abi: erc20Abi, name: "allowance", answer: () => 100n * MANA },
        { abi: estateRegistryAbi, name: "getFingerprintV2", answer: () => fp },
      ],
      writes: [rentalsAbi],
    });
    const result = estateResult({ rental: rentalListing({ contractAddress: NET.estate, tokenId: "4213" }) });
    renderRent("web3", result, { wallet, extra: { "PATCH /shop-api/v1/rentals-listings/rental-1": { body: { ok: true, data: rentalListing({ status: "executed" }) } } } });
    fireEvent.click(await screen.findByRole("radio", { name: "7 days" }));
    fireEvent.click(await enabledButton("Rent"));
    fireEvent.change(screen.getByLabelText("Price (MANA)"), { target: { value: "14" } });
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    await screen.findByRole("heading", { name: "LAND rented" });
    expect((wallet.sent[0]!.args as unknown[])[4]).toBe(fp);
  });

  it("shows a declined wallet request as an answer, with a way back", async () => {
    const wallet = fakeWallet({ account: TENANT, chainId: 1, reads: [{ abi: erc20Abi, name: "balanceOf", answer: () => 100n * MANA }, { abi: erc20Abi, name: "allowance", answer: () => 100n * MANA }], writes: [rentalsAbi] });
    wallet.reject.add("eth_sendTransaction");
    renderRent("web3", renting(), { wallet });
    fireEvent.click(await screen.findByRole("radio", { name: "7 days" }));
    fireEvent.click(await enabledButton("Rent"));
    fireEvent.change(screen.getByLabelText("Price (MANA)"), { target: { value: "14" } });
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(await screen.findByText("You declined the request in your wallet. Nothing was sent.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Try again" })).toBeInTheDocument();
  });
});

// @vitest-environment jsdom
import "../test-setup";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";

import { marketplaceOn } from "../market/testing-flags";
import { CHAIN } from "@shop/model/chain";
import { BOOK } from "@shop/payment/fixtures";
import { requireContracts } from "@/data/lib/shop/checkout/chain/contracts";
import { relayedApproval } from "@dcl/one-ui/apps/shop/checkout/fakes";
import { createDemo, DemoShell, type DemoScenario } from "./demo";
import SettingsPage from "./SettingsPage";
import { ShopManaHeldContext } from "@dcl/one-ui/apps/shop/capabilities";

function renderSettings(s: Partial<DemoScenario> = {}) {
  const demo = createDemo({
    session: "web3",
    handlers: { nfts: () => ({ data: [{ nft: { contractAddress: BOOK.collection, chainId: 137 } }] }) },
    ...s,
  });
  render(
    <DemoShell demo={demo} path="/shop/settings">
      <SettingsPage />
    </DemoShell>,
  );
  return demo;
}

const rowOf = (name: RegExp, chain: string) =>
  screen.getAllByTestId("authorization").find((r) => name.test(r.textContent ?? "") && (r.textContent ?? "").includes(`on ${chain}`))!;

describe("the settings page (authorizations)", () => {
  beforeEach(() => marketplaceOn());

  it("signed out: draws the Marketplace's Get Started sign-in page", () => {
    renderSettings({ session: "signedOut" });
    expect(screen.getByTestId("settings-signed-out")).toBeTruthy();
    expect(screen.getByRole("heading", { name: "Get Started" })).toBeTruthy();
  });

  it("shows the address row and upstream's authorization groups", async () => {
    renderSettings();
    expect(screen.getByText("Copy address")).toBeTruthy();
    for (const g of ["For buying", "For bidding", "For renting"]) expect(screen.getByRole("group", { name: g })).toBeTruthy();
    expect(within(screen.getByRole("group", { name: "For bidding" })).getAllByTestId("authorization")).toHaveLength(2);
    expect(within(screen.getByRole("group", { name: "For renting" })).getAllByTestId("authorization")[0]!.textContent).toContain("Rentals");
  });

  it("lists MANA allowances per chain and the granted selling approvals of held collections, read from the chain", async () => {
    const demo = createDemo({ session: "web3", handlers: { nfts: () => ({ data: [{ nft: { contractAddress: BOOK.collection, chainId: 137 } }] }) } });
    demo.chain.allowances.set(`137:${BOOK.buyer}:0xe38ef22abe871513555cba89adfe45ab4f548ada`, 10n ** 30n);
    demo.chain.approvals.set(`137:${BOOK.collection.toLowerCase()}:${BOOK.buyer}:0xe38ef22abe871513555cba89adfe45ab4f548ada`, true);
    render(
      <DemoShell demo={demo} path="/shop/settings">
        <SettingsPage />
      </DemoShell>,
    );
    await waitFor(() => expect(rowOf(/OffChainMarketplaceV3/, "Polygon").textContent).toContain("Authorized"));
    expect(rowOf(/CollectionStore/, "Polygon").textContent).toContain("Not authorized");
    expect(screen.getAllByTestId("authorization").some((r) => (r.textContent ?? "").includes("Ethereum"))).toBe(true);
    await waitFor(() => expect(screen.getByRole("group", { name: "For selling" })).toBeTruthy());
    expect(within(screen.getByRole("group", { name: "For selling" })).getAllByTestId("authorization")).toHaveLength(1);
  });

  it("a Polygon allowance is granted relayed, from the buyer's click", async () => {
    const demo = renderSettings();
    const row = await waitFor(() => {
      const r = rowOf(/CollectionStore/, "Polygon");
      expect(r.textContent).toContain("Not authorized");
      return r;
    });
    await act(async () => fireEvent.click(within(row).getByRole("switch")));
    await waitFor(() => expect(rowOf(/CollectionStore/, "Polygon").textContent).toContain("Authorized"));
    expect(demo.relay.posts).toHaveLength(1);
  });

  it("an Ethereum change needs the wallet on Ethereum: it asks to switch, never switches by itself", async () => {
    const demo = renderSettings();
    const row = await waitFor(() => {
      const r = rowOf(/OffChainMarketplaceV3/, "Ethereum");
      expect(r.textContent).toContain("Not authorized");
      return r;
    });
    await act(async () => fireEvent.click(within(row).getByRole("switch")));
    const alert = await within(rowOf(/OffChainMarketplaceV3/, "Ethereum")).findByRole("alert");
    expect(alert.textContent).toContain("Switch your wallet to Ethereum");
    expect(demo.wallet.chainId).toBe(137);
    await act(async () => fireEvent.click(within(alert).getByRole("button", { name: "Switch to Ethereum" })));
    expect(demo.wallet.chainId).toBe(1);
  });

  it("never offers to grant the CreditsManager: it has no row while it holds no allowance", async () => {
    renderSettings();
    await waitFor(() => expect(rowOf(/CollectionStore/, "Polygon").textContent).toContain("Not authorized"));
    expect(screen.getAllByTestId("authorization").some((r) => /CreditsManager/.test(r.textContent ?? ""))).toBe(false);
  });

  it("an allowance the CreditsManager holds from before is listed, and its switch only revokes it", async () => {
    const manager = requireContracts(CHAIN.POLYGON).creditsManager!.address.toLowerCase();
    const demo = createDemo({ session: "web3", handlers: { nfts: () => ({ data: [] }) } });
    demo.chain.allowances.set(`137:${BOOK.buyer}:${manager}`, 10n ** 30n);
    render(
      <DemoShell demo={demo} path="/shop/settings">
        <SettingsPage />
      </DemoShell>,
    );
    const row = await waitFor(() => {
      const r = rowOf(/CreditsManager contract/, "Polygon");
      expect(r.textContent).toContain("Authorized");
      return r;
    });
    expect(row.textContent).toContain("Purchases with Credits and MANA approve it only what each one needs");
    await act(async () => fireEvent.click(within(row).getByRole("switch")));
    await waitFor(() => expect(screen.getAllByTestId("authorization").some((r) => /CreditsManager contract/.test(r.textContent ?? ""))).toBe(false));
    expect(demo.relay.posts.map(relayedApproval)).toEqual([{ owner: BOOK.buyer.toLowerCase(), spender: manager, amount: 0n }]);
  });

  it("a web2 account holding Polygon MANA is offered no bidding or renting grants: those are a web3 wallet's", async () => {
    const demo = createDemo({ session: "web2", handlers: { nfts: () => ({ data: [{ nft: { contractAddress: BOOK.collection, chainId: 137 } }] }) } });
    render(
      <DemoShell demo={demo} path="/shop/settings">
        <ShopManaHeldContext.Provider value={true}>
          <SettingsPage />
        </ShopManaHeldContext.Provider>
      </DemoShell>,
    );
    await waitFor(() => expect(screen.getAllByTestId("authorization").length).toBeGreaterThan(0));
    for (const g of ["For bidding", "For renting"]) expect(screen.queryByRole("group", { name: g })).toBeNull();
  });

  it("a managed wallet sees them read-only", async () => {
    renderSettings({ session: "web2" });
    expect(screen.getByText("Handled for you")).toBeTruthy();
    await waitFor(() => expect(screen.getAllByRole("switch").length).toBeGreaterThan(0));
    expect(screen.getAllByRole("switch").every((b) => (b as HTMLButtonElement).disabled)).toBe(true);
  });
});

describe("the settings page without the Marketplace", () => {
  it("is open, and lists only the Shop's own approvals: no marketplaces, bids, rentals or selling", async () => {
    let scanned = 0;
    renderSettings({
      handlers: {
        nfts: () => {
          scanned += 1;
          return { data: [{ nft: { contractAddress: BOOK.collection, chainId: 137 } }] };
        },
      },
    });
    await waitFor(() => expect(rowOf(/CollectionStore/, "Polygon").textContent).toContain("Not authorized"));
    expect(screen.getByRole("group", { name: "For buying" })).toBeTruthy();
    for (const g of ["For bidding", "For renting", "For selling"]) expect(screen.queryByRole("group", { name: g })).toBeNull();
    expect(screen.getAllByTestId("authorization").some((r) => /Marketplace/.test(r.textContent ?? ""))).toBe(false);
    // The held collections are still read, so a selling approval granted before can be revoked.
    await waitFor(() => expect(scanned).toBeGreaterThan(0));
  });

  it("still lists a Marketplace approval the account granted earlier, so it can be revoked, and only that one", async () => {
    const demo = createDemo({ session: "web3" });
    demo.chain.allowances.set(`137:${BOOK.buyer}:0xe38ef22abe871513555cba89adfe45ab4f548ada`, 10n ** 30n);
    render(
      <DemoShell demo={demo} path="/shop/settings">
        <SettingsPage />
      </DemoShell>,
    );
    const group = await screen.findByRole("group", { name: "Granted to the Marketplace" });
    const rows = within(group).getAllByTestId("authorization");
    expect(rows).toHaveLength(1);
    expect(rows[0]!.textContent).toMatch(/OffChainMarketplaceV3/);
    expect(rows[0]!.textContent).toContain("Polygon");
    expect(rows[0]!.textContent).toContain("Authorized");
    for (const g of ["For bidding", "For renting", "For selling"]) expect(screen.queryByRole("group", { name: g })).toBeNull();
  });

  it("lists a selling approval of a held collection granted earlier, so it can be revoked", async () => {
    const demo = createDemo({ session: "web3", handlers: { nfts: () => ({ data: [{ nft: { contractAddress: BOOK.collection, chainId: 137 } }] }) } });
    demo.chain.approvals.set(`137:${BOOK.collection.toLowerCase()}:${BOOK.buyer}:0xe38ef22abe871513555cba89adfe45ab4f548ada`, true);
    render(
      <DemoShell demo={demo} path="/shop/settings">
        <SettingsPage />
      </DemoShell>,
    );
    const group = await screen.findByRole("group", { name: "Granted to the Marketplace" });
    await waitFor(() => expect(within(group).getAllByTestId("authorization").some((r) => (r.textContent ?? "").includes("Authorized"))).toBe(true));
    expect(screen.queryByRole("group", { name: "For selling" })).toBeNull();
  });
});

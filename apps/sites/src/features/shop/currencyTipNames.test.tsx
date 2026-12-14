// @vitest-environment jsdom
// The currency tip keeps its own chain table (the generic component reads nothing of the Shop's model): these cases hold
// the names it draws to the Shop's own (`chainLabel`), so the two cannot drift apart.
import "./test-setup";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it } from "vitest";
import { CurrencyTips, ShopManaMark, type CurrencyTipChains } from "@dcl/one-ui";
import { CHAIN, chainLabel, isPolygon } from "@shop/model/chain";

afterEach(cleanup);

/** The tip a MANA mark draws on hover, under a host with `chains` (none: no host chains). */
async function tipOf(mark: { network: "ethereum" | "polygon"; chainId?: number }, chains?: CurrencyTipChains) {
  const { container, unmount } = render(
    <CurrencyTips chains={chains}>
      <ShopManaMark network={mark.network} chainId={mark.chainId} />
    </CurrencyTips>,
  );
  await userEvent.hover(container.querySelector("svg")!);
  const tips = screen.getAllByRole("tooltip").map((tip) => tip.textContent);
  unmount();
  return tips;
}

const SUPPORTED = Object.values(CHAIN);
const networkOf = (chainId: number) => (isPolygon(chainId) ? "polygon" : "ethereum");

describe("when a currency tip names a MANA mark's chain", () => {
  it.each(SUPPORTED)("should name chain %i as the Shop does, from the mark's own chain with no host chains", async (chainId) => {
    expect(await tipOf({ network: networkOf(chainId), chainId })).toEqual([`MANA on ${chainLabel(chainId)}`]);
  });

  it.each(SUPPORTED)("should name chain %i as the Shop does, from the host's chain for a mark that knows only its network", async (chainId) => {
    const chains = isPolygon(chainId) ? { polygon: chainId } : { ethereum: chainId };
    expect(await tipOf({ network: networkOf(chainId) }, chains)).toEqual([`MANA on ${chainLabel(chainId)}`]);
  });

  it("should name the mark's own chain over the host's", async () => {
    expect(await tipOf({ network: "polygon", chainId: CHAIN.AMOY }, { polygon: CHAIN.POLYGON })).toEqual([`MANA on ${chainLabel(CHAIN.AMOY)}`]);
    expect(await tipOf({ network: "ethereum", chainId: CHAIN.ETHEREUM }, { ethereum: CHAIN.SEPOLIA })).toEqual([`MANA on ${chainLabel(CHAIN.ETHEREUM)}`]);
  });

  it("should fall back to the network its art shows for a chain neither knows, where the Shop says the chain's number", async () => {
    expect(chainLabel(999)).toBe("Chain 999");
    expect(await tipOf({ network: "polygon", chainId: 999 })).toEqual(["MANA on Polygon"]);
    expect(await tipOf({ network: "ethereum", chainId: 999 })).toEqual(["MANA on Ethereum"]);
  });
});

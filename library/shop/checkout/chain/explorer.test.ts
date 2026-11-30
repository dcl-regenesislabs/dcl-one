import { describe, expect, it } from "vitest";
import { CHAIN } from "../../model/chain";
import { explorerAddressUrl, explorerTxUrl } from "./explorer";

const address = `0x${"AB".repeat(20)}`;
const hash = `0x${"CD".repeat(32)}`;

describe("chain explorer links", () => {
  it.each([
    [CHAIN.POLYGON, "https://polygonscan.com"],
    [CHAIN.AMOY, "https://amoy.polygonscan.com"],
    [CHAIN.ETHEREUM, "https://etherscan.io"],
    [CHAIN.SEPOLIA, "https://sepolia.etherscan.io"],
  ] as const)("links addresses and transactions for chain %i", (chain, origin) => {
    expect(explorerAddressUrl(chain, address)).toBe(`${origin}/address/${address.toLowerCase()}`);
    expect(explorerTxUrl(chain, hash)).toBe(`${origin}/tx/${hash}`);
  });

  it("omits links for invalid values and unsupported chains", () => {
    expect(explorerAddressUrl(CHAIN.ETHEREUM, hash)).toBeNull();
    expect(explorerTxUrl(CHAIN.ETHEREUM, address)).toBeNull();
    expect(explorerAddressUrl(CHAIN.POLYGON, address.slice(0, -1))).toBeNull();
    expect(explorerTxUrl(CHAIN.POLYGON, hash + "00")).toBeNull();
    expect(explorerAddressUrl(999, address)).toBeNull();
    expect(explorerTxUrl(999, hash)).toBeNull();
  });
});

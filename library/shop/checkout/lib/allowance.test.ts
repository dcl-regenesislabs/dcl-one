import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

import { manaAllowance } from "./allowance";

type Vector = { name: string; amount: string; usdPegged: boolean; allowance: string };

const { vectors } = JSON.parse(
  readFileSync(join(__dirname, "../../../../services/catalyst/tests/fixtures/shop/mana-allowance-vectors.json"), "utf8"),
) as { vectors: Vector[] };

describe("the MANA allowance a sale can pull", () => {
  it("should have vectors to hold it to", () => {
    expect(vectors.length).toBeGreaterThan(0);
  });

  it.each(vectors)("should be the node's for $name", ({ amount, usdPegged, allowance }) => {
    expect(manaAllowance(BigInt(amount), usdPegged)).toBe(BigInt(allowance));
  });
});

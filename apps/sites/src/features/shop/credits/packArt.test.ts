import { describe, expect, it } from "vitest";
import { CREDIT_PACKS } from "@shop/credits/packs";
import { bundledArtFor, grantedPackArt } from "./packArt";
import creditCoin from "./assets/credit-coin.webp?url";

describe("the picture of the pack a grant came from", () => {
  it("is the bundled picture of the pack with that many Credits", () => {
    CREDIT_PACKS.forEach((pack, index) => expect(grantedPackArt(pack.credits)).toBe(bundledArtFor(pack, index)));
    expect(new Set(CREDIT_PACKS.map((p) => grantedPackArt(p.credits))).size).toBe(CREDIT_PACKS.length);
  });

  it("is the Credits coin for an amount no pack grants", () => {
    expect(grantedPackArt(7)).toBe(creditCoin);
  });
});

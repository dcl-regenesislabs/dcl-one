import { CREDIT_PACKS, type CreditPack } from "@shop/credits/packs";
import packStack1 from "./assets/pack-stack1-512.webp?url";
import packStack2 from "./assets/pack-stack2-512.webp?url";
import packStack3 from "./assets/pack-stack3-512.webp?url";
import packChest from "./assets/pack-chest-512.webp?url";
import creditCoin from "./assets/credit-coin.webp?url";

const PACK_ART_ORDER = [packStack1, packStack2, packStack3, packChest];
const PACK_ART: Record<string, string> = { pack_5: packStack1, pack_10: packStack2, pack_25: packStack3, pack_50: packChest };

/** A pack's bundled picture: its own, else the one for its place in the list. */
export function bundledArtFor(pack: CreditPack, index: number): string {
  return PACK_ART[pack.id] ?? PACK_ART_ORDER[index % PACK_ART_ORDER.length]!;
}

/**
 * The bundled picture of the pack that grants `credits`, as the bundled catalogue (which mirrors the node's) lists it;
 * the Credits coin for any other amount.
 */
export function grantedPackArt(credits: number): string {
  const index = CREDIT_PACKS.findIndex((p) => p.credits === credits);
  return index >= 0 ? bundledArtFor(CREDIT_PACKS[index]!, index) : creditCoin;
}

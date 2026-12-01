import type { ManaWei } from "../../model/money";

export type CartRail = { method: "credits" } | { method: "mana"; manaWei: ManaWei; chainId: number };

// from: shop@71433483:app/src/lib/suggestionReasons.spec.ts
import { describe, expect, it } from "vitest";

import type { SuggestionReasonKind } from "@catalyst-api/market/SuggestionReasonKind";
import { explainedRows, reasonCategory, type ReasonCategory } from "./suggestionReasons";

describe("reasonCategory", () => {
  it.each<[SuggestionReasonKind, ReasonCategory]>([
    ["co_owned", "owned"],
    ["equipped_similar", "owned"],
    ["favorite_similar", "favorites"],
    ["creator_affinity", "creator"],
    ["seed_similar", "activity"],
  ])("explains %s as %s", (kind, category) => {
    expect(reasonCategory(kind)).toBe(category);
  });

  it("gives trending no category, so it never reaches a personal rail", () => {
    expect(reasonCategory("trending")).toBeUndefined();
  });

  it("gives a kind the server adds later no category rather than a broken line", () => {
    expect(reasonCategory("worn_with" as SuggestionReasonKind)).toBeUndefined();
  });
});

describe("explainedRows", () => {
  const row = (kind: SuggestionReasonKind) => ({ reason: { kind } });

  it("keeps the rows the rail can explain, in order, and drops the trending ones", () => {
    const rows = [row("co_owned"), row("trending"), row("seed_similar"), row("trending"), row("creator_affinity")];
    expect(explainedRows(rows).map((r) => r.reason.kind)).toEqual(["co_owned", "seed_similar", "creator_affinity"]);
  });
});

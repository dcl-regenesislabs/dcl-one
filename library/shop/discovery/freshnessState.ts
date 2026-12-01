export type IndexUnavailable = {
  kind: "unavailable";
  source: string | null;
  message: string;
  configure: string | null;
};

export type IndexFreshness = {
  kind: "fresh";
  asOf: number | null;
  lagSeconds: number | null;
  complete: boolean;
  source: string | null;
  staleAfterSeconds?: number;
};

export type Freshness = IndexUnavailable | IndexFreshness;

export function needsNotice(f: Freshness | null | undefined, lagBudgetSeconds = 600): boolean {
  if (!f) return false;
  if (f.kind === "unavailable") return true;
  const budget = f.staleAfterSeconds ?? lagBudgetSeconds;
  return !f.complete || (f.lagSeconds !== null && f.lagSeconds > budget);
}

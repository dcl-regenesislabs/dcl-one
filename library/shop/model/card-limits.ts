export type NewAccountCardLimit = {
  code: "NEW_ACCOUNT_CARD_LIMIT";
  dailyLimitUsdCents: number;
  weeklyLimitUsdCents: number;
  remainingUsdCents: number;
};

export function newAccountCardLimit(body: unknown): NewAccountCardLimit | null {
  if (!body || typeof body !== "object") return null;
  const value = body as Partial<NewAccountCardLimit>;
  if (value.code !== "NEW_ACCOUNT_CARD_LIMIT") return null;
  for (const cents of [value.dailyLimitUsdCents, value.weeklyLimitUsdCents, value.remainingUsdCents]) {
    if (typeof cents !== "number" || !Number.isSafeInteger(cents) || cents < 0) return null;
  }
  return value as NewAccountCardLimit;
}

export function cardLimitMessage(limit: NewAccountCardLimit): string {
  const usd = (cents: number) => `$${(cents / 100).toFixed(2)}`;
  return `New accounts can pay up to ${usd(limit.dailyLimitUsdCents)} per 24 hours and ${usd(limit.weeklyLimitUsdCents)} per 7 days by card. You can spend ${usd(limit.remainingUsdCents)} more within these limits.`;
}

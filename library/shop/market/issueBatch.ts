// from: shop@94584a5c:app/src/lib/issue.ts

export type IssueEntry = { address: string; amount: number };

export function isValidIssueAddress(addr: string): boolean {
  return /^0x[a-fA-F0-9]{40}$/.test(addr.trim());
}

/** All copies requested; blank or negative amounts count as zero. */
export function totalToIssue(entries: IssueEntry[]): number {
  return entries.reduce((sum, e) => sum + Math.max(0, Math.floor(e.amount || 0)), 0);
}

/** A submittable batch: at least one copy, every non-empty row valid, the total within the remaining supply. */
export function isIssueValid(entries: IssueEntry[], available: number): boolean {
  const rows = entries.filter((e) => e.address.trim().length > 0 || (e.amount || 0) > 0);
  if (rows.length === 0) return false;
  for (const e of rows) {
    if (!isValidIssueAddress(e.address)) return false;
    if (!Number.isInteger(e.amount) || e.amount < 1) return false;
  }
  const total = totalToIssue(rows);
  return total >= 1 && total <= available;
}

/** The two index-aligned arrays `issueTokens` takes; `itemId` is the on-chain item index. */
export function buildIssueArgs(entries: IssueEntry[], itemId: string): { beneficiaries: string[]; itemIds: string[] } {
  const beneficiaries: string[] = [];
  const itemIds: string[] = [];
  for (const entry of entries) {
    const address = entry.address.trim();
    const n = Math.max(0, Math.floor(entry.amount || 0));
    if (!address || n === 0) continue;
    for (let i = 0; i < n; i++) {
      beneficiaries.push(address);
      itemIds.push(itemId);
    }
  }
  return { beneficiaries, itemIds };
}

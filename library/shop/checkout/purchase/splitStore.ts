import type { CartStorage } from "../../cart/storage";
import { splitHoldKey } from "../persistenceKeys";
import { parseSplitHold, splitHoldFresh, splitHoldKeeps, type SplitHold } from "./splitRecord";

type IndexedStorage = CartStorage & { readonly length: number; key(index: number): string | null };

export function createSplitHoldStore(storageForPage: () => IndexedStorage | null) {
  /** The record as stored, kept or not. A bare number is the first format's (a timestamp, written before the hash was kept). */
  function readSplitHoldRecord(account: string | null, lineId: string): SplitHold | null {
    try {
      const raw = storageForPage()?.getItem(splitHoldKey(account, lineId)) ?? null;
      return raw ? parseSplitHold(raw) : null;
    } catch {
      return null;
    }
  }

  /** The split `account` sent for `lineId` and has not settled: kept as `splitHoldKeeps` says. */
  function readSplitHold(account: string | null, lineId: string, now: number = Date.now()): SplitHold | null {
    const hold = readSplitHoldRecord(account, lineId);
    return hold && splitHoldKeeps(hold, now) ? hold : null;
  }

  /**
   * Every hold of `account`, read strictly: throws where the storage can't be reached, or where a record that is there
   * can't be read or isn't a hold's, so a caller deciding whether another split may spend the allowance holds instead of
   * reading nothing. A key gone between listing and reading is simply gone.
   */
  function readAccountSplitHolds(account: string): { line: string; hold: SplitHold }[] {
    const storage = storageForPage();
    if (!storage) throw new Error("This browser's storage can't be read.");
    const prefix = splitHoldKey(account, "");
    const keys: string[] = [];
    for (let i = 0; i < storage.length; i++) {
      const key = storage.key(i);
      if (key && key.startsWith(prefix) && key.length > prefix.length) keys.push(key);
    }
    return keys.flatMap((key) => {
      const raw = storage.getItem(key);
      if (raw === null) return [];
      const hold = parseSplitHold(raw, true);
      if (!hold) throw new Error("A purchase's record in this browser can't be read.");
      return [{ line: key.slice(prefix.length), hold }];
    });
  }

  /**
   * The splits of `account` that may still spend its MANA allowance, on any surface (readAccountSplitHolds, so it throws
   * where it can't read them all). An exact approval sets the allowance to one gap, so another split's approval would take
   * an earlier one's, and another split finding the allowance covered could spend it: while one is listed, a split of
   * another item doesn't start. A run still preparing (no credit yet, a fresh hold) is listed; one with a credit is listed
   * until `over` proves that credit can't spend anything any more (its purchase over, or its expiry reached by the chain's
   * own time: splitCreditOverOnChain). An unknown expiry, or a local clock past it, proves nothing.
   */
  function splitsInFlight(account: string, now: number, over: (line: string, hold: SplitHold) => boolean): { line: string; hold: SplitHold }[] {
    return readAccountSplitHolds(account).filter(({ line, hold }) => (hold.creditId === null ? splitHoldFresh(hold, now) : !over(line, hold)));
  }

  /**
   * Writes `hold` unless another attempt's record still holds the item; whether it was kept (written and read back). The
   * run holding the claim calls it before the sale may leave, and sends nothing when it answers false.
   */
  function writeSplitHold(account: string | null, lineId: string, hold: SplitHold): boolean {
    try {
      const storage = storageForPage();
      if (!storage) return false;
      const current = readSplitHoldRecord(account, lineId);
      if (current && current.attempt !== hold.attempt && splitHoldKeeps(current, Date.now())) return false;
      const key = splitHoldKey(account, lineId);
      const value = JSON.stringify(hold);
      storage.setItem(key, value);
      return storage.getItem(key) === value;
    } catch {
      return false;
    }
  }

  /**
   * Clears the record only while it is `attempt`'s: an older attempt's outcome never wipes a newer one's record. Whether no
   * record of `attempt` is left (read back): false when the storage kept it (a removal that failed, or didn't stick).
   */
  function clearSplitHold(account: string | null, lineId: string, attempt: string | null): boolean {
    try {
      if (readSplitHoldRecord(account, lineId)?.attempt !== attempt) return true;
      storageForPage()?.removeItem(splitHoldKey(account, lineId));
    } catch {
      // Read back below.
    }
    return readSplitHoldRecord(account, lineId)?.attempt !== attempt;
  }
  return { readSplitHoldRecord, readSplitHold, readAccountSplitHolds, splitsInFlight, writeSplitHold, clearSplitHold };
}

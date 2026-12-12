import { useEffect, useState } from "react";
import { CARD_READ_BOUND_MS, type CardPurchases } from "@shop/credits/credits";

/**
 * The card switch Buy follows: the read's answer, or `open` once the read has been pending for {@link CARD_READ_BOUND_MS},
 * as /play's top-up waits for it. An answer that lands later still decides, a `paused` one closing the packs again. The
 * wait is the account's read's: another account, or a read pending again after one landed, waits the bound again.
 */
export function useCardSwitch(read: CardPurchases | undefined, account: string | null | undefined): CardPurchases | undefined {
  const key = account?.toLowerCase() ?? null;
  const pending = read === undefined;
  const [late, setLate] = useState(false);
  // A new wait starts in the render that sees the change, so a new account's pending read never shows the last one's
  // `open` (React re-renders before committing a render that set its own state).
  const [wait, setWait] = useState({ key, pending });
  if (wait.key !== key || wait.pending !== pending) {
    setWait({ key, pending });
    setLate(false);
  }
  useEffect(() => {
    if (!pending) return;
    const timer = setTimeout(() => setLate(true), CARD_READ_BOUND_MS);
    return () => clearTimeout(timer);
  }, [pending, key]);
  return read ?? (late ? "open" : undefined);
}

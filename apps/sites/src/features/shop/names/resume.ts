// from: shop@94584a5c:app/src/lib/resume-name.ts
// The "resume this NAME purchase after topping up" hand-off. The buy-NAME modal stashes the NAME
// before sending the buyer to buy credits; the credits page reads it on return and re-opens the NAMEs
// page on it. The NAME alone, never its price: the page re-quotes and re-checks availability.

import { clearTopUpHandoffs } from "../credits/returns";

export const RESUME_NAME_KEY = "dcl_shop_resume_name";

/** Upstream's item hand-off a NAME top-up supersedes; the cart's and Buy now's are credits/returns.ts's, cleared below. */
const RESUME_BUY_KEY = "dcl_shop_resume_buy";

function store(): Storage | null {
  try {
    return typeof sessionStorage !== "undefined" ? sessionStorage : null;
  } catch {
    return null;
  }
}

/**
 * Claims the hand-off for this NAME outright: an older item, Buy now or cart hand-off would otherwise win.
 * True when this NAME was written; on false, any NAME already saved is still there, and is not the caller's.
 */
export function stashNameResume(name: string): boolean {
  clearTopUpHandoffs();
  try {
    const s = store();
    if (!s) return false;
    s.removeItem(RESUME_BUY_KEY);
    s.setItem(RESUME_NAME_KEY, name);
    return true;
  } catch {
    // Private mode or a full storage: the resume will not auto-trigger; the credits still land.
    return false;
  }
}

export function clearNameResume(): void {
  try {
    store()?.removeItem(RESUME_NAME_KEY);
  } catch {
    // Nothing to clear.
  }
}

/** Takes (and clears) a stashed NAME, when it is still a registrable label. */
export function takeNameResume(): string | null {
  try {
    const s = store();
    const name = s?.getItem(RESUME_NAME_KEY) ?? null;
    s?.removeItem(RESUME_NAME_KEY);
    return name && /^[A-Za-z0-9]{2,15}$/.test(name) ? name : null;
  } catch {
    return null;
  }
}

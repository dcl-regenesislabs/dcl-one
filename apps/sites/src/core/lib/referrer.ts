const REFERRER_RE = /^0x[a-fA-F0-9]{40}$/;

export const REFERRER_STORAGE_KEY = "dcl_referrer";
export const REFERRER_TTL_MS = 7 * 24 * 60 * 60 * 1000;

/** Lowercased wallet address, or null for anything else. */
export function parseReferrer(value: string | null | undefined): string | null {
  if (!value || !REFERRER_RE.test(value)) return null;
  return value.toLowerCase();
}

/** Valid referrer from OAuth state (preferred) or query string. */
export function signInReferrer(search: URLSearchParams, fromState: string | null = null): string | null {
  return parseReferrer(fromState) ?? parseReferrer(search.get("referrer"));
}

/** Valid referrer carried in a same-site redirect path's query string. */
export function referrerFromPath(path: string, origin = "http://referrer.invalid"): string | null {
  try {
    return parseReferrer(new URL(path, origin).searchParams.get("referrer"));
  } catch {
    return null;
  }
}

function readPersistedReferrer(now: number = Date.now()): string | null {
  try {
    const raw = window.localStorage.getItem(REFERRER_STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as { address?: unknown; expiresAt?: unknown };
    const address = typeof parsed.address === "string" ? parseReferrer(parsed.address) : null;
    if (!address || typeof parsed.expiresAt !== "number" || parsed.expiresAt <= now) {
      window.localStorage.removeItem(REFERRER_STORAGE_KEY);
      return null;
    }
    return address;
  } catch {
    try {
      window.localStorage.removeItem(REFERRER_STORAGE_KEY);
    } catch {
      // Storage may be unavailable.
    }
    return null;
  }
}

/**
 * Keeps a valid referrer in tab sessionStorage (for the download hop) and in localStorage with a
 * 7-day TTL (so navigating away or signing in later via desktop/mobile browser handoff still
 * attributes the invite). By default keeps an existing non-expired inviter (first-inviter wins);
 * pass `{ replace: true }` only from `/invite/:referrer`. Invalid/empty values are ignored; call
 * `clearReferrer()` to clear both stores explicitly.
 */
export function storeReferrer(
  value: string | null | undefined,
  opts: { replace?: boolean; now?: number } = {},
): void {
  const referrer = parseReferrer(value);
  if (!referrer) return;
  const now = opts.now ?? Date.now();
  const existing = readPersistedReferrer(now);
  const winner = !opts.replace && existing ? existing : referrer;
  try {
    window.sessionStorage.setItem(REFERRER_STORAGE_KEY, winner);
  } catch {
    // Storage may be unavailable; the query parameter still carries the referrer.
  }
  if (opts.replace || !existing) {
    try {
      window.localStorage.setItem(
        REFERRER_STORAGE_KEY,
        JSON.stringify({ address: winner, expiresAt: now + REFERRER_TTL_MS }),
      );
    } catch {
      // Storage may be unavailable.
    }
  }
}

/** Clears both tab sessionStorage and persisted localStorage inviter entries. */
export function clearReferrer(): void {
  try {
    window.sessionStorage.removeItem(REFERRER_STORAGE_KEY);
  } catch {
    // Storage may be unavailable.
  }
  try {
    window.localStorage.removeItem(REFERRER_STORAGE_KEY);
  } catch {
    // Storage may be unavailable.
  }
}

/** Clears only the tab download-hop referrer while keeping the 7-day sign-in referrer intact. */
export function clearDownloadReferrer(): void {
  try {
    window.sessionStorage.removeItem(REFERRER_STORAGE_KEY);
  } catch {
    // Storage may be unavailable.
  }
}

/** Reads the stored referrer from tab sessionStorage or non-expired browser localStorage. */
export function readStoredReferrer(now: number = Date.now()): string | null {
  try {
    const fromTab = parseReferrer(window.sessionStorage.getItem(REFERRER_STORAGE_KEY));
    if (fromTab) return fromTab;
  } catch {
    // Fall through to localStorage.
  }
  return readPersistedReferrer(now);
}

/** Authoritative query referrer (clearing tab download referrer on invalid query), else stored tab referrer. */
export function resolveReferrer(search: string = window.location.search): string | null {
  const raw = new URLSearchParams(search).get("referrer");
  if (raw !== null) {
    const fromUrl = parseReferrer(raw);
    if (!fromUrl) clearDownloadReferrer();
    return fromUrl;
  }
  try {
    return parseReferrer(window.sessionStorage.getItem(REFERRER_STORAGE_KEY));
  } catch {
    return null;
  }
}

/** Appends `referrer` to an absolute URL or site path when present. */
export function withReferrer(url: string, referrer: string | null): string {
  if (!referrer) return url;
  const absolute = /^[a-z][a-z0-9+.-]*:\/\//i.test(url);
  const parsed = new URL(url, "http://referrer.invalid");
  parsed.searchParams.set("referrer", referrer);
  return absolute ? parsed.toString() : `${parsed.pathname}${parsed.search}${parsed.hash}`;
}

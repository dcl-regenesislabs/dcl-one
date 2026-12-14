// The device's preview decision, measuring the link first when it is all that is left to decide: a phone, data
// saver or a device below the bar has already settled on `lite`, and that visitor does not pay for the download.
// One probe per page load, shared by every preview on it (as shop@ae3083ac's useMeasuredMbps), and its reading kept
// for the tab's session: a reload or another item page opened in it decides at once, so its preview starts sooner.

import { measureDownlinkMbps } from "@web-core/connection-speed";

import { pickRenderer, type RendererDecision } from "./pickRenderer";

let link: Promise<number | null> | undefined;

const SESSION_KEY = "shop-preview-link-mbps";
/** How long a reading stands for the tab's next page loads: a link changes, but rarely within a few minutes. */
export const LINK_READING_TTL_MS = 30 * 60_000;

/** The tab's last reading while it is fresh, else undefined (none, stale, unreadable, or storage blocked). */
function storedLink(): number | undefined {
  try {
    const raw = sessionStorage.getItem(SESSION_KEY);
    if (!raw) return undefined;
    const { mbps, at } = JSON.parse(raw) as { mbps?: unknown; at?: unknown };
    if (typeof mbps !== "number" || !Number.isFinite(mbps) || mbps <= 0 || typeof at !== "number") return undefined;
    // a clock set back since makes the reading look younger than it is: one from the future is not kept either
    const age = Date.now() - at;
    return age >= 0 && age <= LINK_READING_TTL_MS ? mbps : undefined;
  } catch {
    return undefined;
  }
}

function measuredLink(): Promise<number | null> {
  link ??= measureDownlinkMbps().then((mbps) => {
    // only a measurement is kept: a probe that failed (null) or timed out (0, which this page load still reads as a
    // slow link) says nothing about the next one, which measures again
    if (mbps !== null && Number.isFinite(mbps) && mbps > 0) {
      try {
        sessionStorage.setItem(SESSION_KEY, JSON.stringify({ mbps, at: Date.now() }));
      } catch {
        // storage blocked: this page load keeps its reading
      }
    }
    return mbps;
  });
  return link;
}

/**
 * Calls `decided` with the device's decision: at once when the device alone settles it, after the probe otherwise.
 * Returns the cleanup that drops a decision arriving after the caller is gone.
 */
export function decidePreviewDevice(decided: (decision: RendererDecision) => void): () => void {
  const first = pickRenderer();
  if (first.reason !== "optimistic-default") {
    decided(first);
    return () => {};
  }
  const stored = storedLink();
  if (stored !== undefined) {
    decided(pickRenderer(stored));
    return () => {};
  }
  let live = true;
  void measuredLink().then((mbps) => {
    if (live) decided(pickRenderer(mbps));
  });
  return () => {
    live = false;
  };
}

/** Forgets the page's probe reading and the tab's stored one (tests). */
export function resetMeasuredLinkForTests(): void {
  link = undefined;
  try {
    sessionStorage.removeItem(SESSION_KEY);
  } catch {
    // no storage
  }
}

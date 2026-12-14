// The signed-in visitor's live avatar in the NAMEs hero: the wearable-preview drawing their profile in the snapshot's
// box, with the hero's fixed camera so it stands where the snapshot does. Babylon only: Unity frames the avatar larger
// (the crop would cut its head off) and costs ~18 MB on a first visit. It starts after the page's load event (or 10 s,
// if it hasn't fired) and an idle callback, so it doesn't compete with the page's own loading, and not at all without
// WebGL, with Data Saver on or on a 2G/3G connection: those visits get the snapshot as soon as the page runs. The others
// see an empty box until the preview has drawn, and the avatar fades in then: the still picture never shows first only
// to be swapped for the live one. If the preview fails, or hasn't drawn within `LIVE_AVATAR_WAIT_MS` of its start, the
// snapshot takes its place.

import { useEffect, useMemo, useState, type ReactNode } from "react";
import { AvatarStage } from "@dcl/one-ui/apps/shop/preview";
import { afterLoadIdle } from "@/data/lib/creators/idle";
import { pickRenderer } from "../detail/lib/pickRenderer";

type Connection = { saveData?: boolean; effectiveType?: string };

/**
 * The wearable-preview camera (Babylon) that frames the live avatar as the full-body snapshot frames it, so the swap
 * from the snapshot doesn't jump: the head at the same height and the same size whatever the outfit. Without it
 * Babylon fits its camera to each outfit. Calibrated to `.stage` in `ShopNamesHero.module.css`, the 1:2 box the
 * snapshot fills (473x946 on desktop, 288x576 up to 1535px, 349x698 on phones). The framing is relative to that box,
 * so one camera serves every size; a change to the box's proportions, or to the snapshot's framing inside it, needs a
 * new calibration.
 */
const NAMES_HERO_CAMERA = { disableAutoCenter: true, offsetY: 0.95, zoomScale: 0.676 } as const;

/**
 * How long the preview may take to draw before the snapshot takes its place, counted from its start and only while the
 * page is visible: an empty box for longer reads as broken. A preview that draws later is not shown.
 */
export const LIVE_AVATAR_WAIT_MS = 10_000;

/** The connections that keep the snapshot (Network Information API `effectiveType`). */
const SLOW_CONNECTIONS = new Set(["slow-2g", "2g", "3g"]);

/**
 * Whether this visit keeps the snapshot: no WebGL, Data Saver on, or a slow connection. Read once, on mount, so those
 * visits don't wait for the preview's start to get their picture. Browsers without `navigator.connection` (Safari,
 * Firefox) are judged by WebGL alone.
 */
export function keepsSnapshot(): boolean {
  if (pickRenderer().reason === "no-webgl") return true;
  const connection = (navigator as Navigator & { connection?: Connection }).connection;
  if (connection?.saveData === true) return true;
  return connection?.effectiveType !== undefined && SLOW_CONNECTIONS.has(connection.effectiveType);
}

export default function NamesLiveAvatar({ account, snapshot }: { account: string; snapshot: ReactNode }) {
  // The server's HTML and the first render draw an empty box: the snapshot right after for a visit that keeps it, the
  // preview only once the page has loaded and gone idle.
  const [device, setDevice] = useState<"lite" | "none" | null>(null);
  useEffect(() => {
    if (keepsSnapshot()) {
      setDevice("none");
      return;
    }
    return afterLoadIdle(() => setDevice("lite"));
  }, []);
  const options = useMemo(
    () => ({
      urns: [],
      profile: account,
      type: "avatar" as const,
      disableBackground: true,
      disableFadeEffect: true,
      ...NAMES_HERO_CAMERA,
    }),
    [account],
  );
  return (
    <AvatarStage
      device={device}
      unityFlag={false}
      bevyFlag={false}
      options={options}
      unavailable={snapshot}
      hiddenUntilDrawn
      babylonTimeoutMs={LIVE_AVATAR_WAIT_MS}
    />
  );
}

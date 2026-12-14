// Figma `land-preview` on the LAND page: the LAND on the map (view=map) or in the web Explorer (view=scene), the
// controls (full screen; on the map, zoom and back to the LAND), its coordinates with a copy button, and Jump In.
// Scene View loads only when chosen, and only where the web Explorer runs: Chromium on a desktop wider than a phone,
// with a usable GPU.
import { useEffect, useRef, useState } from "react";

import { Button, CopyFeedback, GeneralCopy, GeneralExpand, GeneralMapPin, GeneralNavigation, GeneralScenes, GeneralZoomIn, GeneralZoomOut, JumpInCTA, SegmentedSwitchIcon, Tag } from "@dcl/one-ui";
import { probeGpu } from "@explorer-core/lib/gpu";
import { hasBypassCookie, isChromiumBased, isMobile } from "@explorer-core/lib/isMobile";
import type { Tiles } from "@shop/land/tiles";
import LandAtlas from "./LandAtlas";

const ZOOMS = [1, 1.5, 2.25, 3.4] as const;
/** Figma land-preview's switch: segmented-switch-icon, md, with icons and labels. */
const VIEWS = [
  { value: "map", label: "Map View", icon: <GeneralMapPin /> },
  { value: "scene", label: "Scene View", icon: <GeneralScenes /> },
] as const;
/** A phone, the map only: narrow (landpdp.css's phone layout), or a touch screen as low as a phone turned sideways. */
const PHONE = "(max-width: 600px), (max-height: 600px) and (pointer: coarse)";

type Coord = { x: number; y: number };

export type LandPreviewProps = {
  tiles: Tiles | null;
  parcels: readonly Coord[];
  /** The estate's token, so the map highlights every parcel it puts in that estate; null for a parcel. */
  estateId: string | null;
  chainId: number;
  name: string;
  /** "x, y" of the LAND (an estate's first parcel); none hides the tag. */
  coordinates: Coord | null;
  /** Where Jump In leads; none hides it (a dissolved estate). */
  jumpInHref: string | null;
  /** The web Explorer's page Scene View frames (`sceneViewHref`); none, or a phone, leaves the map alone. */
  sceneHref?: string | null;
  dissolved?: boolean;
};

/**
 * Whether this browser can show the web Explorer, asked only for a LAND with a scene to show (`wanted`): wider than a
 * phone, and one `/play` boots in. That is `/play`'s own gate: Chromium on a desktop with a usable WebGPU adapter
 * (`probeGpu`, which counts a hung probe as usable, and the engine gate's bypass cookie, as `/play` does). Elsewhere
 * `/play` shows its "Browser Not Supported", mobile or GPU page, which the preview should not frame. False until known.
 */
function useExplorerFits(wanted: boolean): boolean {
  const [wide, setWide] = useState(false);
  const [boots, setBoots] = useState(false);
  useEffect(() => {
    if (!wanted || typeof window.matchMedia !== "function" || !isChromiumBased() || isMobile()) return;
    let cancelled = false;
    if (hasBypassCookie()) setBoots(true);
    else void probeGpu().then((gpu) => !cancelled && setBoots(gpu.usable));
    const phone = window.matchMedia(PHONE);
    const update = () => setWide(!phone.matches);
    update();
    phone.addEventListener("change", update);
    return () => {
      cancelled = true;
      phone.removeEventListener("change", update);
    };
  }, [wanted]);
  return wanted && wide && boots;
}

export default function LandPreview({ tiles, parcels, estateId, chainId, name, coordinates, jumpInHref, sceneHref = null, dissolved = false }: LandPreviewProps) {
  const frame = useRef<HTMLDivElement | null>(null);
  const [view, setView] = useState<"map" | "scene">("map");
  // Another LAND (or another way in) opens on its map: the visitor chooses Scene View for each.
  const [viewOf, setViewOf] = useState(sceneHref);
  if (viewOf !== sceneHref) {
    setViewOf(sceneHref);
    setView("map");
  }
  const canScene = useExplorerFits(sceneHref != null) && sceneHref != null;
  // A window narrowed to a phone's shows the map, and the choice goes with it: widened again, the visitor chooses
  // Scene View again rather than /play booting by itself.
  if (!canScene && view === "scene") setView("map");
  const scene = canScene && view === "scene";
  const [zoom, setZoom] = useState(0);
  // A new key draws the map again on the LAND: "back to the LAND" after a drag.
  const [home, setHome] = useState(0);
  // Known after hydration: a browser without element full screen (iPhone Safari), or a frame that forbids it, gets no
  // full-screen button.
  const [canFullScreen, setCanFullScreen] = useState(false);
  useEffect(() => setCanFullScreen(!!document.fullscreenEnabled && typeof frame.current?.requestFullscreen === "function"), []);

  const coordsText = coordinates ? `${coordinates.x}, ${coordinates.y}` : null;
  const fullScreen = () => {
    const el = frame.current;
    if (!el) return;
    // a refusal (NotAllowedError) leaves the map as it was
    const request = document.fullscreenElement ? document.exitFullscreen() : el.requestFullscreen();
    request.catch(() => undefined);
  };

  return (
    <div ref={frame} className="shop-landpdp__preview" data-testid="land-preview">
      <div className="shop-landpdp__view">
      {scene ? (
        // fewer permissions than /play gives its own frame: with no HUD (hud=0) there is no voice chat to
        // use the microphone, nor a chat box to paste into. Denied by name: a same-origin frame would
        // otherwise get both by default, and pass them on to /play's own frame
        <iframe
          className="shop-landpdp__map shop-landpdp__scene"
          title={`${name} in Decentraland`}
          src={sceneHref}
          allow="fullscreen; autoplay; clipboard-write; gamepad; microphone 'none'; clipboard-read 'none'"
          data-testid="land-scene"
        />
      ) : tiles ? (
        <LandAtlas key={home} className="shop-landpdp__map" tiles={tiles} selection={parcels} estateId={estateId} chainId={chainId} label={`Map of ${name}`} zoom={ZOOMS[zoom]} />
      ) : (
        <div className="shop-landpdp__map" aria-busy="true" aria-label={`Map of ${name}`} />
      )}
      </div>
      {dissolved ? (
        <div className="shop-landpdp__dissolved">
          <div>This Estate has been dissolved</div>
        </div>
      ) : null}
      {canScene ? (
        // shown only where the preview is wider than a phone, so the desktop height whatever the viewport
        <SegmentedSwitchIcon className="shop-landpdp__views" aria-label="View" size="md" device="desktop" display="both" options={VIEWS} value={scene ? "scene" : "map"} onChange={setView} />
      ) : null}
      <div className="shop-landpdp__controls" role="group" aria-label={scene ? "Scene controls" : "Map controls"}>
        {canFullScreen ? (
          <Button variant="translucent" iconOnly round={32} iconSize={20} aria-label="Full screen" title="Full screen" onClick={fullScreen}>
            <GeneralExpand aria-hidden="true" />
          </Button>
        ) : null}
        {/* the Explorer has its own camera: the map's zoom and way back don't apply to it */}
        {scene ? null : (
          <>
            <Button variant="translucent" iconOnly round={32} iconSize={20} aria-label="Zoom in" title="Zoom in" disabled={zoom >= ZOOMS.length - 1} onClick={() => setZoom((z) => Math.min(ZOOMS.length - 1, z + 1))}>
              <GeneralZoomIn aria-hidden="true" />
            </Button>
            <Button variant="translucent" iconOnly round={32} iconSize={20} aria-label="Zoom out" title="Zoom out" disabled={zoom === 0} onClick={() => setZoom((z) => Math.max(0, z - 1))}>
              <GeneralZoomOut aria-hidden="true" />
            </Button>
            <Button variant="translucent" iconOnly round={32} iconSize={20} aria-label="Back to this LAND" title="Back to this LAND" onClick={() => setHome((h) => h + 1)}>
              <GeneralNavigation aria-hidden="true" />
            </Button>
          </>
        )}
      </div>
      {coordsText && coordinates ? (
        <div className="shop-landpdp__coords">
          <Tag variant="location" appearance="overlay" data-testid="land-coordinates">
            {coordsText}
          </Tag>
          <CopyFeedback value={`${coordinates.x},${coordinates.y}`} successAnnouncement="Coordinates copied" errorAnnouncement="Could not copy the coordinates">
            {(copy) => (
              <Button variant="translucent" iconOnly round={32} iconSize={20} aria-label="Copy coordinates" title="Copy coordinates" onClick={copy}>
                <GeneralCopy aria-hidden="true" />
              </Button>
            )}
          </CopyFeedback>
        </div>
      ) : null}
      {jumpInHref ? <JumpInCTA className="shop-landpdp__jump" size="lg" label="Jump In" href={jumpInHref} target="_blank" rel="noopener noreferrer" data-testid="land-jump-in" /> : null}
    </div>
  );
}

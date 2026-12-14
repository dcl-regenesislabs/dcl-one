// Figma `land-preview` (view=map) on the LAND page: the LAND on the map, the map controls (full screen, zoom, back to
// the LAND), its coordinates with a copy button, and Jump In. The Map View / Scene View switch comes with Scene View.
import { useEffect, useRef, useState } from "react";

import { Button, CopyFeedback, GeneralCopy, GeneralExpand, GeneralNavigation, GeneralZoomIn, GeneralZoomOut, JumpInCTA, Tag } from "@dcl/one-ui";
import type { Tiles } from "@shop/land/tiles";
import LandAtlas from "./LandAtlas";

const ZOOMS = [1, 1.5, 2.25, 3.4] as const;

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
  dissolved?: boolean;
};

export default function LandPreview({ tiles, parcels, estateId, chainId, name, coordinates, jumpInHref, dissolved = false }: LandPreviewProps) {
  const frame = useRef<HTMLDivElement | null>(null);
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
      {tiles ? (
        <LandAtlas key={home} className="shop-landpdp__map" tiles={tiles} selection={parcels} estateId={estateId} chainId={chainId} label={`Map of ${name}`} zoom={ZOOMS[zoom]} />
      ) : (
        <div className="shop-landpdp__map" aria-busy="true" aria-label={`Map of ${name}`} />
      )}
      {dissolved ? (
        <div className="shop-landpdp__dissolved">
          <div>This Estate has been dissolved</div>
        </div>
      ) : null}
      <div className="shop-landpdp__controls" role="group" aria-label="Map controls">
        {canFullScreen ? (
          <Button variant="translucent" iconOnly round={32} iconSize={20} aria-label="Full screen" title="Full screen" onClick={fullScreen}>
            <GeneralExpand aria-hidden="true" />
          </Button>
        ) : null}
        <Button variant="translucent" iconOnly round={32} iconSize={20} aria-label="Zoom in" title="Zoom in" disabled={zoom >= ZOOMS.length - 1} onClick={() => setZoom((z) => Math.min(ZOOMS.length - 1, z + 1))}>
          <GeneralZoomIn aria-hidden="true" />
        </Button>
        <Button variant="translucent" iconOnly round={32} iconSize={20} aria-label="Zoom out" title="Zoom out" disabled={zoom === 0} onClick={() => setZoom((z) => Math.max(0, z - 1))}>
          <GeneralZoomOut aria-hidden="true" />
        </Button>
        <Button variant="translucent" iconOnly round={32} iconSize={20} aria-label="Back to this LAND" title="Back to this LAND" onClick={() => setHome((h) => h + 1)}>
          <GeneralNavigation aria-hidden="true" />
        </Button>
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

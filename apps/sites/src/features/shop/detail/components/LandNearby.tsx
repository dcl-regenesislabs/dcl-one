// Figma `shop-carousel` on the LAND page: Explore Nearby LAND, the LAND on sale nearest to this one (one card per
// estate), from the atlas tiles the page already holds. Nothing to show, no carousel.
import { useLayoutEffect, useMemo, useRef, useState, type RefObject } from "react";
import { Link } from "react-router";

import { ChromeLink, PagedRail, ShopLandCard } from "@dcl/one-ui";
import { tilesByEstateId, type LandTile, type Tiles } from "@shop/land/tiles";
import { nodeMapImage } from "@web-core/thumbnail";
import { cardManaAmount } from "../../land/LandCard";
import { EnsureQueryClient } from "../../market/components/kit";
import { useLandAerial } from "../../land/satelliteImagery";
import { nearbyOnSale } from "../../land/landFacts";
import { tileHref } from "../../land/LandMap";

type Coord = { x: number; y: number };

const GAP = 16;
/** Room inside the rail's clip for a card's hover ring, which stands 4px off the card and 4px wide (Shop home's rails). */
const HOVER_ROOM = 12;

/** Whole cards of `card` px, `gap` apart, that fit in `width` px; one at least. */
export function cardsPerView(width: number, card: number, gap: number): number {
  if (!(width > 0) || !(card > 0)) return 1;
  return Math.max(1, Math.floor((width + gap) / (card + gap)));
}

/** The cards the rail shows at once, measured from its width and its first card: one on a phone, four or five on a desktop. */
function useCardsPerView(ref: RefObject<HTMLDivElement | null>, count: number): number {
  const [perView, setPerView] = useState(1);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const measure = () => {
      const card = el.querySelector<HTMLElement>('[data-testid="land-card"]');
      setPerView(cardsPerView(el.clientWidth, card?.offsetWidth ?? 0, GAP));
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [ref, count]);
  return perView;
}

const mapImage = (tile: { x: number; y: number; estateId: string | null }) =>
  nodeMapImage(tile.estateId ? `https://api.decentraland.org/v2/estates/${tile.estateId}/map.png` : `https://api.decentraland.org/v2/parcels/${tile.x}/${tile.y}/map.png`);

/** One nearby LAND's card, with the drone shot of the whole estate when it is one. */
function NearbyCard({ tile, size, position, chainId, parcels }: { tile: LandTile; size: number; position: number; chainId: number; parcels: readonly Coord[] }) {
  const aerial = useLandAerial(parcels);
  const name = tile.name?.trim() || (tile.estateId ? "Estate" : "Parcel");
  const location = tile.estateId ? `${size.toLocaleString("en-US")} LAND` : `${tile.x},${tile.y}`;
  return (
    <ShopLandCard
      name={name}
      href={tileHref(tile, chainId)}
      linkLabel={`${name}, ${location}`}
      linkComponent={ChromeLink}
      image={mapImage(tile)}
      position={position}
      network="ethereum"
      sale={tile.price !== null ? cardManaAmount(tile.price) : undefined}
      location={location}
      kind={tile.estateId ? "estate" : "parcel"}
      aerial={aerial}
    />
  );
}

export default function LandNearby(props: { tiles: Tiles | null; parcels: readonly Coord[]; ownEstateId: string | null; chainId: number }) {
  return (
    <EnsureQueryClient>
      <Nearby {...props} />
    </EnsureQueryClient>
  );
}

function Nearby({ tiles, parcels, ownEstateId, chainId }: { tiles: Tiles | null; parcels: readonly Coord[]; ownEstateId: string | null; chainId: number }) {
  const nearby = useMemo(() => (tiles ? nearbyOnSale(tiles, parcels, ownEstateId) : []), [tiles, parcels, ownEstateId]);
  const byEstate = useMemo(() => (tiles ? tilesByEstateId(tiles) : {}), [tiles]);
  const rail = useRef<HTMLDivElement | null>(null);
  const perPage = useCardsPerView(rail, nearby.length);
  if (!nearby.length) return null;
  return (
    <section className="shop-landpdp__nearby" aria-labelledby="land-nearby-title" data-testid="land-nearby">
      <header className="shop-landpdp__section-head">
        <h2 id="land-nearby-title" className="shop-landpdp__section-title">
          Explore Nearby LAND
        </h2>
        <Link className="shop-landpdp__view-all" to="/shop/lands?isMap=true">
          View all
        </Link>
      </header>
      <div ref={rail}>
      <PagedRail perPage={perPage} gap={GAP} bleed={HOVER_ROOM} variant="shop" dots previousLabel="Previous LAND" nextLabel="Next LAND" dotsLabel="Nearby LAND pages">
        {nearby.map(({ tile, size }, i) => (
          <NearbyCard
            key={tile.estateId ? `e${tile.estateId}` : tile.id}
            tile={tile}
            size={size}
            position={i}
            chainId={chainId}
            parcels={tile.estateId ? (byEstate[tile.estateId] ?? [tile]) : [tile]}
          />
        ))}
      </PagedRail>
      </div>
    </section>
  );
}

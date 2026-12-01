import { InteractiveParcelMap, type InteractiveParcelMapProps } from "@dcl/one-ui";
import type { LandTile } from "@shop/land/tiles";
import { landNetwork, landTokenId } from "@shop/land/contracts";
import { serviceHref } from "@web-core/catalyst/client";
import { landChainId } from "@/data/lib/shop/land-chain";
import { Mana } from "./format";

/** The Shop token page a parcel is sold as: its estate when it belongs to one, else the LAND itself. */
export function tileHref(tile: LandTile, chainId?: number): string {
  const net = landNetwork(chainId ?? landChainId());
  return tile.estateId ? `/shop/token/${net.estate}/${tile.estateId}` : `/shop/token/${net.land}/${landTokenId(tile.x, tile.y)}`;
}

type LandMapProps = Omit<InteractiveParcelMapProps, "onOpen" | "mapBase" | "renderPrices"> & {
  chainId?: number;
  onOpen?(href: string, tile: LandTile): void;
};

function renderPrices(tile: LandTile) {
  return <>
    {tile.price !== null ? <Mana text={tile.price.toLocaleString("en-US", { maximumFractionDigits: 18 })} /> : null}
    {tile.rentalPricePerDay !== null ? <Mana wei={tile.rentalPricePerDay} suffix="/day" /> : null}
  </>;
}

export default function LandMap({ onOpen, chainId, ...props }: LandMapProps) {
  return <InteractiveParcelMap {...props} mapBase={serviceHref("map")} renderPrices={renderPrices}
    onOpen={onOpen ? (tile) => onOpen(tileHref(tile, chainId), tile) : undefined} />;
}

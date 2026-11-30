/** Genesis City's parcel atlas covers -170 through 169 on both axes. */
export const GRID_PARCELS = 340

export function parcelAtlasUrl(mapBase: string, onSale: boolean): string {
  return `${mapBase}/v1/map.png?width=2040&height=2040&size=6&center=-1,0&on-sale=${onSale}`
}

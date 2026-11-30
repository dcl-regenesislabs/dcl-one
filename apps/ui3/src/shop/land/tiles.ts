// from: marketplace@f3956826:webapp/src/modules/tile/sagas.ts, webapp/src/modules/tile/reducer.ts,
// webapp/src/modules/vendor/decentraland/land/api.ts, webapp/src/components/Atlas/Atlas.utils.ts,
// webapp/src/components/AssetBrowse/MapBrowse/utils.ts, webapp/src/modules/nft/estate/utils.ts (getSelection, getCenter)
// Copyright 2020 Metaverse Holdings Ltd. Licensed under the Apache License, Version 2.0.
// FETCH_TILES_REQUEST: the atlas grid the LAND map draws, from the map service's legacy `/v1/tiles`
// (v2 serves it from its mirrored api.decentraland.org grid). A grid that is not mirrored yet answers
// 503 "Not ready": that is an outage of the map, never an empty Genesis City.

import { getJSON, serviceBase, CatalystError, type RequestOpts } from "../../data/catalyst/client";

import { parseLegacyTile, type Tiles } from "@shop/land/tiles";

export type TilesResult = { tiles: Tiles; lastModified: Date | null };

export class MapNotReadyError extends Error {
  override name = "MapNotReadyError";
  constructor() {
    super("The LAND map is catching up and cannot be shown yet.");
  }
}

/** The whole atlas grid (upstream `atlasAPI.fetchTiles`). */
export async function fetchTiles(opts: RequestOpts = {}): Promise<TilesResult> {
  let body: { data?: Record<string, unknown> };
  const fetchImpl = opts.fetchImpl ?? ((...a: Parameters<typeof fetch>) => fetch(...a));
  let lastModified: Date | null = null;
  try {
    body = await getJSON<{ data?: Record<string, unknown> }>("/v1/tiles", {
      service: "map",
      ...opts,
      fetchImpl: async (input, init) => {
        const res = await fetchImpl(input, init);
        const stamp = res.headers.get("last-modified");
        if (stamp) lastModified = new Date(stamp);
        return res;
      },
    });
  } catch (e) {
    if (e instanceof CatalystError && e.status === 503) throw new MapNotReadyError();
    throw e;
  }
  const tiles: Tiles = {};
  for (const [id, raw] of Object.entries(body.data ?? {})) {
    const tile = parseLegacyTile(id, raw);
    if (tile) tiles[tile.id] = tile;
  }
  return { tiles, lastModified };
}

export function tilesUrl(): string {
  return `${serviceBase("map")}/v1/tiles`;
}

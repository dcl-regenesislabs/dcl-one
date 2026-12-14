// Photos laid over a LAND map's stage: each image covers a square of the grid, placed in parcels from
// the grid's top-left corner, so the stage's pan and zoom move them with the parcels. The host says
// which images a view needs (a satellite pyramid, for one); this layer keeps the images of the last
// view under the new ones until every new one has loaded or failed, so a pan or a zoom never opens a
// gap, and only the new images' requests start. An image is its URL: a new capture under a new URL
// is a new image. One that fails is asked for again a few times, further apart each time, so a busy
// server's tile comes back without a pan or a zoom.

import { memo, useEffect, useRef, useState } from "react";

import { GRID_PARCELS } from "../../../shop/land/atlas";
import styles from "./MapImagery.module.css";

/** One image over the map: `left`, `top` and `size` in parcels from the grid's top-left corner. */
export type MapImage = { url: string; left: number; top: number; size: number };

/** The images of earlier views kept under the current ones at most. */
const MAX_KEPT = 96;
/** How far each image reaches past its square, in parcels, so a fractional zoom shows no seam. */
const BLEED = 0.02;
/** The waits before a failed image is asked for again; after the last, it is left to the atlas. */
export const RETRY_MS = [5_000, 15_000, 45_000] as const;

const pct = (parcels: number) => `${(parcels / GRID_PARCELS) * 100}%`;

/** The same array while the URLs do not change, so a pan inside the same tiles renders nothing. */
export function useStableImages(images: readonly MapImage[]): readonly MapImage[] {
  const last = useRef(images);
  const prev = last.current;
  if (prev !== images && (prev.length !== images.length || prev.some((image, i) => image.url !== images[i]?.url))) {
    last.current = images;
  }
  return last.current;
}

type Layers = {
  images: readonly MapImage[];
  kept: readonly MapImage[];
  /** The URLs of the mounted images that have loaded or failed: either way they no longer wait. */
  settled: ReadonlySet<string>;
  /** The settled ones that failed: they draw nothing, so no later view keeps them, and one asked for again remounts. */
  failed: ReadonlySet<string>;
};

/** The layers for a new view: the drawn images it does not want stay under it, unless it is all drawn already. */
function nextLayers(was: Layers, images: readonly MapImage[]): Layers {
  const wanted = new Set(images.map((image) => image.url));
  const kept = new Map<string, MapImage>();
  for (const image of [...was.kept, ...was.images].slice(-MAX_KEPT)) {
    // a failed image draws nothing to keep, and kept it would stay a spent element a view coming back to it reuses
    if (!wanted.has(image.url) && was.settled.has(image.url) && !was.failed.has(image.url)) kept.set(image.url, image);
  }
  const allIn = images.every((image) => was.settled.has(image.url));
  if (allIn) kept.clear();
  // only what stays mounted keeps its answer: an image mounted again must load again before it counts
  const mounted = (url: string) => wanted.has(url) || kept.has(url);
  return {
    images,
    kept: [...kept.values()],
    settled: new Set([...was.settled].filter(mounted)),
    failed: new Set([...was.failed].filter(mounted)),
  };
}

/** The layers once every wanted image is in: the kept ones go, and so do their answers. */
function withoutKept(layers: Layers): Layers {
  const wanted = new Set(layers.images.map((image) => image.url));
  const keep = (url: string) => wanted.has(url);
  return { ...layers, kept: [], settled: new Set([...layers.settled].filter(keep)), failed: new Set([...layers.failed].filter(keep)) };
}

/** The images in `images` order (the host puts the coarsest first), over those of earlier views still needed. */
export const MapImagery = memo(function MapImagery({ images }: { images: readonly MapImage[] }) {
  const [layers, setLayers] = useState<Layers>(() => ({ images, kept: [], settled: new Set(), failed: new Set() }));
  // how many times each failed image has been asked for again: a new attempt is a new element, so a new request
  const [attempts, setAttempts] = useState<ReadonlyMap<string, number>>(() => new Map());
  // worked out while rendering, not in an effect, so no frame drops the kept images before the new ones draw
  let current = layers;
  let tries = attempts;
  if (layers.images !== images) {
    const mounted = new Set([...layers.images, ...layers.kept].map((image) => image.url));
    current = nextLayers(layers, images);
    setLayers(current);
    // an image a later view mounts again, after it had left, starts its retries over: one that used them up in a
    // short outage is asked for again
    const back = images.filter((image) => !mounted.has(image.url) && tries.has(image.url));
    if (back.length > 0) {
      const next = new Map(tries);
      for (const image of back) next.delete(image.url);
      tries = next;
      setAttempts(next);
    }
  }
  const { kept } = current;
  const attemptsNow = useRef(tries);
  attemptsNow.current = tries;
  const timers = useRef(new Set<ReturnType<typeof setTimeout>>());
  useEffect(() => {
    const pending = timers.current;
    return () => pending.forEach(clearTimeout);
  }, []);

  const settle = (url: string, failed = false) =>
    setLayers((was) => {
      if (was.settled.has(url)) return was;
      const settled = new Set(was.settled);
      settled.add(url);
      const next = { ...was, settled, failed: failed ? new Set(was.failed).add(url) : was.failed };
      return was.images.every((image) => settled.has(image.url)) ? withoutKept(next) : next;
    });

  const fail = (url: string, img: HTMLImageElement) => {
    settle(url, true);
    const attempt = attemptsNow.current.get(url) ?? 0;
    const wait = RETRY_MS[attempt];
    if (wait === undefined) return;
    const timer = setTimeout(() => {
      timers.current.delete(timer);
      // the retry belongs to the element that failed: once that element has left (its view moved on, which drops a
      // failed image at once, or the image came back as a new element with a request of its own), there is nothing
      // for it to replace
      if (!img.isConnected) return;
      const next = new Map(attemptsNow.current).set(url, attempt + 1);
      attemptsNow.current = next;
      setAttempts(next);
      // waiting again: the new request counts once it answers
      setLayers((was) => {
        if (!was.settled.has(url)) return was;
        const settled = new Set(was.settled);
        settled.delete(url);
        const failed = new Set(was.failed);
        failed.delete(url);
        return { ...was, settled, failed };
      });
    }, wait);
    timers.current.add(timer);
  };

  const draw = (image: MapImage) => (
    <img
      key={`${image.url}#${tries.get(image.url) ?? 0}`}
      className={styles.image}
      src={image.url}
      alt=""
      draggable={false}
      decoding="async"
      onLoad={() => settle(image.url)}
      onError={(event) => fail(image.url, event.currentTarget)}
      style={{ left: pct(image.left - BLEED), top: pct(image.top - BLEED), width: pct(image.size + 2 * BLEED), height: pct(image.size + 2 * BLEED) }}
    />
  );

  return (
    <div className={styles.root} aria-hidden="true">
      {/* one list, so an image keeps its element when it moves from the wanted images to the kept ones */}
      {[...kept, ...images].map(draw)}
    </div>
  );
});

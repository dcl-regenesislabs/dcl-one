// A drone shot over a LAND card's map: while the card is hovered or focused, photo tiles around the LAND
// fade in over the map, the LAND's outline is drawn and the shot zooms in slowly (the card itself draws its BUY, as
// the design's shop-card state=hover does). The host plans the shot (which tiles, where); the card loads them on its first hover only, and lets
// them go once it is scrolled well out of view.
// A shot that comes out mostly black (an area the capture missed) is never shown, and the map stays. A card
// narrower than the design's 220px keeps its map (ShopLandAerial.module.css).

import { useEffect, useMemo, useRef, useState, type CSSProperties } from 'react'

import styles from './ShopLandAerial.module.css'

/** A drone shot: its size and everything in it in parcels from its top-left corner. */
export type ShopLandAerialShot = {
  /** The shot's width and height in parcels. A card shows its middle, as wide as the card allows. */
  width: number
  height: number
  /** Photo tiles, each a square of `size` parcels; a tile is its URL. */
  tiles: readonly { url: string; left: number; top: number; size: number }[]
  /** The LAND's parcels, each one parcel square, all a whole number of parcels apart; any shape, an estate's included. */
  parcels: readonly { left: number; top: number }[]
}

/** The narrowest card the shot is framed for (the design's 220px); a narrower one keeps its map and loads nothing. */
export const MIN_SHOT_WIDTH = 220
/** The share of dark pixels over the LAND past which the shot is taken for a missed capture. */
const DARK_SHARE = 0.7
/** Sample pixels across the shot's width for that check. */
const SAMPLE_WIDTH = 96
/** How far past the viewport a card keeps its loaded shot. */
const KEEP_MARGIN = '400px'

/**
 * The outline of a set of unit cells: one segment per side a cell does not share with another cell. Neighbours are
 * found on the whole-parcel grid the cells sit on, from the first cell, so fractional positions never split a side.
 */
export function outlineSegments(parcels: readonly { left: number; top: number }[]): string {
  const base = parcels[0]
  if (!base) return ''
  const cell = (p: { left: number; top: number }) => [Math.round(p.left - base.left), Math.round(p.top - base.top)] as const
  const cells = new Set(parcels.map((p) => cell(p).join(',')))
  const has = (x: number, y: number) => cells.has(`${x},${y}`)
  const d: string[] = []
  for (const p of parcels) {
    const [x, y] = cell(p)
    const [left, top] = [base.left + x, base.top + y]
    if (!has(x, y - 1)) d.push(`M${left} ${top}h1`)
    if (!has(x, y + 1)) d.push(`M${left} ${top + 1}h1`)
    if (!has(x - 1, y)) d.push(`M${left} ${top}v1`)
    if (!has(x + 1, y)) d.push(`M${left + 1} ${top}v1`)
  }
  return d.join('')
}

/**
 * Whether most of the LAND's pixels in the loaded tiles are black, counting only pixels a tile drew (a pixel no tile
 * covers stays transparent, and is not black); false when the pixels cannot be read.
 */
function mostlyDark(shot: ShopLandAerialShot, images: ReadonlyMap<string, HTMLImageElement>): boolean {
  try {
    const scale = SAMPLE_WIDTH / shot.width
    const canvas = document.createElement('canvas')
    canvas.width = SAMPLE_WIDTH
    canvas.height = Math.max(1, Math.round(shot.height * scale))
    const ctx = canvas.getContext('2d', { willReadFrequently: true })
    if (!ctx) return false
    for (const tile of shot.tiles) {
      const img = images.get(tile.url)
      if (img?.naturalWidth) ctx.drawImage(img, tile.left * scale, tile.top * scale, tile.size * scale, tile.size * scale)
    }
    let dark = 0
    let all = 0
    for (const p of shot.parcels) {
      const side = Math.max(1, Math.floor(scale))
      const data = ctx.getImageData(Math.floor(p.left * scale), Math.floor(p.top * scale), side, side).data
      for (let i = 0; i < data.length; i += 4) {
        if (!data[i + 3]) continue
        all++
        if ((data[i] ?? 0) + (data[i + 1] ?? 0) + (data[i + 2] ?? 0) < 60) dark++
      }
    }
    return all > 0 && dark / all > DARK_SHARE
  } catch {
    // the pixels could not be read: show the shot rather than guess. A tile served without CORS does not land here:
    // with crossOrigin="anonymous" it fails to load, draws nothing and is not counted
    return false
  }
}

/** The shot over a card's artwork, following hover and keyboard focus on the card (its `<article>`). */
export function ShopLandAerial({ shot }: { shot: ShopLandAerialShot }) {
  const root = useRef<HTMLSpanElement | null>(null)
  const [active, setActive] = useState(false)
  // loaded on the first hover or focus, then kept while the card is in or near the viewport, so a second hover shows
  // the shot at once
  const [armed, setArmed] = useState(false)
  // each tile's answer by URL: a new plan with the same tiles keeps them, a tile with a new URL waits for its own
  const [settled, setSettled] = useState<ReadonlySet<string>>(() => new Set())
  // the tiles among them that failed: a shot shows with some missing, never with none of its photos
  const [failed, setFailed] = useState<ReadonlySet<string>>(() => new Set())
  const images = useRef(new Map<string, HTMLImageElement>())
  // the plan as its tiles: a new object for the same tiles is the same shot
  const identity = shot.tiles.map((tile) => tile.url).join('\n')
  const [darkFor, setDarkFor] = useState<{ identity: string; dark: boolean } | null>(null)
  // a new plan keeps the answers of the tiles it shares with the last one (their elements stay) and drops the rest: a
  // tile that leaves and comes back is a new element, which answers again. Set while rendering, so no frame reads them
  const [answersFor, setAnswersFor] = useState(identity)
  if (answersFor !== identity) {
    setAnswersFor(identity)
    const urls = new Set(shot.tiles.map((tile) => tile.url))
    const keep = (was: ReadonlySet<string>) => {
      const next = new Set([...was].filter((url) => urls.has(url)))
      return next.size === was.size ? was : next
    }
    setSettled(keep)
    setFailed(keep)
  }
  // whether the card is wide enough for the shot; a box with no size yet (no layout) counts as wide
  const [wide, setWide] = useState(true)
  useEffect(() => {
    const el = root.current
    if (!el || typeof ResizeObserver === 'undefined') return
    const measure = () => {
      const width = el.getBoundingClientRect().width
      setWide(width === 0 || width >= MIN_SHOT_WIDTH)
    }
    measure()
    const ro = new ResizeObserver(measure)
    ro.observe(el)
    return () => ro.disconnect()
  }, [])

  // a card scrolled well out of view unmounts its tiles, and their bitmaps go with them: a grid hovered across keeps
  // only the shots near the screen. Its next hover loads them again, from the browser's cache if they are still in it;
  // a card that comes back still focused or under the pointer, which no new focusin or pointerenter will tell, at once
  useEffect(() => {
    const el = root.current
    if (!el || typeof IntersectionObserver === 'undefined') return
    const io = new IntersectionObserver(
      (entries) => {
        const entry = entries.at(-1)
        if (!entry) return
        if (!entry.isIntersecting) {
          setArmed(false)
          return
        }
        const card = el.closest('article')
        if (card && (card.matches(':hover') || card.contains(document.activeElement))) {
          setArmed(true)
          setActive(true)
        }
      },
      { rootMargin: KEEP_MARGIN }
    )
    io.observe(el)
    return () => io.disconnect()
  }, [])

  useEffect(() => {
    const card = root.current?.closest('article')
    if (!card) return
    const engaged = () => card.matches(':hover') || card.contains(document.activeElement)
    const on = () => {
      setArmed(true)
      setActive(true)
    }
    // a finger going down fires pointerenter too, and a scroll then cancels it: a touch arms nothing, or a
    // phone scrolling a rail would download shots it never shows (a tap that focuses the card still arms it)
    const enter = (event: PointerEvent) => {
      if (event.pointerType !== 'touch') on()
    }
    const off = () => setActive(engaged())
    // focus moves out of the card after focusout: look once it has landed
    const blur = () => queueMicrotask(off)
    card.addEventListener('pointerenter', enter)
    card.addEventListener('pointerleave', off)
    card.addEventListener('focusin', on)
    card.addEventListener('focusout', blur)
    // the shot can arrive while the card is already hovered or focused
    if (engaged()) on()
    return () => {
      card.removeEventListener('pointerenter', enter)
      card.removeEventListener('pointerleave', off)
      card.removeEventListener('focusin', on)
      card.removeEventListener('focusout', blur)
    }
  }, [])

  const allIn = shot.tiles.length > 0 && shot.tiles.every((tile) => settled.has(tile.url))
  const anyLoaded = shot.tiles.some((tile) => settled.has(tile.url) && !failed.has(tile.url))
  // once per shot with a photo in it: whether the capture over the LAND came out black
  useEffect(() => {
    if (!allIn || !anyLoaded || darkFor?.identity === identity) return
    setDarkFor({ identity, dark: mostlyDark(shot, images.current) })
  }, [allIn, anyLoaded, identity, darkFor, shot])
  const checked = darkFor?.identity === identity
  const dark = checked && darkFor.dark
  const mounted = armed && wide && !dark
  // unmounted tiles take their answers with them (a black shot, a card gone narrow): tiles mounted again load again,
  // and the shot waits for every one of them before it is measured or shown. Set while rendering, so no frame reads
  // the old answers
  if (!mounted && settled.size > 0) setSettled(new Set())
  if (!mounted && failed.size > 0) setFailed(new Set())
  // and a measurement that let the shot show goes with them: the tiles that load next time may not be the same ones (a
  // tile that failed may load, one that loaded may fail), so their pixels are measured again. A black result stays
  if (!mounted && darkFor && !darkFor.dark) setDarkFor(null)
  // a black shot stays black once its tiles are gone; another one waits for all of its tiles, and one whose every tile
  // failed is never shown (the map stays)
  const state = dark ? 'dark' : !allIn ? 'loading' : !anyLoaded ? 'failed' : !checked ? 'loading' : 'ready'
  const outline = useMemo(() => outlineSegments(shot.parcels), [shot.parcels])

  const settle = (url: string) =>
    setSettled((was) => {
      if (was.has(url)) return was
      const next = new Set(was)
      next.add(url)
      return next
    })

  if (!shot.tiles.length) return null
  return (
    <span
      ref={root}
      className={styles.root}
      data-active={(active && wide && state === 'ready') || undefined}
      data-covers-flap={(active && wide && state === 'ready') || undefined}
      data-state={state}
      aria-hidden="true"
      style={{ '--shot-aspect': `${shot.width} / ${shot.height}`, '--shot-ratio': shot.width / shot.height } as CSSProperties}
    >
      <span className={styles.frame}>
        {mounted ? (
          <span className={styles.shot}>
            {shot.tiles.map((tile) => (
              <img
                key={tile.url}
                ref={(img) => {
                  if (img) images.current.set(tile.url, img)
                  else images.current.delete(tile.url)
                }}
                className={styles.tile}
                src={tile.url}
                alt=""
                draggable={false}
                decoding="async"
                crossOrigin="anonymous"
                onLoad={() => settle(tile.url)}
                onError={() => {
                  setFailed((was) => (was.has(tile.url) ? was : new Set(was).add(tile.url)))
                  settle(tile.url)
                }}
                style={{
                  left: `${(tile.left / shot.width) * 100}%`,
                  top: `${(tile.top / shot.height) * 100}%`,
                  width: `${(tile.size / shot.width) * 100}%`,
                  height: `${(tile.size / shot.height) * 100}%`
                }}
              />
            ))}
            <svg className={styles.outline} viewBox={`0 0 ${shot.width} ${shot.height}`} preserveAspectRatio="none">
              <path d={outline} />
            </svg>
          </span>
        ) : null}
      </span>
    </span>
  )
}

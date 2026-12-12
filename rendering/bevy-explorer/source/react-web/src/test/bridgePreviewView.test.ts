// The avatar preview's view arithmetic (bridge-scene/src/domains/previewView): the Shop's framings, checked against
// the design by where they draw the avatar in the preview's window, and how far a zoomed view moves.
import { describe, expect, it } from 'vitest'
import { BACKPACK_FOV, SHOP_FRAMING, SHOP_NAMES_FRAMING, SHOP_NAMETAG_SCALE, fovForRange, panned, rangeForFov, recentreShare, recentred, scrolledFov, shiftWithin, type Framing } from '../../bridge-scene/src/domains/previewView'

const PITCH = 12
const ASPECT = 573 / 942
const RAD = (PITCH * Math.PI) / 180

/** Where a point by the avatar falls in the preview's window (shares of its width from its left, of its height from
 *  its top), as the bridge's camera draws it: looking north, orthographic, pitched 12° down, its view centre at the
 *  framing's height at the avatar, whose feet stand at 0. A point shows across at its distance east over the view's
 *  width, and up at its height above that centre foreshortened by the pitch, over the view's height. */
function windowPoint(x: number, y: number, f: Framing, zoom = 1, shift = 0): { x: number; y: number } {
  const height = f.range / zoom
  const centre = f.centerY + shiftWithin(f, zoom, shift)
  const up = (y - centre) * Math.cos(RAD)
  return { x: 0.5 + x / (height * ASPECT), y: 0.5 - up / height }
}

describe("the Shop's avatar preview view", () => {
  it('shows the framing height at the middle of the window, and the view edges at its edges', () => {
    expect(windowPoint(0, SHOP_FRAMING.centerY, SHOP_FRAMING)).toEqual({ x: expect.closeTo(0.5, 9), y: expect.closeTo(0.5, 9) })
    expect(windowPoint(0, SHOP_FRAMING.centerY + SHOP_FRAMING.range / 2 / Math.cos(RAD), SHOP_FRAMING).y).toBeCloseTo(0, 9)
    expect(windowPoint((SHOP_FRAMING.range * ASPECT) / 2, SHOP_FRAMING.centerY, SHOP_FRAMING).x).toBeCloseTo(1, 9)
  })

  it("puts the catalogue's feet near the floor of its 942px window, as the design stands the avatar", () => {
    // 0.5 + 1.84 × cos 12° / 4.9: about 817px down the window
    expect(windowPoint(0, 0, SHOP_FRAMING).y * 942).toBeCloseTo(817, 0)
  })

  it("draws Names' avatar as the design's Names pages do: the catalogue's at 91.9%, its box 109px down, not 1.4px up", () => {
    // The design's Player: 917.4px tall from 1.4px above the window in the catalogue, 842.9px from 109px down in Names.
    const k = 842.9998 / 917.4248
    for (const y of [0, 1.84, 3.6]) {
      const catalogue = windowPoint(0.3, y, SHOP_FRAMING)
      const names = windowPoint(0.3, y, SHOP_NAMES_FRAMING)
      // within a pixel down the window, for the feet, the middle of the view and a 2×-scale avatar's head
      expect(Math.abs(names.y * 942 - (109 + k * (catalogue.y * 942 + 1.4248)))).toBeLessThan(1)
      // and across, centred as before: 0.3m east, at 91.9% of the distance from the middle
      expect((names.x - 0.5) * 573).toBeCloseTo(k * (catalogue.x - 0.5) * 573, 0)
    }
  })

  it('zooms about the moved centre, which stays inside the framing', () => {
    expect(shiftWithin(SHOP_FRAMING, 2, 10)).toBeCloseTo((SHOP_FRAMING.range - SHOP_FRAMING.range / 2) / 2, 9)
    expect(shiftWithin(SHOP_FRAMING, 2, -10)).toBeCloseTo(-(SHOP_FRAMING.range - SHOP_FRAMING.range / 2) / 2, 9)
    expect(shiftWithin(SHOP_FRAMING, 1, 10)).toBe(0)
    // twice the zoom, half the view: a point 1m over the centre moves twice as far from the middle
    const once = windowPoint(0, SHOP_FRAMING.centerY + 1, SHOP_FRAMING)
    const twice = windowPoint(0, SHOP_FRAMING.centerY + 1, SHOP_FRAMING, 2)
    expect(0.5 - twice.y).toBeCloseTo(2 * (0.5 - once.y), 9)
  })

  it('zooms out about the feet: they stay on the floor where the framing stands them, whatever the shift asked', () => {
    const feet = windowPoint(0, 0, SHOP_FRAMING)
    for (const zoom of [0.9, 0.5, 0.4]) {
      for (const shift of [-10, 0, 10]) expect(windowPoint(0, 0, SHOP_FRAMING, zoom, shift).y).toBeCloseTo(feet.y, 9)
      // the view is 1 / zoom times as tall: the head, 1.8m up, comes that much closer to the feet
      const head = windowPoint(0, 1.8, SHOP_FRAMING, zoom)
      expect(feet.y - head.y).toBeCloseTo(zoom * (feet.y - windowPoint(0, 1.8, SHOP_FRAMING).y), 9)
    }
    // Names' framing too
    expect(windowPoint(0, 0, SHOP_NAMES_FRAMING, 0.5).y).toBeCloseTo(windowPoint(0, 0, SHOP_NAMES_FRAMING).y, 9)
  })

  it("sizes the engine's nametag on Names as the design draws it: 54.066px of the 942px window", () => {
    // The engine's idle tag: its 18-unit name at 1.21 line height, 5 units above and below; each unit 0.075% of the
    // view's height (nametag.wgsl's SCREEN_SCALE × UNIT, halved), under the preview's orthographic camera too.
    const tagUnits = 18 * 1.21 + 5 + 5
    const shareOfView = (0.15 * 0.01) / 2
    expect(tagUnits * shareOfView * SHOP_NAMETAG_SCALE * 942).toBeCloseTo(54.066, 0)
  })
})

describe("the Backpack's camera", () => {
  const BODY = 6.25

  it('reads a field of view as the height of the view, and back', () => {
    expect(rangeForFov(BACKPACK_FOV.body, BODY)).toBeCloseTo(BODY, 9)
    expect(rangeForFov(BACKPACK_FOV.widest, BODY)).toBeCloseTo(6.37, 2)
    expect(rangeForFov(BACKPACK_FOV.tightest, BODY)).toBeCloseTo(1.86, 2)
    for (const fov of [8, 10, 18, 26.5, 27]) expect(fovForRange(rangeForFov(fov, BODY), BODY)).toBeCloseTo(fov, 9)
  })

  it('zooms about 3.5 degrees a notch, the same for a turn in one amount or in many, and in the direction of the wheel', () => {
    expect(scrolledFov(26.5, 6)).toBeCloseTo(26.5 - Math.pow(6, 0.7), 9)
    expect(scrolledFov(20, -6)).toBeCloseTo(20 + Math.pow(6, 0.7), 9)
    expect(scrolledFov(26.5, 12)).toBeCloseTo(scrolledFov(scrolledFov(26.5, 6), 6), 9)
    let fine = 26.5
    for (let i = 0; i < 25; i++) fine = scrolledFov(fine, 0.24)
    expect(fine).toBeCloseTo(scrolledFov(26.5, 6), 9)
    expect(scrolledFov(20, 0)).toBe(20)
    expect(scrolledFov(20, Number.NaN)).toBe(20)
  })

  it('stops at the tightest and the widest view, whatever the view it started from', () => {
    expect(scrolledFov(9, 6)).toBe(BACKPACK_FOV.tightest)
    expect(scrolledFov(26.5, -6)).toBe(BACKPACK_FOV.widest)
    let fov = BACKPACK_FOV.body
    let notches = 0
    while (fov > BACKPACK_FOV.tightest) {
      fov = scrolledFov(fov, 6)
      notches++
    }
    expect(notches).toBe(6)
  })

  it('brings the view back to the whole body as it zooms out, and leaves it alone as it zooms in', () => {
    expect(recentred(3.1, 2.54, 12, 9)).toBe(3.1)
    expect(recentred(3.1, 2.54, 8, 10)).toBe(3.1)
    const partly = recentred(3.1, 2.54, 12, 16)
    expect(partly).toBeLessThan(3.1)
    expect(partly).toBeGreaterThan(2.54)
    expect(recentred(3.1, 2.54, 20, BACKPACK_FOV.widest)).toBeCloseTo(2.54, 9)
    expect(recentred(0.35, 2.54, 20, BACKPACK_FOV.widest)).toBeCloseTo(2.54, 9)
  })

  it('brings none of the way back zooming in or while still tight, and all of it at the widest view', () => {
    expect(recentreShare(12, 9)).toBe(0)
    expect(recentreShare(8, 10)).toBe(0)
    expect(recentreShare(20, BACKPACK_FOV.widest)).toBe(1)
    const partly = recentreShare(12, 16)
    expect(partly).toBeGreaterThan(0)
    expect(partly).toBeLessThan(1)
    expect(recentred(3.1, 2.54, 12, 16)).toBeCloseTo(3.1 + (2.54 - 3.1) * partly, 12)
  })

  it('moves the view with a drag only while zoomed in, between its bounds', () => {
    const bounds = { min: 0.17, max: 3.1 }
    expect(panned(2, 50, BACKPACK_FOV.pan, bounds)).toBe(2)
    expect(panned(2, 50, 26.5, bounds)).toBe(2)
    expect(panned(2, 50, 12, bounds)).toBeCloseTo(2.5, 9)
    expect(panned(2, -50, 12, bounds)).toBeCloseTo(1.5, 9)
    expect(panned(2, 1000, 12, bounds)).toBe(3.1)
    expect(panned(2, -1000, 12, bounds)).toBe(0.17)
  })
})

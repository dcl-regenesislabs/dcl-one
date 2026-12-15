// @vitest-environment node
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'
import { waitForFixture } from './fixture-state.helpers'

const browser = productionBrowser('test/consumer/weekly-rituals-browser.tsx', {
  assets: new Map([
    [
      '/weekly-ritual.svg',
      {
        contentType: 'image/svg+xml',
        // White artwork makes the card's pixels distinguishable from the section's purple background.
        body: '<svg xmlns="http://www.w3.org/2000/svg" width="750" height="370"><rect width="750" height="370" fill="white"/></svg>'
      }
    ]
  ])
})

type Sample = {
  /** The sampled opacity of each visible neighbouring image, from the carousel edge inward. */
  ramps: number[][]
  /** The middle and both sides of the current slide. */
  current: number[][]
  mask: string
}

async function show(width: number) {
  await browser.session.send('Emulation.setDeviceMetricsOverride', {
    width,
    height: 1000,
    deviceScaleFactor: 1,
    mobile: false
  })
  await browser.session.navigate(browser.origin)
  await waitForFixture(
    'weekly rituals',
    () =>
      browser.evaluate<boolean>(
        `(() => {
          const visible = [...document.querySelectorAll('img')].filter((image) => {
            const box = image.getBoundingClientRect()
            return box.right > 0 && box.left < innerWidth
          })
          return visible.length > 0 && visible.every((image) => image.complete && image.naturalWidth > 0)
        })()`
      ),
    Boolean,
    () => browser.evaluate('new Promise((resolve) => requestAnimationFrame(() => resolve(null)))'),
    () => browser.session.runtimeErrors
  )
}

function whiteOpacity(shown: number[], background: number[]): number {
  const channel = background.indexOf(Math.min(...background))
  const base = background[channel]!
  return Math.round((255 * (shown[channel]! - base)) / Math.max(1, 255 - base))
}

/** Samples the screenshot across each neighbour, where a hard cut would show, and the current slide. */
async function sample(): Promise<Sample> {
  const geometry = await browser.evaluate<{
    middle: number
    current: number[]
    ramps: number[][]
    mask: string
  }>(`(() => {
    const current = document.querySelector('[aria-roledescription="slide"]')
    const track = current.parentElement
    const c = current.closest('[aria-roledescription="carousel"]').getBoundingClientRect()
    const s = current.querySelector('img').getBoundingClientRect()
    const left = Math.ceil(c.left), right = Math.floor(Math.min(c.right, innerWidth)) - 1
    return {
      middle: Math.round(s.top + s.height / 2),
      current: [Math.ceil(s.left) + 2, Math.round(s.left + s.width / 2), Math.floor(s.right) - 3],
      ramps: [...track.children]
        .filter((slide) => slide !== current && Number(getComputedStyle(slide).opacity) > 0)
        .map((slide) => slide.querySelector('img').getBoundingClientRect())
        .filter((box) => box.right > left && box.left < right)
        .map((box) => {
          const [edge, inner] = box.left > s.left ? [right, Math.ceil(box.left) + 2] : [left, Math.floor(box.right) - 3]
          return Array.from({ length: 9 }, (_, i) => Math.round(edge + (inner - edge) * i / 8))
        }),
      mask: getComputedStyle(track.parentElement).maskImage
    }
  })()`)
  const xs = [...geometry.current, ...geometry.ramps.flat()]
  const points = JSON.stringify(xs.map((x) => [x, geometry.middle]))
  const pixels = async () => {
    const png = (await browser.session.send('Page.captureScreenshot', { format: 'png' })) as {
      data: string
    }
    return browser.evaluate<number[][]>(
      `(async()=>{const image=new Image();image.src='data:image/png;base64,${png.data}';await image.decode();const canvas=document.createElement('canvas');canvas.width=image.width;canvas.height=image.height;const ctx=canvas.getContext('2d');ctx.drawImage(image,0,0);return ${points}.map(([x,y])=>Array.from(ctx.getImageData(x,y,1,1).data.slice(0,3)))})()`
    )
  }
  const shown = await pixels()
  await browser.evaluate(
    `document.querySelector('[aria-roledescription="slide"]').parentElement.style.visibility = 'hidden'`
  )
  const background = await pixels()
  const opacity = shown.map((pixel, i) => whiteOpacity(pixel, background[i]!)).slice(3)
  let offset = 0
  return {
    ramps: geometry.ramps.map((points) => {
      const ramp = opacity.slice(offset, offset + points.length)
      offset += points.length
      return ramp
    }),
    current: shown.slice(0, 3),
    mask: geometry.mask
  }
}

beforeEach(async () => {
  // No autoplay: the slides stay where the screenshot measures them.
  await browser.session.send('Emulation.setEmulatedMedia', {
    features: [{ name: 'prefers-reduced-motion', value: 'reduce' }]
  })
})

afterEach(async () => {
  await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 0, y: 0 })
  await browser.session.send('Emulation.setEmulatedMedia', { features: [] })
  await browser.session.send('Emulation.clearDeviceMetricsOverride')
})

it('keeps a clear gap between the artwork and the hover ring without a slide shadow', async () => {
  await show(1440)
  const center = await browser.evaluate<{ x: number; y: number }>(`(() => {
    const box = document.querySelector('[aria-roledescription="slide"] article').getBoundingClientRect()
    return { x: box.left + box.width / 2, y: box.top + box.height / 2 }
  })()`)
  await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...center })
  const frame = await browser.evaluate(`(() => {
    const slide = document.querySelector('[aria-roledescription="slide"]')
    const card = slide.querySelector('article')
    const surface = getComputedStyle(slide.closest('section'))
    const ring = getComputedStyle(card, '::before')
    const image = card.querySelector('img').getBoundingClientRect()
    const box = card.getBoundingClientRect()
    return {
      background: surface.backgroundColor,
      backgroundImage: surface.backgroundImage,
      shadows: [slide, card, card.querySelector('img').parentElement].map(node => getComputedStyle(node).boxShadow),
      ringShadow: ring.boxShadow,
      slideGap: getComputedStyle(slide.parentElement).columnGap,
      outerRadius: ring.borderRadius,
      artworkRadius: getComputedStyle(card.querySelector('img').parentElement).borderRadius,
      opacity: ring.opacity,
      gradient: ring.backgroundImage.includes('linear-gradient'),
      gap: image.left - box.left - parseFloat(ring.paddingLeft)
    }
  })()`)
  expect(frame).toEqual({
    background: 'rgb(76, 20, 124)',
    backgroundImage: 'none',
    shadows: ['none', 'none', 'none'],
    ringShadow: 'none',
    slideGap: '24px',
    outerRadius: '32px',
    artworkRadius: '24px',
    opacity: '1',
    gradient: true,
    gap: 4
  })
})

describe('when a desktop scrollbar reduces the space available for the carousel', () => {
  it('should fade across both visible neighbours at the desktop breakpoint', async () => {
    const start = browser.session.runtimeErrors.length
    await show(991)
    await browser.evaluate("document.querySelector('section').style.width = '976px'")
    const { ramps } = await sample()
    expect(ramps).toHaveLength(2)
    for (const ramp of ramps) {
      expect(ramp[0]).toBeLessThanOrEqual(6)
      const inner = ramp.at(-1)!
      expect(inner).toBeGreaterThan(80)
      expect(ramp[4]).toBeLessThan(inner * 0.75)
    }
    expect(browser.session.runtimeErrors.slice(start)).toEqual([])
  })
})

describe('when the side rituals peek past the edges of the Weekly Rituals carousel', () => {
  it.each([600, 768, 991, 1440, 2400])(
    'should fade each artwork at the carousel edge at %ipx and keep the current ritual whole',
    async (width) => {
      await show(width)
      const { ramps, current, mask } = await sample()
      expect(ramps).toHaveLength(2)
      for (const ramp of ramps) {
        const inner = ramp.at(-1)!
        expect(ramp[0]).toBeLessThanOrEqual(6)
        expect(inner).toBeGreaterThan(80)
        // The visible artwork can extend past the fade. Allow a plateau and one byte of rounding.
        ramp.slice(1).forEach((value, i) => expect(value).toBeGreaterThanOrEqual(ramp[i]! - 1))
        expect(
          ramp.filter((value) => value > inner * 0.15 && value < inner * 0.85).length
        ).toBeGreaterThanOrEqual(2)
      }
      expect(mask).toContain('linear-gradient')
      expect(current).toEqual([
        [255, 255, 255],
        [255, 255, 255],
        [255, 255, 255]
      ])
    }
  )
})

describe('when no ritual peeks past the edges of the Weekly Rituals carousel', () => {
  it('should not fade the carousel at 390px', async () => {
    await show(390)
    const { ramps, current, mask } = await sample()
    expect(mask).toBe('none')
    expect(ramps).toEqual([])
    expect(current).toEqual([
      [255, 255, 255],
      [255, 255, 255],
      [255, 255, 255]
    ])
  })
})

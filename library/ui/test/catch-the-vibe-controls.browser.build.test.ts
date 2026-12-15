// @vitest-environment node
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { waitForFixture } from './fixture-state.helpers'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/catch-the-vibe-controls.tsx')
const slide = 'document.querySelector(\'[aria-roledescription="slide"]\')'
const play = `${slide}.querySelector("button[aria-pressed]")`

function until(label: string, expression: string) {
  return waitForFixture(
    label,
    () => browser.evaluate<boolean>(`Boolean(${expression})`),
    Boolean,
    () => browser.evaluate('new Promise(resolve => requestAnimationFrame(resolve))'),
    () => browser.session.runtimeErrors
  )
}

afterEach(async () => {
  await browser.session.send('Emulation.clearDeviceMetricsOverride')
  expect(browser.session.runtimeErrors).toEqual([])
})

describe('when a narrow Home clip is playing with keyboard focus', () => {
  beforeEach(async () => {
    await browser.session.send('Emulation.setDeviceMetricsOverride', {
      width: 513,
      height: 844,
      deviceScaleFactor: 1,
      mobile: false
    })
    await browser.session.navigate(browser.origin)
    await browser.session.send('Page.bringToFront')
    await until('active clip', `${slide}?.querySelector("video[src]")`)
    await browser.evaluate('document.querySelectorAll("video").forEach(video => {video.volume=0})')
    await browser.evaluate(`${play}.focus()`)
    for (const type of ['keyDown', 'keyUp']) {
      await browser.session.send('Input.dispatchKeyEvent', {
        type,
        key: ' ',
        code: 'Space',
        windowsVirtualKeyCode: 32
      })
    }
    await until(
      'playing clip',
      `${play}.ariaPressed === "true" && !${slide}.querySelector("video").paused && ${slide}.querySelector("button:not([aria-pressed])")`
    )
  }, 60_000)

  it('should cover the full video with the pause surface, show no centre mark while playing, and keep mute on top', async () => {
    const result = await browser.evaluate(`(() => {
      const button = ${play};
      const mute = ${slide}.querySelector('button:not([aria-pressed])');
      const media = ${slide}.querySelector('video');
      const video = media.getBoundingClientRect();
      const overlay = button.getBoundingClientRect();
      const speaker = mute.getBoundingClientRect();
      const focus = getComputedStyle(button);
      const centerX = rect => rect.left + rect.width / 2;
      const centerY = rect => rect.top + rect.height / 2;
      const hit = (x, y) => document.elementFromPoint(x, y)?.closest('button');
      return {
        visibleFocus: button.matches(':focus-visible') && focus.outlineStyle !== 'none'
          && parseFloat(focus.outlineOffset) + parseFloat(focus.outlineWidth) <= 0,
        full: ['left', 'right', 'top', 'bottom'].every(edge => overlay[edge] === video[edge]),
        noCentreMark: button.querySelector('svg') === null,
        right: hit(video.right - 8, centerY(video)) === button,
        mute: hit(centerX(speaker), centerY(speaker)) === mute,
      };
    })()`)
    expect(result).toEqual({
      visibleFocus: true,
      full: true,
      noCentreMark: true,
      right: true,
      mute: true
    })
    const point = await browser.evaluate<{ x: number; y: number }>(`(() => {
      const media = ${slide}.querySelector('video').getBoundingClientRect();
      return {x: Math.round(media.left + media.width / 2 + scrollX), y: Math.floor(media.top + scrollY) + 2};
    })()`)
    const shot = await browser.session.send('Page.captureScreenshot', {
      format: 'png',
      clip: { ...point, width: 1, height: 1, scale: 1 }
    })
    const data = (shot as { data: string }).data
    const color = await browser.evaluate<number[]>(`(async () => {
      const image = new Image();
      image.src = 'data:image/png;base64,${data}';
      await image.decode();
      const context = document.createElement('canvas').getContext('2d');
      context.drawImage(image, 0, 0);
      return [...context.getImageData(0, 0, 1, 1).data].slice(0, 3);
    })()`)
    expect(Math.min(...color)).toBeGreaterThan(225)
  })

  it('should page once from the focused pause overlay and leave the next clip stopped', async () => {
    const { x, y } = await browser.evaluate<{ x: number; y: number }>(
      `(() => {
        const rect = ${play}.getBoundingClientRect();
        return {x: rect.x + rect.width / 2, y: rect.y + rect.height / 2};
      })()`
    )
    await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y })
    await browser.session.send('Input.dispatchMouseEvent', {
      type: 'mousePressed',
      x,
      y,
      button: 'left',
      buttons: 1,
      clickCount: 1
    })
    await browser.session.send('Input.dispatchMouseEvent', {
      type: 'mouseMoved',
      x: x - 65,
      y,
      buttons: 1
    })
    await browser.session.send('Input.dispatchMouseEvent', {
      type: 'mouseReleased',
      x: x - 65,
      y,
      button: 'left',
      buttons: 0,
      clickCount: 1
    })
    expect(await browser.evaluate(`${slide}.ariaLabel`)).toBe('2 of 3')
    await until('settled slide', `${slide}.parentElement.getAnimations().length === 0`)
    expect(await browser.evaluate(`${play}.ariaPressed`)).toBe('false')
    expect(await browser.evaluate(`${slide}.querySelector("video").paused`)).toBe(true)
  })
})

it.each([390, 1440])('renders Catch the Vibe on a flat brand surface at %ipx', async (width) => {
  await browser.session.send('Emulation.setDeviceMetricsOverride', {
    width,
    height: 900,
    deviceScaleFactor: 1,
    mobile: false
  })
  await browser.session.navigate(browser.origin)
  await until('clip section', 'document.querySelector("section")')
  expect(
    await browser.evaluate(`(() => {
    const section = document.querySelector('section')
    const style = getComputedStyle(section)
    return [style.backgroundColor, style.backgroundImage, section.querySelector(':scope > img') !== null]
  })()`)
  ).toEqual(['rgb(76, 20, 124)', 'none', false])
})

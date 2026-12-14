// @vitest-environment node
import { expect, it } from 'vitest'
import { waitForFixture } from './fixture-state.helpers'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/button-split-focus.tsx')

it('paints the main action focus ring over the adjacent menu button', async () => {
  const { session, evaluate } = browser
  await session.navigate(browser.origin)
  await session.send('Page.bringToFront')
  await waitForFixture(
    'ButtonSplit',
    () =>
      evaluate<boolean>(
        "Boolean(document.querySelector('button')?.offsetWidth && document.fonts.status === 'loaded')"
      ),
    Boolean,
    () => evaluate('new Promise(resolve => requestAnimationFrame(() => resolve(null)))'),
    () => session.runtimeErrors
  )
  await session.send('Input.dispatchKeyEvent', {
    type: 'rawKeyDown',
    key: 'Tab',
    code: 'Tab',
    windowsVirtualKeyCode: 9
  })
  await session.send('Input.dispatchKeyEvent', {
    type: 'keyUp',
    key: 'Tab',
    code: 'Tab',
    windowsVirtualKeyCode: 9
  })
  const { data } = (await session.send('Page.captureScreenshot', { format: 'png' })) as {
    data: string
  }
  // The outline is outside the hit target. DOM hit testing sees the menu even when the ring is visible.
  const edges = await evaluate<number[][]>(`(async () => {
    const main = document.querySelector('button')
    if (!main.matches(':focus-visible')) throw new Error('Main action did not receive keyboard focus')
    const rect = main.getBoundingClientRect()
    const image = new Image()
    image.src = 'data:image/png;base64,${data}'
    await image.decode()
    const canvas = document.createElement('canvas')
    canvas.width = image.width
    canvas.height = image.height
    const ctx = canvas.getContext('2d')
    ctx.drawImage(image, 0, 0)
    const style = getComputedStyle(main)
    if (style.outlineStyle === 'none') throw new Error('Missing main action outline')
    const inset = parseFloat(style.outlineOffset) + parseFloat(style.outlineWidth) / 2
    const y = Math.floor((rect.top + rect.height / 2) * devicePixelRatio)
    return [rect.left - inset, rect.right + inset].map(x =>
      Array.from(ctx.getImageData(Math.floor(x * devicePixelRatio), y, 1, 1).data)
    )
  })()`)
  expect(edges[0]).toEqual([255, 255, 255, 255])
  expect(edges[1]).toEqual(edges[0])
  expect(session.runtimeErrors).toEqual([])
})

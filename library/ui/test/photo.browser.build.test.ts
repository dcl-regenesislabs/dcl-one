// @vitest-environment node
import { expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/photo-browser.tsx')

it('keeps the photo and menu clickable under the hovered frame', async () => {
  await browser.session.send('Emulation.setEmulatedMedia', {
    features: [{ name: 'prefers-reduced-motion', value: 'reduce' }]
  })
  await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 400, y: 300 })
  await browser.session.navigate(browser.origin)

  const targets = await browser.evaluate<{
    photo: string
    menu: string
    menuPoint: { x: number; y: number }
    openPoint: { x: number; y: number }
    framePoint: { x: number; y: number }
  }>(`(async () => {
    const selector = '#photo [aria-haspopup="menu"]'
    for (let i = 0; i < 100 && !document.querySelector(selector); i++) {
      await new Promise(resolve => setTimeout(resolve, 20))
    }
    const frame = document.querySelector('#photo > div').getBoundingClientRect()
    const photo = document.querySelector('#photo button')
    const menu = document.querySelector(selector)
    const center = element => {
      const { x, y, width, height } = element.getBoundingClientRect()
      return { x: x + width / 2, y: y + height / 2 }
    }
    return {
      photo: photo.getAttribute('aria-label'),
      menu: menu.getAttribute('aria-label'),
      menuPoint: center(menu),
      openPoint: center(photo),
      framePoint: { x: frame.x + 2, y: frame.y + 2 }
    }
  })()`)

  await browser.session.send('Input.dispatchMouseEvent', {
    type: 'mouseMoved',
    ...targets.openPoint
  })

  const hits = await browser.evaluate<{ border: string; targets: string[] }>(`(() => {
    const points = ${JSON.stringify([targets.framePoint, targets.openPoint, targets.menuPoint])}
    return {
      border: getComputedStyle(document.querySelector('#photo > div'), '::after').opacity,
      targets: points.map(({ x, y }) =>
        document.elementFromPoint(x, y)?.closest('button')?.getAttribute('aria-label')
      )
    }
  })()`)
  expect(hits).toEqual({ border: '1', targets: [targets.photo, targets.photo, targets.menu] })
})

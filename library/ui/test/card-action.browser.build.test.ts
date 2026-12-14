// @vitest-environment node
import { afterEach, describe, expect, it } from 'vitest'
import { waitForFixture } from './fixture-state.helpers'
import { productionBrowser } from './production-browser.helpers'

const b = productionBrowser('test/consumer/card-action-browser.tsx')

type Box = { name: string; width: number; height: number; icon: number }

async function open(width: number) {
  await b.session.send('Emulation.setDeviceMetricsOverride', {
    width,
    height: 900,
    deviceScaleFactor: 1,
    mobile: false
  })
  const errorStart = b.session.runtimeErrors.length
  await b.session.navigate(b.origin)
  await waitForFixture(
    'CardAction fixture',
    () =>
      b.evaluate<boolean>(
        `Boolean(document.querySelector('[data-state="calendar"]')?.getBoundingClientRect().width)`
      ),
    Boolean,
    () => b.evaluate('new Promise(resolve=>requestAnimationFrame(()=>resolve(null)))'),
    () => b.session.runtimeErrors.slice(errorStart)
  )
}

const boxes = () =>
  b.evaluate<Box[]>(
    `Array.from(document.querySelectorAll('[data-case], [data-state]'), el => {
      const r = el.getBoundingClientRect(), i = el.querySelector('[data-glyph]').getBoundingClientRect()
      return { name: el.dataset.case ?? el.dataset.state, width: r.width, height: r.height, icon: i.width }
    })`
  )

const background = (state: string) =>
  b.evaluate<string>(
    `getComputedStyle(document.querySelector('[data-state="${state}"]')).backgroundColor`
  )

const desktop = { xl: [56, 24], lg: [48, 24], md: [40, 20], sm: [32, 16] } as const
const mobile = { xl: [56, 24], lg: [52, 24], md: [48, 20], sm: [44, 16] } as const

function expected(width: number) {
  const rows: Box[] = []
  for (const viewport of ['desktop', 'mobile', 'responsive'] as const) {
    const table =
      viewport === 'mobile' || (viewport === 'responsive' && width < 768) ? mobile : desktop
    for (const [size, [box, icon]] of Object.entries(table)) {
      rows.push({ name: `${viewport} ${size}`, width: box, height: box, icon })
    }
  }
  return rows
}

describe('when a CardActionButton uses the toggle appearance', () => {
  afterEach(async () => {
    await b.session.send('Emulation.clearDeviceMetricsOverride')
  })

  it.each([1440, 390])(
    'should draw each size and viewport at its square and icon size at %ipx',
    async (width) => {
      await open(width)
      const measured = await boxes()
      expect(measured.filter((box) => box.name.includes(' '))).toEqual(expected(width))
      const calendar = measured.find((box) => box.name === 'calendar')
      expect(calendar).toEqual({
        name: 'calendar',
        width: width < 768 ? 48 : 40,
        height: width < 768 ? 48 : 40,
        icon: 20
      })
    }
  )

  it('should size an image glyph by the toggle size, as it does an SVG glyph', async () => {
    await open(1440)
    const images = await b.evaluate<Record<string, [number, number]>>(
      `Object.fromEntries(Array.from(document.querySelectorAll('[data-image]'), el => {
        const i = el.querySelector('img').getBoundingClientRect()
        return [el.dataset.image, [i.width, i.height]]
      }))`
    )
    expect(images).toMatchObject({ sm: [16, 16], md: [20, 20], lg: [24, 24] })
  })

  it('should nest a 24px glyph in the 32px sm square when iconSize asks for it, as a button and as a link', async () => {
    await open(1440)
    const measured = await b.evaluate<Record<string, [number, number, number]>>(
      `Object.fromEntries(Array.from(document.querySelectorAll('[data-image^="sm"], [data-image^="link-sm"]'), el => {
        const r = el.getBoundingClientRect(), i = el.querySelector('img').getBoundingClientRect()
        return [el.dataset.image, [r.width, r.height, i.width]]
      }))`
    )
    expect(measured).toEqual({
      sm: [32, 32, 16],
      'sm-24': [32, 32, 24],
      'link-sm-24': [32, 32, 24]
    })
  })

  it('should size a MaskIcon by iconSize, and leave one without it at its authored size', async () => {
    await open(1440)
    const masks = await b.evaluate<Record<string, [number, number, number]>>(
      `Object.fromEntries(Array.from(document.querySelectorAll('[data-mask]'), el => {
        const r = el.getBoundingClientRect(), i = el.firstElementChild.getBoundingClientRect()
        return [el.dataset.mask, [r.width, i.width, i.height]]
      }))`
    )
    expect(masks).toEqual({
      'sm-24': [32, 24, 24],
      'sm-24-pressed': [32, 24, 24],
      'link-sm-24': [32, 24, 24],
      'lg-authored': [48, 16, 16]
    })
  })

  it('should give a pressed toggle the hover and keyboard focus fill only when it opts in with pressedHover', async () => {
    await open(1440)
    const hovered = async (name: string) => {
      const point = await b.evaluate<{ x: number; y: number }>(
        `(()=>{const r=document.querySelector('[data-hover="${name}"]').getBoundingClientRect();return{x:r.x+r.width/2,y:r.y+r.height/2}})()`
      )
      await b.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...point })
      return b.evaluate<string>(
        `getComputedStyle(document.querySelector('[data-hover="${name}"]')).backgroundColor`
      )
    }
    const rest = await b.evaluate<string>(
      `getComputedStyle(document.querySelector('[data-hover="pressed"]')).backgroundColor`
    )
    expect(await hovered('pressed')).toBe(rest)
    expect(await hovered('pressed-hover')).toBe('rgba(255, 255, 255, 0.2)')
    await b.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 1, y: 1 })
    // a keyboard focus fills only the opted-in toggle too
    await b.session.send('Input.dispatchKeyEvent', {
      type: 'rawKeyDown',
      key: 'Shift',
      code: 'ShiftLeft',
      windowsVirtualKeyCode: 16
    })
    await b.session.send('Input.dispatchKeyEvent', {
      type: 'keyUp',
      key: 'Shift',
      code: 'ShiftLeft',
      windowsVirtualKeyCode: 16
    })
    const focused = (name: string) =>
      b.evaluate<string>(
        `(()=>{const e=document.querySelector('[data-hover="${name}"]');e.focus();return getComputedStyle(e).backgroundColor})()`
      )
    expect(await focused('pressed')).toBe(rest)
    expect(await focused('pressed-hover')).toBe('rgba(255, 255, 255, 0.2)')
    await b.evaluate('document.activeElement.blur()')
    await b.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 1, y: 1 })
  })

  it('should keep the legacy action at its rectangular size', async () => {
    await open(1440)
    expect((await boxes()).find((box) => box.name === 'legacy')).toEqual({
      name: 'legacy',
      width: 57,
      height: 46,
      icon: 24
    })
  })

  it('should drop the idle container but keep it while pressed, and drop it again when disabled', async () => {
    await open(1440)
    expect(await background('off')).toBe('rgba(0, 0, 0, 0)')
    expect(await background('on')).not.toBe('rgba(0, 0, 0, 0)')
    expect(await background('disabled')).toBe('rgba(0, 0, 0, 0)')
  })
})

describe('when the calendar action is a CardActionLink', () => {
  it('should stay a native new-tab link whose click nothing cancels', async () => {
    await open(1440)
    const link = await b.evaluate<{
      tag: string
      href: string
      target: string
      prevented: boolean
    }>(`(() => {
      const link = document.querySelector('[data-state="calendar"]')
      let prevented = null
      document.addEventListener('click', event => { prevented = event.defaultPrevented; event.preventDefault() }, { once: true })
      link.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }))
      return { tag: link.tagName, href: link.getAttribute('href'), target: link.target, prevented }
    })()`)
    expect(link).toEqual({
      tag: 'A',
      href: 'https://calendar.example.com/add',
      target: '_blank',
      prevented: false
    })
  })
})

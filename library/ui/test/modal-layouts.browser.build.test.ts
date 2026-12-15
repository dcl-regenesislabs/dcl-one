// @vitest-environment node
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/modal-layouts.tsx')

type Metrics = {
  x: number
  y: number
  width: number
  height: number
  radius: string
  padding: string
  position: string
  modal: boolean
  closeRight: number
  closeTop: number
  coverWidth: number
  pageScroll: string
}

async function open(query: string, width: number, height: number) {
  await browser.session.send('Emulation.setDeviceMetricsOverride', {
    width,
    height,
    deviceScaleFactor: 1,
    mobile: width < 600
  })
  await browser.session.navigate(`${browser.origin}?${query}`)
  return browser.evaluate<Metrics>(`(async()=>{
    for(let i=0;i<120&&!document.querySelector('dialog[open]');i++)await new Promise(r=>requestAnimationFrame(r));
    await new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)));
    const d=document.querySelector('dialog'),r=d.getBoundingClientRect(),s=getComputedStyle(d);
    const c=d.querySelector('button[aria-label="Close"]').getBoundingClientRect();
    const cover=d.querySelector('[data-cover]');
    return {x:Math.round(r.x),y:Math.round(r.y),width:Math.round(r.width),height:Math.round(r.height),
      radius:s.borderTopLeftRadius,padding:s.paddingTop,position:s.position,modal:d.matches(':modal'),
      closeRight:Math.round(r.left+d.clientLeft+d.clientWidth-c.right),closeTop:Math.round(c.top-r.top),
      coverWidth:cover?Math.round(cover.getBoundingClientRect().width):0,
      pageScroll:document.documentElement.style.overflow}
  })()`)
}

afterEach(async () => {
  await browser.session.send('Emulation.setDeviceMetricsOverride', {
    width: 1440,
    height: 900,
    deviceScaleFactor: 1,
    mobile: false
  })
})

describe('when the modal draws a message', () => {
  it('should keep its 560px card with 32px padding on a desktop', async () => {
    const m = await open('layout=message', 1440, 900)
    expect(m).toMatchObject({ width: 560, padding: '32px', radius: '16px', modal: true })
  })
})

describe('when the modal draws an event detail', () => {
  it('should draw an 880px card, its cover edge to edge, 90px clear of a tall detail', async () => {
    const m = await open('layout=detail&tall=1', 1440, 900)
    expect(m).toMatchObject({ x: 280, y: 90, width: 880, height: 720, radius: '16px' })
    expect(m).toMatchObject({ padding: '0px', closeRight: 16, closeTop: 16, modal: true })
    // A tall card scrolls inside: its scrollbar narrows the cover; the close button keeps 16px from it.
    expect(m.coverWidth).toBeGreaterThan(860)
  })

  it('should keep a short detail 90px from the top', async () => {
    const m = await open('layout=detail', 1440, 900)
    expect(m).toMatchObject({ y: 90, width: 880, modal: true })
    expect(m.height).toBeLessThan(720)
  })

  it('should be a full-height sheet below the site header on a phone', async () => {
    const m = await open('layout=detail&tall=1', 390, 844)
    expect(m).toMatchObject({ x: 0, y: 64, width: 390, height: 780, radius: '0px', modal: true })
  })
})

describe('when the modal draws a place card', () => {
  it('should follow the viewport from 680px on the scene card', async () => {
    const m = await open('layout=scene', 1440, 900)
    expect(m).toMatchObject({ width: 680, radius: '24px', padding: '0px', coverWidth: 680 })
    expect(m).toMatchObject({ closeRight: 16, closeTop: 16, modal: true })
  })

  it('should keep 24px clear of a phone edge', async () => {
    const m = await open('layout=scene', 390, 844)
    expect(m).toMatchObject({ x: 24, width: 342, modal: true })
  })
})

describe("when the place card is a page's own content", () => {
  it('should open modal above a phone and lock the page scroll', async () => {
    const m = await open('layout=page', 1440, 900)
    expect(m).toMatchObject({ width: 680, modal: true, pageScroll: 'hidden' })
  })

  it('should sit in the page flow on a phone, square and full width, the page still scrolling', async () => {
    const m = await open('layout=page', 390, 844)
    expect(m).toMatchObject({ width: 390, radius: '0px', position: 'relative', modal: false })
    expect(m).toMatchObject({ closeRight: 16, closeTop: 16, pageScroll: '' })
  })
})

describe('when a detail offers mobile back navigation', () => {
  it.each(['layout=detail&back', 'layout=detail&back&cover-close'])(
    'should open %s with a plain chevron and show focus when Tab reaches it',
    async (query) => {
      await open(query, 390, 844)
      await browser.session.send('Page.bringToFront')
      const arrow = () =>
        browser.evaluate(`(() => {
      const back = document.querySelector('button[aria-label="Back"]')
      const style = getComputedStyle(back)
      return {
        width: back.getBoundingClientRect().width,
        background: style.backgroundColor,
        border: style.borderWidth,
        outline: style.outlineStyle,
        outlineWidth: style.outlineWidth,
        focused: document.activeElement === back
      }
    })()`)
      expect(
        await browser.evaluate(
          "document.activeElement === document.querySelector('dialog') && getComputedStyle(document.activeElement).outlineStyle === 'none'"
        )
      ).toBe(true)
      expect(await arrow()).toMatchObject({
        width: 40,
        background: 'rgba(0, 0, 0, 0)',
        border: '0px',
        outline: 'none',
        focused: false
      })
      for (const type of ['keyDown', 'keyUp']) {
        await browser.session.send('Input.dispatchKeyEvent', {
          type,
          key: 'Tab',
          code: 'Tab',
          windowsVirtualKeyCode: 9
        })
      }
      await expect
        .poll(arrow)
        .toMatchObject({ focused: true, outline: 'solid', outlineWidth: '2px' })
    }
  )

  it('should keep the desktop close button focused', async () => {
    await open('layout=detail&back', 1024, 768)
    expect(
      await browser.evaluate(
        `document.querySelector('button[aria-label="Back"]').getClientRects().length`
      )
    ).toBe(0)
    expect(await browser.evaluate("document.activeElement.getAttribute('aria-label')")).toBe(
      'Close'
    )
  })
})

describe('when a Sites modal is dismissed', () => {
  it.each(['detail&back', 'message', 'sheet', 'list', 'gallery', 'drawer', 'titled'])(
    'should slide %s in from the right and back out once',
    async (layout) => {
      await open('sites&layout=' + layout, 390, 844)
      const result = await browser.evaluate(`(async () => {
        const panel = document.querySelector('dialog')
        const enter = panel.getAnimations()[0]
        if (!enter) return 'missing entry'
        const x = () => panel.getBoundingClientRect().left
        enter.pause()
        enter.currentTime = 0
        const from = x()
        enter.finish()
        const resting = x()
        const close = panel.querySelector('button[aria-label="Back"]') ?? panel.querySelector('button[aria-label="Close"]')
        close.click()
        close.click()
        const exit = panel.getAnimations()[0]
        if (!exit) return 'missing exit'
        exit.pause()
        exit.currentTime = exit.effect.getTiming().duration / 2
        const midway = x()
        const before = document.body.dataset.closes
        exit.finish()
        const end = x()
        for(let i=0;i<30 && !document.body.dataset.closes;i++) await new Promise(r => requestAnimationFrame(r))
        return [from >= innerWidth, resting < innerWidth, midway > resting && midway < end, end >= innerWidth, !before, document.body.dataset.closes]
      })()`)
      expect(result).toEqual([true, true, true, true, true, '1'])
    }
  )
  it.each([
    [768, 'sites', 'no-preference'],
    [390, 'sites', 'reduce'],
    [390, 'other', 'no-preference']
  ] as const)(
    'should dismiss immediately at %ipx in %s with %s',
    async (width, host, preference) => {
      await browser.session.send('Emulation.setEmulatedMedia', {
        features: [{ name: 'prefers-reduced-motion', value: preference }]
      })
      try {
        await open(host + '&layout=message', width, 844)
        expect(
          await browser.evaluate(`(() => {
          const d = document.querySelector('dialog')
          d.querySelector('button').click()
          return [d.getAnimations().length, document.body.dataset.closes]
        })()`)
        ).toEqual([0, '1'])
      } finally {
        await browser.session.send('Emulation.setEmulatedMedia', { features: [] })
      }
    }
  )
})

describe('when Back restores a Sites page', () => {
  it('should slide the previous detail over the restored navigation once', async () => {
    await open('sites&layout=detail&back&route', 390, 844)
    const result = await browser.evaluate(`(async()=>{
      const panel = document.querySelector('dialog')
      await Promise.all(panel.getAnimations().map(a => a.finished))
      const button = panel.querySelector('button[aria-label="Back"]')
      button.click()
      button.click()
      for(let frame=0;frame<100;frame++) {
        const old = document.querySelector('dialog[data-exiting]')
        if(old) {
          const exit = old.getAnimations()[0]
          exit.pause()
          exit.currentTime = 100
          const midway = old.getBoundingClientRect().x
          dispatchEvent(new Event('resize'))
          exit.finish()
          await new Promise(r => requestAnimationFrame(r))
          return [document.querySelector('nav')?.textContent, document.body.dataset.closes,
            old.inert, midway > 0 && midway < innerWidth, old.isConnected]
        }
        await new Promise(r=>requestAnimationFrame(r))
      }
      return 'missing transition'
    })()`)
    expect(result).toEqual(['Places', '1', true, true, false])
  })
})

describe('when Escape interrupts a mobile opening animation', () => {
  it('should keep the modal offscreen while the owner processes one dismissal', async () => {
    await open('sites&layout=detail&back', 390, 844)
    const result = await browser.evaluate(`(async()=>{
      const panel=document.querySelector('dialog')
      const enter=panel.getAnimations()[0]
      enter.pause()
      enter.currentTime=120
      const x=panel.getBoundingClientRect().x
      panel.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true,cancelable:true}))
      const exit=panel.getAnimations()[0]
      const start=panel.getBoundingClientRect().x
      panel.querySelector('button[aria-label="Back"]').click()
      exit.finish()
      for(let i=0;i<30&&!document.body.dataset.closes;i++)await new Promise(r=>requestAnimationFrame(r))
      await new Promise(r=>requestAnimationFrame(r))
      return [Math.abs(x-start)<1,panel.getBoundingClientRect().x>=innerWidth,document.body.dataset.closes]
    })()`)
    expect(result).toEqual([true, true, '1'])
  })
})

const closeState = () =>
  browser.evaluate<{
    background: string
    focusVisible: boolean
    outline: string
    glyph: string
  }>(`(() => {
    const close = document.querySelector('dialog button[aria-label="Close"]')
    const style = getComputedStyle(close)
    const icon = Array.from(close.querySelectorAll('svg')).find(svg => getComputedStyle(svg).display !== 'none')
    return {
      background: style.backgroundColor,
      focusVisible: close.matches(':focus-visible'),
      outline: style.outlineStyle,
      glyph: icon?.getAttribute('viewBox')
    }
  })()`)

const keys = { Tab: 9, Enter: 13, Escape: 27 } as const
async function press(key: keyof typeof keys) {
  for (const type of ['keyDown', 'keyUp'] as const) {
    await browser.session.send('Input.dispatchKeyEvent', {
      type,
      key,
      code: key,
      windowsVirtualKeyCode: keys[key],
      text: type === 'keyDown' && key === 'Enter' ? '\r' : undefined
    })
  }
}

describe('when the desktop detail with a cover close opens directly', () => {
  beforeEach(async () => {
    await open('layout=detail&cover-close', 1440, 900)
  })

  it('should show the cover close without drawing its keyboard focus ring on arrival', async () => {
    expect(await closeState()).toEqual({
      background: 'rgba(0, 0, 0, 0.6)',
      focusVisible: false,
      outline: 'none',
      glyph: '0 0 20 20'
    })
  })

  it('should focus the title directly without first focusing the close button', async () => {
    await open('layout=detail&cover-close', 1440, 900)
    const trace = await browser.evaluate<string[]>(`window.__focusTrace`)
    const focusAtShow = await browser.evaluate<string[]>(`window.__focusAtShow`)
    const active = await browser.evaluate<string>(`document.activeElement.tagName.toLowerCase()`)
    expect(focusAtShow).toEqual(['h2'])
    expect(trace).not.toContain('Close')
    expect(active).toBe('h2')
  })

  it('should draw the selected hover fill and keep the thick cross', async () => {
    const point = await browser.evaluate<{ x: number; y: number }>(`(() => {
      const rect = document.querySelector('dialog button[aria-label="Close"]').getBoundingClientRect()
      return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 }
    })()`)
    try {
      await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...point })
      expect(await closeState()).toMatchObject({
        background: 'rgba(0, 0, 0, 0.4)',
        glyph: '0 0 20 20'
      })
    } finally {
      await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 1, y: 1 })
    }
  })

  it('should let Tab reach Close and Escape dismiss the dialog', async () => {
    await press('Tab')
    expect(await closeState()).toMatchObject({ focusVisible: true, outline: 'solid' })
    await press('Escape')
    expect(await browser.evaluate('document.querySelector("dialog[open]") === null')).toBe(true)
  })
})

describe('when a keyboard user opens the desktop detail with a cover close', () => {
  beforeEach(async () => {
    await browser.session.navigate(`${browser.origin}?layout=detail&cover-close&trigger`)
    await browser.evaluate(`(async () => {
      for(let i = 0; i < 120 && !document.querySelector('main > button'); i++)
        await new Promise(requestAnimationFrame)
    })()`)
  })

  it('should show the focus ring on Close and restore the opener on dismissal', async () => {
    await press('Tab')
    await press('Enter')
    expect(await closeState()).toMatchObject({ focusVisible: true, outline: 'solid' })
    await press('Escape')
    expect(await browser.evaluate('document.activeElement.textContent.trim()')).toBe('Open detail')
  })
})

describe('when a phone opens a detail with the desktop cover close setting', () => {
  beforeEach(async () => {
    await open('layout=detail&cover-close', 390, 844)
  })

  it('should still draw the shared close fill', async () => {
    expect(await closeState()).toMatchObject({
      background: 'rgba(0, 0, 0, 0.4)',
      glyph: '0 0 24 24'
    })
  })
})

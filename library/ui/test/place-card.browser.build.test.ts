// @vitest-environment node
import { beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/place-card-browser.tsx')

function dimensions(id: string) {
  return browser.evaluate<{ card: number; cover: number; radius: number; shadow: string }>(`(() => {
    const card = document.querySelector('#${id} > div > div')
    return {
      card: Math.round(card.getBoundingClientRect().height),
      cover: Math.round(card.firstElementChild.getBoundingClientRect().height),
      radius: parseFloat(getComputedStyle(card).borderTopLeftRadius),
      shadow: getComputedStyle(card).boxShadow
    }
  })()`)
}

async function explorerMotion(progress: number) {
  return browser.evaluate<{
    cover: number
    card: number
    opacity: number
    metaOpacity: number
    titleClearance: number
    transitions: number
  }>(`(() => {
    const card = document.querySelector('#explorer > div > div')
    const cover = card.firstElementChild
    const actions = card.querySelector('[aria-label="Like"]')
    const transitions = card.getAnimations({ subtree: true }).filter(animation =>
      Number.isFinite(animation.effect.getComputedTiming().endTime))
    for (const animation of transitions) {
      if (${progress} === 1) animation.finish()
      else {
        animation.pause()
        animation.currentTime = animation.effect.getComputedTiming().endTime * ${progress}
      }
    }
    function opacityOf(element) {
      let opacity = 1
      while (element && element !== card) {
        opacity *= Number(getComputedStyle(element).opacity)
        element = element.parentElement
      }
      return opacity
    }
    const creator = [...card.querySelectorAll('span')].find(span => span.textContent === 'Ada')
    const title = card.querySelector('[href="#details"]')
    return {
      cover: cover.getBoundingClientRect().height,
      card: card.getBoundingClientRect().height,
      opacity: opacityOf(actions),
      metaOpacity: opacityOf(creator),
      titleClearance: actions.getBoundingClientRect().top - title.getBoundingClientRect().bottom,
      transitions: transitions.length
    }
  })()`)
}

async function setCardWidth(width: number) {
  await browser.evaluate(`for (const id of ['web', 'explorer']) {
    document.getElementById(id).parentElement.style.width = '${width}px'
  }`)
}

async function moveToCard(id: string) {
  const point = await browser.evaluate<{ x: number; y: number }>(`(() => {
    const card = document.getElementById('${id}')
    card.scrollIntoView({ block: 'center', inline: 'center' })
    const { x, y } = card.getBoundingClientRect()
    return { x: x + 20, y: y + 20 }
  })()`)
  await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...point })
}

async function centerOf(selector: string) {
  return browser.evaluate<{ x: number; y: number }>(`(() => {
    const element = document.querySelector('${selector}')
    element.scrollIntoView({ block: 'center', inline: 'center' })
    const { x, y, width, height } = element.getBoundingClientRect()
    return { x: x + width / 2, y: y + height / 2 }
  })()`)
}

async function tap(selector: string) {
  const point = await centerOf(selector)
  await browser.session.send('Input.dispatchTouchEvent', {
    type: 'touchStart',
    touchPoints: [point]
  })
  await browser.session.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
  return point
}

/** The hash the tap or click led to, read once the synthesized click has run; then cleared. */
async function followedHash() {
  const hash = await browser.evaluate<string>(`(async () => {
    for (let attempt = 0; attempt < 50 && !location.hash; attempt++) {
      await new Promise(resolve => setTimeout(resolve, 20))
    }
    return location.hash
  })()`)
  await browser.evaluate("history.replaceState(null, '', location.pathname)")
  return hash
}

describe('when a Sites grid PlaceCard shows a LIVE badge', () => {
  const badgeSelector = '#web [title="Live event"]'

  async function showBadge(touch: boolean) {
    await browser.session.send('Emulation.setTouchEmulationEnabled', { enabled: touch })
    await browser.session.send('Emulation.setDeviceMetricsOverride', {
      width: touch ? 390 : 1100,
      height: 850,
      deviceScaleFactor: 1,
      mobile: false
    })
    await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 0, y: 0 })
    await browser.session.navigate(browser.origin)
    await browser.evaluate(`(async () => {
      for (let attempt = 0; attempt < 100 && !document.querySelector('${badgeSelector}'); attempt++) {
        await new Promise(resolve => setTimeout(resolve, 20))
      }
      await document.fonts.ready
    })()`)
  }

  describe('and the browser has touch input', () => {
    beforeEach(() => showBadge(true))

    it('should open the place on the first tap over the LIVE badge', async () => {
      await tap(badgeSelector)

      expect(await followedHash()).toBe('#details')
    })
  })

  describe('and the browser has a mouse', () => {
    beforeEach(() => showBadge(false))

    it('should keep the event name available under the mouse', async () => {
      expect(
        await browser.evaluate(`(() => {
          const badge = document.querySelector('${badgeSelector}')
          badge.scrollIntoView({ block: 'center', inline: 'center' })
          const { x, y, width, height } = badge.getBoundingClientRect()
          return document.elementFromPoint(x + width / 2, y + height / 2).closest('[title]')?.title
        })()`)
      ).toBe('Live event')
    })
  })
})

describe('when PlaceCard renders the desktop below layout', () => {
  beforeEach(async () => {
    await browser.session.send('Emulation.setTouchEmulationEnabled', { enabled: false })
    await browser.session.send('Emulation.setDeviceMetricsOverride', {
      width: 1100,
      height: 850,
      deviceScaleFactor: 1,
      mobile: false
    })
    await browser.session.send('Emulation.setEmulatedMedia', {
      features: [{ name: 'prefers-reduced-motion', value: 'reduce' }]
    })
    await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 980, y: 700 })
    await browser.session.navigate(browser.origin)
    await browser.evaluate(`(async () => {
      for (let attempt = 0; attempt < 100 && !document.querySelector('#web > div > div'); attempt++) {
        await new Promise(resolve => setTimeout(resolve, 20))
      }
    })()`)
  })

  it('should match the Web and Explorer rest and loading geometry', async () => {
    expect(await dimensions('web')).toMatchObject({ card: 300, cover: 201, radius: 16 })
    expect(await dimensions('explorer')).toMatchObject({ card: 308, cover: 201, radius: 16 })
    expect(await dimensions('web-loading')).toMatchObject({ card: 300, cover: 226, radius: 16 })
    expect(await dimensions('explorer-loading')).toMatchObject({
      card: 308,
      cover: 234,
      radius: 16
    })
  })

  it('should reveal actions on pointer hover or keyboard focus without shifting the card', async () => {
    await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 100, y: 70 })
    expect(await dimensions('web')).toMatchObject({ card: 300, cover: 123, shadow: 'none' })

    await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 980, y: 700 })
    await browser.evaluate("document.querySelector('#explorer a').focus()")
    expect(await dimensions('explorer')).toMatchObject({ card: 308, cover: 135, shadow: 'none' })
  })

  it('should keep the actions shown while one of them has its menu open and the pointer is outside the card', async () => {
    await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 980, y: 700 })
    await browser.evaluate('document.activeElement?.blur()')
    expect(await dimensions('explorer')).toMatchObject({ card: 308, cover: 201 })

    await browser.evaluate(
      "document.querySelector('#explorer [aria-label=\"Share\"]').setAttribute('aria-expanded', 'true')"
    )
    expect(await dimensions('explorer')).toMatchObject({ card: 308, cover: 135 })
    expect(
      await browser.evaluate<string>(
        'getComputedStyle(document.querySelector(\'#explorer [aria-label="Share"]\')).pointerEvents'
      )
    ).toBe('auto')

    await browser.evaluate(
      "document.querySelector('#explorer [aria-label=\"Share\"]').setAttribute('aria-expanded', 'false')"
    )
    expect(await dimensions('explorer')).toMatchObject({ card: 308, cover: 201 })
  })

  it('should animate the cover and actions in both directions without resizing the card', async () => {
    await browser.session.send('Emulation.setEmulatedMedia', {
      features: [{ name: 'prefers-reduced-motion', value: 'no-preference' }]
    })
    for (const hovered of [true, false]) {
      await browser.session.send('Input.dispatchMouseEvent', {
        type: 'mouseMoved',
        x: hovered ? 440 : 980,
        y: 70
      })
      const samples = []
      for (const progress of [0.25, 0.5, 0.75]) {
        const frame = await explorerMotion(progress)
        expect(frame.card).toBe(308)
        expect(frame.cover).toBeGreaterThan(135)
        expect(frame.cover).toBeLessThan(201)
        expect(Math.min(frame.metaOpacity, frame.opacity)).toBe(0)
        if (frame.opacity > 0) expect(frame.titleClearance).toBeGreaterThan(0)
        samples.push(frame)
      }
      expect(samples.some((frame) => frame.opacity > 0 && frame.opacity < 1)).toBe(true)
      if (hovered) expect(samples[2]!.cover).toBeLessThan(samples[0]!.cover)
      else expect(samples[2]!.cover).toBeGreaterThan(samples[0]!.cover)
      expect(await explorerMotion(1)).toMatchObject({
        card: 308,
        cover: hovered ? 135 : 201,
        opacity: hovered ? 1 : 0,
        metaOpacity: hovered ? 0 : 1
      })
    }
  })

  it('should switch directly between resting and hovered states with reduced motion', async () => {
    for (const hovered of [true, false]) {
      await browser.session.send('Input.dispatchMouseEvent', {
        type: 'mouseMoved',
        x: hovered ? 440 : 980,
        y: 70
      })
      expect(await explorerMotion(0)).toMatchObject({
        card: 308,
        cover: hovered ? 135 : 201,
        opacity: hovered ? 1 : 0,
        transitions: 0
      })
    }
  })

  it('should keep the Explorer cover badges in one row at rest and on hover', async () => {
    async function badgeRow() {
      return browser.evaluate<number[]>(`(() => {
        const card = document.querySelector('#explorer')
        const withText = value => [...card.querySelectorAll('*')].find(element => element.textContent.trim() === value)
        const badges = [withText('LIVE'), card.querySelector('[aria-label="24 players"]'),
          card.querySelector('[aria-label="Connected friends"]'), withText('Featured')]
        return badges.map(badge => {
          const box = badge.getBoundingClientRect()
          return box.y + box.height / 2
        })
      })()`)
    }
    const rest = await badgeRow()
    expect(Math.max(...rest) - Math.min(...rest)).toBeLessThanOrEqual(2)
    await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 440, y: 70 })
    expect(await badgeRow()).toEqual(rest)
  })

  it('should fit all five actions between the Explorer title and travel link on hover', async () => {
    await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 440, y: 70 })
    const positions = await browser.evaluate<{
      titleBottom: number
      actionsTop: number
      actionsBottom: number
      actionRows: number
      reachableActions: number
      jumpTop: number
      jumpBottom: number
      cardBottom: number
    }>(`(() => {
      const card = document.querySelector('#explorer')
      const rect = selector => card.querySelector(selector).getBoundingClientRect()
      const buttons = [...card.querySelectorAll('button[aria-label]')]
      const actions = buttons.map(button => button.getBoundingClientRect())
      const jump = rect('[href="#jump"]')
      return {
        titleBottom: rect('[href="#details"]').bottom,
        actionsTop: Math.min(...actions.map(box => box.top)),
        actionsBottom: Math.max(...actions.map(box => box.bottom)),
        actionRows: new Set(actions.map(box => box.top)).size,
        reachableActions: buttons.filter((button, index) => {
          const { x, y, width, height } = actions[index]
          return button.contains(document.elementFromPoint(x + width / 2, y + height / 2))
        }).length,
        jumpTop: jump.top,
        jumpBottom: jump.bottom,
        cardBottom: card.getBoundingClientRect().bottom
      }
    })()`)
    expect(positions.reachableActions).toBe(5)
    expect(positions.actionRows).toBe(1)
    expect(positions.actionsTop).toBeGreaterThan(positions.titleBottom)
    expect(positions.jumpTop).toBeGreaterThan(positions.actionsBottom)
    expect(positions.cardBottom).toBeGreaterThan(positions.jumpBottom)
    expect(await dimensions('explorer')).toMatchObject({ card: 308, cover: 135 })
  })

  it.each([true, false])(
    'should keep badges, coordinates and controls within narrow grid cells (touch %s)',
    async (touch) => {
      await browser.session.send('Emulation.setTouchEmulationEnabled', { enabled: touch })
      for (const width of [285.5, 292, 328, 343]) {
        await setCardWidth(width)
        for (const product of ['web', 'explorer']) {
          await moveToCard(product)
          const overflow = await browser.evaluate<string[]>(`(() => {
          const card = document.getElementById('${product}')
          const bounds = card.getBoundingClientRect()
          const controls = [...card.querySelectorAll('button, [href="#jump"], [aria-label="Connected friends"]')]
          const features = [...card.querySelectorAll('*')].filter(e => ['Featured', '100,91'].includes(e.textContent.trim()))
          return [...controls, ...features].filter(element => {
            const box = element.getBoundingClientRect()
            return box.width === 0 || box.left < bounds.left - 1 || box.right > bounds.right + 1
          }).map(e => e.getAttribute('aria-label') || e.textContent.trim())
        })()`)
          expect(overflow, `${product} at ${width}px`).toEqual([])
        }
      }
    }
  )

  it('should keep travel-only cards aligned with or without a creator avatar and leave only the bottom padding below Jump In', async () => {
    for (const width of [292, 358]) {
      await setCardWidth(width)
      for (const product of ['web', 'explorer']) {
        const plainId = product + '-travel'
        const avatarId = product + '-avatar'
        const rest = await dimensions(plainId)
        expect((await dimensions(avatarId)).card).toBe(rest.card)
        await moveToCard(plainId)
        expect((await dimensions(plainId)).card).toBe(rest.card)
        const paddingBelow = await browser.evaluate<number>(`(() => {
          const card = document.getElementById('${plainId}')
          return card.getBoundingClientRect().bottom - card.querySelector('[href="#jump"]').getBoundingClientRect().bottom
        })()`)
        expect(paddingBelow).toBeGreaterThanOrEqual(8)
        expect(paddingBelow).toBeLessThanOrEqual(20)
      }
    }
  })

  it('should keep the Web footer at its design height in wide Sites cells', async () => {
    await setCardWidth(480)
    for (const id of ['web', 'web-travel']) {
      const rest = await dimensions(id)
      await moveToCard(id)
      expect((await dimensions(id)).card).toBe(rest.card)
      const bottomPadding = await browser.evaluate<number>(`(() => {
        const card = document.getElementById('${id}')
        return card.getBoundingClientRect().bottom - card.querySelector('[href="#jump"]').getBoundingClientRect().bottom
      })()`)
      expect(bottomPadding).toBeCloseTo(16, 0)
    }
    expect((await dimensions('explorer')).card).toBe(Math.round((480 * 308) / 358))
  })

  it.each([
    ['web', 155],
    ['explorer', 163]
  ] as const)(
    'should show five actions followed by the invitation notice and prevent travel on %s',
    async (product, cover) => {
      const id = product + '-invited'
      await moveToCard(id)
      expect((await dimensions(id)).cover).toBe(cover)
      const result = await browser.evaluate<{
        actions: number
        height: number
        color: string
        fontSize: string
        weight: string
        textCentered: boolean
        noticeBelow: boolean
        travel: boolean
      }>(`(() => {
      const card = document.getElementById('${id}')
      const buttons = [...card.querySelectorAll('button')]
      const notice = [...card.querySelectorAll('*')].find(e => !e.children.length && e.textContent.trim() === 'Invited only')
      const lastAction = card.querySelector('[aria-label="Share"]')
      const row = notice.getBoundingClientRect()
      const style = getComputedStyle(notice)
      const text = document.createRange()
      text.selectNodeContents(notice)
      const glyphs = text.getBoundingClientRect()
      const center = box => box.x + box.width / 2
      return {
        actions: buttons.length,
        height: row.height,
        color: style.color,
        fontSize: style.fontSize,
        weight: style.fontWeight,
        textCentered: Math.abs(center(glyphs) - center(card.getBoundingClientRect())) < 1,
        noticeBelow: row.top >= lastAction.getBoundingClientRect().bottom,
        travel: Boolean(card.querySelector('[href="#jump"]')) || buttons.some(e => e.textContent.includes('Unlock'))
      }
    })()`)
      expect(result).toEqual({
        actions: 5,
        height: 36,
        color: 'rgb(160, 155, 168)',
        fontSize: '14px',
        weight: '600',
        textCentered: true,
        noticeBelow: true,
        travel: false
      })
    }
  )

  it.each([
    ['explorer', 308, 135],
    ['web', 300, 127]
  ] as const)(
    'should fit the 48px password action in the %s card',
    async (product, card, cover) => {
      const id = product + '-password'
      await moveToCard(id)
      expect(await dimensions(id)).toMatchObject({ card, cover })
      const height = await browser.evaluate<number>(`(() => {
      const action = [...document.querySelectorAll('#${id} button')].find(button => button.textContent === 'Enter password')
      return action.getBoundingClientRect().height
    })()`)
      expect(height).toBe(48)
    }
  )

  it('should leave the creator name readable beside the avatar in a narrow Web card', async () => {
    await setCardWidth(285.5)
    const visible = await browser.evaluate<{ width: number; linkWidth: number }>(`(() => {
      const link = document.querySelector('#web-avatar [href="#author"]')
      let left = link.getBoundingClientRect().left
      let right = link.getBoundingClientRect().right
      for (let parent = link.parentElement; parent; parent = parent.parentElement) {
        if (getComputedStyle(parent).overflowX === 'visible') continue
        const box = parent.getBoundingClientRect()
        left = Math.max(left, box.left)
        right = Math.min(right, box.right)
      }
      return { width: right - left, linkWidth: link.getBoundingClientRect().width }
    })()`)
    expect(visible.width).toBeGreaterThanOrEqual(32)
    expect(visible.width).toBeCloseTo(visible.linkWidth, 0)
  })

  it('should give a selector-only Explorer card hover and keyboard feedback without revealing travel', async () => {
    const state = () =>
      browser.evaluate<string>(`(() => {
      const card = document.querySelector('#picker > div > div')
      return getComputedStyle(card).backgroundColor
    })()`)
    const atRest = await dimensions('picker')
    expect(await state()).toBe('rgba(0, 0, 0, 0.4)')
    await moveToCard('picker')
    expect(await state()).toBe('rgba(0, 0, 0, 0.6)')
    expect(await dimensions('picker')).toEqual(atRest)

    await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 1080, y: 700 })
    expect(await state()).toBe('rgba(0, 0, 0, 0.4)')
    await browser.evaluate("document.querySelector('#picker button').focus()")
    expect(await state()).toBe('rgba(0, 0, 0, 0.6)')
    expect(await dimensions('picker')).toEqual(atRest)
    expect(
      await browser.evaluate("document.querySelectorAll('#picker :is(button, a)').length")
    ).toBe(1)
    await browser.session.send('Input.dispatchKeyEvent', {
      type: 'keyDown',
      text: '\r',
      key: 'Enter',
      code: 'Enter',
      windowsVirtualKeyCode: 13
    })
    await browser.session.send('Input.dispatchKeyEvent', {
      type: 'keyUp',
      key: 'Enter',
      code: 'Enter'
    })
    expect(await browser.evaluate("document.getElementById('picker').dataset.selected")).toBe(
      'true'
    )
    expect(await browser.evaluate('location.hash')).toBe('')
  })

  it('should keep the creator link visible while focused from the keyboard', async () => {
    await browser.evaluate(`document.querySelector('#web [href="#details"]').focus()`)
    await browser.session.send('Input.dispatchKeyEvent', {
      type: 'keyDown',
      key: 'Tab',
      code: 'Tab',
      windowsVirtualKeyCode: 9
    })
    await browser.session.send('Input.dispatchKeyEvent', {
      type: 'keyUp',
      key: 'Tab',
      code: 'Tab',
      windowsVirtualKeyCode: 9
    })
    expect(
      await browser.evaluate(`(() => {
      const link = document.querySelector('#web [href="#profile"]')
      if (link !== document.activeElement) return false
      for (let el = link; el; el = el.parentElement) {
        if (Number(getComputedStyle(el).opacity) < 1) return false
      }
      const box = link.getBoundingClientRect()
      return link.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2))
    })()`)
    ).toBe(true)
  })

  it('should keep the travel action visible and reachable on a touch screen', async () => {
    await browser.session.send('Emulation.setDeviceMetricsOverride', {
      width: 400,
      height: 800,
      deviceScaleFactor: 1,
      mobile: false
    })
    await browser.session.send('Emulation.setTouchEmulationEnabled', { enabled: true })
    expect(await dimensions('web')).toMatchObject({ cover: 201, radius: 16 })
    const target = await browser.evaluate<{ visible: boolean; height: number }>(`(() => {
      const jump = document.querySelector('#web [href="#jump"]')
      const group = jump.parentElement
      const target = jump.getBoundingClientRect()
      const card = document.querySelector('#web > div > div').getBoundingClientRect()
      return {
        visible: getComputedStyle(group).opacity === '1' && target.bottom <= card.bottom,
        height: target.height
      }
    })()`)
    expect(target.visible).toBe(true)
    expect(target.height).toBeGreaterThanOrEqual(44)
  })

  it.each([400, 1100])(
    'should follow the live card host link, JUMP IN and cover with one tap each on a %ipx touch screen',
    async (width) => {
      await browser.session.send('Emulation.setDeviceMetricsOverride', {
        width,
        height: 800,
        deviceScaleFactor: 1,
        mobile: false
      })
      await browser.session.send('Emulation.setTouchEmulationEnabled', { enabled: true })
      await browser.session.navigate(browser.origin)
      await browser.evaluate(`(async () => {
        for (let attempt = 0; attempt < 100 && !document.querySelector('#live a'); attempt++) {
          await new Promise(resolve => setTimeout(resolve, 20))
        }
      })()`)
      expect(await browser.evaluate<boolean>("matchMedia('(hover: none)').matches")).toBe(true)

      // The first tap leaves the card hovered, so the later taps also cover the sticky hover state.
      await tap('#live [href="#live-profile"]')
      expect(await followedHash()).toBe('#live-profile')
      expect(
        await browser.evaluate<boolean>(
          "document.querySelector('#live > div > div').matches(':hover')"
        )
      ).toBe(true)
      await tap('#live [href="#live-jump"]')
      expect(await followedHash()).toBe('#live-jump')
      await tap('#live [href="#live-profile"]')
      expect(await followedHash()).toBe('#live-profile')

      // A tap outside the host and JUMP IN still opens the place, not a hover state.
      const cover = await browser.evaluate<{ x: number; y: number }>(`(() => {
        const card = document.querySelector('#live > div > div')
        const { x, y, width } = card.firstElementChild.getBoundingClientRect()
        return { x: x + width / 2, y: y + 40 }
      })()`)
      await browser.session.send('Input.dispatchTouchEvent', {
        type: 'touchStart',
        touchPoints: [cover]
      })
      await browser.session.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
      expect(await followedHash()).toBe('#live-details')
    }
  )

  it('should still hand the live card host row to JUMP IN under a desktop pointer', async () => {
    expect(await browser.evaluate<boolean>("matchMedia('(hover: hover)').matches")).toBe(true)
    const host = await centerOf('#live [href="#live-profile"]')
    await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...host })
    expect(
      await browser.evaluate<{ hostPointer: string; hit: boolean }>(`(() => {
        const host = document.querySelector('#live [href="#live-profile"]')
        return {
          hostPointer: getComputedStyle(host.closest('p').parentElement).pointerEvents,
          hit: document.querySelector('#live [href="#live-jump"]').contains(document.elementFromPoint(${host.x}, ${host.y}))
        }
      })()`)
    ).toEqual({ hostPointer: 'none', hit: true })

    await browser.session.send('Input.dispatchMouseEvent', {
      type: 'mousePressed',
      ...host,
      button: 'left',
      clickCount: 1
    })
    await browser.session.send('Input.dispatchMouseEvent', {
      type: 'mouseReleased',
      ...host,
      button: 'left',
      clickCount: 1
    })
    expect(await followedHash()).toBe('#live-jump')
  })
})

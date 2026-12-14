// @vitest-environment node
import { describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/modal-nested-portal.tsx')

async function clickControl(label: string) {
  const point = await browser.evaluate<{ x: number; y: number; hit: boolean }>(`(async () => {
    const frame = () => new Promise(resolve => requestAnimationFrame(resolve));
    const label = ${JSON.stringify(label)};
    for (let i = 0; i < 60; i++) {
      const control = [...document.querySelectorAll('button,[role=menuitem],[role=option]')]
        .find(node => node.textContent.trim() === label || node.getAttribute('aria-label') === label || document.getElementById(node.getAttribute('aria-labelledby'))?.textContent.trim() === label);
      if (control) {
        const { left, top, width, height } = control.getBoundingClientRect();
        const x = left + width / 2;
        const y = top + height / 2;
        if (control.contains(document.elementFromPoint(x, y))) return { x, y, hit: true };
      }
      await frame();
    }
    return { x: 0, y: 0, hit: false };
  })()`)
  expect(point.hit).toBe(true)
  const { x, y } = point
  await browser.session.send('Input.dispatchMouseEvent', {
    type: 'mousePressed',
    x,
    y,
    button: 'left',
    clickCount: 1
  })
  await browser.session.send('Input.dispatchMouseEvent', {
    type: 'mouseReleased',
    x,
    y,
    button: 'left',
    clickCount: 1
  })
}

async function pressKey(name: string, virtualKeyCode: number, code = name, modifiers = 0) {
  const key = { key: name, code, windowsVirtualKeyCode: virtualKeyCode, modifiers }
  await browser.session.send('Input.dispatchKeyEvent', { type: 'keyDown', ...key })
  await browser.session.send('Input.dispatchKeyEvent', { type: 'keyUp', ...key })
}

const escape = () => pressKey('Escape', 27)
const dialogOpen = () => browser.evaluate('!!document.querySelector("dialog[open]")')

async function setViewport(width: number) {
  await browser.session.send('Emulation.setDeviceMetricsOverride', {
    width,
    height: 900,
    deviceScaleFactor: 1,
    mobile: false
  })
}

async function hoverOverlay(focus: 'outside' | 'body' = 'body') {
  const point = await browser.evaluate<{ x: number; y: number }>(`(async () => {
    for (let i = 0; i < 60 && !document.querySelector('dialog[open]'); i++) await new Promise(requestAnimationFrame);
    if (${JSON.stringify(focus)} === 'outside') document.getElementById('outside').focus();
    else document.activeElement.blur();
    const button = [...document.querySelectorAll('button')].find(node => node.textContent === 'Open overlay');
    const { left, top, width, height } = button.getBoundingClientRect();
    return { x: left + width / 2, y: top + height / 2 };
  })()`)
  await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...point })
  await expect.poll(() => browser.evaluate('!!document.querySelector("[role=tooltip]")')).toBe(true)
}

describe('when opening an overlay inside a native modal', () => {
  it.each(['tooltip', 'menu', 'kebab', 'dropdown'])(
    'should receive pointer clicks in the %s',
    async (kind) => {
      await browser.session.navigate(browser.origin + '?kind=' + kind)
      await clickControl('Open overlay')
      await clickControl('Select')
      await expect
        .poll(() => browser.evaluate('document.querySelector("output").value'))
        .toBe('Selected')
    }
  )

  it.each(['tooltip', 'menu', 'kebab', 'dropdown'])(
    'should close the %s before the dialog on Escape',
    async (kind) => {
      await browser.session.navigate(browser.origin + '?kind=' + kind)
      await clickControl('Open overlay')
      expect(await browser.evaluate('document.querySelector("dialog:modal") !== null')).toBe(true)
      await escape()
      expect(
        await browser.evaluate(
          `[...document.querySelectorAll('button,[role=menuitem],[role=option]')].some(node => node.textContent.trim() === 'Select' && !node.closest('[hidden]'))`
        )
      ).toBe(false)
      expect(await browser.evaluate('document.querySelector("dialog:modal") !== null')).toBe(true)
      await escape()
      expect(await browser.evaluate('document.querySelector("dialog:modal") !== null')).toBe(false)
    }
  )

  it('should let a second Escape close the dialog when a controlled tip stays open', async () => {
    await browser.session.navigate(browser.origin + '?kind=controlled')
    await clickControl('Open overlay')
    expect(
      await browser.evaluate('getComputedStyle(document.querySelector("[role=tooltip]")).textAlign')
    ).toBe('start')
    await escape()
    expect(await dialogOpen()).toBe(true)
    expect(await browser.evaluate('!!document.querySelector("[role=tooltip]")')).toBe(true)
    await escape()
    expect(await dialogOpen()).toBe(false)
  })

  it('should let Escape close the dialog when a tip has no dismissal handler', async () => {
    await browser.session.navigate(browser.origin + '?kind=passive')
    await clickControl('Open overlay')
    expect(await browser.evaluate('!!document.querySelector("[role=tooltip]")')).toBe(true)
    await escape()
    expect(await dialogOpen()).toBe(false)
  })

  it('should dismiss stacked overlays in reverse opening order', async () => {
    await browser.session.navigate(browser.origin + '?kind=stacked')
    await clickControl('Open overlay')
    await expect
      .poll(() =>
        browser.evaluate(
          'document.getElementById("inner-overlay")?.focus(); document.activeElement.id'
        )
      )
      .toBe('inner-overlay')
    await pressKey(' ', 32, 'Space')
    const tips = () => browser.evaluate('document.querySelectorAll("[role=tooltip]").length')
    await expect.poll(tips).toBe(2)
    await escape()
    await expect.poll(tips).toBe(1)
    expect(await browser.evaluate('document.querySelector("[role=tooltip]").textContent')).toBe(
      'Open inner overlay'
    )
    expect(await dialogOpen()).toBe(true)
    await escape()
    await expect.poll(tips).toBe(0)
    expect(await dialogOpen()).toBe(true)
    await escape()
    expect(await dialogOpen()).toBe(false)
  })

  it('should dismiss the overlay inside a dialog that must stay open', async () => {
    await browser.session.navigate(browser.origin + '?kind=tooltip&locked')
    await clickControl('Open overlay')
    expect(await browser.evaluate('!!document.querySelector("[role=tooltip]")')).toBe(true)
    await escape()
    expect(await browser.evaluate('!!document.querySelector("[role=tooltip]")')).toBe(false)
    await escape()
    expect(await dialogOpen()).toBe(true)
  })

  it('should focus the first kebab action when activated from the keyboard and resume Tab order', async () => {
    await browser.session.navigate(browser.origin + '?kind=kebab')
    await browser.evaluate(`(async () => {
      for (let i = 0; i < 60 && !document.querySelector('dialog:modal'); i++) await new Promise(requestAnimationFrame);
      document.querySelector('[aria-label="Open overlay"]').focus();
    })()`)
    await pressKey(' ', 32, 'Space')
    expect(await browser.evaluate('document.activeElement.getAttribute("role")')).toBe('menuitem')
    await pressKey('Tab', 9)
    expect(await browser.evaluate('document.activeElement.id')).toBe('after-overlay')
    expect(await browser.evaluate('!!document.querySelector("[role=menu]")')).toBe(false)
  })

  it('should let Tab enter a kebab menu opened with the pointer', async () => {
    await browser.session.navigate(browser.origin + '?kind=kebab')
    await clickControl('Open overlay')
    await pressKey('Tab', 9)
    expect(await browser.evaluate('document.activeElement.getAttribute("role")')).toBe('menuitem')
    await escape()
    expect(await browser.evaluate('document.activeElement.getAttribute("aria-label")')).toBe(
      'Open overlay'
    )
    expect(await dialogOpen()).toBe(true)
  })

  it('should stop Shift+Tab from a kebab menu on its trigger', async () => {
    await browser.session.navigate(browser.origin + '?kind=kebab')
    await clickControl('Open overlay')
    await pressKey('Tab', 9)
    expect(await browser.evaluate('document.activeElement.getAttribute("role")')).toBe('menuitem')
    await pressKey('Tab', 9, 'Tab', 8)
    expect(await browser.evaluate('document.activeElement.getAttribute("aria-label")')).toBe(
      'Open overlay'
    )
    expect(await browser.evaluate('!!document.querySelector("[role=menu]")')).toBe(false)
    expect(await dialogOpen()).toBe(true)
  })

  it('should close only a kebab submenu on Escape, then the menu, then the dialog', async () => {
    await browser.session.navigate(browser.origin + '?kind=submenu')
    await clickControl('Open overlay')
    await clickControl('More')
    const open = () =>
      browser.evaluate<string[]>(
        `[...document.querySelectorAll('[role=menuitem]')].map(node => node.textContent.trim())`
      )
    await expect.poll(open).toEqual(['More', 'Select'])
    await browser.evaluate(
      `[...document.querySelectorAll('[role=menuitem]')].find(node => node.textContent.trim() === 'Select').focus()`
    )
    await escape()
    await expect.poll(open).toEqual(['More'])
    expect(await dialogOpen()).toBe(true)
    await escape()
    await expect.poll(open).toEqual([])
    expect(await dialogOpen()).toBe(true)
    await escape()
    expect(await dialogOpen()).toBe(false)
  })

  it('should dismiss the tip first when a modal has no focused control', async () => {
    await browser.session.navigate(browser.origin + '?kind=hover')
    await hoverOverlay()
    expect(await browser.evaluate('document.activeElement.localName')).toBe('body')
    await escape()
    await expect
      .poll(() => browser.evaluate('!!document.querySelector("[role=tooltip]")'))
      .toBe(false)
    expect(await dialogOpen()).toBe(true)
  })

  it('should reopen the modal if a native close could only dismiss its overlay', async () => {
    await browser.session.navigate(browser.origin + '?kind=tooltip')
    await clickControl('Open overlay')
    await browser.evaluate(`(() => {
      const dialog = document.querySelector('dialog:modal');
      dialog.dispatchEvent(new Event('cancel'));
      dialog.close();
    })()`)
    await expect.poll(dialogOpen).toBe(true)
    expect(await browser.evaluate('!!document.querySelector("[role=tooltip]")')).toBe(false)
    expect(await browser.evaluate('document.activeElement.textContent')).toBe('Open overlay')
    await escape()
    await expect.poll(dialogOpen).toBe(false)
  })
})

describe('when opening a portaled overlay outside a modal', () => {
  it.each(['tooltip', 'menu'])('should retain the body portal for the %s', async (kind) => {
    await browser.session.navigate(browser.origin + '?outside&kind=' + kind)
    await clickControl('Open overlay')
    expect(
      await browser.evaluate(
        `[...document.body.children].some(node => node.id !== 'root' && node.textContent.includes('Select'))`
      )
    ).toBe(true)
  })
})

describe('when a scene dialog is in the page on a narrow screen', () => {
  it.each(['outside', 'body'] as const)(
    'should dismiss a hovered tip on Escape with focus on %s',
    async (focus) => {
      await setViewport(480)
      try {
        await browser.session.navigate(browser.origin + '?page&kind=hover')
        await hoverOverlay(focus)
        expect(await browser.evaluate('!document.querySelector("dialog:modal")')).toBe(true)
        await escape()
        expect(await browser.evaluate('!!document.querySelector("[role=tooltip]")')).toBe(false)
        expect(await dialogOpen()).toBe(true)
        expect(
          await browser.evaluate('document.activeElement.id || document.activeElement.localName')
        ).toBe(focus)
      } finally {
        await setViewport(1440)
      }
    }
  )

  it('should align a kebab menu with its trigger when the page has a scrollbar', async () => {
    await setViewport(480)
    try {
      await browser.session.navigate(browser.origin + '?page&kind=kebab')
      // Clear of the viewport's left edge, where the menu would be moved right of its trigger.
      await browser.evaluate(`(async () => {
        for (let i = 0; i < 60 && !document.querySelector('[aria-label="Open overlay"]'); i++) await new Promise(requestAnimationFrame);
        document.querySelector('[aria-label="Open overlay"]').style.marginLeft = '240px';
      })()`)
      await clickControl('Open overlay')
      const result = await browser.evaluate<{ scrollbar: number; offset: number }>(`(() => {
        const trigger = document.querySelector('[aria-label="Open overlay"]').getBoundingClientRect();
        const menu = document.querySelector('[role=menu]').getBoundingClientRect();
        return { scrollbar: innerWidth - document.documentElement.clientWidth, offset: trigger.right - menu.right };
      })()`)
      expect(result.scrollbar).toBeGreaterThan(0)
      expect(result.offset).toBeCloseTo(0, 0)
    } finally {
      await setViewport(1440)
    }
  })

  it("should keep a kebab menu that would cross the viewport's left edge 16px inside it", async () => {
    await setViewport(480)
    try {
      await browser.session.navigate(browser.origin + '?page&kind=kebab')
      await clickControl('Open overlay')
      const result = await browser.evaluate<{ trigger: number; menu: number }>(`(async () => {
        for (let i = 0; i < 60 && !document.querySelector('[role=menu]'); i++) await new Promise(requestAnimationFrame);
        await new Promise(requestAnimationFrame);
        const trigger = document.querySelector('[aria-label="Open overlay"]').getBoundingClientRect();
        const menu = document.querySelector('[role=menu]').getBoundingClientRect();
        return { trigger: trigger.right - menu.width, menu: menu.left };
      })()`)
      expect(result.trigger).toBeLessThan(16)
      expect(result.menu).toBeCloseTo(16, 0)
    } finally {
      await setViewport(1440)
    }
  })

  it('should keep focus outside when Escape dismisses a kebab menu', async () => {
    await setViewport(480)
    try {
      await browser.session.navigate(browser.origin + '?page&kind=kebab')
      await clickControl('Open overlay')
      await browser.evaluate('document.getElementById("outside").focus()')
      expect(await browser.evaluate('!!document.querySelector("[role=menu]")')).toBe(true)
      await escape()
      expect(await browser.evaluate('!!document.querySelector("[role=menu]")')).toBe(false)
      expect(await browser.evaluate('document.activeElement.id')).toBe('outside')
      expect(await dialogOpen()).toBe(true)
    } finally {
      await setViewport(1440)
    }
  })
})

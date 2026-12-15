import path from 'node:path'
import { buildFixture } from './fixture-build'
import { mkdtemp, readFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { createServer, type Server } from 'node:http'
import type { AddressInfo } from 'node:net'
import { releaseHarness } from './release-harness'
import { afterAll, afterEach, beforeAll, describe, expect, it } from 'vitest'
import { findBrowser, openSession } from '../figma/review/scripts/capture-browser.mjs'
import { HARNESS_START_TIMEOUT } from './harness-timeout'

let server: Server
let scratch: string
let origin: string
let session: Awaited<ReturnType<typeof openSession>>
let preparation: Promise<void> | undefined
let startup: ReturnType<typeof openSession> | undefined
const startupController = new AbortController()

async function evaluate<T = unknown>(expression: string): Promise<T> {
  const result = (await session.send('Runtime.evaluate', {
    expression,
    awaitPromise: true,
    returnByValue: true
  })) as { result: { value: T }; exceptionDetails?: { text: string } }
  if (result.exceptionDetails) throw new Error(result.exceptionDetails.text)
  return result.result.value
}

async function resolveWash(token: string): Promise<string> {
  return evaluate(
    `(()=>{const probe=document.createElement('span');probe.style.backgroundColor='var('+${JSON.stringify(token)}+')';document.body.append(probe);const color=getComputedStyle(probe).backgroundColor;probe.remove();return color})()`
  )
}

async function click(selector: string, waitForEntry = true) {
  const point = await evaluate<{ x: number; y: number }>(`(() => {
    const element = document.querySelector(${JSON.stringify(selector)});
    const rect = element.getBoundingClientRect();
    return { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
  })()`)
  await session.send('Input.dispatchMouseEvent', {
    type: 'mousePressed',
    button: 'left',
    clickCount: 1,
    ...point
  })
  await session.send('Input.dispatchMouseEvent', {
    type: 'mouseReleased',
    button: 'left',
    clickCount: 1,
    ...point
  })
  await evaluate(
    'new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))'
  )
  if (waitForEntry)
    await evaluate(
      `Promise.all(Array.from(document.querySelectorAll('[data-testid=navbar-panel]')).flatMap(panel=>panel.getAnimations().map(animation=>animation.finished.catch(()=>{}))))`
    )
}

async function waitForExit() {
  await evaluate(
    `Promise.all(Array.from(document.querySelectorAll('[data-exiting]')).flatMap(panel=>panel.getAnimations().map(animation=>animation.finished.catch(()=>{}))))`
  )
  await evaluate('new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))')
}

async function touch(selector: string, waitForClosing = true) {
  const point = await evaluate<{ x: number; y: number }>(
    `(()=>{const r=document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect();return{x:r.x+r.width/2,y:r.y+r.height/2}})()`
  )
  await session.send('Input.dispatchTouchEvent', {
    type: 'touchStart',
    touchPoints: [{ ...point, radiusX: 1, radiusY: 1, force: 1, id: 1 }]
  })
  await session.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
  await evaluate('new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))')
  if (waitForClosing) await waitForExit()
}

async function key(value: 'Tab' | 'Escape' | 'Enter', shift = false, waitForClosing = true) {
  for (const type of ['keyDown', 'keyUp'])
    await session.send('Input.dispatchKeyEvent', {
      type,
      key: value,
      code: value,
      text: value === 'Enter' && type === 'keyDown' ? '\r' : undefined,
      windowsVirtualKeyCode: value === 'Tab' ? 9 : value === 'Enter' ? 13 : 27,
      modifiers: type === 'keyDown' && shift ? 8 : 0
    })
  if (value === 'Escape' && waitForClosing) await waitForExit()
}

beforeAll(() => {
  preparation = prepareHarness()
  return preparation
}, HARNESS_START_TIMEOUT)

async function prepareHarness() {
  scratch = await mkdtemp(path.join(tmpdir(), 'navbar-composition-'))
  await buildFixture('test/consumer/navbar-composition-browser.tsx', scratch, {
    throughPackage: true
  })
  startupController.signal.throwIfAborted()
  server = createServer((request, response) => {
    void (async () => {
      const pathname = new URL(request.url ?? '/', 'http://fixture.local').pathname
      if (pathname === '/') {
        response
          .writeHead(200, { 'content-type': 'text/html' })
          .end(
            '<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1"><style>body{margin:0;font-family:Inter,sans-serif;background:var(--dcl-neutrals-shadow);color:var(--dcl-text-primary)}</style><link rel="stylesheet" href="/fixture.css"><div id="root"></div><script type="module" src="/fixture.js"></script>'
          )
        return
      }
      const type =
        pathname === '/fixture.js'
          ? 'text/javascript'
          : pathname === '/fixture.css'
            ? 'text/css'
            : undefined
      if (!type) return void response.writeHead(404).end()
      try {
        response
          .writeHead(200, { 'content-type': type })
          .end(await readFile(path.join(scratch, pathname.slice(1))))
      } catch {
        response.writeHead(404).end()
      }
    })()
  })
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve))
  origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}/`
  startup = (async () => openSession(await findBrowser(), { signal: startupController.signal }))()
  session = await startup
}

afterEach(async () => {
  if (session) {
    await session.send('Emulation.setTouchEmulationEnabled', { enabled: false })
    await session.send('Emulation.setEmulatedMedia', { features: [] })
    await session.send('Animation.setPlaybackRate', { playbackRate: 1 })
  }
})

afterAll(async () => {
  startupController.abort(new Error('NavBar composition fixture disposed'))
  await preparation?.catch(() => undefined)
  const opened = await startup?.catch(() => undefined)
  await releaseHarness({ session: opened, server, scratch })
}, 30_000)

describe('when a public NavBar composes app-owned controls in Chromium', () => {
  for (const width of [390, 768, 1440]) {
    it(`should show one control instance and usable drawer focus at ${width}px`, async () => {
      await session.send('Emulation.setDeviceMetricsOverride', {
        width,
        height: 900,
        deviceScaleFactor: 1,
        mobile: false
      })
      await session.navigate(origin)
      await evaluate(`(async () => {
        for (let n = 0; n < 100 && !document.querySelector('#balance-action'); n++) await new Promise(resolve => setTimeout(resolve, 50));
        await document.fonts.ready;
      })()`)
      const resting = await evaluate<{
        balanceVisible: boolean
        accountVisible: boolean
        secondary: boolean
        count: number
        overflow: boolean
      }>(`(() => {
        const visible = selector => !!document.querySelector(selector).getClientRects().length;
        return { balanceVisible: visible('#balance-action'), accountVisible: visible('#account-control'), secondary: !!document.querySelector('#secondary-link'), count: document.querySelectorAll('#balance-action').length, overflow: document.documentElement.scrollWidth > innerWidth };
      })()`)
      expect(resting).toEqual({
        balanceVisible: width >= 768,
        accountVisible: width >= 1024,
        secondary: false,
        count: 1,
        overflow: false
      })
      if (width >= 1024) {
        await click('#account-control')
        expect(await evaluate("document.querySelector('[role=status]').textContent")).toBe(
          'Connections: 1'
        )
        return
      }
      await click('button[aria-label="Open menu"]')
      expect(
        await evaluate(`(() => {
        const dialog = document.querySelector('[role=dialog]');
        return { balance: dialog.querySelectorAll('#balance-action').length, account: dialog.querySelectorAll('#account-control').length, secondary: dialog.querySelectorAll('#secondary-link').length, totalBalance: document.querySelectorAll('#balance-action').length, nested: !!dialog.querySelector('a a,button button,button a,a button') };
      })()`)
      ).toEqual({ balance: 1, account: 1, secondary: 1, totalBalance: 1, nested: false })
      await click('#account-control')
      expect(await evaluate("document.querySelector('[role=status]').textContent")).toBe(
        'Connections: 1'
      )
      await key('Escape')
      expect(await evaluate('!!document.querySelector("[role=dialog]")')).toBe(true)
      expect(
        await evaluate('document.querySelector("#account-control").getAttribute("aria-expanded")')
      ).toBe('false')
      await session.send('Input.dispatchKeyEvent', {
        type: 'keyDown',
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
      expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe(
        'Decentraland home'
      )
      await key('Escape')
      expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe('Open menu')
      expect(await evaluate('document.querySelectorAll("#balance-action").length')).toBe(1)
      await click('button[aria-label="Open menu"]')
      await click('#secondary-link')
      expect(await evaluate('!!document.querySelector("[role=dialog]")')).toBe(false)
      expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe('Open menu')
    }, 30_000)
  }
  it('should traverse the complete single-header and lower-panel sequence in both directions', async () => {
    await session.send('Emulation.setDeviceMetricsOverride', {
      width: 390,
      height: 844,
      deviceScaleFactor: 1,
      mobile: true
    })
    await session.navigate(origin + '?surface-proof')
    await evaluate(
      `(async()=>{for(let n=0;n<100&&!document.querySelector('button[aria-label="Open menu"]');n++)await new Promise(r=>setTimeout(r,50))})()`
    )
    await click('button[aria-label="Open menu"]')
    const active = () =>
      evaluate<string>(
        `document.activeElement.getAttribute('aria-label') || document.activeElement.textContent.trim()`
      )
    expect(await active()).toBe('Close menu')
    for (const label of [
      'Buy credits',
      'Discover',
      'Docs',
      'Blog',
      'Photos',
      'Connect wallet',
      'Decentraland home',
      'Close menu'
    ]) {
      await key('Tab')
      expect(await active()).toBe(label)
    }
    for (const label of [
      'Decentraland home',
      'Connect wallet',
      'Photos',
      'Blog',
      'Docs',
      'Discover',
      'Buy credits',
      'Close menu'
    ]) {
      await key('Tab', true)
      expect(await active()).toBe(label)
    }
    await key('Escape')
    expect(await active()).toBe('Open menu')
    expect(await evaluate('document.body.style.overflow')).not.toBe('hidden')
  }, 30_000)

  it('should keep the original header toggle usable through actual touch activation', async () => {
    await session.send('Emulation.setDeviceMetricsOverride', {
      width: 390,
      height: 844,
      deviceScaleFactor: 1,
      mobile: true
    })
    await session.send('Emulation.setTouchEmulationEnabled', { enabled: true })
    await session.navigate(origin + '?surface-proof')
    await evaluate(
      `(async()=>{for(let n=0;n<100&&!document.querySelector('button[aria-label="Open menu"]');n++)await new Promise(r=>setTimeout(r,50))})()`
    )
    for (const expected of ['Close menu', 'Open menu']) {
      await touch(`button[aria-label="${expected === 'Close menu' ? 'Open menu' : 'Close menu'}"]`)
      expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe(expected)
      expect(await evaluate(`document.querySelectorAll('nav[aria-label="Main"]').length`)).toBe(1)
    }
  }, 30_000)

  it('should preserve the touch sign-in opener through a native portal handoff', async () => {
    await session.send('Emulation.setDeviceMetricsOverride', {
      width: 390,
      height: 844,
      deviceScaleFactor: 1,
      mobile: true
    })
    await session.send('Emulation.setTouchEmulationEnabled', { enabled: true })
    await session.navigate(origin + '?surface-proof&portal&geometry&signed-out')
    await evaluate(
      `(async()=>{for(let n=0;n<100&&!document.querySelector('button[aria-label="Open menu"]');n++)await new Promise(r=>setTimeout(r,50))})()`
    )
    await touch('button[aria-label="Open menu"]')
    expect(
      await evaluate(
        `Array.from(document.querySelectorAll('[role=dialog] button')).filter(button=>button.textContent==='Sign in').length`
      )
    ).toBe(1)
    await touch('nav[aria-label="Main"] button:not([aria-label]):not([aria-expanded])')
    expect(await evaluate('!!document.querySelector("[role=dialog]")')).toBe(false)
    expect(await evaluate('!!document.querySelector("dialog[open]")')).toBe(true)
    await key('Escape')
    expect(await evaluate('document.activeElement.textContent')).toBe('Sign in')
    expect(await evaluate('!!document.querySelector("dialog")')).toBe(false)
  }, 30_000)

  it('should scroll long lower-menu content while the real header and page position stay fixed', async () => {
    await session.send('Emulation.setDeviceMetricsOverride', {
      width: 390,
      height: 844,
      deviceScaleFactor: 1,
      mobile: true
    })
    await session.navigate(origin + '?surface-proof&long')
    await evaluate(
      `(async()=>{for(let n=0;n<100&&!document.querySelector('button[aria-label="Open menu"]');n++)await new Promise(r=>setTimeout(r,50));scrollTo(0,200)})()`
    )
    await click('button[aria-label="Open menu"]')
    expect(
      await evaluate(
        `(()=>{const p=document.querySelector('[data-testid=navbar-panel]');return p.scrollHeight>p.clientHeight})()`
      )
    ).toBe(true)
    await evaluate(
      `document.querySelector('[data-testid=navbar-panel] a[href="#route-39"]').scrollIntoView({block:'center'})`
    )
    expect(
      await evaluate(
        `(()=>{const p=document.querySelector('[data-testid=navbar-panel]');return {scroll:p.scrollTop>0,page:scrollY,header:document.querySelector('nav[aria-label="Main"]').getBoundingClientRect().bottom,locked:document.body.style.overflow}})()`
      )
    ).toEqual({ scroll: true, page: 200, header: 64, locked: 'hidden' })
    await click('[data-testid=navbar-panel] a[href="#route-39"]')
    expect(await evaluate('location.hash')).toBe('#route-39')
    expect(await evaluate('!!document.querySelector("[role=dialog]")')).toBe(false)
    expect(await evaluate('document.body.style.overflow')).not.toBe('hidden')
  }, 30_000)

  for (const mode of ['keyboard', 'pointer']) {
    it(`should retain modal ownership for ${mode} interaction above an offset header`, async () => {
      await session.send('Emulation.setDeviceMetricsOverride', {
        width: 390,
        height: 844,
        deviceScaleFactor: 1,
        mobile: true
      })
      await session.navigate(origin + '?surface-proof&offset')
      await evaluate(
        `(async()=>{for(let n=0;n<100&&!document.querySelector('#page-outside');n++)await new Promise(r=>setTimeout(r,50));const b=document.querySelector('#page-outside');b.style.cssText='position:fixed;top:0;left:0;height:20px;z-index:5';window.outsideClicks=0;b.addEventListener('click',()=>outsideClicks++)})()`
      )
      await click('button[aria-label="Open menu"]')
      if (mode === 'keyboard') {
        await evaluate(`document.querySelector('#page-outside').focus()`)
        await key('Escape')
      } else {
        await click('#page-outside')
        expect(await evaluate('outsideClicks')).toBe(0)
      }
      expect(await evaluate('!!document.querySelector("[role=dialog]")')).toBe(false)
      expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe('Open menu')
    }, 30_000)
  }

  it('should preserve caller sticky positioning on the outer mobile navigation root', async () => {
    await session.send('Emulation.setDeviceMetricsOverride', {
      width: 390,
      height: 844,
      deviceScaleFactor: 1,
      mobile: true
    })
    await session.navigate(origin + '?class-sticky')
    await evaluate(
      `(async()=>{for(let n=0;n<100&&!document.querySelector('.caller-sticky');n++)await new Promise(r=>setTimeout(r,50));const style=document.createElement('style');style.textContent='.caller-sticky{position:sticky;top:24px;z-index:10}main{min-height:2200px}';document.head.append(style);scrollTo(0,200);await new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))})()`
    )
    expect(
      await evaluate(`document.querySelector('nav[aria-label="Main"]').getBoundingClientRect().top`)
    ).toBe(24)
    await click('button[aria-label="Open menu"]')
    expect(
      await evaluate(`document.querySelector('[role=dialog]').classList.contains('caller-sticky')`)
    ).toBe(true)
    expect(
      await evaluate(
        `document.querySelector('[data-testid=navbar-panel]').getBoundingClientRect().top`
      )
    ).toBe(88)
    await key('Escape')
  }, 30_000)

  it('should ignore lower-panel scroll while observing scroll ancestors of the header', async () => {
    await session.send('Emulation.setDeviceMetricsOverride', {
      width: 390,
      height: 844,
      deviceScaleFactor: 1,
      mobile: true
    })
    await session.navigate(origin + '?surface-proof&long')
    await evaluate(
      `(async()=>{for(let n=0;n<100&&!document.querySelector('button[aria-label="Open menu"]');n++)await new Promise(r=>setTimeout(r,50));await document.fonts.ready})()`
    )
    await click('button[aria-label="Open menu"]')
    await evaluate(
      `(async()=>{await new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)));window.measureCalls=0;const h=document.querySelector('nav[aria-label="Main"]'),measure=h.getBoundingClientRect.bind(h);h.getBoundingClientRect=()=>{measureCalls++;return measure()};document.querySelector('[data-testid=navbar-panel]').scrollTop=200;await new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))})()`
    )
    expect(await evaluate('measureCalls')).toBe(0)
    await evaluate(
      `scrollTo(0,200);new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))`
    )
    expect(await evaluate('measureCalls')).toBeGreaterThan(0)
    await key('Escape')
  }, 30_000)

  for (const width of [360, 390, 768, 1023]) {
    for (const preference of ['no-preference', 'reduce']) {
      it(`should reveal the whole lower panel downward with ${preference} motion at ${width}px`, async () => {
        await session.send('Emulation.setDeviceMetricsOverride', {
          width,
          height: 844,
          deviceScaleFactor: 1,
          mobile: true
        })
        await session.send('Emulation.setTouchEmulationEnabled', { enabled: true })
        await session.send('Emulation.setEmulatedMedia', {
          features: [{ name: 'prefers-reduced-motion', value: preference }]
        })
        await session.navigate(origin + '?surface-proof&motion')
        await evaluate(
          `(async()=>{for(let n=0;n<100&&!document.querySelector('#page-under-motion');n++)await new Promise(r=>setTimeout(r,50))})()`
        )
        await click('button[aria-label="Open menu"]', false)
        const reduced = preference === 'reduce'
        expect(await evaluate(`matchMedia('(prefers-reduced-motion:reduce)').matches`)).toBe(
          reduced
        )
        expect(
          await evaluate(
            `document.querySelector('[data-testid=navbar-panel]').getAnimations().length`
          )
        ).toBe(reduced ? 0 : 1)
        if (!reduced)
          await evaluate(
            `(()=>{const a=document.querySelector('[data-testid=navbar-panel]').getAnimations()[0];a.pause();a.currentTime=0;window.entryAnimation=a})()`
          )
        const hit = () =>
          evaluate(
            `(()=>{const panel=document.querySelector('[data-testid=navbar-panel]'),modal=document.querySelector('[role=dialog]'),top=document.elementFromPoint(200,80),bottom=document.elementFromPoint(200,820),header=document.querySelector('button[aria-label="Close menu"]');return{top:panel.contains(top),bottom:panel.contains(bottom),owned:modal.contains(bottom),header:header.contains(document.elementFromPoint(header.getBoundingClientRect().x+20,32)),locked:document.body.style.overflow==='hidden',focus:modal.contains(document.activeElement),opacity:getComputedStyle(panel).opacity,y:panel.getBoundingClientRect().y,height:panel.getBoundingClientRect().height}})()`
          )
        expect(await hit()).toEqual({
          top: reduced,
          bottom: reduced,
          owned: true,
          header: true,
          locked: true,
          focus: true,
          opacity: '1',
          y: 64,
          height: 780
        })
        if (!reduced) {
          await evaluate(`entryAnimation.currentTime=90`)
          expect(await hit()).toMatchObject({
            top: true,
            bottom: false,
            owned: true,
            header: true,
            locked: true,
            opacity: '1'
          })
          await evaluate(`entryAnimation.currentTime=180`)
          expect(await hit()).toMatchObject({
            top: true,
            bottom: true,
            owned: true,
            header: true,
            locked: true
          })
          await key('Escape')
          await click('button[aria-label="Open menu"]', false)
          await evaluate(
            `(()=>{const a=document.querySelector('[data-testid=navbar-panel]').getAnimations()[0];a.pause();a.currentTime=90})()`
          )
        }
        await touch('#page-under-motion')
        expect(await evaluate('location.hash')).not.toBe('#under-motion')
        if (await evaluate('!!document.querySelector("[role=dialog]")')) await key('Escape')
        expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe(
          'Open menu'
        )
        expect(await evaluate('document.body.style.overflow')).not.toBe('hidden')
      }, 30_000)
    }
  }

  it('should immediately expose lower-panel keyboard focus during an unfinished entry', async () => {
    await session.send('Emulation.setDeviceMetricsOverride', {
      width: 390,
      height: 844,
      deviceScaleFactor: 1,
      mobile: true
    })
    await session.send('Emulation.setEmulatedMedia', {
      features: [{ name: 'prefers-reduced-motion', value: 'no-preference' }]
    })
    await session.navigate(origin + '?surface-proof&motion')
    await evaluate(
      `(async()=>{for(let n=0;n<100&&!document.querySelector('#page-under-motion');n++)await new Promise(r=>setTimeout(r,50))})()`
    )
    await click('button[aria-label="Open menu"]', false)
    await evaluate(
      `(()=>{const a=document.querySelector('[data-testid=navbar-panel]').getAnimations()[0];a.pause();a.currentTime=0})()`
    )
    await key('Tab')
    expect(await evaluate('document.activeElement.textContent')).toBe('Buy credits')
    expect(
      await evaluate(
        `(()=>{const p=document.querySelector('[data-testid=navbar-panel]'),a=document.activeElement,r=a.getBoundingClientRect();return {animations:p.getAnimations().length,visible:a.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2)),bottom:p.contains(document.elementFromPoint(200,820)),locked:document.body.style.overflow==='hidden',header:document.querySelector('nav[aria-label="Main"]').getBoundingClientRect().bottom}})()`
      )
    ).toEqual({ animations: 0, visible: true, bottom: true, locked: true, header: 64 })
    await key('Tab', true)
    expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe('Close menu')
    expect(
      await evaluate(`document.querySelector('[data-testid=navbar-panel]').getAnimations().length`)
    ).toBe(0)
    await click('[data-testid=navbar-panel] a[href="#blog"]')
    expect(await evaluate('location.hash')).toBe('#blog')
    expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe('Open menu')
  }, 30_000)

  it('should never restart entry after the reduced-motion preference completes it', async () => {
    await session.send('Emulation.setDeviceMetricsOverride', {
      width: 390,
      height: 844,
      deviceScaleFactor: 1,
      mobile: true
    })
    await session.send('Emulation.setEmulatedMedia', {
      features: [{ name: 'prefers-reduced-motion', value: 'no-preference' }]
    })
    await session.navigate(origin + '?surface-proof&motion')
    await evaluate(
      `(async()=>{for(let n=0;n<100&&!document.querySelector('#page-under-motion');n++)await new Promise(r=>setTimeout(r,50))})()`
    )
    await click('button[aria-label="Open menu"]', false)
    await evaluate(
      `(()=>{const a=document.querySelector('[data-testid=navbar-panel]').getAnimations()[0];a.pause();a.currentTime=0})()`
    )
    for (const value of ['reduce', 'no-preference']) {
      await session.send('Emulation.setEmulatedMedia', {
        features: [{ name: 'prefers-reduced-motion', value }]
      })
      await evaluate('new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))')
      expect(
        await evaluate(
          `(()=>{const p=document.querySelector('[data-testid=navbar-panel]');return {animations:p.getAnimations().length,bottom:p.contains(document.elementFromPoint(200,820))}})()`
        )
      ).toEqual({ animations: 0, bottom: true })
    }
    await key('Escape')
  }, 30_000)

  it('should finish its own entry without treating child animations as completion', async () => {
    await session.send('Emulation.setDeviceMetricsOverride', {
      width: 390,
      height: 844,
      deviceScaleFactor: 1,
      mobile: true
    })
    await session.send('Emulation.setEmulatedMedia', {
      features: [{ name: 'prefers-reduced-motion', value: 'no-preference' }]
    })
    await session.navigate(origin + '?surface-proof&motion')
    await evaluate(
      `(async()=>{for(let n=0;n<100&&!document.querySelector('#page-under-motion');n++)await new Promise(r=>setTimeout(r,50))})()`
    )
    await click('button[aria-label="Open menu"]', false)
    await evaluate(
      `(()=>{const p=document.querySelector('[data-testid=navbar-panel]'),a=p.getAnimations()[0];a.pause();a.currentTime=0;p.querySelector('#balance-action').dispatchEvent(new AnimationEvent('animationend',{bubbles:true,animationName:'child'}));window.entryAnimation=a})()`
    )
    expect(
      await evaluate(
        `document.querySelector('[data-testid=navbar-panel]').hasAttribute('data-entry-revealed')`
      )
    ).toBe(false)
    await evaluate(
      `entryAnimation.finish();new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))`
    )
    expect(
      await evaluate(
        `(()=>{const p=document.querySelector('[data-testid=navbar-panel]');return {complete:p.hasAttribute('data-entry-revealed'),animations:p.getAnimations().length,bottom:p.contains(document.elementFromPoint(200,820))}})()`
      )
    ).toEqual({ complete: true, animations: 0, bottom: true })
    await key('Escape')
  }, 30_000)

  it('should include native summary and exclude closed details descendants from the modal cycle', async () => {
    await session.send('Emulation.setDeviceMetricsOverride', {
      width: 390,
      height: 844,
      deviceScaleFactor: 1,
      mobile: true
    })
    await session.navigate(origin + '?surface-proof&details')
    await evaluate(
      `(async()=>{for(let n=0;n<100&&!document.querySelector('button[aria-label="Open menu"]');n++)await new Promise(r=>setTimeout(r,50))})()`
    )
    await click('button[aria-label="Open menu"]')
    await evaluate(`document.querySelector('a[aria-label="Decentraland home"]').focus()`)
    await key('Tab', true)
    expect(await evaluate('document.activeElement.id')).toBe('wallet-summary')
    await key('Tab')
    expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe(
      'Decentraland home'
    )
    await key('Tab', true)
    await key('Enter')
    await key('Tab')
    expect(await evaluate('document.activeElement.id')).toBe('wallet-inside')
    await key('Tab')
    expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe(
      'Decentraland home'
    )
    await key('Escape')
    expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe('Open menu')
  }, 30_000)

  for (const position of ['offset', 'sticky']) {
    it(`should track the actual ${position} header bottom through scroll and resize`, async () => {
      await session.send('Emulation.setDeviceMetricsOverride', {
        width: 390,
        height: 844,
        deviceScaleFactor: 1,
        mobile: true
      })
      await session.navigate(origin + '?surface-proof&' + position)
      await evaluate(
        `(async()=>{for(let n=0;n<100&&!document.querySelector('button[aria-label="Open menu"]');n++)await new Promise(r=>setTimeout(r,50))})()`
      )
      await click('button[aria-label="Open menu"]')
      const measure = () =>
        evaluate<{
          bottom: number
          top: number
          height: number
          viewport: number
          locked: boolean
        }>(
          `(()=>{const h=document.querySelector('nav[aria-label="Main"]').getBoundingClientRect(),p=document.querySelector('[data-testid=navbar-panel]').getBoundingClientRect();return {bottom:h.bottom,top:p.top,height:p.height,viewport:innerHeight,locked:document.body.style.overflow==='hidden'}})()`
        )
      let bounds = await measure()
      expect(bounds.top).toBe(position === 'offset' ? 88 : 144)
      expect(bounds.top).toBe(bounds.bottom)
      expect(bounds.height + bounds.top).toBe(bounds.viewport)
      expect(bounds.locked).toBe(true)
      await evaluate(
        `scrollTo(0,200);new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))`
      )
      bounds = await measure()
      expect(bounds.top).toBe(bounds.bottom)
      expect(bounds.top).toBe(88)
      await session.send('Emulation.setDeviceMetricsOverride', {
        width: 768,
        height: 700,
        deviceScaleFactor: 1,
        mobile: true
      })
      await evaluate(`new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))`)
      bounds = await measure()
      expect(bounds.top).toBe(bounds.bottom)
      expect(bounds.height + bounds.top).toBe(700)
      expect(
        await evaluate(
          `document.querySelector('[data-testid=navbar-panel]').contains(document.elementFromPoint(767,699))`
        )
      ).toBe(true)
      await key('Escape')
      expect(await evaluate('document.body.style.overflow')).not.toBe('hidden')
      expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe('Open menu')
    }, 30_000)
  }

  for (const mode of ['inbox=long', 'inbox=empty', 'portal']) {
    it(`should fill the phone below the navbar and scroll only overflowing notifications (${mode})`, async () => {
      await session.send('Emulation.setDeviceMetricsOverride', {
        width: 390,
        height: 844,
        deviceScaleFactor: 1,
        mobile: true
      })
      await session.navigate(origin + '?surface-proof&' + mode)
      const bell = 'button[aria-label="Notifications, 1 unread"]'
      await expect.poll(() => evaluate(`!!document.querySelector('${bell}')`)).toBe(true)
      await click(bell)
      expect(
        await evaluate(`(() => {
        const dialog = document.querySelector('dialog[open]')
        const region = dialog.querySelector('[role=region]')
        const header = dialog.querySelector('header')
        const top = header.getBoundingClientRect().top
        region.scrollTop = region.scrollHeight
        const rect = dialog.getBoundingClientRect()
        return [rect.top - document.querySelector('header').getBoundingClientRect().bottom,
          rect.width, rect.bottom, region.scrollTop > 0, header.getBoundingClientRect().top === top,
          region.lastElementChild.getBoundingClientRect().bottom <= region.getBoundingClientRect().bottom + 1]
      })()`)
      ).toEqual([0, 390, 844, mode === 'inbox=long', true, true])
      await click('dialog button[aria-label="Close"]')
      expect(await evaluate("!!document.querySelector('dialog[open]')")).toBe(false)
    })
  }

  it('should hand header notification activation to the actual portalled native dialog', async () => {
    await session.send('Emulation.setDeviceMetricsOverride', {
      width: 390,
      height: 844,
      deviceScaleFactor: 1,
      mobile: true
    })
    await session.navigate(origin + '?surface-proof&portal&geometry')
    await evaluate(
      `(async()=>{for(let n=0;n<100&&!document.querySelector('button[aria-label="Open menu"]');n++)await new Promise(r=>setTimeout(r,50))})()`
    )
    await click('button[aria-label="Open menu"]')
    await click('button[aria-label="Notifications, 1 unread"]')
    expect(await evaluate('!!document.querySelector("[role=dialog]")')).toBe(false)
    expect(await evaluate('!!document.querySelector("dialog[open]")')).toBe(true)
    expect(
      await evaluate(
        `document.querySelectorAll('button[aria-label="Notifications, 1 unread"]').length`
      )
    ).toBe(1)
    // Native dialogs may visit the browser-chrome/body focus boundary between cycles.
    // Background page controls must remain inert and NavBar must not steal that ownership.
    for (let index = 0; index < 4; index++) {
      await key('Tab')
      expect(
        await evaluate(
          `(()=>{const d=document.querySelector('dialog');return {modal:d.matches(':modal'),owned:d.contains(document.activeElement)||document.activeElement===document.body}})()`
        )
      ).toEqual({ modal: true, owned: true })
      expect(
        await evaluate(
          `(()=>{const outside=document.querySelector('#page-outside');outside.focus();return document.activeElement===outside})()`
        )
      ).toBe(false)
    }
    await key('Escape')
    expect(await evaluate('!!document.querySelector("dialog")')).toBe(false)
    expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe(
      'Notifications, 1 unread'
    )
    await click('button[aria-label="Open menu"]')
    await click('button[aria-label="Account: Ada"]')
    await evaluate(`document.querySelector('a[href="#profile"]').focus()`)
    await key('Escape')
    expect(await evaluate('!!document.querySelector("[role=dialog]")')).toBe(true)
    expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe('Account: Ada')
    await key('Escape')
    expect(await evaluate('!!document.querySelector("[role=dialog]")')).toBe(false)
    expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe('Open menu')
  }, 30_000)

  for (const width of [360, 390, 414, 768, 1023, 1024, 1440]) {
    for (const surface of ['solid', 'overlay']) {
      it(`should preserve the production surface and viewport overlays at ${width}px on ${surface}`, async () => {
        await session.send('Emulation.setDeviceMetricsOverride', {
          width,
          height: 844,
          deviceScaleFactor: 1,
          mobile: width < 1024
        })
        await session.send('Emulation.setTouchEmulationEnabled', { enabled: width < 1024 })
        const errorStart = session.runtimeErrors.length
        await session.navigate(origin + '?surface-proof&surface=' + surface)
        await evaluate(
          `(async()=>{for(let n=0;n<100&&!document.querySelector('#balance-action');n++)await new Promise(r=>setTimeout(r,50));await document.fonts.ready;document.documentElement.style.scrollbarGutter='stable'})()`
        )
        expect(session.runtimeErrors.slice(errorStart)).toEqual([])
        const minimal = width >= 1024 && surface === 'overlay'
        const expectedWash = minimal
          ? 'rgba(0, 0, 0, 0)'
          : await resolveWash(width >= 1024 ? '--dcl-bg-navbar' : '--dcl-bg-navbar-mobile')
        for (const scroll of [0, 50, 200, 400, ...(minimal ? [1000] : [])]) {
          await evaluate(
            `scrollTo(0,${scroll});new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))`
          )
          const availableWidth = await evaluate<number>('document.documentElement.clientWidth')
          expect(await evaluate('innerWidth')).toBe(width)
          expect(await evaluate('document.documentElement.scrollWidth')).toBe(availableWidth)
          const measured = await evaluate(
            `(()=>{const nav=document.querySelector('nav[aria-label="Main"]'),root=getComputedStyle(nav),layer=getComputedStyle(nav,'::before'),r=nav.getBoundingClientRect();return{x:r.x,y:r.y,height:r.height,width:r.width,background:root.backgroundColor,image:root.backgroundImage,shadow:root.boxShadow,filter:root.backdropFilter,transform:root.transform,contain:root.contain,layerBackground:layer.backgroundColor,layerFilter:layer.backdropFilter,layerShadow:layer.boxShadow,layerPointer:layer.pointerEvents,opacity:layer.opacity}})()`
          )
          expect(measured).toMatchObject({
            x: 0,
            y: 0,
            height: width >= 1024 ? 80 : 64,
            width: availableWidth,
            background: 'rgba(0, 0, 0, 0)',
            image: 'none',
            shadow: 'none',
            filter: 'none',
            transform: 'none',
            contain: 'none',
            layerBackground: expectedWash,
            layerFilter: minimal ? 'none' : 'saturate(1.8) blur(20px)',
            layerShadow: 'none',
            layerPointer: 'none',
            opacity: '1'
          })
        }
        if (width < 1024) {
          await evaluate("document.documentElement.style.scrollbarGutter = 'auto'")
          await click('button[aria-label="Open menu"]')
          expect(await evaluate('document.documentElement.clientWidth')).toBe(width)
          if (width === 768 || width === 1023) {
            expect(
              await evaluate(
                `(()=>{const entries=Array.from(document.querySelectorAll('[data-balance]'));return {count:entries.length,lower:entries.every(entry=>!!entry.closest('[data-testid=navbar-panel]'))}})()`
              )
            ).toEqual({ count: 2, lower: true })
          }
          const measure = await evaluate(
            `(()=>{const d=document.querySelector('[data-testid=navbar-panel]'),layer=d.parentElement,r=d.getBoundingClientRect(),l=layer.getBoundingClientRect();return{dialog:{x:r.x,y:r.y,width:r.width,height:r.height},layer:{x:l.x,y:l.y,width:l.width,height:l.height},background:getComputedStyle(d).backgroundColor,filter:getComputedStyle(d).backdropFilter,shadow:getComputedStyle(d).boxShadow,bottomInside:d.contains(document.elementFromPoint(innerWidth-1,innerHeight-1)),bottomBackdrop:document.elementFromPoint(1,innerHeight-1)===layer.firstElementChild}})()`
          )
          expect(measure).toMatchObject({
            dialog: { x: 0, y: 64, width, height: 780 },
            layer: { x: 0, y: 64, width, height: 780 },
            background: await resolveWash('--dcl-bg-surface-overlay'),
            filter: 'blur(12.5px)',
            bottomInside: true,
            bottomBackdrop: false
          })
          expect((measure as { shadow: string }).shadow).toMatch(
            /^(rgba\(0, 0, 0, 0\.5\)|color\(srgb 0 0 0 \/ 0\.5\)) 0px 4px 16px 0px$/
          )
          await evaluate(`document.querySelector('a[aria-label="Decentraland home"]').focus()`)
          await key('Tab', true)
          expect(await evaluate('document.activeElement.id')).toBe('account-control')
          await key('Tab')
          expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe(
            'Decentraland home'
          )
          await evaluate(
            `document.querySelector('[data-testid=navbar-panel]').scrollTop=10000;document.querySelector('[data-testid=navbar-panel] a[href="#blog"]').scrollIntoView({block:'end'})`
          )
          await click('[data-testid=navbar-panel] a[href="#blog"]')
          expect(await evaluate('location.hash')).toBe('#blog')
          expect(await evaluate('!!document.querySelector("[role=dialog]")')).toBe(false)
          await click('button[aria-label="Open menu"]')
          await key('Escape')
          expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe(
            'Open menu'
          )
          await click('button[aria-label="Open menu"]')
          await click('button[aria-label="Close menu"]')
          expect(await evaluate('!!document.querySelector("[role=dialog]")')).toBe(false)
          expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe(
            'Open menu'
          )
        } else {
          expect(
            await evaluate(
              `document.querySelector('button[aria-label="Open menu"]').getClientRects().length`
            )
          ).toBe(0)
          expect(await evaluate('!!document.querySelector("[role=dialog]")')).toBe(false)
          const trigger = 'button[aria-controls]:not([aria-label])'
          await click(trigger)
          const popup = await evaluate(
            `(()=>{const t=document.querySelector(${JSON.stringify(trigger)}),p=document.getElementById(t.getAttribute('aria-controls')),r=p.getBoundingClientRect(),a=p.querySelector('a'),b=a.getBoundingClientRect();return{width:r.width,height:r.height,background:getComputedStyle(p).backgroundColor,hit:a.contains(document.elementFromPoint(b.x+b.width/2,b.y+b.height/2))}})()`
          )
          expect(popup).toMatchObject({ width: 200, height: 92, hit: true })
          expect((popup as { background: string }).background).toMatch(/^rgb\(/)
          await key('Escape')
          expect(
            await evaluate(
              `document.activeElement===document.querySelector(${JSON.stringify(trigger)})`
            )
          ).toBe(true)
        }
        expect(session.runtimeErrors.slice(errorStart)).toEqual([])
      }, 30_000)
    }
  }
  describe('and backdrop filtering is unavailable', () => {
    it('should keep the existing wash', async () => {
      await session.send('Emulation.setDeviceMetricsOverride', {
        width: 390,
        height: 844,
        deviceScaleFactor: 1,
        mobile: false
      })
      await session.navigate(origin + '?surface-proof&surface=overlay')
      await evaluate(
        `(async()=>{for(let n=0;n<100&&!document.querySelector('nav');n++)await new Promise(r=>setTimeout(r,50));const style=document.createElement('style');style.textContent='nav[aria-label="Main"]::before{-webkit-backdrop-filter:none!important;backdrop-filter:none!important}';document.head.append(style)})()`
      )
      expect(
        await evaluate(
          `(()=>{const p=getComputedStyle(document.querySelector('nav[aria-label="Main"]'),'::before');return{wash:p.backgroundColor,filter:p.backdropFilter}})()`
        )
      ).toEqual({ wash: await resolveWash('--dcl-bg-navbar-mobile'), filter: 'none' })
    }, 30_000)
  })

  for (const width of [991, 992, 1023, 1024, 1440]) {
    for (const surface of ['solid', 'overlay']) {
      it(`should keep account geometry stable across balance states at ${width}px on ${surface}`, async () => {
        expect(await evaluate('navigator.maxTouchPoints')).toBe(0)
        await session.send('Emulation.setDeviceMetricsOverride', {
          width,
          height: 900,
          deviceScaleFactor: 1,
          mobile: false
        })
        for (const account of ['default', 'custom']) {
          await session.navigate(origin + '?geometry&surface=' + surface + '&account=' + account)
          await evaluate(
            `(async()=>{for(let n=0;n<100&&!document.querySelector('[data-chip-mode]');n++)await new Promise(r=>setTimeout(r,50));await document.fonts.ready})()`
          )
          expect(
            await evaluate(
              `getComputedStyle(document.querySelector('nav[aria-label="Main"]')).fontFamily`
            )
          ).toContain('Inter')
          expect(
            await evaluate(
              `Array.from(document.fonts).some(face => face.family.includes('Inter') && face.status === 'loaded')`
            )
          ).toBe(true)
          for (const mode of [
            'none',
            'loading',
            'zero',
            'positive',
            'iap',
            'loading',
            'positive'
          ]) {
            await click('[data-chip-mode="' + mode + '"]')
            const triggerSelector =
              account === 'default' ? 'button[aria-label="Account: Ada"]' : '#geometry-account'
            const hover = await evaluate<{ x: number; y: number } | null>(
              `(() => { const r=document.querySelector(${JSON.stringify(triggerSelector)}).getBoundingClientRect(); return r.height ? {x:r.x+r.width/2,y:r.y+r.height/2} : null })()`
            )
            if (hover)
              await session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...hover })
            const bounds = await evaluate<{
              height: number
              width: number
              account: number
              trigger: number
              chip: number | null
              hit: boolean | null
              count: number
              inside: boolean
            }>(`(() => {
              const nav=document.querySelector('nav[aria-label="Main"]'),n=nav.getBoundingClientRect();
              const trigger=nav.querySelector(${JSON.stringify(triggerSelector)}),t=trigger.getBoundingClientRect();
              const chip=document.querySelector('#balance-action'),r=chip?.getBoundingClientRect();
              return {height:n.height,width:n.width,account:trigger.parentElement.getBoundingClientRect().height,trigger:t.height,chip:r?.height ?? null,hit:r ? chip.contains(document.elementFromPoint(r.right-1,r.bottom-1)) : null,count:document.querySelectorAll('#balance-action').length,inside:(!t.height || t.top>=n.top+2 && t.bottom<=n.bottom-2) && (!r || r.top>=n.top+2 && r.bottom<=n.bottom-2)};
            })()`)
            const context = account + '/' + mode
            expect(bounds.height, context).toBe(width >= 1024 ? 80 : 64)
            expect(bounds.width, context).toBe(width)
            const accountSize = width >= 1024 ? 48 : account === 'default' ? 40 : 0
            expect(bounds.account, context).toBe(accountSize)
            expect(bounds.trigger, context).toBe(accountSize)
            expect(bounds.inside, context).toBe(true)
            expect(bounds.count, context).toBe(mode === 'none' || mode === 'loading' ? 0 : 1)
            if (bounds.chip !== null) {
              expect(bounds.chip, context).toBe(44)
              expect(bounds.hit, context).toBe(true)
            }
            if (accountSize) {
              await evaluate(`document.querySelector(${JSON.stringify(triggerSelector)}).focus()`)
              expect(
                await evaluate(
                  `document.querySelector('nav[aria-label="Main"]').getBoundingClientRect().height`
                ),
                context
              ).toBe(width >= 1024 ? 80 : 64)
            }
          }
        }
      }, 30000)
    }
  }
})

async function preparePausedExit(query = '?surface-proof&motion') {
  await session.send('Emulation.setDeviceMetricsOverride', {
    width: 390,
    height: 844,
    deviceScaleFactor: 1,
    mobile: true
  })
  await session.send('Emulation.setEmulatedMedia', {
    features: [{ name: 'prefers-reduced-motion', value: 'no-preference' }]
  })
  await session.navigate(origin + query)
  await evaluate(
    `(async()=>{for(let n=0;n<100&&!document.querySelector('#page-under-motion');n++)await new Promise(r=>setTimeout(r,50))})()`
  )
  await click('button[aria-label="Open menu"]')
  await session.send('Animation.enable')
  await session.send('Animation.setPlaybackRate', { playbackRate: 0 })
  await click('button[aria-label="Close menu"]', false)
}

describe('when the mobile menu exits upward in Chromium', () => {
  for (const width of [360, 390, 768, 1023]) {
    for (const preference of ['no-preference', 'reduce']) {
      it(`should reveal the inverse upward exit without releasing modal ownership for ${preference} at ${width}px`, async () => {
        await session.send('Emulation.setDeviceMetricsOverride', {
          width,
          height: 844,
          deviceScaleFactor: 1,
          mobile: true
        })
        await session.send('Emulation.setTouchEmulationEnabled', { enabled: true })
        await session.send('Emulation.setEmulatedMedia', {
          features: [{ name: 'prefers-reduced-motion', value: preference }]
        })
        await session.navigate(origin + '?surface-proof&motion')
        await evaluate(
          `(async()=>{for(let n=0;n<100&&!document.querySelector('#page-under-motion');n++)await new Promise(r=>setTimeout(r,50))})()`
        )
        await click('button[aria-label="Open menu"]')
        await session.send('Animation.enable')
        await session.send('Animation.setPlaybackRate', { playbackRate: 0 })
        await click('button[aria-label="Close menu"]', false)
        if (preference === 'reduce') {
          expect(await evaluate(`!!document.querySelector('[data-testid=navbar-panel]')`)).toBe(
            false
          )
        } else {
          expect(
            await evaluate(
              `(()=>{const p=document.querySelector('[data-testid=navbar-panel]');return p&&{closing:p.hasAttribute('data-exiting'),inert:p.inert,animations:p.getAnimations().length,locked:document.body.style.overflow==='hidden',focus:document.activeElement.getAttribute('aria-label'),header:document.querySelector('nav').getBoundingClientRect().height}})()`
            )
          ).toEqual({
            closing: true,
            inert: true,
            animations: 1,
            locked: true,
            focus: 'Close menu',
            header: 64
          })
          const pixels = async () => {
            const shot = (await session.send('Page.captureScreenshot', {
              format: 'png',
              fromSurface: true
            })) as { data: string }
            return evaluate<{ top: number[]; bottom: number[] }>(
              `(async()=>{const image=new Image();image.src='data:image/png;base64,'+${JSON.stringify(shot.data)};await image.decode();const canvas=document.createElement('canvas');canvas.width=image.width;canvas.height=image.height;const context=canvas.getContext('2d');context.drawImage(image,0,0);return{top:Array.from(context.getImageData(32,80,1,1).data),bottom:Array.from(context.getImageData(32,820,1,1).data)}})()`
            )
          }
          const initialPaint = await pixels()
          await evaluate(
            `(()=>{const a=document.querySelector('[data-testid=navbar-panel]').getAnimations()[0];a.pause();a.currentTime=90;window.exitAnimation=a})()`
          )
          const partialPaint = await pixels()
          expect(partialPaint.top).toEqual(initialPaint.top)
          expect(partialPaint.bottom).not.toEqual(initialPaint.bottom)
          await evaluate('exitAnimation.currentTime=179')
          expect((await pixels()).top).not.toEqual(initialPaint.top)
          await evaluate('exitAnimation.currentTime=90')
          expect(
            await evaluate(
              `(()=>{const p=document.querySelector('[data-testid=navbar-panel]'),hit=document.elementFromPoint(200,820);return{clip:getComputedStyle(p).clipPath,blocked:document.querySelector('[role=dialog]').contains(hit),locked:document.body.style.overflow==='hidden'}})()`
            )
          ).toMatchObject({ blocked: true, locked: true })
          await touch('#page-under-motion', false)
          expect(await evaluate('location.hash')).not.toBe('#under-motion')
          await evaluate(
            `exitAnimation.finish();new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))`
          )
          expect(await evaluate(`!!document.querySelector('[data-testid=navbar-panel]')`)).toBe(
            false
          )
        }
        expect(await evaluate('document.activeElement.getAttribute("aria-label")')).toBe(
          'Open menu'
        )
        expect(await evaluate('document.body.style.overflow')).not.toBe('hidden')
      }, 30_000)
    }
  }

  it('should retain the starting clip and completion owner across repeated closing requests', async () => {
    await session.send('Emulation.setDeviceMetricsOverride', {
      width: 390,
      height: 844,
      deviceScaleFactor: 1,
      mobile: true
    })
    await session.send('Emulation.setEmulatedMedia', {
      features: [{ name: 'prefers-reduced-motion', value: 'no-preference' }]
    })
    await session.navigate(origin + '?surface-proof&motion')
    await evaluate(
      `(async()=>{for(let n=0;n<100&&!document.querySelector('#page-under-motion');n++)await new Promise(r=>setTimeout(r,50))})()`
    )
    await session.send('Animation.enable')
    await session.send('Animation.setPlaybackRate', { playbackRate: 0 })
    await click('button[aria-label="Open menu"]', false)
    const clip = await evaluate<string>(
      `(()=>{const p=document.querySelector('[data-testid=navbar-panel]'),a=p.getAnimations()[0];a.pause();a.currentTime=90;return getComputedStyle(p).clipPath})()`
    )
    await key('Escape', false, false)
    expect(
      await evaluate(
        `document.querySelector('[data-testid=navbar-panel]').style.getPropertyValue('--drawer-exit-from')`
      )
    ).toBe(clip)
    await evaluate(
      `window.pendingExit=document.querySelector('[data-testid=navbar-panel]').getAnimations()[0];pendingExit.pause();pendingExit.currentTime=90`
    )
    await key('Escape', false, false)
    expect(
      await evaluate(
        `(()=>{const p=document.querySelector('[data-testid=navbar-panel]');return{same:p.getAnimations()[0]===pendingExit,clip:p.style.getPropertyValue('--drawer-exit-from'),locked:document.body.style.overflow==='hidden'}})()`
      )
    ).toEqual({ same: true, clip, locked: true })
    await evaluate('pendingExit.finish()')
    await waitForExit()
    expect(await evaluate(`!!document.querySelector('[data-testid=navbar-panel]')`)).toBe(false)
  }, 30000)

  it('should ignore an interrupted exit completion after the header reopens the menu', async () => {
    await preparePausedExit()
    await evaluate(
      `window.pendingExit=document.querySelector('[data-testid=navbar-panel]').getAnimations()[0]`
    )
    await click('button[aria-label="Close menu"]', false)
    await evaluate(
      'pendingExit.finished.catch(()=>{});new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))'
    )
    expect(
      await evaluate(
        `(()=>{const p=document.querySelector('[data-testid=navbar-panel]');return{modal:!!document.querySelector('[role=dialog]'),inert:p.inert,animations:p.getAnimations().length,locked:document.body.style.overflow==='hidden',label:document.activeElement.getAttribute('aria-label')}})()`
      )
    ).toEqual({ modal: true, inert: false, animations: 0, locked: true, label: 'Close menu' })
  }, 30000)

  describe('and reduced motion is enabled during a pending exit', () => {
    it('should immediately release the pending exit', async () => {
      await preparePausedExit()
      await session.send('Emulation.setEmulatedMedia', {
        features: [{ name: 'prefers-reduced-motion', value: 'reduce' }]
      })
      await evaluate('new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))')
      expect(
        await evaluate(
          `({modal:!!document.querySelector('[role=dialog]'),locked:document.body.style.overflow==='hidden',label:document.activeElement.getAttribute('aria-label')})`
        )
      ).toEqual({ modal: false, locked: false, label: 'Open menu' })
      await session.send('Emulation.setEmulatedMedia', {
        features: [{ name: 'prefers-reduced-motion', value: 'no-preference' }]
      })
      expect(await evaluate(`!!document.querySelector('[role=dialog]')`)).toBe(false)
    }, 30000)
  })

  describe('and desktop navigation takes ownership of a pending exit', () => {
    it('should discard the pending exit', async () => {
      await preparePausedExit()
      await session.send('Emulation.setDeviceMetricsOverride', {
        width: 1024,
        height: 844,
        deviceScaleFactor: 1,
        mobile: false
      })
      await evaluate('new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))')
      expect(
        await evaluate(
          `({modal:!!document.querySelector('[role=dialog]'),locked:document.body.style.overflow==='hidden',focus:document.activeElement.getAttribute('aria-label'),height:document.querySelector('nav').getBoundingClientRect().height})`
        )
      ).toEqual({ modal: false, locked: false, focus: 'Decentraland home', height: 80 })
    }, 30000)
  })

  it('should release a pending exit before a known native sign-in portal takes focus', async () => {
    await preparePausedExit('?surface-proof&motion&portal&signed-out&geometry')
    await click('nav button[class*="signIn"]')
    expect(
      await evaluate(
        `({drawer:!!document.querySelector('[data-testid=navbar-panel]'),native:!!document.querySelector('dialog:modal'),locked:document.body.style.overflow==='hidden'})`
      )
    ).toEqual({ drawer: false, native: true, locked: false })
    await key('Escape')
    expect(await evaluate('document.activeElement.textContent')).toBe('Sign in')
  }, 30000)
})

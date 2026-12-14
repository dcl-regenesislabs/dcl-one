import type { ViteDevServer } from 'vite'
import { afterAll, beforeAll, describe, expect, it } from 'vitest'
import { findBrowser, openSession } from '../figma/review/scripts/capture-browser.mjs'
import { serveConsumerPage } from './consumer-page.helpers'
import { HARNESS_START_TIMEOUT } from './harness-timeout'

let server: ViteDevServer
let disruptions: string[] = []
let session: Awaited<ReturnType<typeof openSession>>

type Box = { left: number; top: number; right: number; bottom: number; width: number }
type Geometry = {
  viewport: number
  scrollWidth: number
  title: Box
  status: Box
  tabs: Box
  panel: Box
  tabTops: number[]
  tabLefts: number[]
  tabHeights: number[]
  orientation: string | null
  /** Scrolled to the end of the page, where the sticky banner rests in its own place. */
  contentBottom: number
  bannerTop: number
}

async function evaluate<T>(expression: string): Promise<T> {
  const result = (await session.send('Runtime.evaluate', {
    expression,
    awaitPromise: true,
    returnByValue: true
  })) as {
    result: { value: T }
    exceptionDetails?: { text: string; exception?: { description?: string } }
  }
  if (result.exceptionDetails)
    throw new Error(result.exceptionDetails.exception?.description ?? result.exceptionDetails.text)
  return result.result.value
}

async function open(width: number, height: number, query = '') {
  await session.send('Emulation.setDeviceMetricsOverride', {
    width,
    height,
    deviceScaleFactor: 1,
    mobile: false
  })
  await session.navigate(`${server.resolvedUrls!.local[0]}${query}`)
  await evaluate(`(async()=>{
    for(let n=0;!document.querySelector('[data-questions]');n++) {
      if(n===100)throw new Error('Help layout fixture did not render')
      await new Promise(resolve=>setTimeout(resolve,50))
    }
    await document.fonts.ready
    // The selected pill tab pops in with a scale animation; measure it at rest (a cancelled one rejects, so settle).
    await Promise.allSettled([...document.querySelectorAll('[role="tab"]')].flatMap((tab)=>tab.getAnimations()).map((animation)=>animation.finished))
    await new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)))
  })()`)
}

async function layoutAt(width: number, height = 1024): Promise<Geometry> {
  await open(width, height)
  return evaluate<Geometry>(`(async()=>{
    const box=(element)=>{const b=element.getBoundingClientRect();return {left:b.left,top:b.top,right:b.right,bottom:b.bottom,width:b.width}}
    const status=box(document.querySelector('main [aria-controls]').parentElement)
    window.scrollTo(0,document.documentElement.scrollHeight)
    await new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)))
    const section=document.querySelector('[role="tabpanel"] section')
    const contentBottom=Math.max(...[...section.children].map((part)=>part.getBoundingClientRect().bottom))
    const bannerTop=document.querySelector('main aside').getBoundingClientRect().top
    window.scrollTo(0,0)
    await new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)))
    return {
      contentBottom,
      bannerTop,
      status,
      viewport:document.documentElement.clientWidth,
      scrollWidth:document.documentElement.scrollWidth,
      title:box(document.querySelector('main h1')),
      tabs:box(document.querySelector('[role="tablist"]')),
      panel:box(document.querySelector('[role="tabpanel"]')),
      tabTops:[...document.querySelectorAll('[role="tab"]')].map((tab)=>Math.round(tab.getBoundingClientRect().top)),
      tabLefts:[...document.querySelectorAll('[role="tab"]')].map((tab)=>Math.round(tab.getBoundingClientRect().left)),
      tabHeights:[...document.querySelectorAll('[role="tab"]')].map((tab)=>Math.round(tab.getBoundingClientRect().height)),
      orientation:document.querySelector('[role="tablist"]').getAttribute('aria-orientation')
    }
  })()`)
}

beforeAll(async () => {
  ;({ server, disruptions } = await serveConsumerPage(
    'test/consumer/help-layout-browser.tsx',
    '<meta name="viewport" content="width=device-width,initial-scale=1"><style>body{margin:0}</style>'
  ))
  session = await openSession(await findBrowser())
}, HARNESS_START_TIMEOUT)

afterAll(async () => {
  try {
    await session?.close()
  } finally {
    await server?.close()
  }
})

describe('when the help center renders', () => {
  describe('and the viewport has any supported width', () => {
    it.each([390, 768, 1023, 1024, 1032, 1279, 1280, 1440])(
      'should keep every part inside the viewport at %ipx',
      async (width) => {
        const geometry = await layoutAt(width)
        expect(geometry.scrollWidth).toBe(geometry.viewport)
        for (const part of [geometry.title, geometry.status, geometry.tabs, geometry.panel]) {
          expect(part.left).toBeGreaterThanOrEqual(0)
          expect(part.right).toBeLessThanOrEqual(geometry.viewport)
        }
      },
      // The first width loads the page in the browser, which can take longer than the default under the suite's
      // other builds.
      30_000
    )
  })

  describe('and the viewport is a tablet', () => {
    it.each([768, 1023])(
      'should stack the section under one row of tabs at %ipx',
      async (width) => {
        const geometry = await layoutAt(width)
        expect(new Set(geometry.tabTops).size).toBe(1)
        expect(geometry.panel.top).toBeGreaterThanOrEqual(geometry.tabs.bottom)
        expect(geometry.panel.left).toBeCloseTo(geometry.title.left, 0)
        expect(geometry.status.top).toBeLessThan(geometry.panel.top)
        expect(geometry.status.right).toBeGreaterThan(geometry.panel.right - 1)
      }
    )
  })

  describe('and the viewport is a narrow desktop', () => {
    it.each([1024, 1032, 1279])(
      'should give the section the width the status column took, with the status above it at %ipx',
      async (width) => {
        const geometry = await layoutAt(width)
        expect(geometry.panel.left).toBeGreaterThan(geometry.tabs.right)
        expect(geometry.status.bottom).toBeLessThanOrEqual(geometry.panel.top)
        expect(geometry.status.right).toBeCloseTo(geometry.panel.right, 0)
        expect(geometry.panel.width).toBeGreaterThan(500)
      }
    )
  })

  describe('and the viewport is a desktop', () => {
    it.each([1024, 1280, 1440])(
      'should stack the tabs in a vertical column 8px apart at %ipx, as decentraland.org does',
      async (width) => {
        const geometry = await layoutAt(width)
        expect(geometry.orientation).toBe('vertical')
        expect(new Set(geometry.tabLefts).size).toBe(1)
        const pitch = geometry.tabTops.slice(1).map((top, index) => top - geometry.tabTops[index]!)
        expect(pitch).toEqual(geometry.tabHeights.slice(1).map((height) => height + 8))
      }
    )
  })

  describe('and the viewport is narrower than a desktop', () => {
    it.each([390, 768, 1023])(
      'should lay the tabs in rows and drop the vertical orientation at %ipx',
      async (width) => {
        const geometry = await layoutAt(width)
        expect(geometry.orientation).toBeNull()
        expect(geometry.tabTops[1]).toBe(geometry.tabTops[0])
      }
    )
  })

  describe('and the viewport is a wide desktop', () => {
    it.each([1280, 1440])('should keep the status in its own column at %ipx', async (width) => {
      const geometry = await layoutAt(width)
      expect(geometry.status.left).toBeGreaterThanOrEqual(geometry.panel.right)
      expect(geometry.status.top).toBeLessThan(geometry.panel.top)
    })
  })

  describe('and the page is scrolled to its end', () => {
    it.each([
      [844, 390],
      [932, 430],
      [1024, 640],
      [1280, 640],
      [768, 1024],
      [1440, 900]
    ])('should end the section above the chat banner at %ix%i', async (width, height) => {
      const geometry = await layoutAt(width, height)
      expect(geometry.contentBottom).toBeLessThanOrEqual(geometry.bannerTop)
    })
  })

  describe('and the system status is opened, then closed with Escape', () => {
    it.each([390, 768, 1032, 1440])(
      'should open the status inside the viewport and return focus to its toggle at %ipx',
      async (width) => {
        await open(width, 1024)
        const result = await evaluate<{
          left: number
          right: number
          viewport: number
          focused: boolean
          closed: boolean
        }>(`(async()=>{
        const toggle=document.querySelector('main [aria-controls]')
        toggle.click()
        await new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)))
        const popover=document.getElementById(toggle.getAttribute('aria-controls')).getBoundingClientRect()
        document.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true}))
        await new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)))
        return {left:popover.left,right:popover.right,viewport:document.documentElement.clientWidth,focused:document.activeElement===toggle,closed:toggle.getAttribute('aria-expanded')==='false'}
      })()`)
        expect(result.left).toBeGreaterThanOrEqual(0)
        expect(result.right).toBeLessThanOrEqual(result.viewport)
        expect(result.closed).toBe(true)
        expect(result.focused).toBe(true)
      }
    )
  })

  describe('and the viewport is a 390px phone', () => {
    it('should keep the status beside the title', async () => {
      const geometry = await layoutAt(390)
      expect(geometry.status.top).toBeLessThan(geometry.tabs.top)
      expect(geometry.status.left).toBeGreaterThan(geometry.title.left)
      expect(geometry.panel.top).toBeGreaterThanOrEqual(geometry.tabs.bottom)
    })
  })
})

type Rect = { top: number; bottom: number; left: number; right: number }
type BannerState = {
  banner: Rect
  email: Rect
  copy: Rect
  chat: Rect
  results: number
  hint: Rect | null
  hintText: string | null
}

describe('when chat is the only Help action', () => {
  it('should keep the action group spacing below the subtitle', async () => {
    await open(1440, 700)
    const gap = await evaluate<number>(`(() => {
      const banner = document.querySelector('main aside')
      return banner.querySelector('button').getBoundingClientRect().top - banner.querySelector('p').getBoundingClientRect().bottom
    })()`)
    expect(gap).toBeCloseTo(28, 0)
  }, 30_000)
})

describe('when the banner shows Email support, Copy email and Chat now together', () => {
  // A phone, where the banner ends the page, and a short desktop, where it stays pinned over the FAQ.
  describe.each([
    [390, 844],
    [1440, 700]
  ])('and the viewport is %ix%i', (width, height) => {
    let states: Record<'idle' | 'failed' | 'copied', BannerState>

    beforeAll(async () => {
      await open(width, height, '?email')
      states = await evaluate(`(async()=>{
        const frame=()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)))
        window.scrollTo(0,document.documentElement.scrollHeight)
        await frame()
        const banner=document.querySelector('main aside')
        const byText=(text)=>[...banner.querySelectorAll('a,button')].find((el)=>el.textContent.trim()===text)
        const box=(el)=>{const b=el.getBoundingClientRect();return {top:b.top,bottom:b.bottom,left:b.left,right:b.right}}
        // Every visible element whose own text is a copy result: the result line, or a tooltip if one came back.
        const results=()=>[...banner.querySelectorAll('span')].filter((el)=>['Copied','Copy failed. Try again'].includes(el.textContent.trim())&&![...el.children].length&&el.getBoundingClientRect().height>0)
        const measure=()=>{const shown=results();return {banner:box(banner),email:box(byText('Email support')),copy:box(byText('Copy email')),chat:box(byText('Chat now')),results:shown.length,hint:shown[0]?box(shown[0]):null,hintText:shown[0]?.textContent??null}}
        const idle=measure()
        navigator.clipboard.writeText=()=>Promise.reject(new Error('denied'))
        byText('Copy email').click()
        await new Promise(resolve=>setTimeout(resolve,2500))
        await frame()
        const failed=measure()
        navigator.clipboard.writeText=()=>Promise.resolve()
        byText('Copy email').click()
        await frame()
        const copied=measure()
        return {idle,failed,copied}
      })()`)
    }, 30_000)

    it('should show all three actions inside the viewport', () => {
      for (const action of [states.idle.email, states.idle.copy, states.idle.chat]) {
        expect(action.top).toBeGreaterThanOrEqual(0)
        expect(action.left).toBeGreaterThanOrEqual(0)
        expect(action.bottom).toBeLessThanOrEqual(height)
        expect(action.right).toBeLessThanOrEqual(width)
      }
    })

    it('should separate the copy hint and chat by the same gap as the email actions', () => {
      const { chat, hint, copy, email } = states.failed
      if (!hint) throw new Error('Expected the copy failure hint')
      expect(chat.top - hint.bottom).toBeCloseTo(copy.top - email.bottom, 0)
    })

    it('should keep the failure hint after the announcement clears, without resizing the banner', () => {
      expect(states.failed.results).toBe(1)
      expect(states.failed.hintText).toBe('Copy failed. Try again')
      expect(states.failed.banner).toEqual(states.idle.banner)
    })

    it('should confirm a copy under Copy email, clear of Email support, without resizing the banner', () => {
      expect(states.copied.results).toBe(1)
      expect(states.copied.hintText).toBe('Copied')
      expect(states.copied.hint!.top).toBeGreaterThanOrEqual(states.copied.copy.bottom)
      expect(states.copied.hint!.top).toBeGreaterThanOrEqual(states.copied.email.bottom)
      expect(states.copied.banner).toEqual(states.idle.banner)
    })
  })
})

describe('when the Help page is served', () => {
  // A failed dependency scan or a re-optimization reloads the page under the tests above, which then fail with
  // "Inspected target navigated or closed".
  it('should load it without a dependency scan error or a dependency reload', () => {
    expect(disruptions).toEqual([])
  })
})

import type { ViteDevServer } from 'vite'
import { afterAll, beforeAll, describe, expect, it } from 'vitest'
import { findBrowser, openSession } from '../figma/review/scripts/capture-browser.mjs'
import { serveConsumerPage } from './consumer-page.helpers'

let server: ViteDevServer
let session: Awaited<ReturnType<typeof openSession>>

async function evaluate<T>(expression: string): Promise<T> {
  const result = (await session.send('Runtime.evaluate', {
    expression,
    awaitPromise: true,
    returnByValue: true
  })) as { result: { value: T }; exceptionDetails?: { text: string } }
  if (result.exceptionDetails) throw new Error(result.exceptionDetails.text)
  return result.result.value
}

beforeAll(async () => {
  ;({ server } = await serveConsumerPage(
    'test/consumer/searchbar-sizes-browser.tsx',
    '<style>body{margin:0}</style>'
  ))
  session = await openSession(
    await findBrowser([
      process.env.BROWSER_PATH,
      process.env.CHROME_PATH,
      '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
      '/usr/bin/google-chrome',
      '/usr/bin/chromium',
      '/usr/bin/chromium-browser'
    ])
  )
  // A page in the background holds no focus, and a focused field there matches no :focus-visible.
  await session.send('Emulation.setFocusEmulationEnabled', { enabled: true })
  await session.navigate(server.resolvedUrls!.local[0]!)
  await evaluate(`(async () => {
    for (let i = 0; i < 120 && !document.querySelector('[role=searchbox]'); i++)
      await new Promise(resolve => requestAnimationFrame(resolve))
    await document.fonts.ready
  })()`)
}, 30_000)

afterAll(async () => {
  try {
    await session?.close()
  } finally {
    await server?.close()
  }
})

type Box = {
  height: number
  radius: string
  stroke: string
  icon: number
  iconLeft: number
  clear: number
  clearRight: number
  fontSize: string
}

function measure(size: string) {
  return evaluate<Box>(`(() => {
    const field = document.querySelector('[aria-label="Search ${size}"]')
    const box = field.closest('label').parentElement
    const r = box.getBoundingClientRect()
    const icon = box.querySelector('[aria-hidden="true"] svg').getBoundingClientRect()
    const clear = box.querySelector('button svg').getBoundingClientRect()
    const style = getComputedStyle(box)
    return {
      height: r.height,
      radius: style.borderTopLeftRadius,
      stroke: style.boxShadow,
      icon: icon.width,
      iconLeft: icon.left - r.left,
      clear: clear.width,
      clearRight: r.right - clear.right,
      fontSize: getComputedStyle(field).fontSize
    }
  })()`)
}

describe("when the semi-transparent SearchBar takes Figma's sizes", () => {
  it.each([
    [
      'lg',
      {
        height: 42,
        radius: '12px',
        icon: 24,
        iconLeft: 12,
        clear: 24,
        clearRight: 12,
        fontSize: '16px'
      }
    ],
    [
      'md',
      {
        height: 40,
        radius: '12px',
        icon: 22,
        iconLeft: 12,
        clear: 24,
        clearRight: 12,
        fontSize: '16px'
      }
    ],
    [
      'sm',
      {
        height: 32,
        radius: '8px',
        icon: 18,
        iconLeft: 10,
        clear: 20,
        clearRight: 10,
        fontSize: '14px'
      }
    ],
    [
      'xs',
      {
        height: 26,
        radius: '6px',
        icon: 14,
        iconLeft: 8,
        clear: 16,
        clearRight: 8,
        fontSize: '12px'
      }
    ]
  ])(
    'should draw %s at its Figma dimensions with a 1.5px Snow stroke while filled',
    async (size, expected) => {
      const box = await measure(size)
      expect({ ...box, stroke: undefined }).toEqual({ ...expected, stroke: undefined })
      expect(box.stroke).toMatch(/rgb\(252, 252, 252\) 0px 0px 0px 1\.5px inset/)
    }
  )

  it('should draw a focused field exactly as a filled one, with no ring: focus only means typing goes there', async () => {
    const look = () =>
      evaluate<string>(`(() => {
        const box = document.querySelector('[aria-label="Search lg"]').closest('label').parentElement
        const style = getComputedStyle(box)
        return [style.boxShadow, style.outlineStyle, style.borderTopWidth].join(' | ')
      })()`)
    const filled = await look()
    await evaluate(`document.querySelector('[aria-label="Search lg"]').focus()`)
    expect(
      await evaluate<boolean>(
        `document.querySelector('[aria-label="Search lg"]').matches(':focus-visible')`
      )
    ).toBe(true)
    expect(await look()).toBe(filled)
    expect(filled).toMatch(/1\.5px inset \| none \| 0px$/)
  })
})

describe('when the HUD light SearchBar takes focus', () => {
  const field = `document.querySelector('[aria-label="Search hud light"]')`
  const look = () =>
    evaluate<string>(`(() => {
      const style = getComputedStyle(${field}.closest('[data-variant="light"]'))
      // A style of none still reports Chrome's medium width.
      return style.outlineStyle === 'none'
        ? 'none'
        : [style.outlineStyle, style.outlineWidth, style.outlineOffset].join(' ')
    })()`)
  const focused = () => evaluate<boolean>(`document.activeElement === ${field}`)
  const blur = () => evaluate(`document.activeElement?.blur()`)
  async function click(selector: string) {
    const at = await evaluate<{ x: number; y: number }>(`(() => {
      const r = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect()
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 }
    })()`)
    for (const type of ['mousePressed', 'mouseReleased'] as const)
      await session.send('Input.dispatchMouseEvent', { type, ...at, button: 'left', clickCount: 1 })
  }
  async function tab(shift = false) {
    for (const type of ['rawKeyDown', 'keyUp'] as const)
      await session.send('Input.dispatchKeyEvent', {
        type,
        key: 'Tab',
        code: 'Tab',
        windowsVirtualKeyCode: 9,
        modifiers: shift ? 8 : 0
      })
  }

  it('should draw no ring when a click focuses the field', async () => {
    await blur()
    await click('[aria-label="Search hud light"]')
    expect(await focused()).toBe(true)
    expect(await look()).toBe('none')
  })

  it('should draw the 2px ring when Tab focuses the field', async () => {
    await blur()
    await evaluate(
      `[...document.querySelectorAll('button')].find(b => b.textContent === 'Before hud light').focus()`
    )
    await tab()
    expect(await focused()).toBe(true)
    expect(await look()).toBe('solid 2px 2px')
  })

  it('should draw the ring when Tab brings focus back after a click', async () => {
    await blur()
    await click('[aria-label="Search hud light"]')
    expect(await look()).toBe('none')
    await tab()
    expect(await focused()).toBe(false)
    await tab(true)
    expect(await focused()).toBe(true)
    expect(await look()).toBe('solid 2px 2px')
  })

  it('should keep an edge, and an outline on a clicked focus, in forced colours, where its fill is dropped', async () => {
    await session.send('Emulation.setEmulatedMedia', {
      features: [{ name: 'forced-colors', value: 'active' }]
    })
    try {
      await blur()
      expect(await look()).toBe('solid 1px -1px')
      await click('[aria-label="Search hud light"]')
      expect(await look()).toBe('solid 2px 0px')
      await tab(true)
      await tab()
      expect(await focused()).toBe(true)
      expect(await look()).toBe('solid 2px 0px')
    } finally {
      await blur()
      await session.send('Emulation.setEmulatedMedia', { features: [] })
    }
  })
})

describe('when a responsive semi-transparent SearchBar is drawn at a desktop and at a phone width', () => {
  it.each([
    [1440, { height: 42, icon: 24 }],
    [390, { height: 40, icon: 22 }]
  ])(
    'at %ipx should draw Figma lg (42px) on a desktop and md/mobile (40px) on a phone',
    async (width, expected) => {
      await session.send('Emulation.setDeviceMetricsOverride', {
        width,
        height: 900,
        deviceScaleFactor: 1,
        // A mobile emulation without a viewport meta lays the page out at 980px: the width alone is the phone here.
        mobile: false
      })
      await evaluate(
        `new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`
      )
      const box = await measure('responsive')
      expect({ height: box.height, icon: box.icon }).toEqual(expected)
    }
  )
})

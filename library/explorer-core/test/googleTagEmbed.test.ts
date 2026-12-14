// DOMAIN: the shell's Google tag in a page that frames /play — the LAND page's Scene View boots /play in an
// iframe on the same origin — is no conversion, and leaves the tab's once-per-session report to a real visit.

// @vitest-environment-options { "url": "https://decentraland.org/play/?hud=0&position=12,-4&bounds=12,-4&guest=1" }
import { describe, expect, it } from 'vitest'

import { reportInWorld } from '../shell/googleTag'

const entries = (): unknown[][] => ((window as Window & { dataLayer?: IArguments[] }).dataLayer ?? []).map((a) => Array.from(a))
const tagScripts = (): HTMLScriptElement[] => Array.from(document.head.querySelectorAll('script[src*="googletagmanager.com/gtag/js"]'))

describe('google tag in a framed /play', () => {
  it('does not report the Scene View link, and leaves the report to the next visit to /play itself', () => {
    const own = Object.getOwnPropertyDescriptor(window, 'parent')
    Object.defineProperty(window, 'parent', { value: {}, configurable: true })
    try {
      reportInWorld('guest')
    } finally {
      if (own) Object.defineProperty(window, 'parent', own)
      else delete (window as { parent?: unknown }).parent
    }
    expect(window.parent).toBe(window)
    expect(tagScripts()).toHaveLength(0)
    expect(entries()).toEqual([])
    expect(sessionStorage.getItem('dcl-in-world-reported')).toBeNull()

    // the same tab then opens /play, Jump In: that one counts
    history.replaceState(null, '', '/play/?position=12,-4')
    reportInWorld('guest')
    expect(tagScripts()).toHaveLength(1)
    expect(entries().find((e) => e[0] === 'event')).toEqual(['event', 'bevy_first_move_in_world', {}])
    expect(sessionStorage.getItem('dcl-in-world-reported')).toBe('1')
  })
})

// DOMAIN: the shell's Google tag in a /play that another page frames with its HUD — the Places page's scene
// watcher, where visitors sign in and play — reports the conversion, as a visit to /play itself does.

// @vitest-environment-options { "url": "https://decentraland.org/play/?position=12,-4" }
import { describe, expect, it } from 'vitest'

import { reportInWorld } from '../shell/googleTag'

const entries = (): unknown[][] => ((window as Window & { dataLayer?: IArguments[] }).dataLayer ?? []).map((a) => Array.from(a))
const tagScripts = (): HTMLScriptElement[] => Array.from(document.head.querySelectorAll('script[src*="googletagmanager.com/gtag/js"]'))

describe('google tag in a /play framed with its HUD', () => {
  it('reports the visit', () => {
    const own = Object.getOwnPropertyDescriptor(window, 'parent')
    Object.defineProperty(window, 'parent', { value: {}, configurable: true })
    try {
      reportInWorld('guest')
    } finally {
      if (own) Object.defineProperty(window, 'parent', own)
      else delete (window as { parent?: unknown }).parent
    }
    expect(tagScripts()).toHaveLength(1)
    expect(entries().find((e) => e[0] === 'event')).toEqual(['event', 'bevy_first_move_in_world', {}])
    expect(sessionStorage.getItem('dcl-in-world-reported')).toBe('1')
  })
})

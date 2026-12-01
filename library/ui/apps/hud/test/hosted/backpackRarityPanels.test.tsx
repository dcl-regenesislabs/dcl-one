import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { render } from '@testing-library/react'
import { fakeProfileState, fakeSession } from '../harness'

// Each Image the page creates, by the src it asks for, and the srcs it asked to decode.
const requested: string[] = []
const decoded: string[] = []

class RecordingImage {
  private url = ''
  set src(value: string) {
    this.url = value
    requested.push(value)
  }
  decode(): Promise<void> {
    decoded.push(this.url)
    return Promise.resolve()
  }
}

const RARITIES = [null, 'base', 'common', 'uncommon', 'rare', 'epic', 'legendary', 'mythic', 'unique', 'exotic']

// A fresh page and design module for each case, so no earlier case has fetched the panels already.
async function load() {
  vi.resetModules()
  const { BackpackPage } = await import('../../features/backpack/BackpackPage')
  const { rarityPanel } = await import('../../design')
  const s = fakeSession()
  const page = (open: boolean) => (
    <BackpackPage backpack={{ ...s.backpack, open, list: [], total: 0 }} emotes={s.emotes} profile={fakeProfileState()} onNavigate={vi.fn()} setEngineViewport={vi.fn()} />
  )
  return { page, panels: RARITIES.map(rarityPanel) }
}

describe('the detail panel art', () => {
  beforeEach(() => {
    requested.length = 0
    decoded.length = 0
    vi.stubGlobal('Image', RecordingImage)
  })

  afterEach(() => {
    vi.unstubAllGlobals()
  })

  describe('when the Backpack opens', () => {
    it('should fetch and decode the panel of every rarity and the empty one ahead of any item', async () => {
      const { page, panels } = await load()
      render(page(true))
      expect([...requested].sort()).toEqual([...panels].sort())
      expect([...decoded].sort()).toEqual([...panels].sort())
    })
  })

  describe('when the Backpack is closed and opened again', () => {
    it('should not fetch the panels again', async () => {
      const { page, panels } = await load()
      const view = render(page(true))
      view.rerender(page(false))
      view.rerender(page(true))
      expect(requested).toHaveLength(panels.length)
    })
  })
})

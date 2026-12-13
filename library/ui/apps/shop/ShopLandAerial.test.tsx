import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { act, fireEvent, render } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { ShopLandAerial, outlineSegments, type ShopLandAerialShot } from './ShopLandAerial'
import { ShopLandCard } from './ShopPropertyCards'

const shot: ShopLandAerialShot = {
  width: 10,
  height: 4,
  tiles: [
    { url: '/t/a.jpg', left: -1, top: -0.5, size: 5 },
    { url: '/t/b.jpg', left: 4, top: -0.5, size: 5 }
  ],
  parcels: [
    { left: 4, top: 1.5 },
    { left: 5, top: 1.5 }
  ]
}

/** The shot inside an `<article>`, as a card puts it. */
function renderInCard(props: Partial<Parameters<typeof ShopLandAerial>[0]> = {}) {
  const view = render(
    <article data-testid="card">
      <a href="/land">LAND</a>
      <ShopLandAerial shot={shot} {...props} />
    </article>
  )
  const card = view.getByTestId('card')
  const layer = () => card.querySelector('[data-state]') as HTMLElement
  const tiles = () => [...card.querySelectorAll('img')]
  const loadAll = () => act(() => tiles().forEach((img) => fireEvent.load(img)))
  return { ...view, card, layer, tiles, loadAll }
}

/** 64 sampled pixels, black and drawn (opaque). */
const opaqueBlack = () => new Uint8ClampedArray(4 * 64).map((_, i) => (i % 4 === 3 ? 255 : 0))

// jsdom has no 2D canvas: unless a test gives one, the pixels cannot be read
beforeEach(() => {
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null)
})
afterEach(() => vi.restoreAllMocks())

describe('outlineSegments', () => {
  it('draws only the sides the cells do not share', () => {
    const one = outlineSegments([{ left: 2, top: 3 }])
    expect(one.match(/M/g)).toHaveLength(4)
    // an L of three cells has a perimeter of 8 sides
    const ell = outlineSegments([
      { left: 0, top: 0 },
      { left: 0, top: 1 },
      { left: 1, top: 1 }
    ])
    expect(ell.match(/M/g)).toHaveLength(8)
    expect(ell).not.toContain('M0 1h1')
  })
})

describe('ShopLandAerial', () => {
  it('loads nothing until the card is hovered, then fades the shot in once every tile has loaded', () => {
    const { card, layer, tiles, loadAll } = renderInCard()
    expect(tiles()).toHaveLength(0)
    expect(layer().dataset.active).toBeUndefined()

    fireEvent.pointerEnter(card)
    expect(tiles().map((img) => img.getAttribute('src'))).toEqual(['/t/a.jpg', '/t/b.jpg'])
    // placed in the shot's own parcels: a 5-parcel tile 1 parcel left of a 10 × 4 shot
    expect(tiles()[0]!.style.left).toBe('-10%')
    expect(tiles()[0]!.style.width).toBe('50%')
    expect(tiles()[0]!.style.height).toBe('125%')
    expect(layer().dataset.active).toBeUndefined()

    loadAll()
    expect(layer().dataset.state).toBe('ready')
    expect(layer().dataset.active).toBe('true')
    expect(card.querySelector('svg path')?.getAttribute('d')).toBe(outlineSegments(shot.parcels))

    fireEvent.pointerLeave(card)
    expect(layer().dataset.active).toBeUndefined()
    // kept loaded: the next hover shows it at once
    fireEvent.pointerEnter(card)
    expect(layer().dataset.active).toBe('true')
  })

  it('arms nothing for a finger going down, which a scroll would cancel', () => {
    const { card, tiles } = renderInCard()
    fireEvent.pointerEnter(card, { pointerType: 'touch' })
    expect(tiles()).toHaveLength(0)
    fireEvent.pointerEnter(card, { pointerType: 'mouse' })
    expect(tiles()).toHaveLength(2)
  })

  it('follows keyboard focus on the card too', async () => {
    const { card, layer, loadAll, getByText } = renderInCard()
    act(() => getByText('LAND').focus())
    loadAll()
    expect(layer().dataset.active).toBe('true')
    act(() => getByText('LAND').blur())
    await act(async () => {})
    expect(layer().dataset.active).toBeUndefined()
    expect(card).toBeTruthy()
  })

  it('never shows a shot that comes out mostly black, and drops its tiles', () => {
    const black = { data: opaqueBlack() }
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({
      drawImage: vi.fn(),
      getImageData: vi.fn(() => black)
    } as unknown as CanvasRenderingContext2D)
    vi.spyOn(HTMLImageElement.prototype, 'naturalWidth', 'get').mockReturnValue(1024)
    const { card, layer, tiles, loadAll } = renderInCard()
    fireEvent.pointerEnter(card)
    loadAll()
    expect(layer().dataset.state).toBe('dark')
    expect(layer().dataset.active).toBeUndefined()
    expect(tiles()).toHaveLength(0)
  })

  it('does not take the hole a failed tile leaves over the LAND for a black capture', () => {
    // no tile drew these pixels: transparent black, which is not a dark photo
    const hole = { data: new Uint8ClampedArray(4 * 64).fill(0) }
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({
      drawImage: vi.fn(),
      getImageData: vi.fn(() => hole)
    } as unknown as CanvasRenderingContext2D)
    vi.spyOn(HTMLImageElement.prototype, 'naturalWidth', 'get').mockReturnValue(1024)
    const { card, layer, tiles } = renderInCard()
    fireEvent.pointerEnter(card)
    act(() => {
      fireEvent.load(tiles()[0]!)
      fireEvent.error(tiles()[1]!)
    })
    expect(layer().dataset.state).toBe('ready')
  })

  it('never shows a shot whose every tile failed, and keeps the map', () => {
    const { card, layer, tiles } = renderInCard()
    fireEvent.pointerEnter(card)
    act(() => tiles().forEach((img) => fireEvent.error(img)))
    expect(layer().dataset.state).toBe('failed')
    expect(layer().dataset.active).toBeUndefined()
  })

  it('lets a tile that leaves the shot and comes back answer again, whatever its first answer was', () => {
    const only = (url: string): ShopLandAerialShot => ({ ...shot, tiles: [{ url, left: 0, top: 0, size: 10 }] })
    const inCard = (s: ShopLandAerialShot) => (
      <article data-testid="card">
        <a href="/land">LAND</a>
        <ShopLandAerial shot={s} />
      </article>
    )
    for (const first of ['error', 'load'] as const) {
      const view = render(inCard(only('/t/a.jpg')))
      const card = view.getAllByTestId('card').at(-1)!
      const layer = () => card.querySelector('[data-state]') as HTMLElement
      const img = () => card.querySelector('img')!
      fireEvent.pointerEnter(card)
      act(() => fireEvent[first](img()))
      expect(layer().dataset.state, first).toBe(first === 'error' ? 'failed' : 'ready')
      // to B and back to A: a new element for A, which has not answered yet
      view.rerender(inCard(only('/t/b.jpg')))
      act(() => fireEvent.load(img()))
      expect(layer().dataset.state, first).toBe('ready')
      view.rerender(inCard(only('/t/a.jpg')))
      expect(layer().dataset.state, first).toBe('loading')
      act(() => fireEvent.load(img()))
      expect(layer().dataset.state, first).toBe('ready')
      view.unmount()
    }
  })

  it('shows a shot whose pixels it cannot read, and a failed tile does not hold it back', () => {
    const { card, layer, tiles } = renderInCard()
    fireEvent.pointerEnter(card)
    act(() => {
      fireEvent.load(tiles()[0]!)
      fireEvent.error(tiles()[1]!)
    })
    expect(layer().dataset.state).toBe('ready')
  })

  it('keeps a shot that a new plan repeats, and waits only for a tile whose capture changed', () => {
    const { card, layer, tiles, loadAll, rerender } = renderInCard()
    fireEvent.pointerEnter(card)
    loadAll()
    expect(layer().dataset.state).toBe('ready')
    const a = tiles()[0]
    // the same tiles in a new plan (a manifest read with no change)
    const same = { ...shot, tiles: shot.tiles.map((t) => ({ ...t })) }
    rerender(
      <article data-testid="card">
        <a href="/land">LAND</a>
        <ShopLandAerial shot={same} />
      </article>
    )
    expect(layer().dataset.state).toBe('ready')
    expect(tiles()[0]).toBe(a)
    // a new capture of one tile: that one is a new image, the other keeps its element and its answer
    const recaptured = { ...shot, tiles: [{ ...shot.tiles[0]!, url: '/t/a2.jpg' }, shot.tiles[1]!] }
    rerender(
      <article data-testid="card">
        <a href="/land">LAND</a>
        <ShopLandAerial shot={recaptured} />
      </article>
    )
    expect(layer().dataset.state).toBe('loading')
    expect(tiles().map((img) => img.getAttribute('src'))).toEqual(['/t/a2.jpg', '/t/b.jpg'])
    act(() => fireEvent.load(tiles()[0]!))
    expect(layer().dataset.state).toBe('ready')
  })

  it('checks the new capture for black too', () => {
    const { card, layer, tiles, loadAll, rerender } = renderInCard()
    fireEvent.pointerEnter(card)
    loadAll()
    expect(layer().dataset.state).toBe('ready')
    const black = { data: opaqueBlack() }
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({
      drawImage: vi.fn(),
      getImageData: vi.fn(() => black)
    } as unknown as CanvasRenderingContext2D)
    vi.spyOn(HTMLImageElement.prototype, 'naturalWidth', 'get').mockReturnValue(1024)
    rerender(
      <article data-testid="card">
        <a href="/land">LAND</a>
        <ShopLandAerial shot={{ ...shot, tiles: [{ ...shot.tiles[0]!, url: '/t/a2.jpg' }, shot.tiles[1]!] }} />
      </article>
    )
    act(() => fireEvent.load(tiles()[0]!))
    expect(layer().dataset.state).toBe('dark')
  })

  it('arms at once when the shot arrives on a card already focused or hovered, and loads nothing on an idle card', () => {
    const view = render(
      <article data-testid="card">
        <a href="/land">LAND</a>
      </article>
    )
    act(() => view.getByText('LAND').focus())
    view.rerender(
      <article data-testid="card">
        <a href="/land">LAND</a>
        <ShopLandAerial shot={shot} />
      </article>
    )
    expect(view.getByTestId('card').querySelectorAll('img')).toHaveLength(2)
    view.unmount()

    const matches = Element.prototype.matches
    vi.spyOn(Element.prototype, 'matches').mockImplementation(function (this: Element, selector: string) {
      return selector === ':hover' ? this.getAttribute('data-testid') === 'hovered' : matches.call(this, selector)
    })
    const hovered = render(
      <article data-testid="hovered">
        <ShopLandAerial shot={shot} />
      </article>
    )
    expect(hovered.getByTestId('hovered').querySelectorAll('img')).toHaveLength(2)
    const idle = render(
      <article data-testid="idle">
        <ShopLandAerial shot={shot} />
      </article>
    )
    expect(idle.getByTestId('idle').querySelectorAll('img')).toHaveLength(0)
  })

  it('waits for every remounted tile before it measures a renewed capture after a black one', () => {
    // black for the first measurement, bright for any later one
    let measures = 0
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({
      drawImage: vi.fn(),
      getImageData: vi.fn(() => ({ data: measures === 1 ? opaqueBlack() : new Uint8ClampedArray(4 * 64).fill(255) }))
    } as unknown as CanvasRenderingContext2D)
    vi.spyOn(HTMLImageElement.prototype, 'naturalWidth', 'get').mockReturnValue(1024)
    const { card, layer, tiles, loadAll, rerender } = renderInCard()
    fireEvent.pointerEnter(card)
    measures = 1
    loadAll()
    expect(layer().dataset.state).toBe('dark')
    expect(tiles()).toHaveLength(0)
    measures = 2
    rerender(
      <article data-testid="card">
        <a href="/land">LAND</a>
        <ShopLandAerial shot={{ ...shot, tiles: [shot.tiles[0]!, { ...shot.tiles[1]!, url: '/t/b2.jpg' }] }} />
      </article>
    )
    expect(tiles().map((img) => img.getAttribute('src'))).toEqual(['/t/a.jpg', '/t/b2.jpg'])
    // the new tile answers first: the remounted one has not, so nothing is measured yet
    act(() => fireEvent.load(tiles()[1]!))
    expect(layer().dataset.state).toBe('loading')
    act(() => fireEvent.load(tiles()[0]!))
    expect(layer().dataset.state).toBe('ready')
  })

  it('loads nothing in a card narrower than the shot is framed for, and shows it once the card is wide enough', () => {
    let width = 173
    let resized: (() => void) | undefined
    vi.stubGlobal(
      'ResizeObserver',
      class {
        constructor(callback: () => void) {
          resized = callback
        }
        observe() {}
        disconnect() {}
      }
    )
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(() => ({ width, height: 188 }) as DOMRect)
    try {
      const { card, layer, tiles, loadAll, getByText } = renderInCard()
      fireEvent.pointerEnter(card)
      act(() => getByText('LAND').focus())
      expect(tiles()).toHaveLength(0)
      expect(layer().dataset.active).toBeUndefined()
      // the focused card grows past 220px
      width = 300
      act(() => resized?.())
      expect(tiles()).toHaveLength(2)
      loadAll()
      expect(layer().dataset.active).toBe('true')
    } finally {
      vi.unstubAllGlobals()
    }
  })

  it('waits for the tiles mounted again when a card that went narrow grows back', () => {
    let width = 300
    let resized: (() => void) | undefined
    vi.stubGlobal(
      'ResizeObserver',
      class {
        constructor(callback: () => void) {
          resized = callback
        }
        observe() {}
        disconnect() {}
      }
    )
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(() => ({ width, height: 188 }) as DOMRect)
    // bright where the LAND is (tile a) once a has drawn, black where only b2 has
    let aDrawn = true
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({
      drawImage: vi.fn(),
      getImageData: vi.fn(() => ({ data: new Uint8ClampedArray(4 * 64).fill(aDrawn ? 255 : 0) }))
    } as unknown as CanvasRenderingContext2D)
    vi.spyOn(HTMLImageElement.prototype, 'naturalWidth', 'get').mockReturnValue(1024)
    const resize = (to: number) => {
      width = to
      act(() => resized?.())
    }
    const inCard = (tiles: ShopLandAerialShot['tiles']) => (
      <article data-testid="card">
        <a href="/land">LAND</a>
        <ShopLandAerial shot={{ ...shot, tiles }} />
      </article>
    )
    try {
      const { card, layer, tiles, loadAll, rerender } = renderInCard()
      fireEvent.pointerEnter(card)
      loadAll()
      expect(layer().dataset.state).toBe('ready')
      expect(layer().dataset.active).toBe('true')

      // narrow, then the same tiles again: they are new elements, so nothing shows before they answer
      resize(173)
      expect(tiles()).toHaveLength(0)
      resize(300)
      expect(tiles()).toHaveLength(2)
      expect(layer().dataset.state).toBe('loading')
      expect(layer().dataset.active).toBeUndefined()
      loadAll()
      expect(layer().dataset.active).toBe('true')

      // narrow, and b is captured again meanwhile: back at full width, b2 answering first measures nothing
      resize(173)
      rerender(inCard([shot.tiles[0]!, { ...shot.tiles[1]!, url: '/t/b2.jpg' }]))
      resize(300)
      expect(tiles().map((img) => img.getAttribute('src'))).toEqual(['/t/a.jpg', '/t/b2.jpg'])
      aDrawn = false
      act(() => fireEvent.load(tiles()[1]!))
      expect(layer().dataset.state).toBe('loading')
      aDrawn = true
      act(() => fireEvent.load(tiles()[0]!))
      expect(layer().dataset.state).toBe('ready')
      expect(layer().dataset.active).toBe('true')
    } finally {
      vi.unstubAllGlobals()
    }
  })

  it('lets its tiles go once the card is scrolled well out of view, and loads them again on its next hover', () => {
    let seen: ((entries: { isIntersecting: boolean }[]) => void) | undefined
    let margin: string | undefined
    vi.stubGlobal(
      'IntersectionObserver',
      class {
        constructor(callback: (entries: { isIntersecting: boolean }[]) => void, options?: { rootMargin?: string }) {
          seen = callback
          margin = options?.rootMargin
        }
        observe() {}
        disconnect() {}
      }
    )
    try {
      const { card, layer, tiles, loadAll } = renderInCard()
      expect(margin).toBe('400px')
      fireEvent.pointerEnter(card)
      loadAll()
      fireEvent.pointerLeave(card)
      // still near the screen: kept
      act(() => seen?.([{ isIntersecting: true }]))
      expect(tiles()).toHaveLength(2)

      act(() => seen?.([{ isIntersecting: false }]))
      expect(tiles()).toHaveLength(0)
      expect(layer().dataset.active).toBeUndefined()

      // back in view and hovered: the tiles load again before the shot shows
      act(() => seen?.([{ isIntersecting: true }]))
      fireEvent.pointerEnter(card)
      expect(tiles()).toHaveLength(2)
      expect(layer().dataset.state).toBe('loading')
      loadAll()
      expect(layer().dataset.active).toBe('true')
    } finally {
      vi.unstubAllGlobals()
    }
  })

  it('loads the shot again at once for a card that comes back into view still focused, and not for an idle one', () => {
    const seen: ((entries: { isIntersecting: boolean }[]) => void)[] = []
    vi.stubGlobal(
      'IntersectionObserver',
      class {
        constructor(callback: (entries: { isIntersecting: boolean }[]) => void) {
          seen.push(callback)
        }
        observe() {}
        disconnect() {}
      }
    )
    try {
      const focused = renderInCard()
      act(() => focused.getByText('LAND').focus())
      focused.loadAll()
      act(() => seen[0]?.([{ isIntersecting: false }]))
      expect(focused.tiles()).toHaveLength(0)
      // scrolled back with the link still focused: no new focusin comes
      act(() => seen[0]?.([{ isIntersecting: true }]))
      expect(focused.tiles()).toHaveLength(2)
      focused.loadAll()
      expect(focused.layer().dataset.active).toBe('true')
      focused.unmount()

      const idle = renderInCard()
      act(() => seen[1]?.([{ isIntersecting: false }]))
      act(() => seen[1]?.([{ isIntersecting: true }]))
      expect(idle.tiles()).toHaveLength(0)
    } finally {
      vi.unstubAllGlobals()
    }
  })

  it('measures the tiles that load after the shot came back, and hides a capture that now comes out black', () => {
    let seen: ((entries: { isIntersecting: boolean }[]) => void) | undefined
    vi.stubGlobal(
      'IntersectionObserver',
      class {
        constructor(callback: (entries: { isIntersecting: boolean }[]) => void) {
          seen = callback
        }
        observe() {}
        disconnect() {}
      }
    )
    let pixels = { data: new Uint8ClampedArray(4 * 64).fill(255) }
    const read = vi.fn(() => pixels)
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({ drawImage: vi.fn(), getImageData: read } as unknown as CanvasRenderingContext2D)
    vi.spyOn(HTMLImageElement.prototype, 'naturalWidth', 'get').mockReturnValue(1024)
    try {
      const { card, layer, tiles } = renderInCard()
      fireEvent.pointerEnter(card)
      // the light tile loads, the other fails
      act(() => {
        fireEvent.load(tiles()[0]!)
        fireEvent.error(tiles()[1]!)
      })
      expect(layer().dataset.state).toBe('ready')
      act(() => seen?.([{ isIntersecting: false }]))
      fireEvent.pointerLeave(card)

      // back: this time only the black tile loads
      pixels = { data: opaqueBlack() }
      act(() => seen?.([{ isIntersecting: true }]))
      fireEvent.pointerEnter(card)
      const reads = read.mock.calls.length
      act(() => {
        fireEvent.error(tiles()[0]!)
        fireEvent.load(tiles()[1]!)
      })
      expect(read.mock.calls.length).toBeGreaterThan(reads)
      expect(layer().dataset.state).toBe('dark')
      expect(layer().dataset.active).toBeUndefined()
    } finally {
      vi.unstubAllGlobals()
    }
  })
})

describe('ShopLandCard aerial', () => {
  const base = { name: 'Plaza corner', href: '/shop/token/0xland/1', linkLabel: 'Plaza corner, 10,20', network: 'ethereum' as const, image: '/map.png' }

  it('puts the drone shot over the map, and only the photo: BUY is the card\'s, under it (shop-card state=hover)', () => {
    const { getByTestId } = render(<ShopLandCard {...base} sale="500" aerial={shot} />)
    const layer = getByTestId('land-card').querySelector('[data-state]')!
    expect(layer).not.toBeNull()
    expect(layer.textContent).toBe('')
  })

  it('offers BUY on a LAND on sale, a link to its page like the card\'s own, out of the tab order and the accessibility tree', () => {
    const { getByTestId, getByRole } = render(<ShopLandCard {...base} sale="500" aerial={shot} />)
    const buy = getByTestId('land-card-buy')
    expect(buy.tagName).toBe('A')
    expect(buy.textContent).toBe('BUY')
    expect(buy.getAttribute('href')).toBe(base.href)
    expect(buy.getAttribute('tabindex')).toBe('-1')
    expect(buy.getAttribute('aria-hidden')).toBe('true')
    // the card's own link stays the one announced
    expect(getByRole('link', { name: base.linkLabel })).toBeTruthy()
  })

  it('on a LAND for sale and for rent, BUY comes in and the rental badge steps aside while the photo shows', () => {
    const { getByTestId, getByText } = render(<ShopLandCard {...base} sale="500" rent="5" aerial={shot} />)
    const card = getByTestId('land-card')
    const badge = getByText('Listed for rent')
    const layer = card.querySelector('[data-state]')!
    // the stylesheet hides the badge after an active shot layer in the same box (jsdom applies no CSS modules, so the
    // rule is read from the file and its selector matched against the card)
    const css = readFileSync(join(__dirname, 'ShopPropertyCards.module.css'), 'utf8')
    expect(css).toMatch(/span\[data-active\] ~ \.rental \{\s*opacity: 0;\s*\}/)
    expect(badge.parentElement).toBe(layer.parentElement)
    expect(badge.matches('span[data-active] ~ *')).toBe(false)
    fireEvent.pointerEnter(card)
    act(() => card.querySelectorAll('[data-state] img').forEach((img) => fireEvent.load(img)))
    expect(layer.getAttribute('data-active')).toBe('true')
    expect(badge.matches('span[data-active] ~ *')).toBe(true)
    expect(getByTestId('land-card-buy').textContent).toBe('BUY')
    // the pointer leaves: the photo goes and the badge is back
    fireEvent.pointerLeave(card)
    expect(badge.matches('span[data-active] ~ *')).toBe(false)
  })

  it('takes the pin flap away while the photo shows, and brings it back after', () => {
    const { getByTestId } = render(<ShopLandCard {...base} aerial={shot} />)
    const card = getByTestId('land-card')
    const layer = card.querySelector('[data-state]')!
    // the flap is the media box's last child, after the shot layer (ShopCard draws it over the artwork)
    const flap = layer.parentElement!.lastElementChild!
    expect(flap).not.toBe(layer)
    expect(flap.querySelector('svg')).not.toBeNull()
    // jsdom applies no CSS modules: the rule is read from ShopCard's stylesheet and its selector matched against the card
    const css = readFileSync(join(__dirname, '../../components/ShopCard/ShopCard.module.css'), 'utf8')
    expect(css).toMatch(/\[data-covers-flap\] ~ \.flap \{\s*opacity: 0;/)
    expect(flap.matches('[data-covers-flap] ~ *')).toBe(false)
    fireEvent.pointerEnter(card)
    act(() => card.querySelectorAll('[data-state] img').forEach((img) => fireEvent.load(img)))
    expect(layer.getAttribute('data-active')).toBe('true')
    expect(flap.matches('[data-covers-flap] ~ *')).toBe(true)
    fireEvent.pointerLeave(card)
    expect(flap.matches('[data-covers-flap] ~ *')).toBe(false)
  })

  it('offers no BUY on a LAND listed only for rent, nor on one not for sale', () => {
    const rented = render(<ShopLandCard {...base} rent="5" aerial={shot} />)
    expect(rented.getByText('Listed for rent')).toBeTruthy()
    expect(rented.queryByTestId('land-card-buy')).toBeNull()
    rented.unmount()
    expect(render(<ShopLandCard {...base} />).queryByTestId('land-card-buy')).toBeNull()
  })

  it('uses the host\'s link component for BUY, as for the card\'s own link', () => {
    const Link = ({ href, children, ...rest }: React.AnchorHTMLAttributes<HTMLAnchorElement> & { href: string }) => (
      <a href={href} data-router="yes" {...rest}>
        {children}
      </a>
    )
    const { getByTestId } = render(<ShopLandCard {...base} sale="500" linkComponent={Link} />)
    expect(getByTestId('land-card-buy').getAttribute('data-router')).toBe('yes')
  })

  it('has no shot without one', () => {
    const { getByTestId } = render(<ShopLandCard {...base} />)
    expect(getByTestId('land-card').querySelector('[data-state]')).toBeNull()
  })
})

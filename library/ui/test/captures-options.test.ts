import { describe, expect, it } from 'vitest'
import { checkScopes } from '../captures/flow'
import { CAPTURE_VIEWS } from '../captures/views'
import {
  capturePath,
  checkOutputFiles,
  checkViewIds,
  imageSize,
  missingTexts,
  parseCaptureArgs,
  selectViews,
  VIEWPORTS
} from '../captures/options'

const OUT = '/out'

describe('when the capture arguments are read', () => {
  it('should capture every view at both viewports as PNG at twice the pixels, with no backdrop', () => {
    expect(parseCaptureArgs([], OUT)).toEqual({
      views: [],
      viewports: [...VIEWPORTS],
      out: OUT,
      format: 'png',
      quality: 80,
      scale: 2
    })
  })

  it('should read each flag', () => {
    expect(
      parseCaptureArgs(
        [
          '--views',
          'shop/ethereum/,shop/names',
          '--viewports',
          'mobile',
          '--out',
          'here',
          '--format',
          'webp',
          '--quality',
          '90',
          '--scale',
          '1',
          '--backdrop',
          'page.png'
        ],
        OUT
      )
    ).toEqual({
      views: ['shop/ethereum', 'shop/names'],
      viewports: [VIEWPORTS[1]],
      out: 'here',
      format: 'webp',
      quality: 90,
      scale: 1,
      backdrop: 'page.png'
    })
  })

  it.each([
    [['--views'], /--views needs a value/],
    [['--out', '--views', 'a'], /--out needs a value/],
    [['--viewports', 'tablet'], /Unknown viewport tablet/],
    [['--viewports', ','], /--viewports names none/],
    [['--viewports', 'desktop,desktop'], /--viewports names desktop twice/],
    [['--views', ','], /--views names none/],
    [['--format', 'jpeg'], /--format is png or webp/],
    [['--quality', '101'], /--quality/],
    [['--quality', '8.5'], /--quality/],
    [['--quality', ''], /--quality/],
    [['--quality', ' '], /--quality/],
    [['--scale', '4'], /--scale is 1, 2 or 3/],
    [['--wat'], /Unknown argument --wat/]
  ])('should refuse %j', (argv, message) => {
    expect(() => parseCaptureArgs(argv, OUT)).toThrow(message)
  })
})

describe('when views are selected', () => {
  const ids = [
    'shop/ethereum/checking',
    'shop/ethereum/review',
    'shop/ethereum-x/review',
    'shop/names/review'
  ]

  it('should take every view without a prefix', () => {
    expect(selectViews(ids, [])).toEqual(ids)
  })

  it('should match whole segments, in the list order', () => {
    expect(selectViews(ids, ['shop/names', 'shop/ethereum'])).toEqual([
      'shop/ethereum/checking',
      'shop/ethereum/review',
      'shop/names/review'
    ])
    expect(selectViews(ids, ['shop/ethereum/review'])).toEqual(['shop/ethereum/review'])
  })

  it('should refuse a prefix that matches nothing, as a mistyped id would', () => {
    expect(() => selectViews(ids, ['shop/ethereum/reviews'])).toThrow(
      'No capture view matches shop/ethereum/reviews'
    )
    expect(() => selectViews(ids, ['shop/eth'])).toThrow('No capture view matches shop/eth')
  })
})

describe('when the view ids are checked', () => {
  it('should hold every view of the list: well formed and used once', () => {
    expect(CAPTURE_VIEWS.length).toBeGreaterThan(0)
    expect(() => checkViewIds(CAPTURE_VIEWS.map((view) => view.id))).not.toThrow()
    for (const view of CAPTURE_VIEWS) expect(view.title.trim()).not.toBe('')
  })

  it.each([
    'shop/ethereum',
    'Shop/ethereum/review',
    'shop/ethereum/review/',
    'shop//review',
    'shop/ethereum/re view',
    'shop/ethereum/-review'
  ])('should refuse %s', (id) => {
    expect(() => checkViewIds([id])).toThrow('is not <area>/<flow>/<state>')
  })

  it('should take an id of more than three segments', () => {
    expect(() => checkViewIds(['shop/ethereum/review/again'])).not.toThrow()
  })

  it('should refuse an id used twice', () => {
    expect(() => checkViewIds(['shop/ethereum/review', 'shop/ethereum/review'])).toThrow(
      'used twice'
    )
  })
})

describe('when a capture is named', () => {
  it('should go under its viewport, by its id', () => {
    expect(capturePath(VIEWPORTS[1]!, 'shop/ethereum/review', 'webp')).toBe(
      'mobile/shop/ethereum/review.webp'
    )
  })
})

describe('when the images a run writes are checked before any is', () => {
  const view = { id: 'a/b/c/01-view', view: true, steps: [{ id: 'view' }] }
  const flow = { id: 'a/b/c', steps: [{ id: 'view' }, { id: 'next' }] }

  it('should refuse a view and a flow step that write one file, naming both', () => {
    expect(() => checkOutputFiles([view, flow], VIEWPORTS, 'png')).toThrow(
      "Capture images collide: the view a/b/c/01-view and the flow a/b/c's step 1 (view) both write desktop/a/b/c/01-view.png"
    )
  })

  it('should refuse a view and a flow step of one manifest id in different files, naming both', () => {
    const item = { id: 'shop/buy/x/item', view: true, steps: [{ id: 'view' }] }
    const buy = { id: 'shop/buy/x', steps: [{ id: 'item' }, { id: 'pay' }] }
    expect(() => checkOutputFiles([item, buy], VIEWPORTS, 'png')).toThrow(
      "Capture ids collide: the view shop/buy/x/item and the flow shop/buy/x's step 1 (item) are both shop/buy/x/item on desktop"
    )
    expect(() =>
      checkOutputFiles(
        [item, { ...buy, steps: [{ id: 'start' }, { id: 'pay' }] }],
        VIEWPORTS,
        'png'
      )
    ).not.toThrow()
    expect(() => checkOutputFiles([buy], VIEWPORTS, 'png')).not.toThrow()
  })

  it('should take them apart when their files differ: another step, or the view alone', () => {
    expect(() =>
      checkOutputFiles(
        [view, { ...flow, steps: [{ id: 'start' }, { id: 'view' }] }],
        VIEWPORTS,
        'png'
      )
    ).not.toThrow()
    expect(() => checkOutputFiles([view], VIEWPORTS, 'webp')).not.toThrow()
  })
})

describe('when a page is checked for the texts its view shows', () => {
  const page =
    'The network fee went up\n\nYou need more ETH for the new fee.\n\nBUY ETH\nCONFIRM THE NEW FEE'

  it('should find them across lines and capitals, as buttons draw their labels', () => {
    expect(
      missingTexts(page, ['You need more ETH for the new fee. Buy ETH', 'confirm the new fee'])
    ).toEqual([])
  })

  it('should name each one it lacks', () => {
    expect(missingTexts(page, ['Buy ETH', 'Buy MANA', 'fee paid'])).toEqual([
      'Buy MANA',
      'fee paid'
    ])
  })
})

describe('when an image is measured from its bytes', () => {
  const bytes = (...parts: (string | number[])[]) =>
    Uint8Array.from(
      parts.flatMap((part) =>
        typeof part === 'string' ? [...part].map((c) => c.charCodeAt(0)) : part
      )
    )
  const le16 = (n: number) => [n & 0xff, n >> 8]
  const le24 = (n: number) => [n & 0xff, (n >> 8) & 0xff, n >> 16]
  const riff = (chunk: string, body: number[]) =>
    bytes('RIFF', [0, 0, 0, 0], 'WEBP', chunk, [0, 0, 0, 0], body, new Array(16).fill(0))

  it('should read a PNG', () => {
    expect(
      imageSize(
        bytes(
          [0x89],
          'PNG\r\n\x1a\n',
          [0, 0, 0, 13],
          'IHDR',
          [0, 0, 0x0b, 0x40, 0, 0, 0x07, 0x08],
          [8, 6, 0, 0, 0]
        )
      )
    ).toEqual({
      width: 2880,
      height: 1800
    })
  })

  it('should read a lossy WebP', () => {
    // A key frame's tag and start code, then 14-bit width and height.
    expect(
      imageSize(riff('VP8 ', [0, 0, 0, 0x9d, 0x01, 0x2a, ...le16(780), ...le16(1688)]))
    ).toEqual({ width: 780, height: 1688 })
  })

  it('should read a lossless WebP', () => {
    const bits = (780 - 1) | ((1688 - 1) << 14)
    expect(
      imageSize(
        riff('VP8L', [0x2f, bits & 0xff, (bits >> 8) & 0xff, (bits >> 16) & 0xff, bits >>> 24])
      )
    ).toEqual({
      width: 780,
      height: 1688
    })
  })

  it('should read an extended WebP', () => {
    expect(imageSize(riff('VP8X', [0, 0, 0, 0, ...le24(2880 - 1), ...le24(1800 - 1)]))).toEqual({
      width: 2880,
      height: 1800
    })
  })

  it('should refuse anything else', () => {
    expect(() => imageSize(bytes('GIF89a', new Array(40).fill(0)))).toThrow(
      'Not a PNG or WebP image'
    )
  })
})

describe("when a step's checked control names its region by viewport", () => {
  const flow = (within: Record<string, string>) => ({
    id: 'shop/buy/x',
    title: 'Buy',
    steps: [
      { id: 'start', title: 'Start', shows: ['Start'] },
      {
        id: 'pick',
        title: 'Pick',
        act: { click: { role: 'checkbox', name: 'MANA' } },
        shows: ['MANA'],
        checked: { role: 'checkbox', name: 'MANA', within }
      }
    ]
  })

  it('should refuse a viewport it names no region for, before any page is walked', () => {
    expect(() =>
      checkScopes(flow({ desktop: '[data-region="panel"]' }), ['desktop', 'mobile'])
    ).toThrow('Capture flow shop/buy/x: step pick names no scope for mobile')
  })

  it('should take one that names a region for every viewport', () => {
    expect(() =>
      checkScopes(flow({ desktop: '[data-region="panel"]', mobile: '[data-region="bar"]' }), [
        'desktop',
        'mobile'
      ])
    ).not.toThrow()
  })
})

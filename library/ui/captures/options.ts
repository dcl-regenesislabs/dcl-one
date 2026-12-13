// What captures/capture.ts was asked for, read from its arguments, and the manifest it writes. Pure, so tests read it
// without a browser.

export type Viewport = { name: string; width: number; height: number; mobile: boolean }

/** The web at a laptop's size, and a phone. */
export const VIEWPORTS: readonly Viewport[] = [
  { name: 'desktop', width: 1440, height: 900, mobile: false },
  { name: 'mobile', width: 390, height: 844, mobile: true }
]

export type CaptureFormat = 'webp' | 'png'

export type CaptureOptions = {
  /** Prefixes of view ids; empty for every view. */
  views: string[]
  viewports: Viewport[]
  out: string
  /** PNG by default, ready to upload; WebP is smaller. */
  format: CaptureFormat
  /** WebP's quality, 0 to 100. */
  quality: number
  /** Device pixels per CSS pixel. */
  scale: number
  /** An image to draw behind every view, as the page a dialog opens over. */
  backdrop?: string
}

export const USAGE = `pnpm exec tsx captures/capture.ts [--views <prefix,…>] [--viewports desktop,mobile] [--out <dir>] [--format png|webp]
                [--quality <0-100>] [--scale <1-3>] [--backdrop <image>]`

const ID = /^[a-z0-9]+(?:-[a-z0-9]+)*(?:\/[a-z0-9]+(?:-[a-z0-9]+)*){2,}$/

/** Throws when an id is malformed or repeated: each one names a file, and `--views` matches them by prefix. */
export function checkViewIds(ids: readonly string[]): void {
  const seen = new Set<string>()
  for (const id of ids) {
    if (!ID.test(id))
      throw new Error(
        `Capture view id ${JSON.stringify(id)} is not <area>/<flow>/<state> in lowercase words`
      )
    if (seen.has(id)) throw new Error(`Capture view id ${id} is used twice`)
    seen.add(id)
  }
}

export function parseCaptureArgs(argv: readonly string[], defaultOut: string): CaptureOptions {
  const options: CaptureOptions = {
    views: [],
    viewports: [...VIEWPORTS],
    out: defaultOut,
    format: 'png',
    quality: 80,
    scale: 2
  }
  const value = (index: number, flag: string) => {
    const given = argv[index + 1]
    if (given === undefined || given.startsWith('--'))
      throw new Error(`${flag} needs a value\n${USAGE}`)
    return given
  }
  const list = (given: string) =>
    given
      .split(',')
      .map((item) => item.trim())
      .filter(Boolean)
  for (let index = 0; index < argv.length; index++) {
    const flag = argv[index]!
    switch (flag) {
      case '--views':
        options.views = list(value(index++, flag)).map((prefix) => prefix.replace(/\/+$/, ''))
        break
      case '--viewports': {
        const names = list(value(index++, flag))
        options.viewports = names.map((name) => {
          const viewport = VIEWPORTS.find((candidate) => candidate.name === name)
          if (!viewport)
            throw new Error(`Unknown viewport ${name}: ${VIEWPORTS.map((v) => v.name).join(', ')}`)
          return viewport
        })
        if (!options.viewports.length) throw new Error(`--viewports names none\n${USAGE}`)
        break
      }
      case '--out':
        options.out = value(index++, flag)
        break
      case '--format': {
        const format = value(index++, flag)
        if (format !== 'webp' && format !== 'png')
          throw new Error(`--format is png or webp, not ${format}`)
        options.format = format
        break
      }
      case '--quality': {
        const quality = Number(value(index++, flag))
        if (!Number.isInteger(quality) || quality < 0 || quality > 100)
          throw new Error('--quality is a whole number from 0 to 100')
        options.quality = quality
        break
      }
      case '--scale': {
        const scale = Number(value(index++, flag))
        if (![1, 2, 3].includes(scale)) throw new Error('--scale is 1, 2 or 3')
        options.scale = scale
        break
      }
      case '--backdrop':
        options.backdrop = value(index++, flag)
        break
      default:
        throw new Error(`Unknown argument ${flag}\n${USAGE}`)
    }
  }
  return options
}

/** The ids `prefixes` select, in the list's order. A prefix matches whole segments, and one that matches nothing throws. */
export function selectViews(ids: readonly string[], prefixes: readonly string[]): string[] {
  if (!prefixes.length) return [...ids]
  const matches = (id: string, prefix: string) => id === prefix || id.startsWith(`${prefix}/`)
  for (const prefix of prefixes)
    if (!ids.some((id) => matches(id, prefix))) throw new Error(`No capture view matches ${prefix}`)
  return ids.filter((id) => prefixes.some((prefix) => matches(id, prefix)))
}

/** Where a view's capture goes, under the output folder: `<viewport>/<id>.<format>`. */
export function capturePath(viewport: Viewport, id: string, format: CaptureFormat): string {
  return `${viewport.name}/${id}.${format}`
}

/** The texts of `shows` that `text` (a page's rendered text) lacks, compared case-insensitively, whitespace collapsed. */
export function missingTexts(text: string, shows: readonly string[]): string[] {
  const normal = (value: string) => value.replace(/\s+/g, ' ').trim().toLowerCase()
  const page = normal(text)
  return shows.filter((expected) => !page.includes(normal(expected)))
}

/** The pixel size an image's bytes declare: a PNG, or a lossy, lossless or extended WebP. */
export function imageSize(bytes: Uint8Array): { width: number; height: number } {
  const ascii = (start: number, end: number) => String.fromCharCode(...bytes.subarray(start, end))
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  if (bytes.length >= 24 && ascii(1, 4) === 'PNG' && ascii(12, 16) === 'IHDR')
    return { width: view.getUint32(16), height: view.getUint32(20) }
  if (bytes.length >= 30 && ascii(0, 4) === 'RIFF' && ascii(8, 12) === 'WEBP') {
    const chunk = ascii(12, 16)
    const uint24 = (at: number) => view.getUint16(at, true) | (bytes[at + 2]! << 16)
    if (chunk === 'VP8X') return { width: uint24(24) + 1, height: uint24(27) + 1 }
    if (chunk === 'VP8L') {
      const bits = view.getUint32(21, true)
      return { width: (bits & 0x3fff) + 1, height: ((bits >>> 14) & 0x3fff) + 1 }
    }
    if (chunk === 'VP8 ')
      return { width: view.getUint16(26, true) & 0x3fff, height: view.getUint16(28, true) & 0x3fff }
  }
  throw new Error('Not a PNG or WebP image')
}

export type ManifestEntry = {
  id: string
  title: string
  viewport: string
  /** Under the output folder. */
  file: string
  /** The image's pixels, as its bytes declare them. */
  width: number
  height: number
  bytes: number
  /** Of the bytes written. */
  sha256: string
}

export type CaptureManifest = {
  /** The commit the captures were drawn from, with `dirty` when the working tree had changes under library/ui. */
  commit: string
  dirty: boolean
  capturedAt: string
  /** The browser that drew them, as it names itself. */
  browser: string
  format: CaptureFormat
  /** Device pixels per CSS pixel. */
  scale: number
  /** The sha256 of the image drawn behind every view, or null for the page's own background. */
  backdrop: string | null
  captures: ManifestEntry[]
}

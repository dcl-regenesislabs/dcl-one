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
        `Capture view id ${JSON.stringify(id)} is not <area>/<flow>/<state>: three or more segments of lowercase words`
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
        // An empty list would select every view: what a mistyped one must not do.
        if (!options.views.length) throw new Error(`--views names none\n${USAGE}`)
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
        const twice = names.find((name, at) => names.indexOf(name) !== at)
        if (twice) throw new Error(`--viewports names ${twice} twice`)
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
        const given = value(index++, flag)
        const quality = Number(given)
        // Digits only: Number reads an empty or blank value as 0.
        if (!/^\d+$/.test(given) || quality > 100)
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

/** Where a flow's step goes: `<viewport>/<flow id>/<NN>-<step>.<format>`, numbered from 01 in the flow's order. */
export function flowStepPath(
  viewport: Viewport,
  flow: string,
  index: number,
  step: string,
  format: CaptureFormat
): string {
  return `${viewport.name}/${flow}/${String(index + 1).padStart(2, '0')}-${step}.${format}`
}

/** What a run writes its images for: a view (one step), or a flow of steps. */
type Written = { id: string; view?: boolean; steps: readonly { id: string }[] }

/** The file a flow's step (or a view) is written to, under the output folder: the one path the run writes it at. */
export function outputFile(
  viewport: Viewport,
  flow: Written,
  index: number,
  format: CaptureFormat
): string {
  return flow.view
    ? capturePath(viewport, flow.id, format)
    : flowStepPath(viewport, flow.id, index, flow.steps[index]!.id, format)
}

/** The id a flow's step (or a view) has in the manifest: a view's own id, a step's `<flow>/<step>`. */
export function manifestId(flow: Written, index: number): string {
  return flow.view ? flow.id : `${flow.id}/${flow.steps[index]!.id}`
}

/**
 * Throws, before any image is written, when two images of a run would land on one file, or carry one manifest id on one
 * viewport. A view and a flow can name the same path (the view `a/b/c/01-view` and the flow `a/b/c`'s first step
 * `view`), or the same id in different files (the view `a/b/c/view` and that step), which their ids alone do not show.
 */
export function checkOutputFiles(
  flows: readonly Written[],
  viewports: readonly Viewport[],
  format: CaptureFormat
): void {
  const writers = new Map<string, string>()
  const ids = new Map<string, string>()
  for (const viewport of viewports)
    for (const flow of flows)
      for (const [index, step] of flow.steps.entries()) {
        const file = outputFile(viewport, flow, index, format)
        const writer = flow.view
          ? `the view ${flow.id}`
          : `the flow ${flow.id}'s step ${index + 1} (${step.id})`
        const first = writers.get(file)
        if (first)
          throw new Error(`Capture images collide: ${first} and ${writer} both write ${file}`)
        writers.set(file, writer)
        const id = manifestId(flow, index)
        const named = ids.get(`${viewport.name} ${id}`)
        if (named)
          throw new Error(
            `Capture ids collide: ${named} and ${writer} are both ${id} on ${viewport.name}`
          )
        ids.set(`${viewport.name} ${id}`, writer)
      }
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
  /** A flow's step (a view has none): the flow, the step and its place in the flow, from 1. */
  flow?: string
  step?: string
  index?: number
  /** Where the step's action left the app. */
  handoff?: string
  /** On a flow's last step: what the flow did, as its page reported it and the flow declared. */
  effects?: unknown
}

export type CaptureManifest = {
  /** The app captured, when it is not this library's views. */
  target?: string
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

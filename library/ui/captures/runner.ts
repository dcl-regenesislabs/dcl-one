// The capture runner: builds a target's page, walks its flows at each viewport, each step reached through real input
// (captures/flow.ts), and writes the images and a manifest.json to the output folder. A target brings its own build and
// flows: library/ui's views (captures/capture.ts, its command) or another app's, such as Sites' buy flows. It imports no
// target, so an app's own typecheck reads none of library/ui's build tooling through it.
import { execFileSync } from 'node:child_process'
import { createHash, randomUUID } from 'node:crypto'
import { mkdir, mkdtemp, readFile, readdir, rename, rm, writeFile } from 'node:fs/promises'
import { DatabaseSync } from 'node:sqlite'
import { createServer, type Server, type ServerResponse } from 'node:http'
import type { AddressInfo } from 'node:net'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { findBrowser, openSession } from '../figma/review/scripts/capture-browser.mjs'
import { act, stillChecked, whenChecked } from './act'
import { checkFlow, checkScopes, type CaptureFlowInfo, type CaptureStep } from './flow'
import { holdNetwork, type Network } from './network'
import { releaseHarness } from '../test/release-harness'
import {
  checkOutputFiles,
  manifestId,
  checkViewIds,
  imageSize,
  outputFile,
  missingTexts,
  selectViews,
  type CaptureManifest,
  type CaptureOptions,
  type ManifestEntry
} from './options'

/**
 * The tool's own folder inside each output folder: it marks the output folder as the tool's, and holds the lock. It is
 * the first thing a run creates there and is never emptied, so however a run stops, a folder the tool wrote in has it.
 */
const OWN = '.captures'
/**
 * The lock: an SQLite file whose exclusive transaction is a run's hold on the folder, from before it empties it until
 * its manifest is published. The kernel holds it, for paths that name the same file in any way, and drops it when the
 * process ends however it ends, so a run that stopped needs no recovering. Nothing else may open this file: closing
 * any descriptor of a file drops the process's locks on it.
 */
const LOCK = path.join(OWN, 'lock')
const SQLITE_BUSY = 5
/** Written last, once every image is: a folder without it holds a run that stopped. */
const MANIFEST = 'manifest.json'
/** How long one view may take to draw and settle. */
const VIEW_TIMEOUT = 30_000
/** How long a drawn view may take to show its texts (a state some views reach after their first render). */
const SHOWS_TIMEOUT = 5_000

type Session = Awaited<ReturnType<typeof openSession>>

/** How a path of the page's origin is answered: a file, or the page itself. */
export type Served = { file: string } | { html: string } | undefined

/** What the runner captures: a build of an app's page that mounts flows (captures/flow.ts), and how it is served. */
export type CaptureTarget = {
  /** Recorded in the manifest. */
  name: string
  /** Builds the page into `scratch`, an empty folder of its own. */
  build(scratch: string): Promise<void>
  /**
   * The answer for a path of the page's origin, other than /backdrop; undefined is a 404 the flow fails on. A promise is
   * awaited: an answer that takes a while, as a picture that arrives late.
   */
  serve(pathname: string, scratch: string): Served | Promise<Served>
  /** Where the working tree's changes make the captures `dirty`: a folder and the paths under it, for git. */
  stamp: { cwd: string; paths: string[] }
  /** Draws the page with prefers-reduced-motion: what makes a drawn-at-random celebration the same each run. */
  reducedMotion?: boolean
}

// In the page: wait for the fonts and each image the capture draws, one in the window (a lazy one too, made eager so it
// loads now), and fail on one of them with no source, which would draw as broken; one further down is a later step's,
// once it is scrolled to. Then end each animation that ends and stop each one that loops (a spinner) at its start, until
// none is left, and leave a frame for the settled styles to paint. Each is written into its element and dropped, so it
// draws as still content: a paused one keeps a layer of its own, which the browser rasterized at another quality from
// one run to the next.
const SETTLE = `(async () => {
  const within = (promise, label) => Promise.race([promise, new Promise((_, reject) => setTimeout(() => reject(new Error(label)), 10000))])
  await within(document.fonts.ready, 'fonts did not load')
  const drawn = (image) => {
    const box = image.getBoundingClientRect()
    return box.width > 0 && box.height > 0 && box.bottom > 0 && box.right > 0 && box.top < innerHeight && box.left < innerWidth
  }
  const images = [...document.images].filter(drawn)
  const empty = images.find((image) => !image.getAttribute('src') && !image.getAttribute('srcset'))
  if (empty) throw new Error('an image has no source: ' + empty.outerHTML.slice(0, 200))
  for (const image of images) if (image.loading === 'lazy') image.loading = 'eager'
  await within(Promise.all(images.map((image) => image.decode().catch(() => { throw new Error('an image did not decode: ' + (image.currentSrc || image.getAttribute('src'))) }))), 'an image did not decode')
  for (let round = 0; round < 20; round++) {
    const animations = document.getAnimations()
    if (!animations.length) return
    for (const animation of animations) {
      const timing = animation.effect?.getComputedTiming()
      const loops = !timing || timing.endTime === Infinity
      if (loops) {
        animation.pause()
        animation.currentTime = 0
      } else animation.finish()
      // Its state written into the element and the animation dropped: the browser draws it as still content, with no
      // layer of its own that it rasterizes at another quality from one run to the next.
      try {
        if (loops || timing.fill === 'forwards' || timing.fill === 'both') animation.commitStyles()
      } catch {
        // A pseudo-element's animation has no element to write into: dropped, it draws as its own style.
      }
      animation.cancel()
    }
    // One that started meanwhile (a spinner the page drew again) is caught by the next round.
    await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)))
  }
  throw new Error('animations kept starting')
})()`

// In the page: the text of the region a step is read in (the last shown match of `within`), or of the whole page.
const REGION = (within: string | undefined) =>
  within
    ? `([...document.querySelectorAll(${JSON.stringify(within)})].filter((element) => element.getClientRects().length).at(-1)?.innerText ?? '')`
    : 'document.body.innerText'

// In the page: wait, a frame at a time, until it shows every text of `shows`, compared as missingTexts does.
const SHOWN = (shows: readonly string[], within?: string) => `(async (shows) => {
  const normal = (value) => value.replace(/\\s+/g, ' ').trim().toLowerCase()
  const end = Date.now() + ${SHOWS_TIMEOUT}
  do {
    const page = normal(${REGION(within)})
    if (shows.every((text) => page.includes(normal(text)))) return
    await new Promise((resolve) => requestAnimationFrame(resolve))
  } while (Date.now() < end)
})(${JSON.stringify(shows)})`

/**
 * `run`, named for its failure: `<where>: <operation>: <what failed>`, the error it threw kept as the cause. For the steps
 * around a flow that are not its own (listing the flows, sizing a viewport, emptying storage, loading a page), whose own
 * errors name neither the viewport nor the flow.
 */
export async function failingAs<T>(
  where: string,
  operation: string,
  run: () => Promise<T>
): Promise<T> {
  try {
    return await run()
  } catch (error) {
    throw new Error(
      `${where}: ${operation}: ${error instanceof Error ? error.message : String(error)}`,
      {
        cause: error
      }
    )
  }
}

/**
 * Loads `url` in the page. A load the browser could not complete (its error text: a refused connection, an answer it
 * downloads) fails here, where it happened, not later as a page with nothing of the app on it.
 */
async function load(session: Session, url: string): Promise<void> {
  const result = (await session.navigate(url)) as { errorText?: string } | undefined
  if (result?.errorText) throw new Error(`the browser could not load ${url}: ${result.errorText}`)
}

async function evaluate<T>(session: Session, expression: string): Promise<T> {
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

/** `promise`, or a failure naming `label` (read when it fails: what was under way then) once `milliseconds` pass. */
function within<T>(
  promise: Promise<T>,
  milliseconds: number,
  label: string | (() => string)
): Promise<T> {
  let timer: NodeJS.Timeout | undefined
  return Promise.race([
    promise,
    new Promise<never>((_, reject) => {
      timer = setTimeout(() => {
        const named = typeof label === 'string' ? label : label()
        reject(new Error(`${named} took over ${milliseconds / 1000} s`))
      }, milliseconds)
    })
  ]).finally(() => clearTimeout(timer))
}

/**
 * The commit of the target's working tree, and whether its files differ from it: read before anything is built or
 * written, so it describes what the run draws. The output folder is left out when it lies inside the tree: the images a
 * run writes are not a change to what it draws. Its path is taken literally, so a folder named with a pattern's
 * characters hides no other file, and it is inside only when its first segment is not `..` itself.
 */
export function stamp(
  { cwd, paths }: CaptureTarget['stamp'],
  out: string
): { commit: string; dirty: boolean } {
  const git = (...args: string[]) => execFileSync('git', args, { cwd, encoding: 'utf8' }).trim()
  const inside = path.relative(cwd, path.resolve(out))
  const contained =
    inside !== '' &&
    inside !== '..' &&
    !inside.startsWith(`..${path.sep}`) &&
    !path.isAbsolute(inside)
  const own = contained ? [`:(exclude,literal)${inside.split(path.sep).join('/')}`] : []
  return {
    commit: git('rev-parse', 'HEAD'),
    dirty: git('status', '--porcelain', '--', ...paths, ...own).length > 0
  }
}

const sha256 = (bytes: Uint8Array) => createHash('sha256').update(bytes).digest('hex')

/**
 * Takes `out` for this run, then empties it: a new or empty folder, or one the tool wrote in before. Any other folder
 * is refused untouched, so a mistyped --out never deletes someone's files; so is one another run is writing. Returns
 * the release.
 */
export async function prepareOut(
  out: string,
  {
    onRemove
  }: {
    /** Awaited after each entry is removed: what a test stops an emptying with. */
    onRemove?: (entry: string) => Promise<void> | void
  } = {}
): Promise<() => void> {
  const entries = await readdir(out).catch((error: NodeJS.ErrnoException): string[] => {
    if (error.code === 'ENOENT') return []
    throw error
  })
  if (entries.length && !entries.includes(OWN))
    throw new Error(
      `${out} is not empty and the capture tool did not write it; give --out a new folder`
    )
  await mkdir(path.join(out, OWN), { recursive: true })
  const lock = new DatabaseSync(path.join(out, LOCK), { timeout: 0 })
  try {
    lock.exec('BEGIN EXCLUSIVE')
  } catch (error) {
    lock.close()
    if ((error as { errcode?: number }).errcode === SQLITE_BUSY)
      throw new Error(
        `Another capture run is writing ${out}; wait for it to finish, or give --out another folder`,
        {
          cause: error
        }
      )
    throw error
  }
  const release = () => {
    if (lock.isOpen) lock.close()
  }
  try {
    // The manifest first: from then until the next one is published, the folder names no image it may have lost.
    const entries = (await readdir(out)).filter((entry) => entry !== OWN)
    entries.sort((a, b) => Number(b === MANIFEST) - Number(a === MANIFEST))
    for (const entry of entries) {
      await rm(path.join(out, entry), { recursive: true, force: true })
      await onRemove?.(entry)
    }
  } catch (error) {
    release()
    throw error
  }
  return release
}

const TYPES: Record<string, string> = {
  '.js': 'text/javascript',
  '.mjs': 'text/javascript',
  '.css': 'text/css',
  '.html': 'text/html',
  '.json': 'application/json',
  '.webp': 'image/webp',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.svg': 'image/svg+xml',
  '.woff2': 'font/woff2',
  '.wasm': 'application/wasm'
}

/** Serves the target's build and the backdrop; records each path it could not answer. */
async function serve(
  target: CaptureTarget,
  scratch: string,
  backdrop: Buffer | undefined,
  missing: string[]
): Promise<Server> {
  const notFound = (pathname: string, response: ServerResponse) => {
    missing.push(pathname)
    response.writeHead(404).end()
  }
  const server = createServer((request, response) => {
    const pathname = new URL(request.url ?? '/', 'http://localhost').pathname
    if (pathname === '/backdrop' && backdrop) {
      response.writeHead(200, { 'content-type': 'application/octet-stream' }).end(backdrop)
      return
    }
    if (pathname === '/favicon.ico') {
      response.writeHead(204).end()
      return
    }
    const answer = async () => {
      const served = await target.serve(pathname, scratch)
      if (!served) return notFound(pathname, response)
      if ('html' in served) {
        response.writeHead(200, { 'content-type': 'text/html' }).end(served.html)
        return
      }
      const bytes = await readFile(served.file)
      response
        .writeHead(200, {
          'content-type': TYPES[path.extname(served.file)] ?? 'application/octet-stream'
        })
        .end(bytes)
    }
    answer().catch(() => notFound(pathname, response))
  })
  await new Promise<void>((resolve, reject) => {
    server.once('error', reject)
    server.listen({ port: 0, host: '127.0.0.1' }, () => resolve())
  })
  return server
}

type Marks = {
  runtime: number
  console: number
  requests: number
  missing: number
  refused: number
  unanswered: number
}

/**
 * What went wrong since `since`: a capture of a page that threw, or had a request fail or refused, is not the screen.
 * `left` is where the flow handed off so far, whose own requests are no failure; with `requests: false`, the page's
 * failed requests are left out, as when its closing cancels them. A refusal counts from any window of the page's: one
 * it opened reports its failed requests to no session of the runner's.
 */
function problems(
  session: Session,
  network: Network,
  missing: readonly string[],
  since: Marks,
  { left = [], requests = true }: { left?: readonly string[]; requests?: boolean } = {}
): string[] {
  return [
    ...session.runtimeErrors.slice(since.runtime).map((error) => `runtime error: ${error}`),
    ...session.consoleErrors.slice(since.console).map((error) => `console error: ${error}`),
    ...(requests
      ? session.requestFailures
          .slice(since.requests)
          // The page going where the flow hands off is no failure: the network answered it with no content.
          .filter((failure) => !left.some((handoff) => failure.url?.startsWith(handoff)))
          .map((failure) => `request failed: ${failure.url ?? ''} ${failure.error}`)
      : []),
    ...missing.slice(since.missing).map((pathname) => `not found: ${pathname}`),
    ...network.refused.slice(since.refused).map((request) => `refused: ${request.url}`),
    ...network.failures.slice(since.unanswered).map((failure) => `could not answer: ${failure}`)
  ]
}

/**
 * Where `step` went that it should not have, of the handoffs `left` so far: anywhere, for a step that does not hand off;
 * anywhere but its own, for one that does.
 */
function leaving(step: CaptureStep, left: readonly string[]): string[] {
  if (!step.handoff) return left.map((handoff) => `left the app for ${handoff}`)
  return [...new Set(left)]
    .filter((handoff) => handoff !== step.handoff)
    .map((handoff) => `handed off to ${handoff}, not ${step.handoff}`)
}

/** The same JSON whatever order its keys were written in. */
function canonical(value: unknown): string {
  return JSON.stringify(value, (_key, inner: unknown) =>
    inner && typeof inner === 'object' && !Array.isArray(inner)
      ? Object.fromEntries(Object.entries(inner).sort(([a], [b]) => a.localeCompare(b)))
      : inner
  )
}

const HANDOFF_POLL = 50

/**
 * Chrome's own launch flags for pixels that repeat. Partial raster redraws only the part of a tile that changed, and its
 * edges then come out antialiased differently from a whole tile's (a round clip by a few levels); checker imaging draws
 * a large image on its own later, so a scaled picture's tiles land differently from run to run. GPU rasterization drew
 * the Shop's gradient background a level apart here and there from one run to the next, on every step of a flow alike, so
 * the page is rasterized in software, as on a machine with no GPU. Each was seen to change the same commit's captures
 * between runs. With all three off, eight runs of a Polygon and an Ethereum buy flow at both viewports matched, as did
 * three of C1's views at scale 2; with GPU rasterization on, the eight came out three ways.
 */
const REPEATABLE_RASTER = [
  '--disable-partial-raster',
  '--disable-checker-imaging',
  '--disable-gpu-rasterization'
]

/** How a run is made, beyond its options: what it captures, and what a test hooks into it. */
export type CaptureRun = {
  /** What to build and capture. */
  target: CaptureTarget
  log?: (line: string) => void
  /** Added to the page's address: what a test tells its page with. */
  search?: string
  /** The working tree the manifest describes: the target's, unless a test names a repository of its own. */
  tree?: string
  /** Awaited after each image is written, before the next: what a test holds a run with. */
  onCapture?: (capture: ManifestEntry) => Promise<void> | void
}

export async function capture(
  options: CaptureOptions,
  { log = console.log, target, search = '', tree, onCapture }: CaptureRun
): Promise<CaptureManifest> {
  // First: a run that cannot say which tree it draws stops before it builds anything or empties a folder.
  const { commit, dirty } = stamp(tree ? { cwd: tree, paths: ['.'] } : target.stamp, options.out)
  const backdrop = options.backdrop ? await readFile(options.backdrop) : undefined
  // Its own temporary folder: a build empties the folder it builds into.
  const scratch = await mkdtemp(path.join(tmpdir(), 'ui-captures-'))
  const missing: string[] = []
  let server: Server | undefined
  let session: Session | undefined
  let network: Network | undefined
  let release: (() => void) | undefined
  // Every release is attempted, and what failed is returned.
  const cleanUp = async () => {
    const failures: unknown[] = []
    try {
      release?.()
    } catch (error) {
      failures.push(error)
    }
    await network?.close().catch((error: unknown) => failures.push(error))
    await releaseHarness({ session, server, scratch }).catch((error: unknown) =>
      failures.push(error)
    )
    return failures
  }
  let manifest: CaptureManifest
  try {
    await target.build(scratch)
    server = await serve(target, scratch, backdrop, missing)
    const origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`
    const query = [backdrop ? 'backdrop' : '', search.replace(/^\?/, '')].filter(Boolean).join('&')
    const address = `${origin}/${query ? `?${query}` : ''}`
    // Chrome's default new-tab page can still request scripts while its tab is closing.
    // Start it blank so browser-wide interception sees only traffic from the capture.
    session = await openSession(await findBrowser(), {
      args: [...REPEATABLE_RASTER, 'about:blank']
    })
    const opened = session
    // Read synchronously: the network's lists are read once it is held, before the first page loads.
    const marks = (): Marks => ({
      runtime: opened.runtimeErrors.length,
      console: opened.consoleErrors.length,
      requests: opened.requestFailures.length,
      missing: missing.length,
      refused: network?.refused.length ?? 0,
      unanswered: network?.failures.length ?? 0
    })
    const { product: browser } = (await opened.send('Browser.getVersion')) as { product: string }
    const { targetInfo } = (await opened.send('Target.getTargetInfo')) as {
      targetInfo: { targetId: string }
    }
    if (!opened.browserSocketUrl) throw new Error('The capture browser named no socket of its own')
    // Before the page loads: no HTTP(S) request it or a window it opens makes leaves this machine (WebSockets are not
    // held).
    network = await holdNetwork(opened.browserSocketUrl, origin, targetInfo.targetId)
    const held = network
    await opened.send('DOM.enable')
    await opened.send('Accessibility.enable')
    if (target.reducedMotion)
      await opened.send('Emulation.setEmulatedMedia', {
        features: [{ name: 'prefers-reduced-motion', value: 'reduce' }]
      })

    // The page the flows are listed on is a page like a flow's: what it does is checked, and it is closed the same way.
    const listing = marks()
    const LIST = "the flows' list"
    await failingAs(LIST, 'loading the page that lists them', () => load(opened, address))
    const flows = await failingAs(LIST, 'reading them (captureFlows)', () =>
      evaluate<CaptureFlowInfo[]>(opened, 'window.captureFlows()')
    )
    checkViewIds(flows.map((flow) => flow.id))
    for (const flow of flows) checkFlow(flow)
    const selected = selectViews(
      flows.map((flow) => flow.id),
      options.views
    )
    for (const id of selected)
      checkScopes(
        flows.find((flow) => flow.id === id)!,
        options.viewports.map((viewport) => viewport.name)
      )
    checkOutputFiles(
      selected.map((id) => flows.find((flow) => flow.id === id)!),
      options.viewports,
      options.format
    )

    /**
     * Closes the live page before anything changes for the next one, so nothing it still does reaches it: its windows are
     * closed and awaited, it goes to about:blank, and every request it left paused is answered. What it did since `since`
     * (taken at its last check) fails `where`: an error, a request refused, failed or not answered, a path not found, a
     * handoff by either channel. The requests its own closing cancels are no failure, nor are those of where it handed
     * off (`left`, its flow's handoffs so far). Returns the marks the next page's first step starts from, so nothing
     * falls between the two.
     */
    const closePage = async (
      where: string,
      since: Marks,
      handoffs: () => Promise<string[]>,
      left: readonly string[] = []
    ) => {
      // Its windows first: closing one runs the page's own code (a window's pagehide listener), which may hand off.
      await within(held.closePopups(), VIEW_TIMEOUT, 'closing the windows it opened')
      // Then its channel, while the page is still live: its own goes with it.
      const strays = await handoffs()
      const live = problems(opened, held, missing, since, { left: [...left, ...strays] })
      const closing = marks()
      await opened.navigate('about:blank')
      await within(held.settled(), VIEW_TIMEOUT, 'answering the requests it left')
      strays.push(...held.takeHandoffs())
      const found = [
        ...live,
        ...problems(opened, held, missing, closing, { requests: false }),
        ...[...new Set(strays)].map((handoff) => `left the app for ${handoff}`)
      ]
      if (found.length) throw new Error(`${where}: as its page was closed:\n${found.join('\n')}`)
      return marks()
    }
    // Carried from one check to the next: every event is one check's.
    let since = await closePage("the flows' list", listing, async () => [
      ...held.takeHandoffs(),
      ...(await evaluate<string[]>(opened, 'window.captureHandoffs?.() ?? []'))
    ])
    release = await prepareOut(options.out)

    const captures: ManifestEntry[] = []
    // Whether touch input is on: the browser's, so it outlives a viewport, and a desktop after a phone turns it off
    // (left on, the desktop's pages would match hover: none and pointer: coarse, and draw as a phone's).
    let touch = false
    for (const viewport of options.viewports) {
      await failingAs(viewport.name, 'sizing the window', () =>
        opened.send('Emulation.setDeviceMetricsOverride', {
          width: viewport.width,
          height: viewport.height,
          deviceScaleFactor: options.scale,
          mobile: viewport.mobile
        })
      )
      // Scrollbars take no room and draw nothing, on every platform: Linux's take 15px of a page taller than the window
      // and macOS's take none, so the same tree lays out alike wherever it runs.
      await failingAs(viewport.name, 'hiding the scrollbars', () =>
        opened.send('Emulation.setScrollbarsHidden', { hidden: true })
      )
      for (const id of selected) {
        const flow = flows.find((candidate) => candidate.id === id)!
        // A phone's flow is tapped; a view takes no input, and draws as C1 did.
        const tapped = viewport.mobile && !flow.view
        const setUp = `${viewport.name} ${id}`
        if (tapped !== touch) {
          await failingAs(
            setUp,
            tapped ? 'turning touch input on' : 'turning touch input off',
            () =>
              opened.send('Emulation.setTouchEmulationEnabled', {
                enabled: tapped,
                maxTouchPoints: 5
              })
          )
          touch = tapped
        }
        // A fresh page per flow: nothing one flow leaves behind (focus, a portal, a timer) reaches the next. Storage
        // outlives a navigation on the same origin, so it is emptied first, once the last page is closed and can write
        // no more: a purchase one flow left pending is not the next one's.
        await failingAs(setUp, "emptying the origin's storage before its page loads", () =>
          opened.send('Storage.clearDataForOrigin', {
            origin: new URL(address).origin,
            storageTypes: 'all'
          })
        )
        held.answer(flow.answers ?? [])
        // What goes wrong as the page loads is its first step's: `since` is carried from the last page's closing.
        await failingAs(setUp, 'loading its page', () => load(opened, address))
        // A tap leaves the browser's highlight over what was tapped for a moment after it: the browser's, not the app's,
        // and caught or missed by the timing of the capture. It is inherited, so the page's root turns it off.
        if (touch)
          await failingAs(setUp, 'turning off the tap highlight', () =>
            evaluate(
              opened,
              `document.documentElement.style.webkitTapHighlightColor = 'transparent'`
            )
          )
        // A handoff as the page loads is kept: its first step's.
        let calledBack = 0
        const handoffs = async () => {
          const called = await evaluate<string[]>(opened, 'window.captureHandoffs?.() ?? []')
          const fresh = called.slice(calledBack)
          calledBack = called.length
          return [...held.takeHandoffs(), ...fresh]
        }
        const left: string[] = []
        let where = ''
        for (const [index, step] of flow.steps.entries()) {
          where = flow.view
            ? `${viewport.name} ${id}`
            : `${viewport.name} ${id} step ${index + 1} (${step.id})`
          const found: string[] = []
          // What the step was doing, for a step that runs out of time.
          let doing = 'mounting the flow'
          try {
            await within(
              (async () => {
                if (index === 0)
                  await evaluate(opened, `window.captureMount(${JSON.stringify(id)})`)
                doing = 'acting'
                if (step.act)
                  await act(opened, step.act, {
                    touch,
                    timeout: SHOWS_TIMEOUT,
                    viewport: viewport.name
                  })
                doing = 'waiting for the handoff'
                if (step.handoff) {
                  const end = Date.now() + SHOWS_TIMEOUT
                  while (!left.length && Date.now() < end) {
                    left.push(...(await handoffs()))
                    if (!left.length)
                      await new Promise((resolve) => setTimeout(resolve, HANDOFF_POLL))
                  }
                  if (!left.length) throw new Error(`did not hand off to ${step.handoff}`)
                }
                doing = 'waiting for its texts'
                await evaluate(opened, SHOWN(step.shows, step.within))
                doing = 'waiting for its checked control'
                if (step.checked)
                  await whenChecked(opened, step.checked, {
                    timeout: SHOWS_TIMEOUT,
                    viewport: viewport.name
                  })
                doing = 'settling'
                await evaluate(opened, SETTLE)
              })(),
              VIEW_TIMEOUT,
              () => `drawing and settling (${doing})`
            )
          } catch (error) {
            // With what the page reported meanwhile: a picture it could not find is why one did not decode.
            throw new Error(
              [
                `${where}: ${error instanceof Error ? error.message : String(error)}`,
                ...problems(opened, held, missing, since, { left })
              ].join('\n'),
              { cause: error }
            )
          }
          left.push(...(await handoffs()))
          const page = await evaluate<{ width: number; text: string }>(
            opened,
            `({ width: document.documentElement.clientWidth, text: ${REGION(step.within)} })`
          )
          found.push(...problems(opened, held, missing, since, { left }), ...leaving(step, left))
          if (page.width !== viewport.width)
            found.push(`laid out ${page.width} px wide, not ${viewport.width}`)
          for (const text of missingTexts(page.text, step.shows))
            found.push(`does not show ${JSON.stringify(text)}`)
          // Read again just before the frame: the settled page is the one captured.
          if (step.checked) {
            const control = step.checked
            const unchecked = await within(
              stillChecked(opened, control, { viewport: viewport.name }),
              VIEW_TIMEOUT,
              'reading its checked control again'
            )
            if (unchecked) found.push(unchecked)
          }
          if (found.length) throw new Error(`${where}:\n${found.join('\n')}`)

          const shot = (await opened.send('Page.captureScreenshot', {
            format: options.format,
            ...(options.format === 'webp' ? { quality: options.quality } : {})
          })) as { data: string }
          const last = index === flow.steps.length - 1 && flow.effects !== undefined
          const did = last
            ? await evaluate<unknown>(opened, 'window.captureEffects?.() ?? null')
            : undefined
          if (last && canonical(did) !== canonical(flow.effects))
            throw new Error(
              `${where}: the flow did ${canonical(did)}, not ${canonical(flow.effects)}`
            )
          // The image is taken only if nothing went wrong, and the app went nowhere else, while it was captured or the
          // effects were read.
          left.push(...(await handoffs()))
          const during = [
            ...problems(opened, held, missing, since, { left }),
            ...leaving(step, left)
          ]
          if (during.length)
            throw new Error(`${where}: while it was captured:\n${during.join('\n')}`)
          // At once, with nothing awaited since the check: what goes wrong from here on (the image written, onCapture, the
          // log, a released gate) is the next check's.
          since = marks()
          const file = outputFile(viewport, flow, index, options.format)
          const destination = path.join(options.out, file)
          await mkdir(path.dirname(destination), { recursive: true })
          await writeFile(destination, Buffer.from(shot.data, 'base64'))
          const written = await readFile(destination)
          const entry: ManifestEntry = {
            id: manifestId(flow, index),
            title: flow.view ? flow.title : `${flow.title}: ${step.title}`,
            viewport: viewport.name,
            file,
            ...imageSize(written),
            bytes: written.length,
            sha256: sha256(written),
            ...(flow.view ? {} : { flow: id, step: step.id, index: index + 1 }),
            ...(step.handoff ? { handoff: step.handoff } : {}),
            ...(last ? { effects: did } : {})
          }
          captures.push(entry)
          await onCapture?.(entry)
          log(flow.view ? where : `${viewport.name} ${file.slice(viewport.name.length + 1)}`)
          if (step.release) {
            await evaluate(opened, `window.captureRelease(${JSON.stringify(step.release)})`)
            left.push(...(await handoffs()))
            const late = [
              ...problems(opened, held, missing, since, { left }),
              ...leaving(step, left)
            ]
            if (late.length)
              throw new Error(`${where}: as it released ${step.release}:\n${late.join('\n')}`)
            since = marks()
          }
        }
        // The last step has no next one to answer for what happened once it was captured: it is checked here, while
        // its page is live.
        const lastStep = flow.steps.at(-1)!
        left.push(...(await handoffs()))
        const after = [
          ...problems(opened, held, missing, since, { left }),
          ...leaving(lastStep, left)
        ]
        if (after.length) throw new Error(`${where}: after it was captured:\n${after.join('\n')}`)
        since = await closePage(`${viewport.name} ${id}`, marks(), handoffs, left)
      }
    }
    manifest = {
      ...(target.name === 'ui' ? {} : { target: target.name }),
      commit,
      dirty,
      capturedAt: new Date().toISOString(),
      browser,
      format: options.format,
      scale: options.scale,
      backdrop: backdrop ? sha256(backdrop) : null,
      captures
    }
    // Last, once every selected image is written, and whole: written aside, then renamed into place. A folder
    // without it holds an unfinished run.
    const pending = path.join(options.out, `.manifest.${randomUUID()}.json`)
    await writeFile(pending, `${JSON.stringify(manifest, null, 2)}\n`)
    await rename(pending, path.join(options.out, MANIFEST))
  } catch (error) {
    // A run that failed keeps its own error; what failed in cleaning up after it is logged.
    for (const failure of await cleanUp())
      log(
        `Cleaning up after the failed run failed too: ${failure instanceof Error ? failure.message : String(failure)}`
      )
    throw error
  }
  // A run that did not fail fails with the first thing that failed in cleaning up after it.
  const failures = await cleanUp()
  if (failures.length) throw failures[0]
  return manifest
}

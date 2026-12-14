// captures/capture.ts (`pnpm exec tsx captures/capture.ts`): photographs every view of captures/views.tsx, at each viewport, from a production build of this
// commit, and writes the images and a manifest.json to captures/out (or --out). See the README's "Screen captures".
// The runner (captures/runner.ts) walks flows: a view is a flow of one step. This is library/ui's target for it, and the
// command; another app brings its own target to the runner, as Sites' buy flows do.
import { existsSync } from 'node:fs'
import path from 'node:path'
import { pathToFileURL } from 'node:url'
import { buildFixture } from '../test/fixture-build'
import { parseCaptureArgs, type CaptureManifest, type CaptureOptions } from './options'
import { capture as runCapture, type CaptureRun, type CaptureTarget } from './runner'

export { prepareOut, stamp, type CaptureRun, type CaptureTarget, type Served } from './runner'

const ROOT = path.resolve(import.meta.dirname, '..')
const ENTRY = 'captures/entry.tsx'
/** The pictures views show, served at /assets/<name>: the gallery's, whose NOTICE gives their sources. */
const ASSETS = path.join(ROOT, 'gallery', 'src', 'examples', 'assets')

// The stylesheet is linked only when the build wrote one: a page that imports no styles has none to load.
const uiPage = (styled: boolean) =>
  `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">${styled ? '<link rel="stylesheet" href="/fixture.css">' : ''}<div id="root"></div><script type="module" src="/fixture.js"></script>`

/** C1's views, from `entry` (a page under library/ui that mounts the capture page, as captures/entry.tsx does). */
export function uiTarget(entry: string = ENTRY): CaptureTarget {
  return {
    name: 'ui',
    build: (scratch) => buildFixture(entry, scratch),
    serve: (pathname, scratch) => {
      if (pathname === '/') return { html: uiPage(existsSync(path.join(scratch, 'fixture.css'))) }
      const asset = /^\/assets\/([a-z0-9-]+\.webp)$/.exec(pathname)?.[1]
      if (asset) return { file: path.join(ASSETS, asset) }
      if (pathname === '/fixture.js' || pathname === '/fixture.css')
        return { file: path.join(scratch, pathname.slice(1)) }
      return undefined
    },
    stamp: { cwd: ROOT, paths: ['.'] }
  }
}

/** A run of the runner, C1's views from `entry` unless given another target. */
export function capture(
  options: CaptureOptions,
  {
    entry = ENTRY,
    target = uiTarget(entry),
    ...rest
  }: Omit<CaptureRun, 'target'> & {
    /** The page to build, under library/ui: one that mounts the capture page, as captures/entry.tsx does. */
    entry?: string
    /** What to build and capture: C1's views from `entry` unless given. */
    target?: CaptureTarget
  } = {}
): Promise<CaptureManifest> {
  return runCapture(options, { ...rest, target })
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const options = parseCaptureArgs(process.argv.slice(2), path.join(ROOT, 'captures', 'out'))
    options.out = path.resolve(options.out)
    const manifest = await capture(options)
    console.log(
      `${manifest.captures.length} captures of ${manifest.commit.slice(0, 10)}${manifest.dirty ? ' (with local changes)' : ''} in ${options.out}`
    )
  } catch (error) {
    console.error(error instanceof Error ? error.message : error)
    process.exitCode = 1
  }
}

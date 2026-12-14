// captures/capture.ts walking flows (test/consumer/captures-flows.tsx): real input reaches each step, the network is
// held, and a flow that breaks a rule is refused with what it broke.
import { mkdtemp, rm, stat } from 'node:fs/promises'
import { createServer } from 'node:http'
import type { AddressInfo } from 'node:net'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { afterAll, beforeAll, describe, expect, it } from 'vitest'
import { capture, uiTarget, type CaptureTarget } from '../captures/capture'
import { parseCaptureArgs, type ManifestEntry } from '../captures/options'
import { HARNESS_START_TIMEOUT } from './harness-timeout'

let scratch: string
beforeAll(async () => {
  scratch = await mkdtemp(path.join(tmpdir(), 'captures-flows-test-'))
})
afterAll(() => rm(scratch, { recursive: true, force: true }))

const quiet = () => undefined
const ENTRY = 'test/consumer/captures-flows.tsx'
const pages = uiTarget(ENTRY)
/** The flows' pages, with a picture that arrives a second and a half after it is asked for. */
const LATE_PICTURE = path.resolve('gallery/src/examples/assets/career-mondays.webp')

/**
 * The gap a page waits on (test/consumer/captures-flows.tsx's Gap): its request is held until the test opens it, and
 * the page says when it did what it does there.
 */
function newGap() {
  let open!: () => void
  let did!: () => void
  const held = new Promise<void>((resolve) => (open = resolve))
  const done = new Promise<void>((resolve) => (did = resolve))
  return { held, open, done, did }
}
let gap = newGap()
/** Opens the gap as the flow's first step is handed on, and waits for the page to have done its part in it. */
const inTheGap = async (entry: ManifestEntry) => {
  if (entry.step !== 'start') return
  gap.open()
  await gap.done
}
/** The pings of the window a flow opens (test/flow/popup-alive), which stops only once it is closed. */
let pings = 0
const POPUP = `<script>opener.postMessage('alive', '*'); setInterval(() => fetch('/popup/alive'), 50)</script>`

/** The request for the page (`/`) that is answered as a download, by its count in the run: the browser loads nothing. */
let downloadedLoad: number | undefined
let loads = 0
const DOWNLOAD = path.resolve('README.md')

const target: CaptureTarget = {
  ...pages,
  serve: (pathname, scratch) => {
    if (pathname === '/' && ++loads === downloadedLoad) return { file: DOWNLOAD }
    if (pathname === '/late/picture.webp')
      return new Promise((resolve) => setTimeout(() => resolve({ file: LATE_PICTURE }), 1500))
    if (pathname === '/gap/hold') return gap.held.then(() => ({ html: '' }))
    if (pathname === '/gap/done') {
      gap.did()
      return { html: '' }
    }
    if (pathname === '/popup/page') return { html: POPUP }
    if (pathname === '/popup/alive') {
      pings++
      return { html: '' }
    }
    return pages.serve(pathname, scratch)
  }
}
const run = (
  flows: string,
  {
    viewports = 'desktop',
    search = '',
    out = 'out',
    onCapture
  }: {
    viewports?: string
    search?: string
    out?: string
    onCapture?: (entry: ManifestEntry) => Promise<void> | void
  } = {}
) =>
  capture(
    parseCaptureArgs(
      ['--scale', '1', '--viewports', viewports, '--views', flows],
      path.join(scratch, out)
    ),
    { log: quiet, target, search, onCapture }
  )
const refuses = async (flows: string, message: string, options: Parameters<typeof run>[1] = {}) => {
  await expect(run(flows, { out: 'failing', ...options })).rejects.toThrow(message)
  await expect(stat(path.join(scratch, 'failing', 'manifest.json'))).rejects.toThrow()
}

describe('when a flow keeps the rules', () => {
  it(
    'should walk each step by click, tap, typing, a key, an answer, a released gate and a handoff, at each viewport',
    async () => {
      const manifest = await run('test/flow/walk,test/flow/host,test/flow/fresh', {
        viewports: 'desktop,mobile'
      })
      const walk = manifest.captures.filter((entry) => entry.flow === 'test/flow/walk')
      expect(walk.map((entry) => `${entry.viewport} ${entry.file}`)).toEqual(
        ['desktop', 'mobile'].flatMap((viewport) =>
          [
            '01-start',
            '02-typed',
            '03-answered',
            '04-waiting',
            '05-confirmed',
            '06-escaped',
            '07-left'
          ].map((step) => `${viewport} ${viewport}/test/flow/walk/${step}.png`)
        )
      )
      const last = walk.filter((entry) => entry.step === 'left')
      expect(last.map((entry) => [entry.handoff, entry.effects])).toEqual(
        Array(2).fill([
          'https://docs.example.com/guide',
          { typed: 'Ada', answered: 7, confirmed: true, escaped: true }
        ])
      )
      expect(
        manifest.captures
          .filter((entry) => entry.flow === 'test/flow/host')
          .map((entry) => entry.handoff ?? null)
      ).toEqual([null, 'host:sign-in', null, 'host:sign-in'])
    },
    HARNESS_START_TIMEOUT * 3
  )

  it(
    'should take a window the page opens as a handoff, without loading it',
    async () => {
      const manifest = await run('test/flow/popup')
      expect(manifest.captures.map((entry) => entry.handoff ?? null)).toEqual([
        null,
        'https://docs.example.com/guide'
      ])
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    'should tap on a phone and click on a desktop',
    async () => {
      expect((await run('test/flow/tapped', { viewports: 'mobile' })).captures).toHaveLength(2)
      expect((await run('test/flow/clicked')).captures).toHaveLength(2)
    },
    HARNESS_START_TIMEOUT * 3
  )

  it(
    'should press the target in the region the flow names for the viewport, of two shown',
    async () => {
      expect((await run('test/flow/surface-desktop')).captures).toHaveLength(2)
      expect(
        (await run('test/flow/surface-mobile', { viewports: 'mobile' })).captures
      ).toHaveLength(2)
      // The desktop's flow on a phone presses the bar's.
      await expect(
        run('test/flow/surface-desktop', { viewports: 'mobile', out: 'failing' })
      ).rejects.toThrow('the flow did {"from":"bar"}, not {"from":"panel"}')
    },
    HARNESS_START_TIMEOUT * 3
  )

  it(
    'should wait for a picture far below the window only once a step scrolls to it, and draw it as it arrives late',
    async () => {
      const shots = async (kind: string) =>
        (await run(`test/flow/far-${kind}`, { out: kind })).captures.map((entry) => entry.sha256)
      const [readyPicture, shownPicture] = await shots('picture')
      const [readyBlank, shownBlank] = await shots('blank')
      // At first the picture is outside the window, so the page draws as one with none; scrolled to, it is drawn.
      expect(readyPicture).toBe(readyBlank)
      expect(shownPicture).not.toBe(shownBlank)
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    'should answer with no body as an empty one, and keep null, false and 0 as the bodies they are',
    async () => {
      expect((await run('test/flow/empty')).captures).toHaveLength(2)
      expect((await run('test/flow/falsy')).captures).toHaveLength(2)
    },
    HARNESS_START_TIMEOUT * 3
  )

  it(
    'should close the page of a flow before the next one clears its storage: a write as it closes is not kept',
    async () => {
      const manifest = await run('test/flow/late-write,test/flow/fresh')
      expect(manifest.captures.map((entry) => entry.id)).toEqual([
        'test/flow/late-write/start',
        'test/flow/fresh/start'
      ])
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    "should close the page that lists the flows before the first flow clears its storage, as a flow's page",
    async () => {
      expect((await run('test/flow/fresh', { search: 'write-on-leave' })).captures).toHaveLength(1)
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    'should close the windows a flow opened, and wait until they are gone, before the next flow',
    async () => {
      pings = 0
      let during: [number, number] | null = null
      await run('test/flow/popup-alive,test/flow/fresh', {
        onCapture: async (entry) => {
          if (entry.flow !== 'test/flow/fresh') return
          const before = pings
          await new Promise((resolve) => setTimeout(resolve, 400))
          during = [before, pings]
        }
      })
      // The window pinged while its flow ran, and not once while the next one did.
      expect(during).not.toBeNull()
      expect(during![0]).toBeGreaterThan(0)
      expect(during![1]).toBe(during![0])
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    'should click as a pointer does and press Tab as a keyboard does: only the key draws the focus ring',
    async () => {
      const manifest = await run('test/flow/focus')
      expect(manifest.captures.map((entry) => entry.step)).toEqual(['start', 'clicked', 'tabbed'])
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    'should capture a tapped step only once nothing is drawn pressed, on every run',
    async () => {
      // The browser keeps a tapped control pressed for a moment after the tap, so a run captures in it or after it.
      for (const attempt of [1, 2, 3, 4]) {
        const manifest = await run('test/flow/pressed', {
          viewports: 'mobile',
          out: `pressed-${attempt}`
        })
        expect(manifest.captures.at(-1)?.effects, `run ${attempt}`).toEqual({
          clicked: 1,
          pressed: 0
        })
      }
    },
    HARNESS_START_TIMEOUT * 4
  )

  it(
    'should turn touch input off for a desktop after a phone, so its pages hover',
    async () => {
      const manifest = await run('test/flow/pressed,test/flow/hovers', {
        viewports: 'mobile,desktop'
      })
      expect(
        manifest.captures
          .filter((entry) => entry.id === 'test/flow/hovers')
          .map((entry) => entry.viewport)
      ).toEqual(['mobile', 'desktop'])
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    'should capture a step once the control it leaves checked is',
    async () => {
      const manifest = await run('test/flow/checked')
      expect(manifest.captures.map((entry) => entry.step)).toEqual(['start', 'pick'])
    },
    HARNESS_START_TIMEOUT * 2
  )
})

describe('when a flow breaks a rule', () => {
  it.each([
    [
      'clicks a target the page lacks',
      'missing-target',
      'step 2 (nowhere): button "Nowhere" is missing'
    ],
    [
      'clicks a name two targets share',
      'ambiguous',
      'step 2 (twin): button "Twin" matches 2 elements'
    ],
    ['clicks a disabled target', 'disabled', 'step 2 (off): button "Off" is disabled'],
    [
      'expects a control checked that its press never checks',
      'unchecked',
      'step 2 (pick): checkbox "MANA" is not checked'
    ],
    [
      'expects a control checked that settling unchecks',
      'unpicked-late',
      'step 1 (start):\ncheckbox "MANA" is not checked once the page settled'
    ],
    [
      'clicks a target something covers',
      'covered',
      'step 2 (under): button "Under" is covered by div[data-testid=veil]'
    ],
    ['expects a text its step never shows', 'never-shown', 'step 2 (go):\ndoes not show "Arrived"'],
    [
      'leaves the app on a step that does not hand off',
      'early-handoff',
      'step 2 (docs):\nleft the app for https://docs.example.com/guide'
    ],
    [
      'leaves for another place than its step says',
      'wrong-handoff',
      'step 2 (docs):\nhanded off to https://docs.example.com/guide, not https://docs.example.com/other'
    ],
    [
      'says a step hands off where it stays',
      'no-handoff',
      'step 2 (go): did not hand off to https://docs.example.com/guide'
    ],
    ['makes a request its scenario does not answer', 'unanswered', 'not found: /api/unknown'],
    ['logs a console error', 'noisy', 'console error: The click broke something'],
    [
      'fails as it releases a gate',
      'late',
      'desktop test/flow/late step 1 (start): as it released late:\nconsole error: The release broke something'
    ],
    [
      'leaves the app as its last gate is released',
      'leaving-release',
      'desktop test/flow/leaving-release step 1 (start): as it released leave:\nleft the app for host:sign-in'
    ],
    [
      'does other than its effects say',
      'wrong-effects',
      'the flow did {"clicked":1}, not {"clicked":2}'
    ]
  ])(
    'should refuse one that %s, naming it, and write no manifest',
    async (_, flow, message) => {
      await expect(run(`test/flow/${flow}`, { out: 'failing' })).rejects.toThrow(message)
      await expect(stat(path.join(scratch, 'failing', 'manifest.json'))).rejects.toThrow()
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    'should refuse an error as its effects are read, and keep no image of that step',
    async () => {
      await expect(run('test/flow/noisy-effects', { out: 'failing' })).rejects.toThrow(
        'desktop test/flow/noisy-effects step 1 (start): while it was captured:\nconsole error: Reading the effects broke something'
      )
      await expect(
        stat(
          path.join(scratch, 'failing', 'desktop', 'test', 'flow', 'noisy-effects', '01-start.png')
        )
      ).rejects.toThrow()
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    'should refuse a handoff as its effects are read, after its step was checked, and keep no image of it',
    async () => {
      await expect(run('test/flow/leaving-effects', { out: 'failing' })).rejects.toThrow(
        'desktop test/flow/leaving-effects step 1 (start): while it was captured:\nleft the app for host:sign-in'
      )
      await expect(
        stat(
          path.join(
            scratch,
            'failing',
            'desktop',
            'test',
            'flow',
            'leaving-effects',
            '01-start.png'
          )
        )
      ).rejects.toThrow()
      await expect(stat(path.join(scratch, 'failing', 'manifest.json'))).rejects.toThrow()
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    "should refuse a handoff as a flow's page loads, as its first step, and one as the flows are listed",
    async () => {
      await expect(
        run('test/flow/fresh', { search: 'leave=load', out: 'failing' })
      ).rejects.toThrow(
        'desktop test/flow/fresh step 1 (start):\nleft the app for https://docs.example.com/guide'
      )
      await expect(
        run('test/flow/fresh', { search: 'leave=listing', out: 'failing' })
      ).rejects.toThrow(
        "the flows' list: as its page was closed:\nleft the app for https://docs.example.com/guide"
      )
    },
    HARNESS_START_TIMEOUT * 3
  )

  it(
    'should press neither target of two shown regions that each have one',
    async () => {
      const error = await run('test/flow/two-regions', { out: 'failing' }).then(
        () => null,
        (failure: unknown) => failure
      )
      expect(error).toBeInstanceOf(Error)
      expect((error as Error).message).toContain(
        'desktop test/flow/two-regions step 2 (buy): button "Buy" in [data-region] matches 2 elements'
      )
      expect((error as Error).message).not.toContain('was pressed')
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    'should refuse a region by viewport that leaves out one it is drawn at, before any image',
    async () => {
      await expect(
        run('test/flow/surface-unnamed', { viewports: 'desktop,mobile', out: 'unnamed' })
      ).rejects.toThrow(
        'Capture flow test/flow/surface-unnamed: step buy names no scope for mobile'
      )
      await expect(stat(path.join(scratch, 'unnamed', 'desktop'))).rejects.toThrow()
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    'should take the page before a picture with no source is scrolled to, and refuse the step that draws it',
    async () => {
      await expect(run('test/flow/far-sourceless', { out: 'sourceless' })).rejects.toThrow(
        'desktop test/flow/far-sourceless step 2 (shown): Error: an image has no source: <img alt="Far"'
      )
      const folder = path.join(scratch, 'sourceless', 'desktop', 'test', 'flow', 'far-sourceless')
      await expect(stat(path.join(folder, '01-ready.png'))).resolves.toBeTruthy()
      await expect(stat(path.join(folder, '02-shown.png'))).rejects.toThrow()
      await expect(stat(path.join(scratch, 'sourceless', 'manifest.json'))).rejects.toThrow()
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    "should refuse an error as the page loads, as its flow's first step",
    async () => {
      await expect(run('test/flow/walk', { search: 'loud', out: 'failing' })).rejects.toThrow(
        'desktop test/flow/walk step 1 (start):\nconsole error: Loading broke something'
      )
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    'should refuse what a page does once a step is captured, as the next step, when that step takes no action',
    async () => {
      gap = newGap()
      await refuses(
        'test/flow/gap',
        'desktop test/flow/gap step 2 (still):\nconsole error: The gap broke something',
        { onCapture: inTheGap }
      )
    },
    HARNESS_START_TIMEOUT * 2
  )

  it.each([
    ['an error', 'gap-last', 'console error: The gap broke something'],
    ['a host callback', 'gap-host', 'left the app for host:sign-in'],
    ['leaving the app', 'gap-leave', 'left the app for https://docs.example.com/guide']
  ])(
    'should refuse %s once the last step of the last flow is captured, with no flow after it',
    async (_, flow, message) => {
      gap = newGap()
      await refuses(
        `test/flow/${flow}`,
        `desktop test/flow/${flow} step 1 (start): after it was captured:\n${message}`,
        {
          onCapture: inTheGap
        }
      )
    },
    HARNESS_START_TIMEOUT * 2
  )

  it.each([
    [
      'the page that lists the flows',
      1,
      /^the flows' list: loading the page that lists them: the browser could not load http:\/\/127\.0\.0\.1:\d+\/: net::ERR_/
    ],
    [
      "a flow's page",
      2,
      /^desktop test\/flow\/fresh: loading its page: the browser could not load http:\/\/127\.0\.0\.1:\d+\/: net::ERR_/
    ]
  ])(
    'should fail %s the browser could not load where it was loaded, naming it, before any image',
    async (_, load, message) => {
      loads = 0
      downloadedLoad = load
      try {
        const error = (await run('test/flow/fresh', { out: 'not-loaded' }).catch(
          (thrown: unknown) => thrown
        )) as Error
        expect(error.message).toMatch(message)
        expect(error.cause).toBeInstanceOf(Error)
      } finally {
        downloadedLoad = undefined
      }
      await expect(stat(path.join(scratch, 'not-loaded', 'manifest.json'))).rejects.toThrow()
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    "should fail a page that can't list its flows as the flows' list, keeping what it threw, before any image",
    async () => {
      const error = (await run('test/flow/fresh', {
        search: 'broken-list',
        out: 'broken-list'
      }).catch((thrown: unknown) => thrown)) as Error
      expect(error.message).toMatch(
        /^the flows' list: reading them \(captureFlows\): .*The flows could not be listed/
      )
      expect(error.cause).toBeInstanceOf(Error)
      expect((error.cause as Error).message).toContain('The flows could not be listed')
      await expect(stat(path.join(scratch, 'broken-list'))).rejects.toThrow()
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    'should refuse a view and a flow that write one file before any image, leaving the folder as it was',
    async () => {
      await expect(run('test/flow/collide', { out: 'collide' })).rejects.toThrow(
        "Capture images collide: the view test/flow/collide/01-start and the flow test/flow/collide's step 1 (start) both write desktop/test/flow/collide/01-start.png"
      )
      await expect(stat(path.join(scratch, 'collide'))).rejects.toThrow()
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    'should refuse an error as the page of the last flow is closed, before the manifest is written',
    async () => {
      await refuses(
        'test/flow/closing-noisy',
        'desktop test/flow/closing-noisy: as its page was closed:\nconsole error: Its window was closed'
      )
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    'should refuse a host callback the page makes as its window is closed, while its page is closed',
    async () => {
      await refuses(
        'test/flow/closing-host',
        'desktop test/flow/closing-host: as its page was closed:\nleft the app for host:sign-in'
      )
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    'should refuse an answer the browser cannot give, naming the request, instead of leaving it to time out',
    async () => {
      const failure = await run('test/flow/unanswerable', { out: 'failing' }).then(
        () => null,
        (error: unknown) => error as Error
      )
      expect(failure?.message).toMatch(
        /step 2 \(go\):\n(?:.*\n)*could not answer: GET http:\/\/127\.0\.0\.1:\d+\/api\/broken: Fetch\.fulfillRequest: /
      )
      // The page was told at once that its request failed, so it shows so: it was not left waiting for an answer.
      expect(failure?.message).not.toContain('does not show')
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    'should refuse a request to another origin from a window the page opened, which reports to no page session',
    async () => {
      let hits = 0
      const other = createServer((_, response) => {
        hits++
        response.end('reached')
      })
      await new Promise<void>((resolve) => other.listen(0, '127.0.0.1', resolve))
      const { port } = other.address() as AddressInfo
      try {
        await refuses('test/flow/popup-leak', `refused: http://127.0.0.1:${port}/hit`, {
          search: `leak=${port}`
        })
        expect(hits).toBe(0)
      } finally {
        await new Promise((resolve) => other.close(resolve))
      }
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    'should refuse a request to another origin before it leaves the machine',
    async () => {
      let hits = 0
      const other = createServer((_, response) => {
        hits++
        response.end('reached')
      })
      await new Promise<void>((resolve) => other.listen(0, '127.0.0.1', resolve))
      const { port } = other.address() as AddressInfo
      try {
        await expect(
          run('test/flow/leak', { search: `leak=${port}`, out: 'failing' })
        ).rejects.toThrow(`request failed: http://127.0.0.1:${port}/hit`)
        expect(hits).toBe(0)
      } finally {
        await new Promise((resolve) => other.close(resolve))
      }
    },
    HARNESS_START_TIMEOUT * 2
  )
})

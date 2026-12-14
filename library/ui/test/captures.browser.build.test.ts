// @vitest-environment node
// captures/capture.ts end to end: the production build of captures/entry.tsx, every view at both viewports, in Chrome.
import {
  chmod,
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  rm,
  stat,
  symlink,
  writeFile
} from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { afterAll, afterEach, beforeAll, describe, expect, it } from 'vitest'
import { execFileSync, spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { capture, prepareOut, stamp, uiTarget } from '../captures/capture'
import {
  imageSize,
  missingTexts,
  parseCaptureArgs,
  VIEWPORTS,
  type CaptureManifest
} from '../captures/options'
import { CAPTURE_VIEWS } from '../captures/views'
import { HARNESS_START_TIMEOUT } from './harness-timeout'
import { productionBrowser } from './production-browser.helpers'

const page = productionBrowser('captures/entry.tsx')

let scratch: string
beforeAll(async () => {
  scratch = await mkdtemp(path.join(tmpdir(), 'captures-test-'))
})
afterAll(() => rm(scratch, { recursive: true, force: true }))

const quiet = () => undefined
const BUSY = 'Another capture run is writing'

/**
 * captures/capture.ts's prepareOut in another process (test/consumer/captures-holder.ts): `held` once it holds `out`,
 * `removed` with the entry it stopped after (in mode `stop-in-emptying`), each null if it ends first; `exited` with its
 * code once its output is all read.
 */
const children = new Set<ReturnType<typeof spawn>>()

// Killed after each test, however it ended: a test that times out while waiting on one never reaches its own kill.
afterEach(() => {
  for (const child of children) child.kill('SIGKILL')
  children.clear()
})

/** How long the other process may take to say what it did. */
const CHILD_WAIT = 30_000

function otherProcess(out: string, mode?: string, wait = CHILD_WAIT) {
  const child = spawn(
    process.execPath,
    ['--import', 'tsx', 'test/consumer/captures-holder.ts', out, ...(mode ? [mode] : [])],
    {
      cwd: path.resolve(import.meta.dirname, '..')
    }
  )
  children.add(child)
  let stdout = ''
  let stderr = ''
  child.stdout.on('data', (chunk) => (stdout += String(chunk)))
  child.stderr.on('data', (chunk) => (stderr += String(chunk)))
  const exited = new Promise<number | null>((resolve) => child.on('close', (code) => resolve(code)))
  // Null if it ends without saying it. A wait that runs out kills it, and fails once it has ended.
  const said = (line: RegExp) =>
    new Promise<string | null>((resolve, reject) => {
      let late = false
      const timer = setTimeout(() => {
        late = true
        child.kill('SIGKILL')
      }, wait)
      const check = () => {
        const match = line.exec(stdout)
        if (!match) return
        clearTimeout(timer)
        resolve(match[1] ?? match[0])
      }
      child.stdout.on('data', check)
      void exited.then(() => {
        clearTimeout(timer)
        check()
        if (late) reject(new Error(`The other process said nothing like ${line} in ${wait} ms`))
        resolve(null)
      })
    })
  // Each wait starts when first asked for: one never asked for does not end a process the test still uses.
  let held: Promise<boolean> | undefined
  let removed: Promise<string | null> | undefined
  return {
    get held() {
      return (held ??= said(/^held$/m).then(Boolean))
    },
    get removed() {
      return (removed ??= said(/^removed (.+)$/m))
    },
    exited,
    stderr: () => stderr,
    kill: () => child.kill('SIGKILL')
  }
}

const sha = async (file: string) =>
  createHash('sha256')
    .update(await readFile(file))
    .digest('hex')

describe('when every view is captured', () => {
  let out: string
  let manifest: CaptureManifest
  beforeAll(async () => {
    out = path.join(scratch, 'all')
    manifest = await capture({ ...parseCaptureArgs(['--scale', '1'], out) }, { log: quiet })
  }, HARNESS_START_TIMEOUT * 4)

  it('should draw each one at each viewport without an error, a failed request or an empty page', () => {
    expect(manifest.captures.map((entry) => `${entry.viewport} ${entry.id}`)).toEqual(
      VIEWPORTS.flatMap((viewport) => CAPTURE_VIEWS.map((view) => `${viewport.name} ${view.id}`))
    )
  })

  it('should write each file at the viewport size, and the manifest that names them', async () => {
    const written = JSON.parse(
      await readFile(path.join(out, 'manifest.json'), 'utf8')
    ) as CaptureManifest
    expect(written).toEqual(manifest)
    expect(written).toMatchObject({
      format: 'png',
      scale: 1,
      backdrop: null,
      dirty: expect.any(Boolean)
    })
    expect(written.commit).toMatch(/^[0-9a-f]{40}$/)
    expect(written.browser).toMatch(/Chrom/)
    for (const entry of manifest.captures) {
      const viewport = VIEWPORTS.find((candidate) => candidate.name === entry.viewport)!
      const bytes = await readFile(path.join(out, entry.file))
      expect(imageSize(bytes)).toEqual({ width: viewport.width, height: viewport.height })
      expect([entry.width, entry.height, entry.bytes]).toEqual([
        viewport.width,
        viewport.height,
        bytes.length
      ])
      expect(entry.sha256).toBe(createHash('sha256').update(bytes).digest('hex'))
      expect(entry.title).toBe(CAPTURE_VIEWS.find((view) => view.id === entry.id)!.title)
    }
  })
})

describe('when the same views are captured again', () => {
  // Real screens with spinners and a dialog's entrance, which came out at another raster quality from one run to the
  // next before animations were settled into still content. None draws a picture the browser scales: on a GPU those
  // still can (see the README).
  const views = ['shop/ethereum/checking', 'shop/ethereum/sending-first']

  it(
    'should give the same pixels',
    async () => {
      const run = async (name: string) =>
        (
          await capture(parseCaptureArgs(['--views', views.join(',')], path.join(scratch, name)), {
            log: quiet
          })
        ).captures.map(
          (entry) => `${entry.viewport} ${entry.id} ${entry.width}x${entry.height} ${entry.sha256}`
        )
      const first = await run('first')
      expect(first).toHaveLength(views.length * VIEWPORTS.length)
      expect(await run('second')).toEqual(first)
    },
    HARNESS_START_TIMEOUT * 4
  )
})

describe('when one page draws a view that throws and then another', () => {
  const cases = productionBrowser('test/consumer/captures-cases.tsx')

  it('should draw the next one: each draw has its own error boundary', async () => {
    await cases.session.navigate(cases.origin)
    const draw = (id: string) =>
      cases.evaluate<string>(
        `Promise.race([
          window.captureMount(${JSON.stringify(id)}).then(() => document.body.innerText, (error) => 'threw: ' + error.message),
          new Promise((resolve) => setTimeout(() => resolve('never drawn'), 2000))
        ])`
      )
    expect(await draw('test/captures/throws')).toMatch(/^threw: /)
    expect(await draw('test/captures/fine')).toContain('Sunset Estate')
  })
})

describe('when a view has a lazy picture below the window', () => {
  it(
    'should load it, as it would once scrolled to',
    async () => {
      const manifest = await capture(
        parseCaptureArgs(
          ['--scale', '1', '--viewports', 'desktop', '--views', 'test/captures/lazy'],
          path.join(scratch, 'lazy')
        ),
        { log: quiet, entry: 'test/consumer/captures-cases.tsx' }
      )
      expect(manifest.captures.map((entry) => entry.id)).toEqual(['test/captures/lazy'])
    },
    HARNESS_START_TIMEOUT * 2
  )
})

describe('when views are drawn over a backdrop', () => {
  it(
    'should draw it behind the view: around a small one, and hidden by a page that fills the window',
    async () => {
      const run = async (name: string, ...backdrop: string[]) =>
        (
          await capture(
            parseCaptureArgs(
              [
                '--scale',
                '1',
                '--viewports',
                'desktop',
                '--views',
                'test/captures/fine,test/captures/fills',
                ...backdrop
              ],
              path.join(scratch, name)
            ),
            { log: quiet, entry: 'test/consumer/captures-cases.tsx' }
          )
        ).captures.map((entry) => entry.sha256)
      const [fineBare, fillsBare] = await run('bare')
      const [fineOver, fillsOver] = await run(
        'over',
        '--backdrop',
        path.resolve('gallery/src/examples/assets/career-mondays.webp')
      )
      expect(fineOver).not.toBe(fineBare)
      expect(fillsOver).toBe(fillsBare)
    },
    HARNESS_START_TIMEOUT * 2
  )
})

describe('when a run says which tree it drew', () => {
  // A repository of its own: library/ui is in whatever state the developer left it.
  const tree = () => path.join(scratch, 'tree')
  const git = (...args: string[]) =>
    execFileSync('git', ['-c', 'commit.gpgsign=false', ...args], { cwd: tree(), stdio: 'pipe' })
  const run = (out: string, root = tree()) =>
    capture(
      parseCaptureArgs(
        ['--scale', '1', '--viewports', 'desktop', '--views', 'test/captures/fine'],
        out
      ),
      {
        log: quiet,
        entry: 'test/consumer/captures-cases.tsx',
        tree: root
      }
    )

  beforeAll(async () => {
    await mkdir(path.join(tree(), 'src'), { recursive: true })
    await writeFile(path.join(tree(), 'src', 'view.tsx'), 'export {}\n')
    git('init', '-q')
    git('add', '.')
    git(
      '-c',
      'user.name=Captures',
      '-c',
      'user.email=captures@example.com',
      'commit',
      '-qm',
      'start'
    )
  })

  it(
    'should be clean on a first run and on a rerun into a folder inside the tree, and dirty once a source changes',
    async () => {
      const out = path.join(tree(), 'shots')
      expect((await run(out)).dirty).toBe(false)
      expect((await run(out)).dirty).toBe(false)
      await writeFile(path.join(tree(), 'src', 'view.tsx'), 'export const changed = true\n')
      expect((await run(out)).dirty).toBe(true)
    },
    HARNESS_START_TIMEOUT * 4
  )

  it('should stop before it builds or empties the folder when it cannot read the tree', async () => {
    const out = path.join(scratch, 'kept')
    await mkdir(path.join(out, '.captures'), { recursive: true })
    await writeFile(path.join(out, 'manifest.json'), '{}')
    const elsewhere = path.join(scratch, 'not-a-repository')
    await mkdir(elsewhere, { recursive: true })
    await expect(run(out, elsewhere)).rejects.toThrow(/not a git repository/)
    expect((await readdir(out)).sort()).toEqual(['.captures', 'manifest.json'])
  })

  describe('and the output folder is named like a pattern or starts with two dots', () => {
    // A tree of its own, with a tracked folder that a pattern-named output would match.
    const named = () => path.join(scratch, 'named')
    const commit = (...args: string[]) =>
      execFileSync('git', ['-c', 'commit.gpgsign=false', ...args], { cwd: named(), stdio: 'pipe' })

    beforeAll(async () => {
      await mkdir(path.join(named(), 'shots-x'), { recursive: true })
      await writeFile(path.join(named(), 'shots-x', 'kept.txt'), 'first\n')
      commit('init', '-q')
      commit('add', '.')
      commit(
        '-c',
        'user.name=Captures',
        '-c',
        'user.email=captures@example.com',
        'commit',
        '-qm',
        'start'
      )
    })

    it('should leave out only its own folder when that folder is named shots-*', async () => {
      const out = path.join(named(), 'shots-*')
      try {
        await mkdir(out, { recursive: true })
        await writeFile(path.join(out, 'image.png'), 'drawn')
        expect(stamp({ cwd: named(), paths: ['.'] }, out).dirty).toBe(false)
        await writeFile(path.join(named(), 'shots-x', 'kept.txt'), 'changed\n')
        expect(stamp({ cwd: named(), paths: ['.'] }, out).dirty).toBe(true)
      } finally {
        // The tree as it started, whatever failed: the next case reads it.
        await writeFile(path.join(named(), 'shots-x', 'kept.txt'), 'first\n')
        await rm(out, { recursive: true, force: true })
      }
    })

    it('should leave out its own folder when that folder is named ..shots inside the tree', async () => {
      const out = path.join(named(), '..shots')
      await mkdir(out, { recursive: true })
      await writeFile(path.join(out, 'image.png'), 'drawn')
      expect(stamp({ cwd: named(), paths: ['.'] }, out).dirty).toBe(false)
    })
  })
})

describe('when the output folder is prepared', () => {
  it('should create a missing one, holding only its own folder', async () => {
    const out = path.join(scratch, 'new', 'nested')
    const release = await prepareOut(out)
    expect(await readdir(out)).toEqual(['.captures'])
    release()
  })

  it.each([
    ['created the folder', []],
    ['created its own folder', ['.captures/']],
    ['took the lock', ['.captures/lock', '.captures/lock-journal']],
    ['wrote some images', ['.captures/lock', 'desktop/shop/old.png', '.manifest.0.json']],
    ['published its manifest', ['.captures/lock', 'desktop/old.png', 'manifest.json']]
  ])('should take and empty one a run stopped in after it %s', async (state, files: string[]) => {
    const out = path.join(scratch, `left-${state.replaceAll(' ', '-')}`)
    await mkdir(out, { recursive: true })
    for (const file of files) {
      await mkdir(path.dirname(path.join(out, file)), { recursive: true })
      if (!file.endsWith('/')) await writeFile(path.join(out, file), '')
    }
    const release = await prepareOut(out)
    expect(await readdir(out)).toEqual(['.captures'])
    release()
  })

  it('should leave a folder it did not write untouched and refuse it, even with a manifest.json', async () => {
    const out = path.join(scratch, 'other')
    await mkdir(out, { recursive: true })
    await writeFile(path.join(out, 'keep.txt'), 'mine')
    await writeFile(
      path.join(out, 'manifest.json'),
      JSON.stringify({ commit: 'abc', captures: [] })
    )
    await expect(prepareOut(out)).rejects.toThrow('the capture tool did not write it')
    expect(await readFile(path.join(out, 'keep.txt'), 'utf8')).toBe('mine')
  })
})

describe('when a view breaks a rule', () => {
  const run = (view: string) =>
    capture(
      parseCaptureArgs(
        ['--scale', '1', '--viewports', 'desktop', '--views', view],
        path.join(scratch, 'failing')
      ),
      {
        log: quiet,
        entry: 'test/consumer/captures-cases.tsx'
      }
    )

  it(
    'should capture a view that shows its texts, and one that shows them only after drawing',
    async () => {
      const manifest = await run('test/captures/fine,test/captures/later')
      expect(manifest.captures.map((entry) => entry.id)).toEqual([
        'test/captures/fine',
        'test/captures/later'
      ])
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    "should lay out a view taller than the window at the window's width, whatever room scrollbars take",
    async () => {
      const [taller] = (await run('test/captures/taller')).captures
      expect([taller!.width, taller!.height]).toEqual([1440, 900])
    },
    HARNESS_START_TIMEOUT * 2
  )

  it(
    'should stop an animation that loops where it starts, as drawn still, and draw it the same on the next run',
    async () => {
      const [spins, still] = (await run('test/captures/spins,test/captures/spins-still')).captures
      expect(spins!.sha256).toBe(still!.sha256)
      const [again] = (await run('test/captures/spins')).captures
      expect(again!.sha256).toBe(spins!.sha256)
    },
    HARNESS_START_TIMEOUT * 3
  )

  it(
    'should capture an animation that ends as it ends, not part of the way',
    async () => {
      const manifest = await run('test/captures/fades-in,test/captures/still')
      const [faded, still] = manifest.captures
      expect(faded!.sha256).toBe(still!.sha256)
    },
    HARNESS_START_TIMEOUT * 2
  )

  // A build that leaves a folder its scratch cannot be emptied of, so cleaning up after the run fails. A superuser
  // empties it anyway, and then nothing fails to clean up.
  const root = process.getuid?.() === 0
  it.each([
    [
      'keep its own error when cleaning up after it fails too',
      'test/captures/wrong-state',
      'desktop test/captures/wrong-state:\ndoes not show "Purchase complete!"',
      root ? 0 : 1
    ],
    ['fail when only cleaning up after it fails', 'test/captures/fine', root ? null : 'EACCES', 0]
  ])(
    'should %s',
    async (_, view, error, logged) => {
      const base = uiTarget('test/consumer/captures-cases.tsx')
      let locked = ''
      const lines: string[] = []
      try {
        const run = capture(
          parseCaptureArgs(
            ['--scale', '1', '--viewports', 'desktop', '--views', view],
            path.join(scratch, 'cleanup')
          ),
          {
            log: (line) => lines.push(line),
            target: {
              ...base,
              build: async (folder) => {
                await base.build(folder)
                locked = path.join(folder, 'locked')
                await mkdir(locked)
                await writeFile(path.join(locked, 'kept'), '')
                await chmod(locked, 0o500)
              }
            }
          }
        )
        if (error) await expect(run).rejects.toThrow(error)
        else await run
        expect(
          lines.filter((line) => line.startsWith('Cleaning up after the failed run'))
        ).toHaveLength(logged)
      } finally {
        if (locked) {
          await chmod(locked, 0o700).catch(() => undefined)
          await rm(path.dirname(locked), { recursive: true, force: true })
        }
        await rm(path.join(scratch, 'cleanup'), { recursive: true, force: true })
      }
    },
    HARNESS_START_TIMEOUT * 2
  )

  it.each([
    [
      'shows another state',
      'test/captures/wrong-state',
      'desktop test/captures/wrong-state:\ndoes not show "Purchase complete!"'
    ],
    [
      'names a picture the page does not have',
      'test/captures/missing-picture',
      'not found: /assets/no-such-picture.webp'
    ],
    [
      'throws while drawing',
      'test/captures/throws',
      'desktop test/captures/throws: Error: The view could not draw'
    ],
    [
      'draws a picture with no source',
      'test/captures/no-source',
      'desktop test/captures/no-source: Error: an image has no source: <img alt="Missing">'
    ]
  ])(
    'should refuse one that %s, naming it, and write no manifest',
    async (_, view, message) => {
      await expect(run(view)).rejects.toThrow(message)
      await expect(stat(path.join(scratch, 'failing', 'manifest.json'))).rejects.toThrow()
    },
    HARNESS_START_TIMEOUT * 2
  )
})

describe('when each view is drawn', () => {
  it("should show only its own state: no view's page holds every text of another's", async () => {
    await page.session.navigate(page.origin)
    const texts = new Map<string, string>()
    for (const view of CAPTURE_VIEWS)
      texts.set(
        view.id,
        await page.evaluate<string>(
          `window.captureMount(${JSON.stringify(view.id)}).then(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve(document.body.innerText)))))`
        )
      )
    const collisions = CAPTURE_VIEWS.flatMap((expected) =>
      CAPTURE_VIEWS.filter(
        (drawn) => drawn !== expected && !missingTexts(texts.get(drawn.id)!, expected.shows).length
      ).map((drawn) => `${drawn.id} passes for ${expected.id}`)
    )
    expect(collisions).toEqual([])
    for (const view of CAPTURE_VIEWS)
      expect(missingTexts(texts.get(view.id)!, view.shows)).toEqual([])
  })

  it(
    'should refuse the fee going up after the authorization under the id of the one before it',
    async () => {
      await expect(
        capture(
          parseCaptureArgs(
            [
              '--scale',
              '1',
              '--viewports',
              'desktop',
              '--views',
              'test/captures/fee-moved-drawn-after-approval'
            ],
            path.join(scratch, 'swapped')
          ),
          { log: quiet, entry: 'test/consumer/captures-cases.tsx' }
        )
      ).rejects.toThrow('does not show "Nothing was sent and nothing was charged."')
    },
    HARNESS_START_TIMEOUT * 2
  )
})

describe('when two runs write the same folder', () => {
  it(
    'should keep it for the first until it publishes, refusing the others by any path, and leave a manifest that matches the files on disk',
    async () => {
      const out = path.join(scratch, 'shared')
      const link = path.join(scratch, 'shared-link')
      let first!: (entry: CaptureManifest['captures'][number]) => void
      const held = new Promise<CaptureManifest['captures'][number]>((resolve) => (first = resolve))
      let go!: () => void
      const resume = new Promise<void>((resolve) => (go = resolve))
      let holds = true
      const writer = capture(parseCaptureArgs(['--scale', '1'], out), {
        log: quiet,
        onCapture: async (entry) => {
          if (!holds) return
          holds = false
          first(entry)
          await resume
        }
      })
      let firstImage: CaptureManifest['captures'][number]
      const refused: string[] = []
      try {
        // Until its first image; a writer that fails before it ends the wait too.
        firstImage = await Promise.race([held, writer.then(() => held)])
        await symlink(out, link)
        for (const target of [out, link])
          refused.push(
            await prepareOut(target).then(
              (release) => (release(), 'taken'),
              (error: Error) => error.message
            )
          )
        const other = otherProcess(out)
        try {
          expect(await other.held).toBe(false)
        } finally {
          // A no-op once it has exited; kills it if it took the folder, so a failure leaves no process behind.
          other.kill()
        }
        refused.push(`${await other.exited} ${other.stderr()}`)
        // The first run's image is still there.
        expect(await sha(path.join(out, firstImage.file))).toBe(firstImage.sha256)
      } finally {
        // Always let the first finish, and wait for it, so a failed expectation leaves no run (and no browser) behind.
        go()
        await writer.catch(() => undefined)
      }
      const manifest = await writer
      expect(refused).toEqual([
        expect.stringContaining(`${BUSY} ${out}`),
        expect.stringContaining(`${BUSY} ${link}`),
        expect.stringMatching(new RegExp(`^1 ${BUSY} `))
      ])
      const written = JSON.parse(
        await readFile(path.join(out, 'manifest.json'), 'utf8')
      ) as CaptureManifest
      expect(written).toEqual(manifest)
      expect(manifest.captures).toHaveLength(CAPTURE_VIEWS.length * VIEWPORTS.length)
      expect(manifest.captures[0]).toEqual(firstImage!)
      for (const entry of manifest.captures)
        expect(await sha(path.join(out, entry.file))).toBe(entry.sha256)
      // Released once published.
      ;(await prepareOut(out))()
    },
    HARNESS_START_TIMEOUT * 4
  )

  it('should admit one of several runs that start at once, by any path to the folder', async () => {
    const out = path.join(scratch, 'at-once')
    const link = path.join(scratch, 'at-once-link')
    await mkdir(out)
    await symlink(out, link)
    const results = await Promise.allSettled([
      prepareOut(out),
      prepareOut(out),
      prepareOut(link),
      prepareOut(link)
    ])
    const taken = results.flatMap((result) => (result.status === 'fulfilled' ? [result.value] : []))
    expect(taken).toHaveLength(1)
    for (const result of results)
      if (result.status === 'rejected') expect(String(result.reason)).toContain(BUSY)
    taken[0]!()
    ;(await prepareOut(link))()
  })

  it(
    'should refuse a folder another process holds, and take it once that process ends however it ends',
    async () => {
      const out = path.join(scratch, 'elsewhere')
      const other = otherProcess(out)
      try {
        expect(await other.held).toBe(true)
        await mkdir(path.join(out, 'desktop'))
        await writeFile(path.join(out, 'desktop', 'theirs.png'), 'x')
        await expect(prepareOut(out)).rejects.toThrow(`${BUSY} ${out}`)
        expect(await readFile(path.join(out, 'desktop', 'theirs.png'), 'utf8')).toBe('x')
      } finally {
        other.kill()
      }
      expect(await other.exited).toBe(null)
      const release = await prepareOut(out)
      expect(await readdir(out)).toEqual(['.captures'])
      release()
    },
    HARNESS_START_TIMEOUT
  )
})

describe('when the other process says nothing', () => {
  it('should stop waiting in time, once the process has ended', async () => {
    const other = otherProcess(path.join(scratch, 'silent'), 'silent', 500)
    let ended = false
    void other.exited.then(() => (ended = true))
    await expect(other.held).rejects.toThrow('said nothing like /^held$/m in 500 ms')
    expect(ended).toBe(true)
    expect(await other.exited).toBe(null)
  })
})

describe('when a run stops while emptying a finished folder', () => {
  it(
    'should have dropped the manifest before any image, so the folder never names a file it lost',
    async () => {
      const out = path.join(scratch, 'stopped-emptying')
      const args = ['--scale', '1', '--views', 'shop/ethereum/complete']
      const before = await capture(parseCaptureArgs(args, out), { log: quiet })
      expect(before.captures.map((entry) => entry.file)).toEqual([
        'desktop/shop/ethereum/complete.png',
        'mobile/shop/ethereum/complete.png'
      ])
      const other = otherProcess(out, 'stop-in-emptying')
      let removed: string | null
      try {
        // Null if it holds the folder without stopping: nothing to wait for then, and it is killed below.
        removed = await Promise.race([other.removed, other.held.then(() => null)])
      } finally {
        other.kill()
      }
      expect(await other.exited).toBe(null)
      // Killed after removing one viewport's images and before the other's; the folder as it was left:
      expect(['desktop', 'mobile']).toContain(removed)
      // Sorted: a directory lists in its file system's order, which on ext4 follows a hash of the names.
      expect((await readdir(out)).sort()).toEqual(
        ['.captures', removed === 'desktop' ? 'mobile' : 'desktop'].sort()
      )
      const after = await capture(parseCaptureArgs(args, out), { log: quiet })
      expect(JSON.parse(await readFile(path.join(out, 'manifest.json'), 'utf8'))).toEqual(after)
      for (const entry of after.captures)
        expect(await sha(path.join(out, entry.file))).toBe(entry.sha256)
    },
    HARNESS_START_TIMEOUT * 3
  )
})

// Runs the scene's unit tests in node. Each test file is bundled with the scene modules it imports, by esbuild (the
// version sdk-commands builds the scene with), and node's test runner runs the bundles. The SDK's runtime entry
// (`@dcl/sdk`, which src/index.ts re-exports) and the runtime's `~system/*` modules exist only inside the engine and no
// test calls them, so they are bundled as empty modules; `@dcl/sdk/ecs` and `@dcl/sdk/math` are the real packages. A test
// file that runs no test fails the run, as does finding no test file.
import { build } from 'esbuild'
import { mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { spawnSync } from 'node:child_process'

const engineOnly = {
  name: 'engine-only-modules',
  setup(b) {
    b.onResolve({ filter: /^(@dcl\/sdk|~system\/.+)$/ }, (a) => ({ path: a.path, namespace: 'engine-only' }))
    b.onLoad({ filter: /.*/, namespace: 'engine-only' }, () => ({ contents: 'export {}', loader: 'js' }))
  }
}

const dir = fileURLToPath(new URL('.', import.meta.url))
const tests = readdirSync(dir).filter((f) => f.endsWith('.test.ts')).sort()
if (tests.length === 0) throw new Error(`no *.test.ts files in ${dir}`)
const output = mkdtempSync(join(tmpdir(), 'movement-scene-tests-'))
try {
  const bundles = []
  for (const test of tests) {
    const outfile = join(output, test.replace(/\.ts$/, '.cjs'))
    await build({
      entryPoints: [join(dir, test)], outfile, bundle: true, platform: 'node', format: 'cjs', target: 'node20',
      sourcemap: 'inline', logLevel: 'warning', plugins: [engineOnly]
    })
    bundles.push(outfile)
  }
  // the spec report for the reader, a TAP report to find the files that ran no test: node's runner reports such a file
  // as a passing test of its own, named by its path
  const tap = join(output, 'report.tap')
  const result = spawnSync(process.execPath, [
    '--enable-source-maps', '--test', '--test-reporter=spec', '--test-reporter-destination=stdout',
    '--test-reporter=tap', `--test-reporter-destination=${tap}`, ...bundles,
  ], { stdio: 'inherit' })
  if (result.error) throw result.error
  const empty = [...readFileSync(tap, 'utf8').matchAll(/^(?:not )?ok \d+ - .*?([^\\/]+)\.cjs$/gm)].map((m) => `${m[1]}.ts`)
  for (const file of empty) console.error(`${file} ran no test`)
  process.exitCode = empty.length > 0 ? 1 : result.status ?? 1
} finally {
  rmSync(output, { recursive: true, force: true })
}

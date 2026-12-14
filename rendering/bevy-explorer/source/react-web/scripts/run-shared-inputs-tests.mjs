import { spawn } from 'node:child_process'
import { availableParallelism } from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const here = path.dirname(fileURLToPath(import.meta.url))
const testFile = path.join(here, 'shared-inputs.test.mjs')
const extraArgs = process.argv.slice(2)

// Forward explicit CLI flags (e.g. --test-name-pattern, --test-only) directly to node --test.
if (extraArgs.length > 0) {
  const child = spawn(process.execPath, ['--test', ...extraArgs, testFile], { stdio: 'inherit' })
  child.on('error', (error) => {
    console.error(error)
    process.exit(1)
  })
  child.on('close', (code) => process.exit(code ?? 1))
} else {
  const rawRequested = process.env.SHARED_INPUTS_SHARDS
  let shards
  if (rawRequested === undefined || rawRequested === '') {
    shards = Math.max(1, Math.min(8, availableParallelism()))
  } else {
    if (!/^[1-9][0-9]*$/.test(rawRequested)) {
      console.error(`Invalid SHARED_INPUTS_SHARDS: ${rawRequested}`)
      process.exit(1)
    }
    shards = Math.min(8, Number(rawRequested))
  }

  // eslint-disable-next-line no-control-regex
  const stripAnsi = (text) => text.replace(/\x1b\[[0-9;]*[A-Za-z]/g, '')
  const countOf = (text, label) => {
    const matches = [...text.matchAll(new RegExp(`^ℹ ${label} (\\d+)$`, 'gm'))]
    return matches.length > 0 ? Number(matches[matches.length - 1][1]) : 0
  }

  const runShard = (part) =>
    new Promise((resolve) => {
      const started = performance.now()
      const env = {
        ...process.env,
        NO_COLOR: '1',
        SHARED_INPUTS_SHARD: `${part}/${shards}`,
        RAYON_NUM_THREADS: String(Math.min(4, Math.max(1, Math.floor(availableParallelism() / shards)))),
        UV_THREADPOOL_SIZE: '2'
      }
      delete env.FORCE_COLOR
      const child = spawn(process.execPath, ['--test', '--test-reporter=spec', testFile], {
        env,
        stdio: ['ignore', 'pipe', 'pipe']
      })
      let out = ''
      let err = ''
      let settled = false
      const finish = (code, spawnError) => {
        if (settled) return
        settled = true
        const clean = stripAnsi(out)
        const pass = countOf(clean, 'pass')
        const fail = countOf(clean, 'fail')
        const cancelled = countOf(clean, 'cancelled')
        const skipped = countOf(clean, 'skipped')
        const todo = countOf(clean, 'todo')
        const ok = !spawnError && code === 0 && pass > 0 && fail === 0 && cancelled === 0 && skipped === 0 && todo === 0
        if (spawnError) err += (err ? '\n' : '') + String(spawnError)
        resolve({
          part,
          ok,
          code: code ?? 1,
          pass,
          fail,
          cancelled,
          skipped,
          todo,
          elapsed: (performance.now() - started) / 1000,
          out,
          err
        })
      }
      child.stdout.on('data', (chunk) => {
        out += chunk.toString()
      })
      child.stderr.on('data', (chunk) => {
        err += chunk.toString()
      })
      child.on('error', (error) => finish(1, error))
      child.on('close', (code) => finish(code, null))
    })

  const started = performance.now()
  const results = await Promise.all(Array.from({ length: shards }, (_, idx) => runShard(idx + 1)))
  let totalPass = 0
  let failed = 0
  for (const result of results) {
    totalPass += result.pass
    const status = result.ok ? 'OK  ' : 'FAIL'
    const extras =
      result.cancelled || result.skipped || result.todo
        ? `, ${result.skipped} skipped, ${result.cancelled} cancelled, ${result.todo} todo`
        : ''
    console.log(
      `${status} shard ${result.part}/${shards}: ${result.pass} passed, ${result.fail} failed${extras} (${result.elapsed.toFixed(1)}s)`
    )
    if (!result.ok) {
      failed++
      console.error(`\n===== shard ${result.part}/${shards} failed (exit=${result.code}) =====`)
      if (result.out) console.error(result.out)
      if (result.err) console.error(result.err)
    }
  }
  const totalSeconds = ((performance.now() - started) / 1000).toFixed(1)
  console.log(`shared-inputs tests: ${totalPass} passed across ${shards} shards in ${totalSeconds}s`)
  if (failed > 0 || totalPass === 0) process.exit(1)
}

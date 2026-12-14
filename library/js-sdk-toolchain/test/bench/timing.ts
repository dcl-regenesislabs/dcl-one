// Timing helper of the benchmark scripts in this folder. jest runs only `*.spec.ts`, so these files stay out of the test jobs.
import { writeFileSync } from 'fs'

export type BenchCase<S> = {
  name: string
  /** Builds the input of one timed call. Not timed. */
  setup: () => S
  /** The timed call. */
  run: (state: S) => unknown
  /** A digest of the output, to compare two builds. Not timed. */
  check?: () => string | Promise<string>
}

export type BenchResult = {
  name: string
  medianUs: number
  minUs: number
  maxUs: number
  samples: number
  check?: string
}

const WARM_UP_MS = 300
const TIMED_MS = 1000
const MIN_SAMPLES = 10
const MAX_SAMPLES = 5000

async function timeOnce<S>(benchCase: BenchCase<S>): Promise<number> {
  const state = benchCase.setup()
  const start = process.hrtime.bigint()
  const pending = benchCase.run(state)
  if (pending instanceof Promise) await pending
  return Number(process.hrtime.bigint() - start) / 1000
}

export function summarize(name: string, samplesUs: number[], check?: string): BenchResult {
  const sorted = [...samplesUs].sort((a, b) => a - b)
  const middle = sorted.length >> 1
  const medianUs = sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2
  return { name, medianUs, minUs: sorted[0], maxUs: sorted[sorted.length - 1], samples: sorted.length, check }
}

/** Warm-up calls first, then timed calls for one second (10 calls at least). */
export async function measure<S>(benchCase: BenchCase<S>): Promise<BenchResult> {
  let warmUpUs = 0
  for (let calls = 0; calls < 3 || warmUpUs < WARM_UP_MS * 1000; calls++) warmUpUs += await timeOnce(benchCase)
  const samplesUs: number[] = []
  let timedUs = 0
  while (samplesUs.length < MIN_SAMPLES || (timedUs < TIMED_MS * 1000 && samplesUs.length < MAX_SAMPLES)) {
    const elapsedUs = await timeOnce(benchCase)
    samplesUs.push(elapsedUs)
    timedUs += elapsedUs
  }
  return summarize(benchCase.name, samplesUs, benchCase.check ? await benchCase.check() : undefined)
}

/** Prints one line for each case. With BENCH_JSON set, also writes the results to that file. */
export function report(results: BenchResult[]): void {
  const format = (us: number) => (us >= 1000 ? `${(us / 1000).toPrecision(4)} ms` : `${us.toPrecision(4)} us`)
  for (const result of results) {
    const check = result.check === undefined ? '' : `, check ${result.check}`
    console.log(
      `${result.name}: median ${format(result.medianUs)}, min ${format(result.minUs)}, max ${format(result.maxUs)}, ${result.samples} calls${check}`
    )
  }
  if (process.env.BENCH_JSON) writeFileSync(process.env.BENCH_JSON, JSON.stringify(results))
}

/** FNV-1a over a list of numbers or over bytes. */
export function digest(values: Iterable<number>): string {
  let hash = 0x811c9dc5
  let count = 0
  for (const value of values) {
    hash = Math.imul(hash ^ (value >>> 0), 0x01000193) >>> 0
    count++
  }
  return `${count}:${hash.toString(16)}`
}

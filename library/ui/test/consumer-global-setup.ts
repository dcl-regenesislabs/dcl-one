import path from 'node:path'
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { findBrowser, openSession } from '../figma/review/scripts/capture-browser.mjs'
import { buildFixture } from './fixture-build'

export const WARM_UP_ENTRY = 'test/consumer/photo-browser.tsx'

/**
 * Pays the runner's cold start once, before the consumer workers start: one fixture build and one Chromium start, in
 * series. Without it the first suites of a run all pay it at once inside their `beforeAll`. With no browser installed
 * it only builds, so the suites that need none still run and the browser suites fail with their own error.
 */
export default async function setup(): Promise<void> {
  const scratch = await mkdtemp(path.join(tmpdir(), 'consumer-warm-up-'))
  try {
    await buildFixture(WARM_UP_ENTRY, scratch)
    // findBrowser rejects only when no candidate is executable.
    const executable = await findBrowser().catch(() => undefined)
    if (executable) await (await openSession(executable)).close()
  } catch (error) {
    // The warm-up's own failure is the one to report, not a failed removal after it.
    await rm(scratch, { recursive: true, force: true }).catch(() => undefined)
    throw error
  }
  await rm(scratch, { recursive: true, force: true })
}

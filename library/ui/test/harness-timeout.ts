// A consumer harness builds or serves its page and starts Chromium inside `beforeAll`. The first suites of a run pay
// the runner's cold start together (each took 18 to 58 s on a loaded CI runner), so 30 s timed out before any test.
export const HARNESS_START_TIMEOUT = 120_000

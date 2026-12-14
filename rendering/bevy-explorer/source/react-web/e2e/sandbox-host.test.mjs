import assert from 'node:assert/strict'
import { test } from 'node:test'

globalThis.self = globalThis
globalThis.location = { origin: 'https://example.com' }
// What the host loads before a worker: its wasm modules, and the rewrite's tables and library as text.
globalThis.fetch = async input => {
  const url = String(input)
  if (url.endsWith('.wasm')) {
    return new Response(Uint8Array.of(0, 97, 115, 109, 1, 0, 0, 0), {
      headers: { 'Content-Type': 'application/wasm' },
    })
  }
  return url.includes('/pkg-rewrite/') ? new Response('') : new Response(null, { status: 404 })
}

const { createSandboxHost } = await import('../../deploy/web/engine/sandbox_host.js')

const serviceWorker = new EventTarget()
Object.defineProperty(globalThis, 'navigator', { value: { serviceWorker } })

test('a sandbox retries on worker takeover and reports unresolved policy failure once', { timeout: 2000 }, async () => {
  const attempts = []
  const failures = []
  const policyDeferred = Promise.withResolvers()
  serviceWorker.controller = {}

  globalThis.Worker = class {
    postMessage({ payload }) {
      attempts.push(payload.retryIfPolicyMissing)
      queueMicrotask(() => {
        const reply = type => this.onmessage?.({ data: { type, killToken: payload.killToken } })
        if (attempts.length === 1) {
          reply('POLICY_RETRY')
          policyDeferred.resolve()
        } else {
          reply('INIT_COMPLETE')
          if (attempts.length > 2) reply('POLICY_MISSING')
        }
      })
    }
  }

  const host = createSandboxHost({
    compiledModule: {},
    sharedMemory: {},
    onWorkerCrash: error => assert.fail(error),
    onScenePolicyMissing: () => failures.push('policy missing'),
  })
  const boot = host.spawn()
  await policyDeferred.promise
  assert.deepEqual(attempts, [true])
  serviceWorker.controller = {}
  serviceWorker.dispatchEvent(new Event('controllerchange'))
  await boot
  assert.deepEqual(attempts, [true, false])
  assert.deepEqual(failures, [])

  delete navigator.serviceWorker
  await host.spawn()
  await host.spawn()
  assert.deepEqual(attempts, [true, false, false, false])
  assert.deepEqual(failures, ['policy missing'])
})

test('a late kill for an exited scene does not arm shutdown on the next use of its ID', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const shutdowns = []
  let reply
  globalThis.Worker = class {
    postMessage({ type, payload }) {
      if (type === 'SHUTDOWN') {
        shutdowns.push(this)
        return
      }
      reply = (type, sceneId) => this.onmessage({ data: { type, sceneId, killToken: payload.killToken } })
      queueMicrotask(() => reply('INIT_COMPLETE'))
    }
  }
  const host = createSandboxHost({ compiledModule: {}, sharedMemory: {}, onWorkerCrash: error => assert.fail(error) })
  await host.spawn()
  reply('SCENE_READY', 42n)
  reply('SHUTDOWN_COMPLETE', 42n)
  host.terminate(42n)

  // Reusing the ID makes any stale pending kill observable at the host boundary.
  await host.spawn()
  reply('SCENE_READY', 42n)
  t.mock.timers.tick(5000)
  assert.equal(shutdowns.length, 0)

  // In the opposite order, the exit must not swallow a later kill for the same ID.
  host.terminate(42n)
  reply('SHUTDOWN_COMPLETE', 42n)

  // A real kill before readiness must still escalate if the worker stays alive.
  host.terminate(42n)
  await host.spawn()
  reply('SCENE_READY', 42n)
  t.mock.timers.tick(5000)
  assert.equal(shutdowns.length, 1)
})

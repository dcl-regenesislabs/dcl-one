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

test('scene shutdown releases tracked IDs in either message order', async t => {
  t.mock.method(console, 'debug', () => {})
  let reply
  globalThis.Worker = class {
    postMessage({ payload }) {
      reply = (type, sceneId) => this.onmessage({ data: { type, sceneId, killToken: payload.killToken } })
      queueMicrotask(() => reply('INIT_COMPLETE'))
    }
  }

  // Observe the host's private sets only during construction. No diagnostic API in production.
  const sets = []
  const NativeSet = globalThis.Set
  let host
  try {
    globalThis.Set = class extends NativeSet {
      constructor(...args) {
        super(...args)
        sets.push(this)
      }
    }
    host = createSandboxHost({ compiledModule: {}, sharedMemory: {}, onWorkerCrash: error => assert.fail(error) })
  } finally {
    globalThis.Set = NativeSet
  }

  for (let id = 1n; id <= 100n; id++) {
    await host.spawn()
    if (id % 3n === 0n) host.terminate(id)
    reply('SCENE_READY', id)
    if (id % 3n === 1n) host.terminate(id)
    reply('SHUTDOWN_COMPLETE', id)
    if (id % 3n === 2n) host.terminate(id)
  }
  assert.ok(sets.length > 0)
  assert.equal(sets.flatMap(set => [...set]).filter(value => typeof value === 'bigint').length, 0)
})

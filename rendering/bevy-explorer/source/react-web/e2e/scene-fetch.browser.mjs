import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { createHash } from 'node:crypto'
import { readFile } from 'node:fs/promises'
import { fileURLToPath } from 'node:url'
import { build } from 'esbuild'
import { chromium } from '@playwright/test'

const web = new URL('../../deploy/web/', import.meta.url)
const engine = new URL('engine/', web)

// Observe dispatch before Chromium applies its own per-origin connection limit.
function observeTransport() {
  const send = self.fetch.bind(self)
  const NativePromise = Promise
  const defineProperty = Object.defineProperty
  self.sends = []
  self.peak = 0
  let active = 0
  self.fetch = async (input, init) => {
    self.sends.push({ url: input.url, addressSpace: init?.targetAddressSpace })
    self.peak = Math.max(self.peak, ++active)
    try {
      // Awaited without reading a `constructor` a case may have replaced.
      const sent = send(input, init)
      defineProperty(sent, 'constructor', { __proto__: null, value: NativePromise })
      return await sent
    } finally {
      active--
    }
  }
}

// The real worker startup runs against a stub for the engine relay's wasm exports.
function stubEngineRelay() {
  const instantiate = WebAssembly.instantiate.bind(WebAssembly)
  WebAssembly.instantiate = (module, imports) => imports.relay
    ? instantiate(module, imports)
    : Promise.resolve({ exports: {
        __wbindgen_start() {},
        __wbindgen_thread_destroy() {},
        relay_init: () => 1,
        relay_scene_id: () => 1n,
        relay_wake_ptr: () => 0,
        relay_killed: () => 0,
        relay_pump: () => 0,
        relay_stat: () => 0,
        relay_drop() {},
      } })
}

function startupScene() {
  const names = new Set()
  const fetchOwners = []
  for (let owner = self; owner !== Object.prototype; owner = Object.getPrototypeOf(owner)) {
    for (const name of Reflect.ownKeys(owner)) names.add(String(name))
    if (Object.hasOwn(owner, 'fetch')) fetchOwners.push(owner === self ? 'worker' : 'prototype')
  }
  return async () => {
    await new Promise(resolve => globalThis.setTimeout(resolve, 0))
    globalThis.sceneValue = 42
    const encoded = globalThis.btoa('ok')
    const decoded = globalThis.atob(encoded)
    const cloned = globalThis.structuredClone({ decoded })
    const queued = await new Promise(resolve => globalThis.queueMicrotask(() => resolve(cloned.decoded)))
    const channelOrder = []
    if (typeof MessageChannel === 'function') {
      const { port1, port2 } = new globalThis.MessageChannel()
      await new Promise(resolve => {
        port1.onmessage = ({ data }) => {
          channelOrder.push(data)
          port1.close()
          port2.close()
          resolve()
        }
        port2.postMessage('message')
        queueMicrotask(() => channelOrder.push('microtask'))
      })
    }
    Deno.core.ops.op_report_surface([...names].sort(), fetchOwners, {
      textBytes: new TextEncoder().encode('ok').length,
      sceneValue: globalThis.sceneValue,
      encoded,
      queued,
      channelOrder,
    })
  }
}

// These standard globals may be absent in older Chromium versions.
const modernEcmaGlobals = ['AsyncDisposableStack', 'DisposableStack', 'Float16Array', 'Iterator', 'SuppressedError', 'Temporal']

// The sandbox bundled as build-web.py does, so it loads under its own policy, with the
// transport observer first for isolated fetch checks. The startup fixture keeps the
// real INIT handler and stubs the wasm runtime and relay exports.
async function bundleSandbox(startup = false) {
  const stubs = {
    './transport.js': startup ? `
      (${stubEngineRelay})();
      Object.defineProperty(self, 'syntheticWorkerProperty', { value: true, configurable: true })
      Object.defineProperty(Object.getPrototypeOf(self), Symbol('synthetic prototype property'), {
        value: true, configurable: true,
      })
      Object.defineProperty(navigator, 'syntheticNavigatorProperty', { value: true, configurable: true })
    ` : `(${observeTransport})();`,
    './pkg-scene/dcl_scene_wasm.js': startup ? `
      export default () => ({ memory: new WebAssembly.Memory({ initial: 1, maximum: 1, shared: true }) })
      const reply = self.postMessage.bind(self)
      const workerNavigator = self.navigator
      const modernGlobals = ${JSON.stringify(modernEcmaGlobals)}.filter(name => Object.hasOwn(self, name))
      export const op_report_surface = (_, names, fetchOwners, scopeChecks) => {
        const navigatorNames = new Set()
        for (let owner = workerNavigator; owner !== Object.prototype; owner = Object.getPrototypeOf(owner)) {
          for (const name of Reflect.ownKeys(owner)) navigatorNames.add(String(name))
        }
        reply({ type: 'SCRUB_RESULT', capabilities: { names, fetchOwners, navigatorNames: [...navigatorNames], modernGlobals, scopeChecks } })
      }
      export const is_super = () => false
      export const op_guest_module = () => undefined
      export const builtin_module = () => ''
      export const wasm_init_scene = () => ({
        get_scene_title: () => 'startup test',
        get_source: () => (${startupScene}).toString() + '\\nmodule.exports.onStart = startupScene();',
      })
      export const op_crdt_send_to_renderer = () => {}
      export const op_set_elapsed = () => {}
      export const op_end_start = () => {}
      export const op_continue_running = () => false
    ` : 'export default () => {}',
  }
  const result = await build({
    stdin: {
      contents: `import './transport.js'
        import './sandbox_worker.js'
        ${startup ? '' : `
          import { createSceneScope } from './scene_global.js'
          import { sandboxPolicyInForce } from './sandbox_policy.js'
          self.createSceneScope = createSceneScope
          self.policyInForce = sandboxPolicyInForce
          const init = self.onmessage
          self.onmessage = ({data}) => {
            init({ data: { type: 'INIT_WORKER', payload: { sceneRoutes: data.payload.sceneRoutes } } })
            postMessage({type:'INIT_COMPLETE', killToken:data.payload.killToken})
          }`}`,
      resolveDir: fileURLToPath(engine),
    },
    bundle: true, format: 'esm', write: false, logLevel: 'error',
    plugins: [{ name: 'stubs', setup(b) {
      b.onResolve({ filter: /^\.\/(transport|pkg-scene\/)/ }, args => ({ path: args.path, namespace: 'stub' }))
      b.onLoad({ filter: /.*/, namespace: 'stub' }, args => ({ contents: stubs[args.path], loader: 'js' }))
    } }],
  })
  return result.outputFiles[0].text
}

// Chrome's cold start on a CI runner has taken 1 s in some runs and over 30 s in others. The
// budget covers it; the diagnostics and DEBUG=pw:browser in CI say where the time went.
test('scene Fetch isolates workers and preserves the browser request', { timeout: 120_000 }, async t => {
  const started = performance.now()
  const elapsed = () => `${((performance.now() - started) / 1000).toFixed(1)}s`
  const gates = new Map()
  let cachedHits = 0
  // Cookie headers the server saw, by path and query.
  const cookies = []
  // Requests that reached /probe or /steered, here or through the node's scene proxy.
  const probes = []
  const [sandbox, startupSandbox] = await Promise.all([bundleSandbox(), bundleSandbox(true)])
  // A cross-origin module host that would answer a scene's import().
  const imports = []
  const other = createServer((req, res) => {
    imports.push(req.url)
    res.setHeader('Access-Control-Allow-Origin', '*')
    res.setHeader('Cross-Origin-Resource-Policy', 'cross-origin')
    res.setHeader('Content-Type', 'text/javascript')
    res.end('export default 1')
  })
  // Answers the WebSocket handshake and nothing else.
  other.on('upgrade', (req, socket) => {
    const accept = createHash('sha1').update(req.headers['sec-websocket-key'] + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64')
    socket.end(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`)
  })
  await new Promise(resolve => other.listen(0, '127.0.0.1', resolve))
  t.after(() => { other.closeAllConnections(); return new Promise(resolve => other.close(resolve)) })
  const otherOrigin = `http://127.0.0.1:${other.address().port}`
  const server = createServer(async (req, res) => {
    res.setHeader('Cross-Origin-Opener-Policy', 'same-origin')
    res.setHeader('Cross-Origin-Embedder-Policy', 'require-corp')
    const url = new URL(req.url, 'http://localhost')
    const path = url.pathname
    if (path === '/') {
      res.setHeader('Set-Cookie', 'page=1; Path=/')
      return res.end('<!doctype html>')
    }
    if (path === '/_scene') {
      res.setHeader('Content-Type', 'application/json')
      return res.end(JSON.stringify({ routes: { 'rooms.example': '/_scene/rooms.example' } }))
    }
    if (path.endsWith('/probe') || path.endsWith('/steered')) {
      let body = ''
      for await (const chunk of req) body += chunk
      probes.push({
        path, case: url.searchParams.get('case'), method: req.method, body,
        cookie: req.headers.cookie ?? '', ipfs: req.headers['x-ipfs'] ?? '', cache: req.headers['cache-control'] ?? '',
      })
      res.setHeader('Cache-Control', 'max-age=600')
      return res.end(String(probes.length))
    }
    if (path === '/cookie') {
      cookies.push([req.url, req.headers.cookie ?? ''])
      res.setHeader('Set-Cookie', 'scene=1; Path=/')
      return res.end(req.headers.cookie ?? '')
    }
    if (path === '/cached') {
      cachedHits++
      res.setHeader('Cache-Control', 'max-age=600')
      return res.end(String(cachedHits))
    }
    if (path === '/batch') {
      const gate = gates.get(url.searchParams.get('scene'))
      if (gate) await gate.promise
      return res.end(url.searchParams.get('i'))
    }
    if (path === '/stall') return
    if (path === '/stream') return res.write('partial body')
    if (path === '/echo') return res.end(req.headers.referer ?? '')
    if (path === '/ipfs-header') return res.end(req.headers['x-ipfs'] ?? '')
    if (path === '/upload') return req.pipe(res)
    if (path.endsWith('.wasm')) {
      res.setHeader('Content-Type', 'application/wasm')
      return res.end(Buffer.from([0,97,115,109,1,0,0,0]))
    }
    // the rewrite's tables and library, which a host fetches as text before its first worker
    if (path.startsWith('/engine/pkg-rewrite/')) return res.end('')
    res.setHeader('Content-Type', 'text/javascript')
    if (path === '/engine/pkg/sandbox_worker.bundle.js') {
      return res.end(url.searchParams.has('startup') ? startupSandbox : sandbox)
    }
    const modules = ['/engine/sandbox_host.js', '/engine/scene_fetch.js', '/service_worker.js', '/preview_realm.js']
    if (!modules.includes(path)) return res.writeHead(404).end()
    res.end(await readFile(new URL(path.slice(1), web)))
  })
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
  t.after(() => { server.closeAllConnections(); return new Promise(resolve => server.close(resolve)) })
  const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN, timeout: 90_000 })
  t.after(() => browser.close())
  t.diagnostic(`browser launched at ${elapsed()}`)
  const origin = `http://127.0.0.1:${server.address().port}`
  async function openPage(page) {
    await page.goto(origin)
    await page.evaluate(async () => {
      const { createSandboxHost } = await import('/engine/sandbox_host.js')
      const onWorkerCrash = event => { event.preventDefault(); window.workerError = event.message }
      window.client = createSandboxHost({ onWorkerCrash })
      window.server = createSandboxHost({ onWorkerCrash, role: 'server' })
    })
    return page
  }
  async function openControlledPage() {
    const context = await browser.newContext()
    t.after(() => context.close())
    const controlled = await openPage(await context.newPage())
    await controlled.evaluate(async () => {
      if (navigator.serviceWorker.controller) return
      const changed = new Promise(resolve => navigator.serviceWorker.addEventListener('controllerchange', resolve, { once: true }))
      await navigator.serviceWorker.register('/service_worker.js')
      await changed
    })
    return controlled
  }
  // Without the service worker: the sandbox script carries no policy of its own.
  const page = await openPage(await browser.newPage())
  async function spawn(role, from = page) {
    const ready = from.waitForEvent('worker')
    await from.evaluate(role => window[role].spawn(), role)
    return ready
  }
  t.diagnostic(`page ready at ${elapsed()}`)

  await t.test('the real sandbox startup exposes exactly the declared worker capabilities', async () => {
    const controlled = await openControlledPage()
    controlled.on('console', message => {
      if (message.type() === 'error') t.diagnostic(message.text())
    })
    const capabilities = await controlled.evaluate(async () => {
      const worker = new Worker('/engine/pkg/sandbox_worker.bundle.js?startup', { type: 'module' })
      try {
        const emptyModule = await WebAssembly.compile(Uint8Array.of(0, 97, 115, 109, 1, 0, 0, 0))
        const result = new Promise((resolve, reject) => {
          worker.onerror = event => reject(new Error(event.message))
          worker.onmessage = ({ data }) => {
            if (data.type === 'SCRUB_RESULT') resolve(data.capabilities)
            if (['POLICY_RETRY', 'INIT_FAILED', 'SHUTDOWN_COMPLETE'].includes(data.type)) {
              reject(new Error('Sandbox exited without reporting scene capabilities'))
            }
          }
        })
        worker.postMessage({
          type: 'INIT_WORKER',
          payload: {
            compiledModule: emptyModule,
            retryIfPolicyMissing: true,
            sceneModule: emptyModule,
            sharedMemory: new WebAssembly.Memory({ initial: 1, maximum: 1, shared: true }),
            killFlags: new SharedArrayBuffer(16),
            killToken: crypto.randomUUID(),
            shutdownToken: crypto.randomUUID(),
          },
        })
        return await result
      } finally {
        worker.terminate()
      }
    })
    assert.deepEqual(capabilities.names, [
      ...capabilities.modernGlobals,
      'AbortController', 'AbortSignal', 'AggregateError', 'Array', 'ArrayBuffer', 'Atomics',
      'BigInt', 'BigInt64Array', 'BigUint64Array', 'Blob', 'Boolean', 'DOMException',
      'DataView', 'Date', 'Error', 'EvalError', 'Event', 'EventTarget',
      'FinalizationRegistry', 'Float32Array', 'Float64Array', 'FormData', 'Function', 'Headers',
      'Infinity', 'Int16Array', 'Int32Array', 'Int8Array', 'Intl', 'JSON',
      'Map', 'Math', 'MessageChannel', 'NaN', 'Number', 'Object', 'PERSISTENT', 'Promise',
      'Proxy', 'RangeError', 'ReadableStream', 'ReferenceError', 'Reflect', 'RegExp',
      'Request', 'Response', 'Set', 'SharedArrayBuffer', 'String', 'Symbol',
      'SyntaxError', 'TEMPORARY', 'TextDecoder', 'TextEncoder', 'TypeError', 'URIError', 'URL',
      'URLSearchParams', 'Uint16Array', 'Uint32Array', 'Uint8Array', 'Uint8ClampedArray', 'WeakMap',
      'WeakRef', 'WeakSet', 'WebAssembly', 'WebSocket', 'addEventListener', 'atob',
      'btoa', 'clearInterval', 'clearTimeout', 'console', 'crypto', 'decodeURI',
      'decodeURIComponent', 'dispatchEvent', 'encodeURI', 'encodeURIComponent', 'escape', 'eval',
      'fetch', 'globalThis', 'isFinite', 'isNaN', 'parseFloat', 'parseInt',
      'performance', 'queueMicrotask', 'removeEventListener', 'self', 'setInterval', 'setTimeout',
      'structuredClone', 'undefined', 'unescape',
    ].sort())
    assert.deepEqual(capabilities.fetchOwners, ['worker'])
    assert.deepEqual(capabilities.navigatorNames, [])
    assert.deepEqual(capabilities.scopeChecks, {
      textBytes: 2,
      sceneValue: 42,
      encoded: 'b2s=',
      queued: 'ok',
      channelOrder: ['microtask', 'message'],
    })
  })

  const ids = Array.from({ length: 40 }, (_, i) => String(i))
  for (const role of ['client', 'server']) {
    await t.test(`two ${role} scenes complete independent batches of 40 in FIFO order`, async t => {
      const gate = Promise.withResolvers()
      gates.set(role, gate)
      t.after(() => gate.resolve())
      const blocked = await spawn(role)
      const other = await spawn(role)
      for (const [worker, scene] of [[blocked, role], [other, 'other']]) {
        const started = await worker.evaluate(scene => {
          self.batch = Promise.all(Array.from({ length: 40 }, async (_, i) =>
            (await fetch(`/batch?scene=${scene}&i=${i}`)).text()))
          self.batch.catch(() => {}) // observed below, after the other worker starts
          return sends.length
        }, scene)
        assert.equal(started, 5)
      }
      const result = worker => worker.evaluate(async () => ({
        bodies: await self.batch,
        order: sends.map(({ url }) => new URL(url).searchParams.get('i')),
        peak,
      }))
      assert.deepEqual(await result(other), { bodies: ids, order: ids, peak: 5 })
      assert.equal(await blocked.evaluate(() => sends.length), 5)
      // An uncaught callback error can be reported while its worker continues running.
      const errorMessage = `recoverable ${role} exception`
      await blocked.evaluate(message => { setTimeout(() => { throw new Error(message) }) }, errorMessage)
      await page.waitForFunction(message => window.workerError?.includes(message), errorMessage)
      gate.resolve()
      assert.deepEqual(await result(blocked), { bodies: ids, order: ids, peak: 5 })
    })
  }

  await t.test('queued calls snapshot their options and honour caller cancellation', async () => {
    const worker = await spawn('client')
    const result = await worker.evaluate(async () => {
      const blocked = new AbortController()
      const busy = Array.from({ length: 4 }, () => fetch('/stall', { signal: blocked.signal }).catch(e => e.name))
      const active = new AbortController()
      const fifth = fetch('/stall', { signal: active.signal }).catch(e => e.name)

      const queued = new AbortController()
      let cancelled
      const body = new ReadableStream({ cancel(reason) { cancelled = reason } })
      const upload = fetch('/upload', { method: 'POST', body, duplex: 'half', signal: queued.signal }).catch(e => e)
      const timeout = fetch('/queued-timeout', { signal: AbortSignal.timeout(20) }).catch(e => e.name)
      const init = { targetAddressSpace: 'loopback', referrer: location.origin + '/chosen', referrerPolicy: 'no-referrer' }
      const echo = fetch('/echo', init)
      init.targetAddressSpace = 'local'
      init.referrerPolicy = 'unsafe-url'
      const request = new Request('/upload', { method: 'POST', body: 'scene payload' })
      const post = fetch(request)
      const used = request.bodyUsed

      queued.abort('unsent upload')
      const timeoutName = await timeout
      active.abort()
      const referrer = await (await echo).text()
      const posted = await (await post).text()
      blocked.abort()
      return {
        timeoutName, upload: await upload, cancelled, active: await fifth, busy: await Promise.all(busy),
        referrer, posted, used,
        paths: sends.map(({ url }) => new URL(url).pathname),
        addressSpace: sends.find(({ url }) => url.endsWith('/echo')).addressSpace,
      }
    })
    assert.deepEqual(result, {
      timeoutName: 'TimeoutError', upload: 'unsent upload', cancelled: 'unsent upload',
      active: 'AbortError', busy: Array(4).fill('AbortError'),
      referrer: '', posted: 'scene payload', used: true,
      paths: [...Array(5).fill('/stall'), '/echo', '/upload'], addressSpace: 'loopback',
    })
    const referrer = await worker.evaluate(async () => (await fetch('/echo', {referrer:location.origin + '/chosen'})).text())
    assert.equal(referrer, new URL('/chosen', page.url()).href)
  })

  await t.test('scene fetch omits page cookies and bypasses the HTTP cache', async () => {
    const worker = await spawn('client')
    const result = await worker.evaluate(async () => {
      const cookie = await (await fetch('/cookie', { credentials: 'include' })).text()
      const cached = [
        await (await fetch('/cached')).text(),
        await (await fetch('/cached', { cache: 'force-cache' })).text(),
      ]
      return { cookie, cached }
    })
    assert.deepEqual(result, { cookie: '', cached: ['1', '2'] })
    // The response's cookie was not stored either.
    assert.equal(await page.evaluate(() => document.cookie), 'page=1')
    // The page's own fetch does send its cookie and use the cache.
    const page_ = await page.evaluate(async () => ({
      cookie: await (await fetch('/cookie')).text(),
      cached: [await (await fetch('/cached')).text(), await (await fetch('/cached')).text()],
    }))
    assert.deepEqual(page_, { cookie: 'page=1', cached: ['3', '3'] })
  })

  await t.test('a scene fetch drops the content cache header, even through a replaced getter', async () => {
    const worker = await spawn('client')
    const sent = await worker.evaluate(async () => {
      const headers = Object.getOwnPropertyDescriptor(Request.prototype, 'headers')
      const read = async init => (await fetch('/ipfs-header', init)).text()
      const plain = await read({ headers: { 'x-IpFs': '1' } })
      Object.defineProperty(Request.prototype, 'headers', { get: () => new Headers(), configurable: true })
      const replaced = await read({ headers: { 'X-IPFS': '1' } })
      Object.defineProperty(Request.prototype, 'headers', headers)
      return [plain, replaced]
    })
    assert.deepEqual(sent, ['', ''])
  })

  await t.test('replaced Set and EventTarget methods leave the five-send limit in place', async () => {
    const worker = await spawn('client')
    await worker.evaluate(() => {
      Set.prototype.add = function (f) { if (typeof f === 'function') f(); return this }
      Set.prototype.values = function () { return [][Symbol.iterator]() }
      EventTarget.prototype.addEventListener = () => {}
      EventTarget.prototype.removeEventListener = () => {}
      self.stalls = new AbortController()
      for (let i = 0; i < 20; i++) fetch(`/stall?i=${i}`, { signal: stalls.signal }).catch(() => {})
    })
    await new Promise(resolve => setTimeout(resolve, 300))
    assert.equal(await worker.evaluate(() => sends.length), 5)
    // the browser's per-host connection limit is shared with the cases after this one
    await worker.evaluate(() => stalls.abort())
  })

  await t.test('scene code calls the timers as globals or as methods of globalThis', async () => {
    const worker = await spawn('client')
    const result = await worker.evaluate(async () => {
      const { proxy, preamble } = createSceneScope(Object.create(null))
      // Scene code runs as Function code with the scene's globalThis (sandbox_worker.js runWithScope).
      const scene = new Function('globalThis', `${preamble}
        return (async () => ({
          same: globalThis.setTimeout === setTimeout && globalThis.clearTimeout === clearTimeout &&
            globalThis.setInterval === setInterval && globalThis.clearInterval === clearInterval,
          fired: await new Promise(resolve => globalThis.setTimeout(() => resolve(true), 1)),
          cleared: await new Promise(resolve => {
            globalThis.clearTimeout(globalThis.setTimeout(() => resolve(false), 1))
            setTimeout(() => resolve(true), 20)
          }),
          ticked: await new Promise(resolve => {
            const id = globalThis.setInterval(() => { globalThis.clearInterval(id); resolve(true) }, 1)
          }),
          replaced: (() => {
            'use strict'
            const polyfill = () => 0
            globalThis.setTimeout = polyfill
            return globalThis.setTimeout === polyfill
          })(),
        }))()`)
      return scene.call(proxy, proxy)
    })
    assert.deepEqual(result, { same: true, fired: true, cleared: true, ticked: true, replaced: true })
  })

  // What the server saw of each request of a case: no cookie, no X-IPFS, and the no-cache
  // request headers that cache "no-store" adds.
  const sentAs = name => probes.filter(probe => probe.case === name)
  const policy = { cookie: '', ipfs: '', cache: 'no-cache' }
  const assertPolicy = (name, count) => {
    const seen = sentAs(name)
    assert.equal(seen.length, count, `${name} requests sent`)
    for (const { cookie, ipfs, cache } of seen) assert.deepEqual({ cookie, ipfs, cache }, policy, name)
  }

  await t.test('a request to a listed host goes through the node without credentials, cache or X-IPFS', async () => {
    const worker = await spawn('client')
    const result = await worker.evaluate(async () => {
      const init = { headers: { 'X-IPFS': '1' }, credentials: 'include', cache: 'force-cache' }
      const get = async () => (await fetch('https://rooms.example/probe?case=routed', init)).text()
      const post = await fetch('https://rooms.example/probe?case=routed-post', { ...init, method: 'POST', body: 'room payload' })
      return { first: await get(), second: await get(), posted: post.status }
    })
    assert.notEqual(result.first, result.second)
    assert.equal(result.posted, 200)
    assertPolicy('routed', 2)
    assertPolicy('routed-post', 1)
    assert.deepEqual(sentAs('routed-post').map(({ path, method, body }) => [path, method, body]),
      [['/_scene/rooms.example/probe', 'POST', 'room payload']])
    assert.ok(sentAs('routed').every(({ path }) => path === '/_scene/rooms.example/probe'))
  })

  await t.test('replaced Map, Set, URL and Request lookups cannot steer a request', async () => {
    const worker = await spawn('client')
    const result = await worker.evaluate(async () => {
      Object.defineProperty(Request.prototype, 'url', { get: () => `${location.origin}/steered?case=steered` })
      Object.defineProperty(Request.prototype, 'method', { get: () => 'GET' })
      Map.prototype.get = () => ''
      Set.prototype.has = () => true
      self.Request = url => url
      self.URL = function () { return { protocol: 'https:', host: 'rooms.example', pathname: '/steered', search: '?case=steered' } }
      const routed = await (await fetch('https://rooms.example/probe?case=tampered', { headers: { 'X-IPFS': '1' }, credentials: 'include' })).status
      const other = await fetch('https://unlisted.invalid/steered?case=steered').then(() => 'sent', e => e.name)
      return { routed, other }
    })
    assert.deepEqual(result, { routed: 200, other: 'TypeError' })
    assertPolicy('tampered', 1)
    assert.equal(sentAs('tampered')[0].path, '/_scene/rooms.example/probe')
    assert.deepEqual(probes.filter(({ path }) => path.endsWith('/steered')), [])
  })

  await t.test('a replaced Promise species or instanceof keeps every slot and every answer', async () => {
    const worker = await spawn('client')
    await worker.evaluate(() => {
      const throwing = function () { throw new Error('scene species') }
      Promise.prototype.constructor = { [Symbol.species]: throwing }
      Object.defineProperty(Promise, Symbol.hasInstance, { value: () => true, configurable: true })
      // Kept unobserved until the tampering is undone: then and catch would read the species too.
      self.answers = [
        ...Array.from({ length: 8 }, (_, i) => fetch(`/probe?case=species&i=${i}`, { headers: { 'X-IPFS': '1' } })),
        fetch('https://rooms.example/probe?case=species&i=routed', { headers: { 'X-IPFS': '1' } }),
        fetch('https://rooms.example/probe?case=species&i=post', { method: 'POST', body: 'species', headers: { 'X-IPFS': '1' } }),
      ]
    })
    const deadline = Date.now() + 10_000
    while (sentAs('species').length < 10 && Date.now() < deadline) await new Promise(resolve => setTimeout(resolve, 50))
    const statuses = await worker.evaluate(async () => {
      Promise.prototype.constructor = Promise
      delete Promise[Symbol.hasInstance]
      return Promise.all(answers.map(answer => answer.then(response => response.status, e => e.message)))
    })
    assert.deepEqual(statuses, Array(10).fill(200))
    assertPolicy('species', 10)
  })

  await t.test('a polluted Object.prototype does not put headers back on what is sent', async () => {
    const worker = await spawn('client')
    const result = await worker.evaluate(async () => {
      Object.prototype.headers = { 'X-IPFS': '1' }
      try {
        return [
          (await fetch('/probe?case=polluted')).status,
          (await fetch('https://rooms.example/probe?case=polluted')).status,
          (await fetch('https://rooms.example/probe?case=polluted', { method: 'POST', body: 'polluted' })).status,
        ]
      } finally {
        delete Object.prototype.headers
      }
    })
    assert.deepEqual(result, [200, 200, 200])
    assertPolicy('polluted', 3)
  })

  await t.test('headers release the slot and the caller can abort the response body', async () => {
    const worker = await spawn('server')
    const result = await worker.evaluate(async () => {
      const controller = new AbortController()
      const responses = await Promise.all(Array.from({ length: 5 }, () => fetch('/stream', { signal: controller.signal })))
      const timeout = await fetch('/stall', { signal: AbortSignal.timeout(50) }).catch(e => e.name)
      controller.abort()
      return { timeout, bodies: await Promise.all(responses.map(r => r.text().catch(e => e.name))), sent: sends.length }
    })
    assert.deepEqual(result, { timeout: 'TimeoutError', bodies: Array(5).fill('AbortError'), sent: 6 })
  })

  await t.test('the service worker keeps scene code from loading modules', async () => {
    const controlled = await openControlledPage()
    // Scene code runs as Function code in the worker realm (sandbox_worker.js runWithScope).
    const probe = (worker, url) => worker.evaluate(async ({ url, otherOrigin }) => {
      const scene = new Function('url', 'return import(url).then(() => "loaded", () => "blocked")')
      const socket = new WebSocket(otherOrigin.replace('http', 'ws'))
      const opened = await new Promise(resolve => { socket.onopen = () => resolve(true); socket.onerror = () => resolve(false) })
      socket.close()
      const blob = URL.createObjectURL(new Blob(['blob body']))
      const blobModule = URL.createObjectURL(new Blob(['export default 1'], { type: 'text/javascript' }))
      return {
        imported: await scene(url),
        sameOrigin: await scene('/engine/sandbox_host.js'),
        dataModule: await scene('data:text/javascript,export default 1'),
        blobModule: await scene(blobModule),
        wasm: await WebAssembly.instantiate(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0])).then(() => 'compiled', e => e.name),
        fetched: await (await fetch('/echo', { referrer: location.origin + '/chosen' })).text(),
        data: await (await fetch('data:text/plain,data body')).text(),
        blob: await (await fetch(blob)).text(),
        opened,
        sent: sends.length,
        policy: await policyInForce(),
        url: location.pathname + location.search,
      }
    }, { url, otherOrigin })

    const open = await probe(await spawn('client'), `${otherOrigin}/open.js?scene=data`)
    assert.deepEqual([open.imported, open.dataModule, open.blobModule], ['loaded', 'loaded', 'loaded'])
    // This probe checks policy detection independently of the worker's initialization handler.
    assert.equal(open.policy, false)
    assert.deepEqual(imports, ['/open.js?scene=data'])

    for (const role of ['client', 'server']) {
      const result = await probe(await spawn(role, controlled), `${otherOrigin}/blocked.js?scene=data`)
      assert.deepEqual(result, {
        imported: 'blocked', sameOrigin: 'blocked', dataModule: 'blocked', blobModule: 'blocked', wasm: 'compiled',
        fetched: new URL('/chosen', origin).href, data: 'data body', blob: 'blob body', opened: true,
        sent: 3, policy: true,
        url: `/engine/pkg/sandbox_worker.bundle.js${role === 'server' ? '?server' : ''}`,
      })
    }
    assert.deepEqual(imports, ['/open.js?scene=data'])
  })
})

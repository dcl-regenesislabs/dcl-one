import assert from 'node:assert/strict';
import { test } from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { initGpuCache } from '../engine/gpu_cache.js';

// Capture snapshots at the IndexedDB boundary, including the structured clone of the index.
const writes = [];
function request(result) {
  const req = { result };
  queueMicrotask(() => req.onsuccess({ target: req }));
  return req;
}

const db = {
  transaction() {
    const tx = {
      objectStore(name) {
        return {
          get: key => request(key === 'gpuCacheKey' ? 'test' : undefined),
          clear: () => request(),
          put(value, key) {
            writes.push({ name, key, value: structuredClone(value) });
          },
        };
      },
    };
    setImmediate().then(() => tx.oncomplete?.());
    return tx;
  },
};

globalThis.indexedDB = { open: () => request(db) };
globalThis.GPUAdapter = class {
  async requestDevice() {
    return {
      lost: new Promise(() => {}),
      createShaderModule: () => ({}),
      createPipelineLayout: () => ({}),
      createRenderPipeline: () => ({}),
      createRenderPipelineAsync: async () => ({}),
    };
  }
};

test('a burst persists one complete GPU index and the original descriptors', async () => {
  await initGpuCache('test', false);
  const device = await new GPUAdapter().requestDevice({});
  await setImmediate();
  const initialShaders = writes.filter(w => w.name === 'shader').map(w => w.key);
  writes.length = 0;
  const descriptor = { code: 'first' };
  const shader = device.createShaderModule(descriptor);
  descriptor.code = 'second';
  device.createShaderModule(descriptor);
  assert.equal(device.createShaderModule({ code: 'first' }), shader);
  const pipeline = device.createRenderPipeline({ label: 'sync' });
  await setImmediate();

  const indexes = writes.filter(w => w.name === 'requiredItems');
  assert.equal(indexes.length, 1);
  const index = indexes[0].value;
  assert(index.get('pipeline').has(pipeline.__gpu_hash));
  const shaders = writes.filter(w => w.name === 'shader');
  assert.deepEqual(shaders.map(w => JSON.parse(w.value)[0].code), ['first', 'second']);
  assert.deepEqual(index.get('shader'), new Set([...initialShaders, ...shaders.map(w => w.key)]));

  globalThis.allowADummyPipeline();
  const asyncDescriptor = { label: 'async' };
  device.createRenderPipeline(asyncDescriptor);
  asyncDescriptor.label = 'changed';
  await globalThis.waitForPipelines();
  const pipelines = writes.filter(w => w.name === 'pipeline');
  assert.deepEqual(pipelines.map(w => JSON.parse(w.value)[0].label), ['sync', 'async']);
  const latest = writes.filter(w => w.name === 'requiredItems').at(-1).value;
  assert.deepEqual(latest.get('pipeline'), new Set(pipelines.map(w => w.key)));
});

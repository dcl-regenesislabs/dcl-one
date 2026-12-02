// The scene worker global: what scene code may name, and what is removed before it runs.
// Kept apart from sandbox_worker.js, whose bundle must export nothing.

const ECMA_GLOBALS = [
  "AggregateError",
  "Array",
  "ArrayBuffer",
  "AsyncDisposableStack",
  "Atomics",
  "BigInt",
  "BigInt64Array",
  "BigUint64Array",
  "Boolean",
  "DataView",
  "Date",
  "decodeURI",
  "decodeURIComponent",
  "DisposableStack",
  "encodeURI",
  "encodeURIComponent",
  "Error",
  "escape",
  "eval",
  "EvalError",
  "FinalizationRegistry",
  "Float16Array",
  "Float32Array",
  "Float64Array",
  "Function",
  "Infinity",
  "Int16Array",
  "Int32Array",
  "Int8Array",
  "isFinite",
  "isNaN",
  "Intl",
  "Iterator",
  "JSON",
  "Map",
  "Math",
  "NaN",
  "Number",
  "Object",
  "parseFloat",
  "parseInt",
  "Promise",
  "Proxy",
  "RangeError",
  "ReferenceError",
  "Reflect",
  "RegExp",
  "Set",
  "SharedArrayBuffer",
  "String",
  "SuppressedError",
  "Symbol",
  "SyntaxError",
  "Temporal",
  "TypeError",
  "Uint16Array",
  "Uint32Array",
  "Uint8Array",
  "Uint8ClampedArray",
  "undefined",
  "unescape",
  "URIError",
  "WeakMap",
  "WeakRef",
  "WeakSet",
  "WebAssembly",
];

const WORKER_METHODS = [
  "setTimeout",
  "clearTimeout",
  "setInterval",
  "clearInterval",
  "atob",
  "btoa",
  "queueMicrotask",
  "structuredClone",
];

// The worker and the scoped scene share one explicit list. Worker-only entries support
// the WebAssembly runtime and the shared EventTarget prototype. Context entries are
// supplied by the sandbox.
// Keep indexedDB, caches and navigator.locks out of scene globals. They belong
// to the editor's saved folder handles, the engine content cache and the headless
// scene lifecycle, respectively.
const SCENE_GLOBALS = [
  ...ECMA_GLOBALS,
  ...WORKER_METHODS,
  "AbortController",
  "AbortSignal",
  "Blob",
  "DOMException",
  "Event",
  "EventTarget",
  "FormData",
  "Headers",
  // React-ECS uses local port messages to schedule work between turns.
  "MessageChannel",
  "ReadableStream",
  "Request",
  "Response",
  "TextDecoder",
  "TextEncoder",
  "URL",
  "URLSearchParams",
  "WebSocket",
  "performance",
];
const WORKER_GLOBALS = [
  ...SCENE_GLOBALS,
  "addEventListener",
  "console",
  "crypto",
  "dispatchEvent",
  "globalThis",
  "removeEventListener",
  "self",
];
const CONTEXT_GLOBALS = ["BroadcastChannel", "Deno", "console", "localStorage", "require"];
const sceneNames = new Set([...SCENE_GLOBALS, ...CONTEXT_GLOBALS, "fetch"]);
const workerNames = new Set(WORKER_GLOBALS);

// Chromium puts two immutable legacy file-system mode constants on the worker's
// prototype. Accept only their exact numeric values. They carry no capabilities.
const legacyConstants = new Map([["TEMPORARY", 0], ["PERSISTENT", 1]]);

export function createSceneScope(context, worker = self) {
  // WebIDL methods need the real worker as their receiver.
  for (const name of WORKER_METHODS) {
    const method = worker[name];
    if (typeof method === "function") {
      Object.defineProperty(context, name, { configurable: false, writable: true, value: method.bind(worker) });
    }
  }
  const proxy = new Proxy(context, {
    has() {
      return true;
    },
    get(_target, key) {
      if (key === "globalThis" || key === "global") return proxy;
      if (Object.hasOwn(context, key)) return context[key];
      return sceneNames.has(key) ? worker[key] : undefined;
    },
  });

  const preamble = [...sceneNames]
    .filter((name) => !CONTEXT_GLOBALS.includes(name) || Object.hasOwn(context, name))
    .map((name) => `const ${name} = globalThis.${name};`)
    .join("\n");
  return { proxy, preamble };
}

function prune(object, keep) {
  for (let owner = object; owner !== null && owner !== Object.prototype; owner = Object.getPrototypeOf(owner)) {
    for (const name of Reflect.ownKeys(owner)) {
      if (!keep(owner, name) && !Reflect.deleteProperty(owner, name)) {
        throw new Error(`Cannot remove unexpected scene global property ${String(name)}`);
      }
    }
  }
}

// Called after scene construction has captured its own OPFS scene_storage/<scene hash>/
// handle and before preloading modules or executing scene code.
export function scrubSceneGlobal(worker, sceneFetch) {
  prune(worker.navigator, () => false);
  prune(worker, (owner, name) => {
    if (workerNames.has(name)) return true;
    if (owner === worker && name === "fetch") return worker.fetch === sceneFetch;
    if (!legacyConstants.has(name)) return false;
    const descriptor = Object.getOwnPropertyDescriptor(owner, name);
    return !descriptor.configurable && descriptor.writable === false &&
      descriptor.value === legacyConstants.get(name);
  });
}

// Everything a scene sees: `require`, the `~system/*` modules it can ask
// for, `console`, and the few globals an SDK7 bundle expects. Evaluated once, before the
// scene, and answers with the two entry functions the Rust side calls.
//
// `__dcl` is the bridge to the container imports. It is taken off the global object here, so
// the scene can reach the engine only through what this file defines.
(function () {
    const dcl = globalThis.__dcl;
    delete globalThis.__dcl;

    // `fetch` and the rest of the web platform a scene's network code uses (web.js)
    const web = dcl.web(dcl);

    const EMPTY = new Uint8Array(0);

    // ---- the ~system modules ----

    const modules = {
        '~system/EngineApi': {
            async crdtSendToRenderer(message) {
                return { data: [await dcl.crdtSend(message.data)] };
            },
            async crdtGetState() {
                return { data: [await dcl.crdtRecv()] };
            },
            // the native core behind an SDK's components, for an SDK that looks for one
            ecs: dcl.ecs,
        },
        '~system/Runtime': {
            // a bare number to a scene, which a method's reply cannot be
            async getCameraFov() {
                return dcl.callMethod('Runtime/GetCameraFov', {}, true).fov;
            },
        },
        // Topic pub/sub answers as V8's module does: with nothing, and with the messages as an
        // array rather than the protocol's `{ messages }`, which is how scenes already read it.
        '~system/CommsApi': {
            async publishData(body) {
                await dcl.callMethod('CommsApi/PublishData', body, false);
            },
            async subscribeToTopic(body) {
                await dcl.callMethod('CommsApi/SubscribeToTopic', body, false);
            },
            async unsubscribeFromTopic(body) {
                await dcl.callMethod('CommsApi/UnsubscribeFromTopic', body, false);
            },
            async consumeMessages(body) {
                return (await dcl.callMethod('CommsApi/ConsumeMessages', body, false)).messages;
            },
        },
        // the enums V8's module carries beside its functions
        '~system/RestrictedActions': {
            ExplorerUi: enumOf([
                ['EU_SETTINGS', 0],
                ['EU_MAP', 1],
                ['EU_BACKPACK', 2],
                ['EU_CAMERA_REEL', 3],
                ['EU_COMMUNITIES', 4],
                ['EU_PLACES', 5],
                ['EU_EVENTS', 6],
                ['EU_ITEM_PURCHASE', 7],
                ['EU_SHOP', 8],
                ['EU_SHOP_NAMES', 9],
                ['UNRECOGNIZED', -1],
            ]),
            OpenExplorerUiResult: enumOf([
                ['UNSPECIFIED', 0],
                ['OPENED', 1],
                ['WAS_ALREADY_OPEN', 2],
                ['REJECTED_NOT_CURRENT_SCENE', 3],
                ['REJECTED_FEATURE_DISABLED', 4],
                ['REJECTED_NO_USER_GESTURE', 5],
                ['UNRECOGNIZED', -1],
            ]),
        },
        // As V8's module: its enum, and a value that is not a string goes to the engine as "",
        // so the engine alone decides the answer.
        '~system/SceneCredits': {
            GrantCreditsError: enumOf([
                ['GCE_UNSPECIFIED', 0],
                ['GCE_NOT_AVAILABLE', 1],
                ['GCE_INVALID_REQUEST', 2],
                ['GCE_RATE_LIMITED', 3],
                ['GCE_UNAVAILABLE', 4],
                ['GCE_NOT_AUTHORIZED', 5],
                ['GCE_RECIPIENT_NOT_CONNECTED', 6],
                ['GCE_PROGRAM_PAUSED', 7],
                ['GCE_OUTSIDE_SCHEDULE', 8],
                ['GCE_BUDGET_EXHAUSTED', 9],
                ['GCE_PROGRAM_CAP_REACHED', 10],
                ['GCE_PLAYER_CAP_REACHED', 11],
                ['GCE_REQUIREMENT_NOT_MET', 12],
                ['GCE_RECIPIENT_NOT_ELIGIBLE', 13],
                ['UNRECOGNIZED', -1],
            ]),
            async grantCredits(body) {
                const text = (value) => (typeof value === 'string' ? value : '');
                const request = body ?? {};
                return dcl.callMethod(
                    'SceneCredits/GrantCredits',
                    {
                        programId: text(request.programId),
                        recipient: text(request.recipient),
                        outcomeId: text(request.outcomeId),
                    },
                    false,
                );
            },
        },
        // The protocol's enum beside `request`, which is the generic method call.
        '~system/SceneStorage': {
            SceneStorageError: enumOf([
                ['SSE_UNAVAILABLE', 0],
                ['SSE_INVALID_REQUEST', 1],
                ['SSE_RATE_LIMITED', 2],
                ['SSE_NETWORK', 3],
                ['UNRECOGNIZED', -1],
            ]),
        },
        // The host strips, signs and sends; the response's headers are a `Headers` here, as
        // they are from V8's module.
        '~system/SignedFetch': {
            async signedFetch(body) {
                const reply = await dcl.callMethod('SignedFetch/SignedFetch', signedRequest(body), false);
                return { ...reply, headers: new web.Headers(reply.headers) };
            },
            async getHeaders(body) {
                return dcl.callMethod('SignedFetch/GetHeaders', signedRequest(body), false);
            },
        },
    };

    // an enum as generated code has it: each name to its number, and each number to its name
    function enumOf(entries) {
        const result = {};
        for (const [name, value] of entries) {
            result[name] = value;
            result[value] = name;
        }
        return result;
    }

    // A signed request's fields are checked as V8's module checks them, rather than converted
    // as a method's argument is: what is signed has to be what the scene meant to send. Its
    // headers, given as an object, pairs or a `Headers`, become the message's map.
    function signedRequest(body) {
        const url = body.url;
        const init = { ...body.init };
        if (init.method === null) init.method = undefined;
        if (init.body === null) init.body = undefined;
        if (
            typeof url !== 'string' ||
            (init.method !== undefined && typeof init.method !== 'string') ||
            (init.body !== undefined && typeof init.body !== 'string')
        ) {
            throw new TypeError('signed fetch URL, method and body must be strings');
        }
        const headers = Object.create(null);
        const add = (name, value) => {
            if (typeof name !== 'string' || typeof value !== 'string') {
                throw new TypeError('signed fetch headers must be strings');
            }
            headers[name] = name in headers ? `${headers[name]}, ${value}` : value;
        };
        const given = init.headers;
        if (Array.isArray(given)) {
            for (const [name, value] of given) add(name, value);
        } else if (given && typeof given.forEach === 'function') {
            given.forEach((value, name) => add(name, value));
        } else if (given) {
            for (const [name, value] of Object.entries(given)) add(name, value);
        }
        return { url, init: { method: init.method, body: init.body, headers } };
    }

    // Every other function of every `~system` module is a method of the scene API, called with
    // the object the scene passed and answered with the reply's object. One the host does not
    // have fails when it is called, not when the module is asked for.
    //
    // These few are answered before the call returns, which saves leaving the scene and coming
    // back for something the scene asks every tick.
    const answeredAtOnce = new Set([
        'EngineApi/Subscribe',
        'EngineApi/Unsubscribe',
        'EngineApi/SendBatch',
        'EngineApi/IsServer',
        'Runtime/GetWorldTime',
    ]);
    for (const [service, methods] of dcl.services()) {
        const module = (modules[`~system/${service}`] = modules[`~system/${service}`] || {});
        for (const method of methods) {
            const name = method[0].toLowerCase() + method.slice(1);
            const full = `${service}/${method}`;
            if (!module[name]) {
                module[name] = async (body) => dcl.callMethod(full, body, answeredAtOnce.has(full));
            }
        }
    }

    // ---- the system scene ----

    // The system scene's API is the module V8 gives it (`SystemApi.js`), run as it is over the
    // host's ops: each is called by its name with its arguments as JSON, and answers with its
    // result as JSON. The host says what ops there are and hands over the module, and refuses
    // both to any other scene, which then has neither the module nor the channel below.
    let system;
    function systemScene() {
        if (system !== undefined) return system;
        system = null;
        let described;
        try {
            described = JSON.parse(dcl.decode(dcl.callRaw('BevyExplorerApi/Describe', EMPTY, true)));
        } catch (_) {
            return system;
        }
        // an id an op takes as a bigint in V8 is a number here
        const asked = (name, args) =>
            dcl.encode(JSON.stringify([name, args], (_, value) => (typeof value === 'bigint' ? Number(value) : value)));
        const answer = (reply) => JSON.parse(dcl.decode(reply));
        const ops = {};
        for (const name of described.sync) {
            ops[name] = (...args) => answer(dcl.callRaw('BevyExplorerApi/Op', asked(name, args), true));
        }
        for (const name of described.async) {
            ops[name] = async (...args) => answer(await dcl.callRaw('BevyExplorerApi/Op', asked(name, args), false));
        }
        system = { ops, module: described.module };
        return system;
    }

    // The system scene's channel to the page, as V8 has it on native (`init.js`): one stream of
    // what the page says and an op for what the scene says, each message as JSON. The channel's
    // name goes with both, past the arguments the ops take: a host with channels by name (a
    // browser's) reads it there, and the engine's ops are sent what they take.
    function pageChannel(ops) {
        return class BroadcastChannel {
            constructor(name) {
                this.name = name;
                this.onmessage = null;
                this._closed = false;
                ops.op_get_bridge_stream(name).then(async (rid) => {
                    while (!this._closed) {
                        const said = await ops.op_read_bridge_stream(rid);
                        // an empty string is the stream's end
                        if (!said) break;
                        if (this.onmessage) {
                            try {
                                this.onmessage({ data: JSON.parse(said) });
                            } catch (_) {}
                        }
                    }
                });
            }
            postMessage(message) {
                try {
                    ops.op_bridge_to_page(JSON.stringify(message), this.name);
                } catch (_) {}
            }
            addEventListener(type, listener) {
                if (type === 'message') this.onmessage = listener;
            }
            removeEventListener() {}
            close() {
                this._closed = true;
            }
        };
    }
    // made when it is first looked for, so a scene that never does asks the host nothing
    Object.defineProperty(globalThis, 'BroadcastChannel', {
        configurable: true,
        get() {
            const made = systemScene() ? pageChannel(system.ops) : undefined;
            Object.defineProperty(globalThis, 'BroadcastChannel', { value: made, writable: true, configurable: true });
            return made;
        },
        set(value) {
            Object.defineProperty(globalThis, 'BroadcastChannel', { value, writable: true, configurable: true });
        },
    });

    // ---- localStorage ----

    // What a scene stores is kept by the host, for the player it is stored for: each call here
    // is one method of the host's `LocalStorage` service, answered before the call returns. A
    // key can also be read, written, deleted and listed as a property of the object, as a
    // browser's can.
    function localStorage() {
        const ask = (method, body) => dcl.callMethod(`LocalStorage/${method}`, body, true);
        class Storage {
            get length() {
                return ask('Length', {}).length;
            }
            key(index) {
                return ask('Key', { index: Number(index) >>> 0 }).key ?? null;
            }
            getItem(key) {
                return ask('GetItem', { key: String(key) }).value ?? null;
            }
            setItem(key, value) {
                if (!ask('SetItem', { key: String(key), value: String(value) }).stored) {
                    const error = new Error('Exceeded maximum storage size');
                    error.name = 'QuotaExceededError';
                    throw error;
                }
            }
            removeItem(key) {
                ask('RemoveItem', { key: String(key) });
            }
            clear() {
                ask('Clear', {});
            }
        }
        // a name the object has itself (a method, `length`) is never a stored key's
        return new Proxy(new Storage(), {
            get(target, key) {
                if (typeof key === 'symbol' || key in target) {
                    const value = target[key];
                    return typeof value === 'function' ? value.bind(target) : value;
                }
                return target.getItem(key) ?? undefined;
            },
            set(target, key, value) {
                if (typeof key === 'symbol') return Reflect.defineProperty(target, key, { value, configurable: true });
                target.setItem(key, value);
                return true;
            },
            defineProperty(target, key, descriptor) {
                if (typeof key === 'symbol') return Reflect.defineProperty(target, key, descriptor);
                target.setItem(key, descriptor.value);
                return true;
            },
            deleteProperty(target, key) {
                if (typeof key === 'symbol') return Reflect.deleteProperty(target, key);
                target.removeItem(key);
                return true;
            },
            has(target, key) {
                return key in target || (typeof key === 'string' && target.getItem(key) !== null);
            },
            ownKeys() {
                return ask('Keys', {}).keys;
            },
            getOwnPropertyDescriptor(target, key) {
                if (typeof key === 'symbol' || key in target) return undefined;
                const value = target.getItem(key);
                return value === null ? undefined : { value, enumerable: true, configurable: true, writable: true };
            },
        });
    }
    // made when it is first looked for, as the channel above is
    Object.defineProperty(globalThis, 'localStorage', {
        configurable: true,
        get() {
            const made = localStorage();
            Object.defineProperty(globalThis, 'localStorage', { value: made, writable: true, configurable: true });
            return made;
        },
        set(value) {
            Object.defineProperty(globalThis, 'localStorage', { value, writable: true, configurable: true });
        },
    });

    function require(name) {
        if (name === '~system/BevyExplorerApi' && !modules[name] && systemScene()) {
            const module = { exports: {} };
            const wrapped = dcl.evaluate(`(function (Deno, module, exports) {${system.module}\n})`, 'SystemApi.js');
            wrapped.call(module.exports, { core: { ops: system.ops } }, module, module.exports);
            modules[name] = module.exports;
        }
        const module = modules[name];
        if (!module) {
            throw new Error(`Cannot find module '${name}'`);
        }
        return module;
    }

    // ---- timers ----

    // Checked once per tick, before the scene's update: a timer fires on the first tick at or
    // after its time.
    const timers = new Map();
    let lastTimer = 0;

    function addTimer(callback, delay, repeats, args) {
        const wait = Math.max(0, Number(delay) || 0);
        timers.set(++lastTimer, { callback, args, at: dcl.now() + wait, every: repeats ? wait : undefined });
        return lastTimer;
    }

    function runTimers() {
        const now = dcl.now();
        for (const [id, timer] of [...timers]) {
            if (timer.at > now || !timers.has(id)) {
                continue;
            }
            if (timer.every === undefined) {
                timers.delete(id);
            } else {
                timer.at = now + timer.every;
            }
            try {
                timer.callback(...timer.args);
            } catch (error) {
                console.error(error);
            }
        }
    }

    // ---- immediates ----

    // `setImmediate` calls back once the host has had a turn: the first of a batch asks the
    // host for its next one (`Host/NextTurn`), and the answer, which comes after the answers
    // that were there before it, calls the batch back. What a batch's callbacks queue waits for
    // the turn after. Each callback is a promise reaction of its own, so one that throws is an
    // unhandled rejection and stops no other. As V8's does, over its own loop.
    let immediates = [];

    function runImmediates() {
        const batch = immediates;
        immediates = [];
        for (const invoke of batch) {
            Promise.resolve().then(invoke);
        }
    }

    // ---- globals ----

    function logValue(value, seen) {
        const type = typeof value;
        if (type === 'number' || type === 'string' || type === 'boolean') {
            return JSON.stringify(value);
        } else if (type === 'function') {
            return '[Function]';
        } else if (value === null) {
            return 'null';
        } else if (type === 'undefined') {
            return 'undefined';
        } else if (type === 'symbol' || type === 'bigint') {
            return value.toString();
        } else if (seen.has(value)) {
            return '[Circular]';
        }
        seen.add(value);
        if (Array.isArray(value)) {
            return `Array(${value.length}) [${value.map((item) => logValue(item, seen)).join(', ')}]`;
        } else if (value instanceof Error) {
            return `[${value.name} ${value.message} ${value.stack}]`;
        }
        const name = (value.constructor && value.constructor.name) || 'Object';
        return `${name} {${Object.keys(value)
            .map((key) => `${key}: ${logValue(value[key], seen)}`)
            .join(', ')}}`;
    }

    function line(prefix, values) {
        return prefix + values.map((value) => logValue(value, new WeakSet())).join(' ');
    }

    // `info` and `debug` are not there for a scene in V8 on native, and are in a browser,
    // where scenes have come to call them
    globalThis.console = {
        trace: (...values) => dcl.log(0, line('TRACE ', values)),
        debug: (...values) => dcl.log(0, line('DEBUG ', values)),
        log: (...values) => dcl.log(0, line('LOG ', values)),
        info: (...values) => dcl.log(0, line('INFO ', values)),
        warn: (...values) => dcl.log(0, line('WARN ', values)),
        error: (...values) => dcl.log(1, line('ERROR ', values)),
    };
    globalThis.require = require;
    globalThis.self = {};
    // no `global`, as V8 on native has none
    globalThis.setImmediate = (callback, ...args) => {
        if (typeof callback !== 'function') {
            return;
        }
        if (immediates.length === 0) {
            dcl.callRaw('Host/NextTurn', EMPTY, false).then(runImmediates);
        }
        immediates.push(() => callback(...args));
    };
    globalThis.setTimeout = (callback, delay, ...args) => addTimer(callback, delay, false, args);
    globalThis.setInterval = (callback, delay, ...args) => addTimer(callback, delay, true, args);
    globalThis.clearTimeout = globalThis.clearInterval = (id) => void timers.delete(id);
    globalThis.performance = { now: () => dcl.now(), timeOrigin: Date.now() - dcl.now() };
    globalThis.TextEncoder = class TextEncoder {
        get encoding() {
            return 'utf-8';
        }
        encode(text = '') {
            return web.utf8(text);
        }
        // as many whole characters as there is room for
        encodeInto(text, into) {
            if (!(into instanceof Uint8Array)) {
                throw new TypeError("Failed to execute 'encodeInto' on 'TextEncoder': parameter 2 is not of type 'Uint8Array'.");
            }
            text = String(text);
            let bytes = web.utf8(text);
            let read = text.length;
            if (bytes.length > into.length) {
                let written = 0;
                read = 0;
                for (const character of text) {
                    const code = character.codePointAt(0);
                    const size = code < 0x80 ? 1 : code < 0x800 ? 2 : code < 0x10000 ? 3 : 4;
                    if (written + size > into.length) {
                        break;
                    }
                    written += size;
                    read += character.length;
                }
                bytes = bytes.subarray(0, written);
            }
            into.set(bytes);
            return { read, written: bytes.length };
        }
    };

    // how many bytes at the end of `bytes` begin a character and do not finish it
    function cutShort(bytes) {
        for (let back = 1; back <= Math.min(3, bytes.length); back += 1) {
            const byte = bytes[bytes.length - back];
            if (byte >= 0xc0) {
                return (byte >= 0xf0 ? 4 : byte >= 0xe0 ? 3 : 2) > back ? back : 0;
            } else if (byte < 0x80) {
                return 0;
            }
        }
        return 0;
    }

    function validUtf8(bytes) {
        for (let at = 0; at < bytes.length; ) {
            const byte = bytes[at];
            let more = 0;
            let low = 0x80;
            let high = 0xbf;
            if (byte >= 0xc2 && byte <= 0xdf) {
                more = 1;
            } else if (byte >= 0xe0 && byte <= 0xef) {
                more = 2;
                low = byte === 0xe0 ? 0xa0 : low;
                high = byte === 0xed ? 0x9f : high;
            } else if (byte >= 0xf0 && byte <= 0xf4) {
                more = 3;
                low = byte === 0xf0 ? 0x90 : low;
                high = byte === 0xf4 ? 0x8f : high;
            } else if (byte >= 0x80) {
                return false;
            }
            if (more > 0 && (at + more >= bytes.length || bytes[at + 1] < low || bytes[at + 1] > high)) {
                return false;
            }
            for (let next = 2; next <= more; next += 1) {
                if ((bytes[at + next] & 0xc0) !== 0x80) {
                    return false;
                }
            }
            at += more + 1;
        }
        return true;
    }

    const UTF8_LABELS = ['utf-8', 'utf8', 'unicode-1-1-utf-8', 'unicode11utf8', 'unicode20utf8', 'x-unicode20utf8'];

    // UTF-8 alone, of the encodings a browser decodes.
    globalThis.TextDecoder = class TextDecoder {
        #fatal;
        #ignoreBOM;
        // of a streamed text: the bytes of a character its last piece cut short, and whether
        // any of it has been decoded
        #held = EMPTY;
        #begun = false;
        constructor(label = 'utf-8', options) {
            if (!UTF8_LABELS.includes(String(label).trim().toLowerCase())) {
                throw new RangeError(`Failed to construct 'TextDecoder': The encoding label provided ('${label}') is invalid.`);
            }
            this.#fatal = !!(options && options.fatal);
            this.#ignoreBOM = !!(options && options.ignoreBOM);
        }
        get encoding() {
            return 'utf-8';
        }
        get fatal() {
            return this.#fatal;
        }
        get ignoreBOM() {
            return this.#ignoreBOM;
        }
        decode(input = EMPTY, options) {
            let bytes = ArrayBuffer.isView(input)
                ? new Uint8Array(input.buffer, input.byteOffset, input.byteLength)
                : new Uint8Array(input);
            const more = !!(options && options.stream);
            if (this.#held.length > 0) {
                const joined = new Uint8Array(this.#held.length + bytes.length);
                joined.set(this.#held);
                joined.set(bytes, this.#held.length);
                bytes = joined;
                this.#held = EMPTY;
            }
            const cut = more ? cutShort(bytes) : 0;
            if (cut > 0) {
                this.#held = bytes.slice(bytes.length - cut);
                bytes = bytes.subarray(0, bytes.length - cut);
            }
            if (!this.#ignoreBOM && !this.#begun && bytes.length >= 3 && bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf) {
                bytes = bytes.subarray(3);
                this.#begun = more;
            } else {
                this.#begun = more && (this.#begun || bytes.length > 0);
            }
            if (this.#fatal && !validUtf8(bytes)) {
                this.#held = EMPTY;
                this.#begun = false;
                throw new TypeError("Failed to execute 'decode' on 'TextDecoder': The encoded data was not valid.");
            }
            return dcl.decode(bytes);
        }
    };

    // ---- the scene ----

    let scene = {};

    async function start() {
        const wrapped = dcl.evaluate(`(function (exports, require, module) {${dcl.source()}\n})`, 'scene.js');
        const module = { exports: {} };
        wrapped.call(module.exports, module.exports, require, module);
        scene = module.exports;
        if (scene.onStart) {
            await scene.onStart();
        }
    }

    // A scene that sets `__guestMemory` has what the interpreter holds logged every hundred
    // ticks: how the tests see that nothing is kept of what is gone.
    let ticks = 0;

    async function update(dt) {
        runTimers();
        if (scene.onUpdate) {
            await scene.onUpdate(dt);
        }
        ticks += 1;
        if (ticks % 100 === 0 && globalThis.__guestMemory) {
            dcl.log(0, `guest memory: ${dcl.memory()}`);
        }
    }

    return { start, update };
})();
